use std::sync::atomic::AtomicBool;

use serde_json::Value;
use yubikey::fido::sim::SimKey;

use super::*;

/// A session whose tab and RDP process are channels; the key shows up when `plugged` is set.
struct Session {
    keys: Arc<SecurityKeys>,
    prompts: mpsc::Receiver<Value>,
    answers: tokio::sync::mpsc::UnboundedReceiver<Request>,
    plugged: Arc<AtomicBool>,
}

fn session(plugged: bool, key: fn() -> SimKey) -> Session {
    let (to_rdp, answers) = tokio::sync::mpsc::unbounded_channel();
    let (to_tab, prompts) = mpsc::channel();
    let plugged = Arc::new(AtomicBool::new(plugged));
    let seen = Arc::clone(&plugged);
    let keys = SecurityKeys::with(
        "srv".into(),
        to_rdp,
        Box::new(move |json| {
            let _ = to_tab.send(serde_json::from_slice(json).unwrap());
        }),
        Box::new(move || {
            Ok(if seen.load(Ordering::Acquire) {
                Plugged::One(Box::new(key()), "YubiKey 5".into())
            } else {
                Plugged::Nothing
            })
        }),
        Box::new(|| true),
        false,
    );
    Session {
        keys,
        prompts,
        answers,
        plugged,
    }
}

impl Session {
    /// The next question, checked for its step; `null`: none left.
    fn prompt(&self, step: &str) -> (u32, Value) {
        let p = self.prompts.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(p["step"].as_str().unwrap_or("null"), step, "{p}");
        (p["turn"].as_u64().unwrap_or(0) as u32, p)
    }

    fn answer(&mut self) -> (u32, KeyAnswer) {
        match self.answers.blocking_recv().unwrap() {
            Request::SecurityKey { id, answer } => (id, answer),
            _ => panic!("another request"),
        }
    }
}

/// `{1: "example.com", 2: hash, 5: {"up": up}}`.
fn sign_in(id: u32, up: bool) -> KeyRequest {
    let mut ctap = b"\xa3\x01\x6bexample.com\x02\x58\x20".to_vec();
    ctap.extend_from_slice(&[7; 32]);
    ctap.extend_from_slice(b"\x05\xa1\x62up");
    ctap.push(if up { 0xf5 } else { 0xf4 });
    KeyRequest {
        id,
        register: false,
        verify: KeyVerify::Required,
        resident: false,
        timeout_ms: 60_000,
        ctap,
    }
}

fn jan() -> SimKey {
    SimKey::with("example.com", &["jan"])
}

#[test]
fn a_sign_in_waits_for_the_key_the_pin_and_a_touch() {
    let mut s = session(false, jan);
    s.keys.asked(sign_in(3, true), true);
    let (_, p) = s.prompt("insert");
    assert_eq!(
        (&p["site"], &p["server"]),
        (&"example.com".into(), &"srv".into())
    );
    s.plugged.store(true, Ordering::Release);
    let (turn, p) = s.prompt("pin");
    assert_eq!((&p["left"], &p["wrong"]), (&8.into(), &false.into()));
    s.keys
        .reply(turn, Reply::Pin(Zeroizing::new("0000".into())));
    let (second, p) = s.prompt("pin");
    assert_eq!(p["wrong"], true);
    // A second click on the question that is gone.
    s.keys
        .reply(turn, Reply::Pin(Zeroizing::new("1111".into())));
    s.keys
        .reply(second, Reply::Pin(Zeroizing::new("1234".into())));
    s.prompt("touch");
    s.prompt("null");
    let (id, answer) = s.answer();
    assert_eq!((id, answer.hresult, answer.ctap[0]), (3, 0, 0));
    assert_eq!(
        (answer.product.as_str(), answer.transports),
        ("YubiKey 5", 3)
    );
}

#[test]
fn a_no_is_answered_once_and_closes_the_question() {
    let mut s = session(true, jan);
    s.keys.asked(sign_in(1, true), true);
    let (turn, _) = s.prompt("pin");
    s.keys.reply(turn, Reply::Cancel);
    s.prompt("null");
    assert_eq!(s.answer().1.hresult, CANCELLED);
    // Another one can be asked at once; the server gives up on it.
    s.keys.asked(sign_in(2, true), true);
    s.prompt("pin");
    s.keys.asked(sign_in(3, true), true);
    let (id, answer) = s.answer();
    assert_eq!((id, answer.hresult), (3, BUSY));
    s.keys.stopped(1);
    s.keys.stopped(2);
    let (id, answer) = s.answer();
    assert_eq!((id, answer.hresult), (2, CANCELLED));
    // The user may be typing a PIN: a note stays until they close it.
    let (turn, _) = s.prompt("failed");
    s.keys.reply(turn, Reply::Cancel);
    s.prompt("null");
    // The threads end without another word.
    while s.keys.threads.load(Ordering::Acquire) > 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.answers.try_recv().is_err() && s.prompts.try_recv().is_err());
}

