use super::sim::SimKey;
use super::*;

const HASH: [u8; 32] = [5; 32];

/// Answers as told, and writes down what it was asked.
#[derive(Default)]
struct User {
    pins: Vec<&'static str>,
    account: usize,
    refuses: bool,
    log: Vec<String>,
    stop_at_touch: std::cell::Cell<bool>,
    stopped: std::cell::Cell<bool>,
}

impl Ask for User {
    fn stopped(&self) -> bool {
        self.stopped.get()
    }
    fn confirm(&mut self) -> bool {
        self.log.push("confirm".into());
        !self.refuses
    }
    fn pin(&mut self, left: Option<u8>, wrong: bool) -> Option<Zeroizing<String>> {
        self.log.push(format!("pin {left:?} {wrong}"));
        (!self.pins.is_empty()).then(|| Zeroizing::new(self.pins.remove(0).into()))
    }
    fn touch(&mut self) {
        self.log.push("touch".into());
        self.stopped.set(self.stop_at_touch.get());
    }
    fn account(&mut self, names: Vec<String>) -> Option<usize> {
        self.log.push(names.join(","));
        (!self.refuses).then_some(self.account)
    }
}

fn user(pins: &[&'static str]) -> User {
    User {
        pins: pins.to_vec(),
        ..User::default()
    }
}

fn sign_in(site: &str, allowed: &[&str], options: &[(&str, bool)]) -> Vec<u8> {
    let list = allowed
        .iter()
        .map(|n| descriptor(&Sha256::digest(n.as_bytes())));
    let options = options.iter().map(|(k, v)| ((*k).into(), Value::Bool(*v)));
    let mut map = vec![
        (number(1), site.into()),
        (number(2), Value::Bytes(HASH.to_vec())),
    ];
    if !allowed.is_empty() {
        map.push((number(3), Value::Array(list.collect())));
    }
    map.push((number(5), Value::Map(options.collect())));
    encode(0, Some(map)).unwrap().split_off(1)
}

use sha2::{Digest, Sha256};

fn register(site: &str, excluded: &[&str]) -> Vec<u8> {
    let list = excluded
        .iter()
        .map(|n| descriptor(&Sha256::digest(n.as_bytes())));
    let algorithm = Value::Map(vec![
        ("alg".into(), Value::from(-7)),
        ("type".into(), "public-key".into()),
    ]);
    let map = vec![
        (number(1), Value::Bytes(HASH.to_vec())),
        (
            number(2),
            Value::Map(vec![
                ("id".into(), site.into()),
                ("name".into(), "Shop".into()),
            ]),
        ),
        (
            number(3),
            Value::Map(vec![
                ("id".into(), Value::Bytes(vec![1])),
                ("name".into(), "jan@example.com".into()),
            ]),
        ),
        (number(4), Value::Array(vec![algorithm])),
        (number(5), Value::Array(list.collect())),
    ];
    encode(0, Some(map)).unwrap().split_off(1)
}

fn op(reg: bool, params: &[u8], verify: Verify) -> Operation {
    Operation::parse(reg, params, verify, false).expect("a valid request")
}

fn go(key: &mut SimKey, op: &Operation, user: &mut User) -> Result<Value, Error> {
    let info = Info::read(key).unwrap();
    let answer = run(key, &info, op, user)?;
    assert_eq!(answer[0], 0);
    Ok(parse(&answer[1..]).unwrap())
}

#[test]
fn pin_protocols_give_published_values() {
    // python-fido2's test values (protocol one), and the same secret by RFC 5869 (two).
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let z = hex("001bc4b24d2372ce13715cbf731e660586bb713408f0d1f5ad79cb1088f9e53c");
    let one = pin::Shared::from_secret(1, &z).unwrap();
    assert_eq!(
        one.encrypt(&pin::hash("1234")[..]).unwrap(),
        hex("afe8327ce416da8ee3d057589c2ce1a9")
    );
    assert_eq!(
        one.decrypt(&hex("7A9F98E31B77BE90F9C64D12E9635040"))
            .unwrap()[..],
        hex("aff12c6dcfbf9df52f7a09211e8865cd")
    );
    let two = pin::Shared::from_secret(2, &z).unwrap();
    let key = hex("46cc03964825ccbaf159fde1958b2063871bd5b66ecf28972eaac583214a22d8");
    assert_eq!(two.aes[..], key);
    let sealed = two.encrypt(&[3; 32]).unwrap();
    assert_eq!(sealed.len(), 48, "the IV goes first");
    assert_eq!(two.decrypt(&sealed).unwrap()[..], [3; 32]);
    assert!(two.decrypt(&sealed[..20]).is_err());
}

#[test]
fn signs_in_with_a_pin_in_every_protocol() {
    for (protocol, scoped_tokens) in [(1, false), (1, true), (2, false), (2, true)] {
        let mut key = SimKey {
            protocol,
            scoped_tokens,
            ..SimKey::with("example.com", &["jan"])
        };
        let mut u = user(&["0000", "1234"]);
        let request = op(
            false,
            &sign_in("example.com", &["jan"], &[]),
            Verify::Preferred,
        );
        let a = go(&mut key, &request, &mut u).unwrap();
        assert_eq!(u.log, ["pin Some(8) false", "pin Some(7) true", "touch"]);
        // The key left the credential out: it is filled in.
        assert_eq!(get(&a, 1).and_then(id), Some(&key.accounts[0].id[..]));
        assert_eq!(get(&a, 2).unwrap().as_bytes().unwrap()[32], 0b101);
        // The account's id, never its name.
        assert_eq!(get(&a, 4).unwrap().as_map().unwrap().len(), 1);
    }
}

#[test]
fn a_site_that_wants_no_pin_still_needs_a_yes() {
    let mut key = SimKey::with("example.com", &["jan"]);
    let request = op(
        false,
        &sign_in("example.com", &["jan"], &[]),
        Verify::Discouraged,
    );
    let mut u = user(&[]);
    go(&mut key, &request, &mut u).unwrap();
    assert_eq!(u.log, ["confirm", "touch"]);
    let mut u = User {
        refuses: true,
        ..User::default()
    };
    key.commands.clear();
    assert_eq!(go(&mut key, &request, &mut u), Err(Error::Stopped));
    assert_eq!(key.commands, [GET_INFO], "the key was not asked");
}

#[test]
fn a_blocked_pin_and_a_missing_one_are_said() {
    let request = op(false, &sign_in("example.com", &[], &[]), Verify::Required);
    let mut key = SimKey {
        tries: 2,
        ..SimKey::with("example.com", &["jan"])
    };
    let r = go(&mut key, &request, &mut user(&["1", "2", "3"]));
    assert_eq!(r, Err(Error::Key(status::PIN_BLOCKED)));
    let mut key = SimKey {
        pin: None,
        ..SimKey::with("example.com", &["jan"])
    };
    let r = go(&mut key, &request, &mut user(&[]));
    assert_eq!(r, Err(Error::Key(status::PIN_NOT_SET)));
    // Only preferred: the key as it is.
    let request = op(false, &sign_in("example.com", &[], &[]), Verify::Preferred);
    assert!(go(&mut key, &request, &mut user(&[])).is_ok());
}

#[test]
fn a_finger_first_then_the_pin() {
    let request = op(
        false,
        &sign_in("example.com", &["jan"], &[]),
        Verify::Required,
    );
    let mut key = SimKey {
        finger: Some(true),
        ..SimKey::with("example.com", &["jan"])
    };
    let mut u = user(&[]);
    go(&mut key, &request, &mut u).unwrap();
    assert_eq!(u.log, ["confirm", "touch"]);
    key.finger = Some(false);
    let mut u = user(&["1234"]);
    go(&mut key, &request, &mut u).unwrap();
    assert_eq!(u.log, ["confirm", "pin Some(8) false", "touch"]);
}

#[test]
fn several_accounts_are_chosen_from() {
    let mut key = SimKey::with("example.com", &["jan", "admin", "ewa"]);
    let request = op(false, &sign_in("example.com", &[], &[]), Verify::Required);
    let mut u = User {
        account: 1,
        ..user(&["1234"])
    };
    let a = go(&mut key, &request, &mut u).unwrap();
    assert_eq!(u.log.last().unwrap(), "jan,admin,ewa");
    assert_eq!(get(&a, 1).and_then(id), Some(&key.accounts[1].id[..]));
    assert!(get(&a, 5).is_none(), "how many there are stays here");
}

#[test]
fn registers_a_key_once() {
    let mut key = SimKey::default();
    let request = op(true, &register("example.com", &[]), Verify::Preferred);
    assert_eq!(request.account.as_deref(), Some("jan@example.com"));
    let a = go(&mut key, &request, &mut user(&["1234"])).unwrap();
    assert_eq!(get(&a, 1).unwrap().as_text(), Some("packed"));
    // Again, with a list longer than the key takes that has its account at the end.
    let mut key = SimKey {
        max_list: 2,
        ..SimKey::with("example.com", &["jan"])
    };
    let params = register("example.com", &["a", "b", "c", "d", "jan"]);
    let r = go(
        &mut key,
        &op(true, &params, Verify::Preferred),
        &mut user(&["1234"]),
    );
    assert_eq!(r, Err(Error::Key(status::EXCLUDED)));
    assert_eq!(
        key.touches, 1,
        "the key was asked about the list without touches"
    );
}

#[test]
fn a_list_longer_than_the_key_takes_is_asked_in_parts() {
    let mut key = SimKey {
        max_list: 2,
        ..SimKey::with("example.com", &["jan"])
    };
    let params = sign_in("example.com", &["a", "b", "c", "jan"], &[]);
    let a = go(
        &mut key,
        &op(false, &params, Verify::Required),
        &mut user(&["1234"]),
    )
    .unwrap();
    assert_eq!(get(&a, 1).and_then(id), Some(&key.accounts[0].id[..]));
    let params = sign_in("example.com", &["a", "b", "c"], &[]);
    let r = go(
        &mut key,
        &op(false, &params, Verify::Required),
        &mut user(&["1234"]),
    );
    assert_eq!(r, Err(Error::Key(status::NO_CREDENTIALS)));
}

#[test]
fn a_probe_ends_when_the_server_gives_up() {
    let mut key = SimKey::with("ssh:", &["jan"]);
    let params = sign_in("ssh:", &["jan"], &[("up", false)]);
    let mut u = user(&[]);
    u.stopped.set(true);
    let r = go(&mut key, &op(false, &params, Verify::Preferred), &mut u);
    assert_eq!(r, Err(Error::Stopped));
}

#[test]
fn a_probe_asks_nobody_and_gives_no_signature() {
    let mut key = SimKey::with("ssh:", &["jan"]);
    let params = sign_in("ssh:", &["x", "jan"], &[("up", false)]);
    let request = op(false, &params, Verify::Preferred);
    assert!(request.probe);
    let mut u = user(&[]);
    let a = go(&mut key, &request, &mut u).unwrap();
    assert!(u.log.is_empty() && key.touches == 0);
    assert_eq!(get(&a, 3).unwrap().as_bytes().unwrap().len(), 8);
    // Which accounts are on the key is not for a server to look up without a list.
    let params = sign_in("ssh:", &[], &[("up", false)]);
    let r = go(
        &mut key,
        &op(false, &params, Verify::Preferred),
        &mut user(&[]),
    );
    assert_eq!(r, Err(Error::Key(status::NO_CREDENTIALS)));
}

#[test]
fn stopping_ends_the_wait_for_a_touch() {
    let mut key = SimKey {
        untouched: true,
        ..SimKey::with("example.com", &["jan"])
    };
    let request = op(
        false,
        &sign_in("example.com", &["jan"], &[]),
        Verify::Discouraged,
    );
    let mut u = User {
        stop_at_touch: true.into(),
        ..User::default()
    };
    assert_eq!(go(&mut key, &request, &mut u), Err(Error::Stopped));
}

#[test]
fn requests_that_are_not_valid_are_refused() {
    let parse = |reg, p: &[u8]| Operation::parse(reg, p, Verify::Preferred, false);
    for site in [
        "",
        "a b",
        "exa\u{202e}mple.com",
        "zażółć.pl",
        &"a".repeat(254),
    ] {
        assert!(parse(false, &sign_in(site, &[], &[])).is_none(), "{site}");
    }
    assert!(parse(true, &sign_in("example.com", &[], &[])).is_none());
    assert!(parse(false, b"").is_none());
    // A site or an account named twice: the key could take the one that was not shown.
    for k in [1, 2] {
        let mut map = super::parse(&register("example.com", &[]))
            .unwrap()
            .into_map()
            .unwrap();
        assert!(parse(true, &register("example.com", &[])).is_some());
        let Value::Map(pairs) = &mut map[k].1 else {
            panic!()
        };
        pairs.push(pairs[0].clone());
        let bytes = encode(0, Some(map)).unwrap().split_off(1);
        assert!(parse(true, &bytes).is_none());
    }
    // More credentials than any site sends.
    let many = vec!["a"; MAX_LIST + 1];
    assert!(parse(false, &sign_in("example.com", &many[1..], &[])).is_some());
    assert!(parse(false, &sign_in("example.com", &many, &[])).is_none());
    // Nested without end.
    assert!(parse(false, &[0x81; 100_000]).is_none());
    // An option that is not yes or no.
    let mut odd = sign_in("example.com", &[], &[("up", false)]);
    assert_eq!(odd.pop(), Some(0xf4));
    odd.push(0);
    assert!(parse(false, &odd).is_none());
    // The server's own proof, options and hmac-secret do not reach the key.
    let mut map = super::parse(&sign_in("example.com", &[], &[("uv", true), ("x", true)]))
        .unwrap()
        .into_map()
        .unwrap();
    map.insert(
        2,
        (
            number(4),
            Value::Map(vec![("hmac-secret".into(), Value::Null)]),
        ),
    );
    map.push((number(6), Value::Bytes(vec![1; 32])));
    let bytes = encode(0, Some(map)).unwrap().split_off(1);
    let o = parse(false, &bytes).unwrap();
    assert_eq!(o.verify, Verify::Required);
    assert_eq!(o.params(Vec::new(), Vec::new(), &HASH, None).len(), 2);
}

/// By hand, with a key plugged in (no touch, no PIN, changes nothing):
/// `cargo test -p yubikey -- --ignored a_connected_fido`.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[test]
#[ignore = "needs a FIDO2 key"]
fn a_connected_fido_key_describes_itself() {
    let Found::One(mut key, name) = find().unwrap_or_else(|e| panic!("{e}")) else {
        panic!("not exactly one key");
    };
    let info = Info::read(&mut *key).unwrap_or_else(|e| panic!("{e}"));
    println!("{name}: {info:?}");
    let protocol = info.protocol.unwrap();
    if info.has_pin {
        let tries = client_pin(&mut *key, protocol, 1, Vec::new()).unwrap();
        println!("PIN tries left: {:?}", get(&tries, 3));
    }
    let theirs = client_pin(&mut *key, protocol, 2, Vec::new()).unwrap();
    pin::Shared::new(protocol, get(&theirs, 1).unwrap()).unwrap();
    // A silent question about an account it does not have.
    let params = sign_in("example.com", &["nobody"], &[("up", false)]);
    let r = run(
        &mut *key,
        &info,
        &op(false, &params, Verify::Preferred),
        &mut User::default(),
    );
    assert_eq!(r, Err(Error::Key(status::NO_CREDENTIALS)));
}
