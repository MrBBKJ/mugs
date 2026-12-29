//! A FIDO2 security key for programs on an RDP server (a browser signing in with a key or a
//! passkey), the app's side: the RDP process passes a request on, this asks the user in the
//! session's tab, then the key plugged in here, and sends back its answer.
//!
//! The server is untrusted: it may ask for any site at any time, so the question names the site
//! and the server, and the key signs nothing before the user agreed in it (with the PIN, or with
//! a button when none is needed) and touched the key. The PIN goes only to the key.
//!
//! Windows lets no other program talk to a key: there its own window does all this, opened by
//! the RDP process once this allows it.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use rdp_proto::{KeyAnswer, KeyRequest, KeyVerify, Request};
use serde::{Deserialize, Serialize};
use yubikey::fido::{self, Ask, Error, Info, Key, Operation, Verify, status};
use zeroize::Zeroizing;

/// Windows errors the server's WebAuthn knows.
const CANCELLED: u32 = 0x8009_0036; // NTE_USER_CANCELLED
const TIMED_OUT: u32 = 0x8007_05b4; // HRESULT of ERROR_TIMEOUT
const BAD_REQUEST: u32 = 0x8007_0057; // E_INVALIDARG
const BUSY: u32 = 0x8007_00aa; // HRESULT of ERROR_BUSY
const FAILED: u32 = 0x8000_4005; // E_FAIL

/// How long the user has: what the server gives, within this.
const TIMEOUT: (Duration, Duration) = (Duration::from_secs(30), Duration::from_secs(600));
/// When the server does not say.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// Requests still winding down (a key takes a moment to stop) before new ones are refused.
const MAX_THREADS: usize = 4;
/// How often a missing key is looked for, and an answer checked for being given up.
const LOOK_EVERY: Duration = Duration::from_millis(300);
/// A key just plugged in may not open at once (Linux sets its access rights a moment later).
const OPEN_TRIES: u32 = 6;

/// What is plugged in.
pub enum Plugged {
    Nothing,
    Several,
    One(Box<dyn Key>, String),
}

/// Puts a [`Prompt`] (JSON) in the tab; `null` takes it away.
type Show = Box<dyn Fn(&[u8]) + Send + Sync>;
type Find = Box<dyn Fn() -> Result<Plugged, Error> + Send + Sync>;
/// Whether the hosts file is open: under the lock screen no server gets to the key.
type Unlocked = Box<dyn Fn() -> bool + Send + Sync>;

fn plugged() -> Result<Plugged, Error> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    {
        Ok(match fido::find()? {
            fido::Found::None => Plugged::Nothing,
            fido::Found::Several => Plugged::Several,
            fido::Found::One(key, name) => Plugged::One(key, name),
        })
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    Ok(Plugged::Nothing)
}

/// What the tab shows.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Prompt<'a> {
    /// Goes back with the answer: one given to an earlier question is not taken.
    turn: u32,
    register: bool,
    site: &'a str,
    server: &'a str,
    /// The account being registered.
    account: Option<String>,
    #[serde(flatten)]
    step: Step,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "step", rename_all = "camelCase")]
enum Step {
    Insert,
    Several,
    Confirm,
    Pin {
        left: Option<u8>,
        wrong: bool,
    },
    Touch,
    /// Windows: its own window asks for the PIN and the touch.
    System,
    Account {
        names: Vec<String>,
    },
    /// Over; the server has its answer already.
    Failed {
        message: String,
    },
}

/// The user's answer.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reply {
    Confirm,
    Pin(Zeroizing<String>),
    Account(usize),
    /// Also closes a note.
    Cancel,
}

/// Per RDP session (built-in client only).
pub struct SecurityKeys {
    server: String,
    requests: tokio::sync::mpsc::UnboundedSender<Request>,
    show: Show,
    now: Mutex<Option<Arc<Running>>>,
    /// The number of the last question (or note) on screen.
    turn: AtomicU32,
    threads: AtomicUsize,
    find: Find,
    unlocked: Unlocked,
    /// Windows: the system asks the user and the key, this only whether it may.
    by_system: bool,
}

/// One request under way.
struct Running {
    id: u32,
    op: Operation,
    /// The number of its question on screen; 0: it has shown none yet. An answer to another
    /// request's question must never count as a yes to this one.
    turn: AtomicU32,
    stop: AtomicBool,
    deadline: Instant,
    replies: Mutex<mpsc::Receiver<Reply>>,
    reply: mpsc::Sender<Reply>,
}