#[test]
fn a_key_without_the_account_says_so_here_and_there() {
    let mut s = session(true, SimKey::default);
    s.keys.asked(sign_in(1, true), true);
    let (turn, _) = s.prompt("pin");
    s.keys
        .reply(turn, Reply::Pin(Zeroizing::new("1234".into())));
    s.prompt("touch");
    let (turn, _) = s.prompt("failed");
    let (_, answer) = s.answer();
    assert_eq!((answer.hresult, &answer.ctap[..]), (0, &[0x2e][..]));
    s.keys.reply(turn, Reply::Cancel);
    s.prompt("null");
    assert!(s.answers.try_recv().is_err(), "answered already");
}

#[test]
fn a_probe_and_a_bad_request_ask_nothing() {
    let mut s = session(false, jan);
    s.keys.asked(sign_in(1, false), true);
    assert_eq!(s.answer().1.ctap, [0x2e], "no key, no account");
    // A key without the account looks the same: the server does not learn there is one.
    let mut other = session(true, SimKey::default);
    other.keys.asked(sign_in(1, false), true);
    let (_, answer) = other.answer();
    assert_eq!((answer.ctap, answer.product), (vec![0x2e], String::new()));
    let ctap = vec![0x81; 70_000];
    s.keys.asked(
        KeyRequest {
            ctap,
            ..sign_in(2, true)
        },
        true,
    );
    assert_eq!(s.answer().1.hresult, BAD_REQUEST);
    assert!(s.prompts.try_recv().is_err());
}

#[test]
fn answers_from_the_tab_have_this_form() {
    let pin: Reply = serde_json::from_str(r#"{"pin":"1234"}"#).unwrap();
    assert!(matches!(pin, Reply::Pin(p) if *p == "1234"));
    let account: Reply = serde_json::from_str(r#"{"account":1}"#).unwrap();
    assert!(matches!(account, Reply::Account(1)));
    assert!(matches!(
        serde_json::from_str(r#""confirm""#),
        Ok(Reply::Confirm)
    ));
    assert!(matches!(
        serde_json::from_str(r#""cancel""#),
        Ok(Reply::Cancel)
    ));
}

/// Asks for `example.com`, withdraws it and asks for another site; the answer to the first
/// question arrives then.
fn swapped(verify: KeyVerify, late: Reply) {
    let mut s = session(true, || SimKey::with("example.org", &["jan"]));
    let ask = |id| KeyRequest {
        verify,
        ..sign_in(id, true)
    };
    s.keys.asked(ask(1), true);
    let first = s.prompts.recv_timeout(Duration::from_secs(5)).unwrap();
    s.keys.stopped(1);
    assert_eq!(s.answer().0, 1);
    s.prompt("failed");
    let mut other = ask(2);
    let at = other.ctap.windows(3).position(|w| w == b"com").unwrap();
    other.ctap[at..at + 3].copy_from_slice(b"org");
    // Before the other question is on screen, and after.
    s.keys.asked(other, true);
    let turn = first["turn"].as_u64().unwrap() as u32;
    s.keys.reply(turn, late);
    let p = s.prompts.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(p["site"], "example.org");
    s.keys.reply(turn, Reply::Confirm);
    s.keys.reply(turn, Reply::Cancel);
    std::thread::sleep(LOOK_EVERY * 2);
    assert!(s.answers.try_recv().is_err(), "nothing was agreed to");
    assert!(s.prompts.try_recv().is_err(), "the question still waits");
}

#[test]
fn a_yes_to_one_site_is_none_to_the_next() {
    swapped(KeyVerify::Discouraged, Reply::Confirm);
    swapped(
        KeyVerify::Required,
        Reply::Pin(Zeroizing::new("1234".into())),
    );
}

#[test]
fn under_the_lock_screen_no_key_is_looked_for() {
    let (to_rdp, mut answers) = tokio::sync::mpsc::unbounded_channel();
    let keys = SecurityKeys::with(
        "srv".into(),
        to_rdp,
        Box::new(|json| assert_eq!(json, b"null")),
        Box::new(|| panic!("looked for a key")),
        Box::new(|| false),
        false,
    );
    for up in [true, false] {
        keys.asked(sign_in(1, up), true);
        match answers.blocking_recv().unwrap() {
            Request::SecurityKey { answer, .. } => assert_eq!(answer.hresult, CANCELLED),
            _ => panic!("another request"),
        }
    }
}

/// Windows; the file is open while `open` is set.
fn by_system(open: &Arc<AtomicBool>) -> Session {
    let (to_rdp, answers) = tokio::sync::mpsc::unbounded_channel();
    let (to_tab, prompts) = mpsc::channel();
    let unlocked = Arc::clone(open);
    let keys = SecurityKeys::with(
        "srv".into(),
        to_rdp,
        Box::new(move |json| {
            let _ = to_tab.send(serde_json::from_slice(json).unwrap());
        }),
        Box::new(|| panic!("looked for a key")),
        Box::new(move || unlocked.load(Ordering::Acquire)),
        true,
    );
    Session {
        keys,
        prompts,
        answers,
        plugged: Arc::default(),
    }
}

impl Session {
    fn allowed(&mut self) -> u32 {
        match self.answers.blocking_recv().unwrap() {
            Request::SecurityKeyBySystem(id) => id,
            _ => panic!("not allowed"),
        }
    }
}

#[test]
fn on_windows_the_system_gets_what_is_allowed() {
    let open = Arc::new(AtomicBool::new(true));
    let mut s = by_system(&open);
    s.keys.asked(sign_in(1, true), true);
    // The tab names the server and the site meanwhile.
    let (_, p) = s.prompt("system");
    assert_eq!(
        (&p["site"], &p["server"]),
        (&"example.com".into(), &"srv".into())
    );
    assert_eq!(s.allowed(), 1);
    s.keys.done(99);
    s.keys.done(1);
    s.prompt("null");
    // Without a touch: as if the key did not know the account.
    s.keys.asked(sign_in(2, false), true);
    let (id, answer) = s.answer();
    assert_eq!((id, answer.hresult, &answer.ctap[..]), (2, 0, &[0x2e][..]));
    let ctap = vec![0xa0];
    let bad = KeyRequest {
        ctap,
        ..sign_in(3, true)
    };
    s.keys.asked(bad, true);
    assert_eq!(s.answer().1.hresult, BAD_REQUEST);
    open.store(false, Ordering::Release);
    s.keys.asked(sign_in(4, true), true);
    assert_eq!(s.answer().1.hresult, CANCELLED);
}

#[test]
fn on_windows_a_tab_nobody_looks_at_asks_first() {
    let mut s = by_system(&Arc::new(AtomicBool::new(true)));
    s.keys.asked(sign_in(1, true), false);
    let (turn, _) = s.prompt("confirm");
    assert!(s.answers.try_recv().is_err(), "no window yet");
    s.keys.reply(turn, Reply::Confirm);
    s.prompt("system");
    assert_eq!(s.allowed(), 1);
    // Locking the file takes the window away too: the RDP process hears a no.
    s.keys.cancel();
    s.prompt("null");
    let (id, answer) = s.answer();
    assert_eq!((id, answer.hresult), (1, CANCELLED));
    s.keys.asked(sign_in(2, true), true);
    let (turn, _) = s.prompt("system");
    assert_eq!(s.allowed(), 2);
    s.keys.reply(turn, Reply::Cancel);
    assert_eq!(s.answer().1.hresult, CANCELLED);
    // The end of the first one does not end the next.
    s.prompt("null");
    s.keys.asked(sign_in(3, true), true);
    s.prompt("system");
    s.keys.done(2);
    assert!(s.prompts.try_recv().is_err());
}

#[test]
fn a_blocked_or_missing_pin_is_not_told_before_a_yes() {
    let blocked = || {
        let mut key = jan();
        key.tries = 0;
        key
    };
    let unset = || {
        let mut key = jan();
        key.pin = None;
        key
    };
    for key in [blocked as fn() -> SimKey, unset] {
        let mut s = session(true, key);
        s.keys.asked(sign_in(1, true), true);
        s.prompt("failed");
        let (_, answer) = s.answer();
        assert_eq!(answer.hresult, FAILED);
        assert!(answer.ctap.is_empty() && answer.product.is_empty());
    }
}