impl Running {
    fn timed_out(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.timed_out()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether `run` is the request under way (not by its id: the RDP process gives those).
fn is(now: &Option<Arc<Running>>, run: &Running) -> bool {
    now.as_ref()
        .is_some_and(|n| std::ptr::eq(Arc::as_ptr(n), run))
}

/// Text from the server or the key as the tab shows it.
fn shown(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() && !model::hidden_char(c))
        .take(100)
        .collect()
}

impl SecurityKeys {
    pub fn new(
        server: String,
        requests: tokio::sync::mpsc::UnboundedSender<Request>,
        show: impl Fn(&[u8]) + Send + Sync + 'static,
        unlocked: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<Self> {
        let (find, unlocked) = (Box::new(plugged), Box::new(unlocked));
        Self::with(
            server,
            requests,
            Box::new(show),
            find,
            unlocked,
            cfg!(windows),
        )
    }

    fn with(
        server: String,
        requests: tokio::sync::mpsc::UnboundedSender<Request>,
        show: Show,
        find: Find,
        unlocked: Unlocked,
        by_system: bool,
    ) -> Arc<Self> {
        Arc::new(SecurityKeys {
            server,
            requests,
            show,
            now: Mutex::default(),
            turn: AtomicU32::default(),
            threads: AtomicUsize::default(),
            find,
            unlocked,
            by_system,
        })
    }

    fn answer(&self, id: u32, answer: KeyAnswer) {
        let _ = self.requests.send(Request::SecurityKey { id, answer });
    }

    fn refuse(&self, id: u32, hresult: u32) {
        let answer = KeyAnswer {
            hresult,
            ..KeyAnswer::default()
        };
        self.answer(id, answer);
    }

    /// The server asks for a key. Answered always, once. `seen`: the user works in this
    /// session now.
    pub fn asked(self: &Arc<Self>, r: KeyRequest, seen: bool) {
        let verify = match r.verify {
            KeyVerify::Required => Verify::Required,
            KeyVerify::Preferred => Verify::Preferred,
            KeyVerify::Discouraged => Verify::Discouraged,
        };
        // The RDP process reads server data: its limit is checked again.
        let op = Some(&r.ctap)
            .filter(|c| c.len() <= rdp_proto::MAX_KEY_BYTES)
            .and_then(|c| Operation::parse(r.register, c, verify, r.resident));
        let Some(op) = op else {
            return self.refuse(r.id, BAD_REQUEST);
        };
        let timeout = match r.timeout_ms {
            0 => DEFAULT_TIMEOUT,
            ms => Duration::from_millis(ms.into()).clamp(TIMEOUT.0, TIMEOUT.1),
        };
        let (reply, replies) = mpsc::channel();
        let run = Arc::new(Running {
            id: r.id,
            op,
            turn: AtomicU32::default(),
            stop: AtomicBool::new(false),
            deadline: Instant::now() + timeout,
            replies: Mutex::new(replies),
            reply,
        });
        {
            let mut now = lock(&self.now);
            if now.is_some() || self.threads.load(Ordering::Acquire) >= MAX_THREADS {
                drop(now);
                return self.refuse(r.id, BUSY);
            }
            self.threads.fetch_add(1, Ordering::AcqRel);
            *now = Some(Arc::clone(&run));
        }
        let keys = Arc::clone(self);
        // A thread of its own: it waits for the user, and for the key.
        std::thread::spawn(move || {
            if keys.by_system {
                keys.pass_on(&run, seen);
            } else {
                let (result, about, agreed) = keys.work(&run);
                keys.finish(&run, result, about, agreed);
            }
            keys.threads.fetch_sub(1, Ordering::AcqRel);
        });
    }

    /// The server no longer waits. Its question gives way to a note the user closes: taking it
    /// away at once would send the rest of a PIN being typed to the remote desktop.
    pub fn stopped(&self, id: u32) {
        let mut now = lock(&self.now);
        if let Some(run) = now.take_if(|r| r.id == id) {
            self.end(&run);
            if run.turn.load(Ordering::Acquire) != 0 {
                let message = trs!("serwer wycofał prośbę", "the server withdrew the request");
                let message = message.to_string();
                self.put(&run, Step::Failed { message });
            }
        }
    }

    /// Ends the request under way, if any: the file was locked or the session ended.
    pub fn cancel(&self) {
        let mut now = lock(&self.now);
        if let Some(run) = now.take() {
            self.end(&run);
        }
        // Still held: the next request's question cannot be taken away instead.
        (self.show)(b"null");
    }

    fn end(&self, run: &Running) {
        run.stop.store(true, Ordering::Release);
        self.refuse(run.id, CANCELLED);
    }

    /// The user's answer to question `turn`; one to a question that is gone counts for nothing.
    pub fn reply(&self, turn: u32, reply: Reply) {
        // Held to the end: the request cannot change under the answer.
        let mut now = lock(&self.now);
        let asks = |r: &Arc<Running>| turn != 0 && r.turn.load(Ordering::Acquire) == turn;
        if matches!(reply, Reply::Cancel) {
            if let Some(run) = now.take_if(|r| asks(r)) {
                self.end(&run);
            } else if turn != self.turn.load(Ordering::Acquire) {
                return;
            }
            // Or the note about a request that is over was closed.
            (self.show)(b"null");
        } else if let Some(run) = now.as_ref().filter(|r| asks(r)) {
            let _ = run.reply.send(reply);
        }
    }

    /// Shows a question of `run`, unless it is over.
    fn show(&self, run: &Running, step: Step) {
        // Held while it is shown: what is over cannot come back on screen.
        let now = lock(&self.now);
        if !is(&now, run) {
            return;
        }
        // A second answer to the last question is none to this one.
        let replies = lock(&run.replies);
        while replies.try_recv().is_ok() {}
        self.put(run, step);
    }

    /// The caller holds `now`.
    fn put(&self, run: &Running, step: Step) {
        let turn = self.turn.fetch_add(1, Ordering::AcqRel) + 1;
        run.turn.store(turn, Ordering::Release);
        let prompt = Prompt {
            turn,
            register: run.op.register,
            site: &run.op.site,
            server: &self.server,
            account: run.op.account.as_deref().map(shown),
            step,
        };
        (self.show)(&serde_json::to_vec(&prompt).unwrap_or_default());
    }

    /// Lets the system have the request: under an open hosts file, and never one made to go
    /// without a touch (Windows' own programs send none; a server could use the signature).
    /// Its window does not name the server, so this tab does; and a tab nobody looks at asks
    /// here first, or the window would seem to come from what the user is doing elsewhere.
    fn pass_on(&self, run: &Running, seen: bool) {
        let mut user = User {
            keys: self,
            run,
            touching: false,
            agreed: false,
        };
        // Asked after `now` was set: locking the file cancels what is in it.
        let refused = if !(self.unlocked)() {
            Error::Stopped
        } else if run.op.probe {
            Error::Key(status::NO_CREDENTIALS)
        } else if seen || user.confirm() {
            self.show(run, Step::System);
            let now = lock(&self.now);
            if is(&now, run) {
                let _ = self.requests.send(Request::SecurityKeyBySystem(run.id));
            }
            return;
        } else {
            Error::Stopped
        };
        self.finish(run, Err(refused), KeyAnswer::default(), false);
    }

    /// The system is done: it answered the server itself.
    pub fn done(&self, id: u32) {
        let mut now = lock(&self.now);
        if let Some(run) = now.take_if(|r| r.id == id) {
            run.stop.store(true, Ordering::Release);
            (self.show)(b"null");
        }
    }

    fn work(&self, run: &Running) -> (Result<Vec<u8>, Error>, KeyAnswer, bool) {
        let mut about = KeyAnswer::default();
        // The user said yes (a button or the PIN) in the tab.
        let mut agreed = false;
        let result = (|| {
            // Asked here, after `now` was set: locking the file cancels what is in it.
            if !(self.unlocked)() {
                return Err(Error::Stopped);
            }
            // Nobody would be asked: the key is not even looked for.
            if run.op.probe {
                return Err(Error::Key(status::NO_CREDENTIALS));
            }
            let (mut key, name) = self.key(run)?;
            let info = Info::read(&mut *key)?;
            about = describe(&info, &name);
            let mut user = User {
                keys: self,
                run,
                touching: false,
                agreed: false,
            };
            let done = fido::run(&mut *key, &info, &run.op, &mut user);
            agreed = user.agreed;
            done
        })();
        // A question without the user does not tell which key is plugged in, nor does one that
        // failed before the user agreed to it (no PIN set, PIN blocked).
        if result.is_err() && !agreed {
            about = KeyAnswer::default();
        }
        (result, about, agreed)
    }

    /// The key plugged in; waits for one.
    fn key(&self, run: &Running) -> Result<(Box<dyn Key>, String), Error> {
        let (mut said, mut failures) = (None, 0);
        loop {
            let missing = match (self.find)() {
                Ok(Plugged::One(key, name)) => return Ok((key, name)),
                Ok(Plugged::Nothing) => Some(Step::Insert),
                Ok(Plugged::Several) => Some(Step::Several),
                Err(e) => {
                    failures += 1;
                    if failures >= OPEN_TRIES {
                        return Err(e);
                    }
                    None
                }
            };
            if let Some(step) = missing {
                failures = 0;
                if said.as_ref() != Some(&step) {
                    said = Some(step.clone());
                    self.show(run, step);
                }
            }
            if run.stopped() {
                return Err(Error::Stopped);
            }
            std::thread::sleep(LOOK_EVERY);
        }
    }

    fn finish(
        &self,
        run: &Running,
        result: Result<Vec<u8>, Error>,
        about: KeyAnswer,
        agreed: bool,
    ) {
        let failed = match &result {
            Ok(_) => None,
            Err(Error::Stopped) if run.timed_out() => {
                Some(trs!("minął czas na odpowiedź", "the time to answer ran out").to_string())
            }
            Err(Error::Stopped) => None,
            Err(e) => Some(e.to_string()),
        };
        {
            let mut now = lock(&self.now);
            // Stopped meanwhile: answered then.
            if !is(&now, run) {
                return;
            }
            *now = None;
            match failed {
                // Nothing was asked: nothing to say.
                _ if run.op.probe => {}
                Some(message) => self.put(run, Step::Failed { message }),
                None => (self.show)(b"null"),
            }
        }
        match result {
            Ok(ctap) => self.answer(run.id, KeyAnswer { ctap, ..about }),
            // The state of the key's PIN is not told before the user agreed; the tab says it.
            Err(Error::Key(status::PIN_NOT_SET | status::PIN_BLOCKED))
                if !agreed && !run.op.probe =>
            {
                self.refuse(run.id, FAILED)
            }
            Err(Error::Key(code)) => {
                let ctap = vec![code];
                self.answer(run.id, KeyAnswer { ctap, ..about });
            }
            Err(Error::Stopped) if run.timed_out() => self.refuse(run.id, TIMED_OUT),
            Err(Error::Stopped) => self.refuse(run.id, CANCELLED),
            Err(_) => self.refuse(run.id, FAILED),
        }
    }
}

fn describe(info: &Info, name: &str) -> KeyAnswer {
    let transports = info.transports.iter().map(|t| match t.as_str() {
        "usb" => 1,
        "nfc" => 2,
        "ble" => 4,
        _ => 0,
    });
    KeyAnswer {
        hresult: 0,
        ctap: Vec::new(),
        product: shown(name),
        aaguid: info.aaguid,
        // What CTAP says when a key does not.
        max_message: info.max_message.unwrap_or(1024),
        max_large_blob: info.max_large_blob.unwrap_or(1024),
        transports: transports.fold(1, |all, t| all | t),
        built_in_verification: info.built_in_verification,
    }
}

/// The questions of one request, in the session's tab.
struct User<'a> {
    keys: &'a SecurityKeys,
    run: &'a Running,
    /// A touch was already asked for.
    touching: bool,
    /// The user confirmed or gave the PIN.
    agreed: bool,
}

impl User<'_> {
    fn question(&self, step: Step) -> Option<Reply> {
        self.keys.show(self.run, step);
        let replies = lock(&self.run.replies);
        loop {
            if self.run.stopped() {
                return None;
            }
            match replies.recv_timeout(LOOK_EVERY) {
                Ok(reply) => return Some(reply),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Ask for User<'_> {
    fn stopped(&self) -> bool {
        self.run.stopped()
    }

    fn confirm(&mut self) -> bool {
        let yes = matches!(self.question(Step::Confirm), Some(Reply::Confirm));
        self.agreed |= yes;
        yes
    }

    fn pin(&mut self, left: Option<u8>, wrong: bool) -> Option<Zeroizing<String>> {
        self.touching = false;
        match self.question(Step::Pin { left, wrong })? {
            Reply::Pin(pin) => {
                self.agreed = true;
                Some(pin)
            }
            _ => None,
        }
    }

    fn touch(&mut self) {
        if !std::mem::replace(&mut self.touching, true) {
            self.keys.show(self.run, Step::Touch);
        }
    }

    fn account(&mut self, names: Vec<String>) -> Option<usize> {
        let names = names.iter().map(|n| shown(n)).collect();
        match self.question(Step::Account { names })? {
            Reply::Account(n) => Some(n),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
