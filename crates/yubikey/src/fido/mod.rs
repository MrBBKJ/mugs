//! FIDO2 security keys (any maker's) over USB: what a remote desktop asks for (register a
//! key, sign in with it) done on the key plugged in here, as CTAP 2.1 describes.
//!
//! The request comes from a server and is untrusted: only the parts a web site may ask for go
//! on to the key, and the caller ([`Ask`]) lets the user agree before the key is asked to sign.

use std::fmt;

use ciborium::Value;
use zeroize::Zeroizing;

mod hid;
mod pin;
#[cfg(any(test, feature = "sim"))]
pub mod sim;

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
pub use hid::{Found, Usb, find};

const MAKE_CREDENTIAL: u8 = 0x01;
const GET_ASSERTION: u8 = 0x02;
const GET_INFO: u8 = 0x04;
const CLIENT_PIN: u8 = 0x06;
const GET_NEXT_ASSERTION: u8 = 0x08;

/// CTAP status codes used here.
pub mod status {
    pub const INVALID_PARAMETER: u8 = 0x02;
    pub const NO_CREDENTIALS: u8 = 0x2e;
    pub const EXCLUDED: u8 = 0x19;
    pub const DENIED: u8 = 0x27;
    pub const ACTION_TIMEOUT: u8 = 0x2f;
    pub const PIN_INVALID: u8 = 0x31;
    pub const PIN_BLOCKED: u8 = 0x32;
    pub const PIN_AUTH_BLOCKED: u8 = 0x34;
    pub const PIN_NOT_SET: u8 = 0x35;
    pub const TIMEOUT: u8 = 0x3a;
    pub const UV_BLOCKED: u8 = 0x3c;
    pub const UV_INVALID: u8 = 0x3f;
}

/// Most accounts offered to choose from.
const MAX_ACCOUNTS: usize = 32;
/// Credentials a server may name at once (sites send a few).
const MAX_LIST: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// [`Ask`] gave up (the user, the server or a time limit).
    Stopped,
    /// The key said no, with this status (see [`status`]).
    Key(u8),
    /// The key exists but may not be opened (Linux: no udev rule).
    NoAccess(String),
    /// Not what CTAP allows; a broken key, or the program's mistake.
    Protocol(&'static str),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Error::Stopped => trs!("przerwano", "stopped"),
            Error::Key(status::NO_CREDENTIALS) => trs!(
                "na tym kluczu nie ma konta dla tej strony",
                "this key has no account for this site"
            ),
            Error::Key(status::EXCLUDED) => trs!(
                "ten klucz jest już dodany do tego konta",
                "this key is already added to this account"
            ),
            Error::Key(status::PIN_BLOCKED) => trs!(
                "PIN jest zablokowany po zbyt wielu błędnych próbach; klucz trzeba zresetować w programie producenta",
                "the PIN is blocked after too many wrong tries; the key has to be reset in its maker's app"
            ),
            Error::Key(status::PIN_AUTH_BLOCKED) => trs!(
                "za dużo błędnych prób; wyjmij klucz, włóż go ponownie i spróbuj jeszcze raz",
                "too many wrong tries; unplug the key, plug it in again and try once more"
            ),
            Error::Key(status::PIN_NOT_SET) => trs!(
                "strona wymaga PIN-u, a klucz go nie ma; ustaw PIN w programie producenta klucza",
                "the site requires a PIN and the key has none; set one in the key maker's app"
            ),
            Error::Key(status::ACTION_TIMEOUT | status::TIMEOUT) => {
                trs!(
                    "nie dotknięto klucza na czas",
                    "the key was not touched in time"
                )
            }
            Error::Key(code) => {
                return f.write_str(&tr!(
                    "klucz odmówił (kod 0x{code:02x})",
                    "the key refused (code 0x{code:02x})"
                ));
            }
            Error::NoAccess(e) => {
                return f.write_str(&tr!(
                    "brak dostępu do klucza ({e})",
                    "no access to the key ({e})"
                ));
            }
            Error::Protocol(e) => {
                return f.write_str(&tr!(
                    "błąd komunikacji z kluczem: {e}",
                    "key communication error: {e}"
                ));
            }
            Error::Io(e) => return f.write_str(&tr!("błąd urządzenia: {e}", "device error: {e}")),
        };
        f.write_str(text)
    }
}

impl std::error::Error for Error {}

/// An open key.
pub trait Key {
    /// Sends a CTAP2 command and returns the answer (status byte, then CBOR). `stop` is asked
    /// all the time; `touch` is called once the key waits for the user.
    fn cbor(
        &mut self,
        command: &[u8],
        stop: &dyn Fn() -> bool,
        touch: &mut dyn FnMut(),
    ) -> Result<Vec<u8>, Error>;
}

/// The user, through whoever shows the questions. Every `None`/`false` ends the operation.
pub trait Ask {
    fn stopped(&self) -> bool;
    /// No PIN is needed: may the key be used for this?
    fn confirm(&mut self) -> bool;
    /// `left`: tries left, when known; `wrong`: the last one was wrong.
    fn pin(&mut self, left: Option<u8>, wrong: bool) -> Option<Zeroizing<String>>;
    /// The key waits for a touch (or a finger on its reader).
    fn touch(&mut self);
    fn account(&mut self, names: Vec<String>) -> Option<usize>;
}

/// Whether the site wants the user checked (PIN, fingerprint), not only a touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verify {
    Required,
    Preferred,
    Discouraged,
}

/// What a server asks for, checked.
#[derive(Debug, Clone)]
pub struct Operation {
    /// A new registration; `false`: sign in.
    pub register: bool,
    /// The site (WebAuthn's RP ID): plain ASCII without spaces.
    pub site: String,
    /// The account being registered, as the server calls it (not cleaned for display).
    pub account: Option<String>,
    verify: Verify,
    /// The key is only asked whether it knows the account: no touch, no question.
    pub probe: bool,
    client_data_hash: Vec<u8>,
    /// Register: excluded credentials; sign in: allowed ones.
    list: Vec<Value>,
    extensions: Option<Value>,
    /// Register: what the site, the account and the algorithms are, as given.
    about: Vec<(Value, Value)>,
    /// Register: keep the account on the key (a passkey).
    resident: bool,
}

fn number(n: u8) -> Value {
    Value::from(n)
}

/// The value under an integer key of a map.
fn get(map: &Value, key: i8) -> Option<&Value> {
    let key = Value::from(key);
    map.as_map()?
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// The value under a text key of a map.
fn named<'a>(map: &'a Value, key: &str) -> Option<&'a Value> {
    let mut pairs = map.as_map()?.iter();
    pairs
        .find(|(k, _)| k.as_text() == Some(key))
        .map(|(_, v)| v)
}

fn byte(v: &Value) -> Option<u8> {
    v.as_integer()?.try_into().ok()
}

fn size(v: &Value) -> Option<usize> {
    v.as_integer()?.try_into().ok()
}

fn parse(bytes: &[u8]) -> Option<Value> {
    // A request or an answer nests a few levels; the limit is for a hostile one.
    ciborium::de::from_reader_with_recursion_limit(bytes, 16).ok()
}

impl Operation {
    /// From the CTAP parameters (a CBOR map) a server sent. `None`: not a valid request.
    pub fn parse(register: bool, params: &[u8], verify: Verify, resident: bool) -> Option<Self> {
        let map = parse(params).filter(distinct)?;
        let options = get(&map, if register { 7 } else { 5 });
        // `up` written as 0 is not a question without a touch to us, and may be one to Windows.
        let booleans = |o: &Value| {
            o.as_map()
                .is_some_and(|m| m.iter().all(|(_, v)| v.is_bool()))
        };
        if !options.is_none_or(booleans) {
            return None;
        }
        let option = |name: &str| named(options?, name)?.as_bool();
        let (site, hash, list, extensions) = if register {
            (
                named(get(&map, 2)?, "id")?,
                get(&map, 1)?,
                get(&map, 5),
                get(&map, 6),
            )
        } else {
            (get(&map, 1)?, get(&map, 2)?, get(&map, 3), get(&map, 4))
        };
        let site = site.as_text()?.to_string();
        // Shown to the user as the thing to agree to: nothing that looks like something else.
        // (International names come as Punycode.)
        if site.is_empty() || site.len() > 253 || !site.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let client_data_hash = hash.as_bytes()?.clone();
        if client_data_hash.len() != 32 {
            return None;
        }
        let list = match list {
            Some(l) => l.as_array()?.clone(),
            None => Vec::new(),
        };
        // A long list is many commands to the key.
        let known = |c| id(c).is_some_and(|i| !i.is_empty());
        if list.len() > MAX_LIST || !list.iter().all(known) {
            return None;
        }
        let about = if register {
            (2..=4)
                .map(|k| Some((number(k), get(&map, k as i8)?.clone())))
                .collect::<Option<Vec<_>>>()?
        } else {
            Vec::new()
        };
        // Sent to the key as given: with a name twice it could read another site than the one
        // shown.
        if !about.iter().all(|(_, v)| distinct(v)) {
            return None;
        }
        let account = about.get(1).and_then(|(_, user)| {
            let name = |k| named(user, k)?.as_text().filter(|n| !n.is_empty());
            name("name").or(name("displayName")).map(str::to_string)
        });
        let extensions = extensions.and_then(Value::as_map).map(|e| {
            let mut e = e.clone();
            if !register {
                // Its input is encrypted between the client and the key: the server cannot
                // have made one this key accepts.
                e.retain(|(k, _)| k.as_text() != Some("hmac-secret"));
            }
            e
        });
        Some(Operation {
            register,
            site,
            account,
            verify: if option("uv") == Some(true) {
                Verify::Required
            } else {
                verify
            },
            probe: !register && option("up") == Some(false),
            client_data_hash,
            list,
            extensions: extensions.filter(|e| !e.is_empty()).map(Value::Map),
            about,
            resident: register && (resident || option("rk") == Some(true)),
        })
    }
}

/// A map of a few entries with no key twice (the algorithms, a list, count as none).
fn distinct(map: &Value) -> bool {
    let pairs = map.as_map().map_or(&[][..], Vec::as_slice);
    let twice = |(n, (key, _)): (usize, &(Value, Value))| pairs[..n].iter().any(|(k, _)| k == key);
    pairs.len() <= 16 && !pairs.iter().enumerate().any(twice)
}

fn id(credential: &Value) -> Option<&[u8]> {
    named(credential, "id")?.as_bytes().map(Vec::as_slice)
}

/// What a key says about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    pub aaguid: [u8; 16],
    pub max_message: Option<u32>,
    pub max_large_blob: Option<u32>,
    /// `usb`, `nfc`, `ble`...
    pub transports: Vec<String>,
    /// A fingerprint reader (or the like) with a finger enrolled.
    pub built_in_verification: bool,
    has_pin: bool,
    always_verify: bool,
    /// Registering without keeping the account on the key needs no PIN.
    register_without_pin: bool,
    /// The newer way to get a token, limited to one use and one site.
    scoped_tokens: bool,
    protocol: Option<u8>,
    max_list: Option<usize>,
    max_id: Option<usize>,
}

impl Info {
    pub fn read(key: &mut dyn Key) -> Result<Info, Error> {
        let map = command(key, GET_INFO, None, &|| false, &mut || {})?;
        let option = |name: &str| named(get(&map, 4)?, name)?.as_bool();
        let on = |name| option(name) == Some(true);
        let protocols: Vec<u8> = match get(&map, 6).and_then(Value::as_array) {
            Some(p) => p.iter().filter_map(byte).collect(),
            None => vec![1],
        };
        let mut aaguid = [0; 16];
        if let Some(a) = get(&map, 3).and_then(Value::as_bytes)
            && a.len() == 16
        {
            aaguid.copy_from_slice(a);
        }
        let transports = get(&map, 9).and_then(Value::as_array);
        let small = |k| u32::try_from(size(get(&map, k)?)?).ok();
        Ok(Info {
            aaguid,
            max_message: small(5),
            max_large_blob: small(11),
            transports: transports.map_or_else(Vec::new, |t| {
                t.iter()
                    .filter_map(|t| t.as_text().map(str::to_string))
                    .collect()
            }),
            built_in_verification: on("uv"),
            has_pin: on("clientPin"),
            always_verify: on("alwaysUv"),
            register_without_pin: on("makeCredUvNotRqd"),
            scoped_tokens: on("pinUvAuthToken"),
            // The key's own order of preference.
            protocol: protocols.into_iter().find(|p| matches!(p, 1 | 2)),
            max_list: get(&map, 7).and_then(size).filter(|&n| n > 0),
            max_id: get(&map, 8).and_then(size).filter(|&n| n > 0),
        })
    }
}

/// Sends `params` and returns the answer's map (`Null` for an empty one).
fn command(
    key: &mut dyn Key,
    code: u8,
    params: Option<Vec<(Value, Value)>>,
    stop: &dyn Fn() -> bool,
    touch: &mut dyn FnMut(),
) -> Result<Value, Error> {
    let answer = key.cbor(&encode(code, params)?, stop, touch)?;
    match answer.split_first() {
        Some((0, [])) => Ok(Value::Null),
        Some((0, body)) => parse(body).ok_or(Error::Protocol("the answer is not CBOR")),
        Some((&code, _)) => Err(Error::Key(code)),
        None => Err(Error::Protocol("empty answer")),
    }
}

/// A byte (command or status) and a map.
fn encode(first: u8, map: Option<Vec<(Value, Value)>>) -> Result<Vec<u8>, Error> {
    let mut out = vec![first];
    if let Some(map) = map {
        ciborium::into_writer(&Value::Map(map), &mut out)
            .map_err(|_| Error::Protocol("cannot encode"))?;
    }
    Ok(out)
}

/// What proves to the key that the user was checked.
struct Token {
    protocol: u8,
    secret: Zeroizing<Vec<u8>>,
}

/// Does what the server asked on an open key; the answer is the CTAP one (status 0, CBOR).
pub fn run(
    key: &mut dyn Key,
    info: &Info,
    op: &Operation,
    ask: &mut dyn Ask,
) -> Result<Vec<u8>, Error> {
    if op.probe {
        return probe(key, info, op, ask);
    }
    let check = info.always_verify
        || op.verify != Verify::Discouraged
        || (op.register && info.has_pin && (op.resident || !info.register_without_pin));
    let mut own = check && info.built_in_verification;
    if check && !own && !info.has_pin && op.verify == Verify::Required {
        return Err(Error::Key(status::PIN_NOT_SET));
    }
    let mut token = None;
    if check && !own && info.has_pin {
        token = Some(ask_pin(key, info, op, ask)?);
    } else if !ask.confirm() {
        return Err(Error::Stopped);
    }
    loop {
        match attempt(key, info, op, ask, own, token.as_ref()) {
            // The finger was not recognized: the PIN instead.
            Err(Error::Key(status::UV_BLOCKED | status::UV_INVALID)) if own && info.has_pin => {
                own = false;
                token = Some(ask_pin(key, info, op, ask)?);
            }
            done => return done,
        }
    }
}

fn attempt(
    key: &mut dyn Key,
    info: &Info,
    op: &Operation,
    ask: &mut dyn Ask,
    own: bool,
    token: Option<&Token>,
) -> Result<Vec<u8>, Error> {
    let list = known(key, info, op, token, ask)?;
    if !op.register && list.is_empty() && !op.list.is_empty() {
        return Err(Error::Key(status::NO_CREDENTIALS));
    }
    let mut options = Vec::new();
    if op.resident {
        options.push(("rk".into(), Value::Bool(true)));
    }
    if own {
        options.push(("uv".into(), Value::Bool(true)));
    }
    let params = op.params(list.clone(), options, &op.client_data_hash, token);
    let code = if op.register {
        MAKE_CREDENTIAL
    } else {
        GET_ASSERTION
    };
    let answer = {
        // `ask` is needed for both at once.
        let ask = std::cell::RefCell::new(&mut *ask);
        command(
            key,
            code,
            Some(params),
            &|| ask.borrow().stopped(),
            &mut || {
                ask.borrow_mut().touch();
            },
        )?
    };
    if op.register {
        let map = answer.into_map().map_err(|_| Error::Protocol("no map"))?;
        return encode(0, Some(map));
    }
    let answer = choose(key, answer, ask)?;
    encode(0, Some(assertion(&answer, &list)?))
}

/// Asks for an account when the key has several for the site.
fn choose(key: &mut dyn Key, first: Value, ask: &mut dyn Ask) -> Result<Value, Error> {
    let count = get(&first, 5).and_then(size).unwrap_or(1).min(MAX_ACCOUNTS);
    let mut all = vec![first];
    while all.len() < count {
        all.push(command(
            key,
            GET_NEXT_ASSERTION,
            None,
            &|| false,
            &mut || {},
        )?);
    }
    if all.len() == 1 {
        return Ok(all.remove(0));
    }
    let names = all.iter().map(account_name).collect();
    let chosen = ask.account(names).ok_or(Error::Stopped)?;
    if chosen >= all.len() {
        return Err(Error::Stopped);
    }
    Ok(all.swap_remove(chosen))
}

fn account_name(assertion: &Value) -> String {
    let user = get(assertion, 4);
    let name = |k| Some(named(user?, k)?.as_text()?.to_string()).filter(|n| !n.is_empty());
    match (name("name"), name("displayName")) {
        (Some(n), Some(d)) if n != d => format!("{d} ({n})"),
        (Some(n), _) | (None, Some(n)) => n,
        // A key gives the names only after a PIN.
        (None, None) => user
            .and_then(|u| named(u, "id")?.as_bytes())
            .map_or_else(String::new, |id| {
                id.iter().take(8).map(|b| format!("{b:02x}")).collect()
            }),
    }
}

/// The answer to a sign-in: the credential, what was signed, the signature and the account's
/// id. Names stay here.
fn assertion(answer: &Value, list: &[Value]) -> Result<Vec<(Value, Value)>, Error> {
    let missing = Error::Protocol("incomplete answer");
    // A key may leave the credential out when only one was allowed.
    let credential = get(answer, 1)
        .and_then(id)
        .or_else(|| if let [only] = list { id(only) } else { None })
        .ok_or(missing.clone())?;
    let mut out = vec![
        (number(1), descriptor(credential)),
        (number(2), get(answer, 2).ok_or(missing.clone())?.clone()),
        (number(3), get(answer, 3).ok_or(missing)?.clone()),
    ];
    if let Some(user) = get(answer, 4).and_then(|u| named(u, "id")) {
        out.push((number(4), Value::Map(vec![("id".into(), user.clone())])));
    }
    Ok(out)
}

fn descriptor(id: &[u8]) -> Value {
    Value::Map(vec![
        ("id".into(), Value::Bytes(id.to_vec())),
        ("type".into(), "public-key".into()),
    ])
}

/// Whether the key knows one of the accounts. The server gets no signature it could use: the
/// user was not asked, and some programs accept one made without a touch.
fn probe(key: &mut dyn Key, info: &Info, op: &Operation, ask: &dyn Ask) -> Result<Vec<u8>, Error> {
    for part in fitting(info, &op.list) {
        if ask.stopped() {
            return Err(Error::Stopped);
        }
        match silent(key, op, part, None) {
            Ok(answer) => {
                let mut out = assertion(&answer, part)?;
                out[2].1 = Value::Bytes(vec![0x30, 6, 2, 1, 1, 2, 1, 1]);
                return encode(0, Some(out));
            }
            Err(Error::Key(status::NO_CREDENTIALS)) => {}
            Err(e) => return Err(e),
        }
    }
    Err(Error::Key(status::NO_CREDENTIALS))
}

/// The list in parts the key takes, without credentials it cannot have made.
fn fitting<'a>(info: &Info, list: &'a [Value]) -> impl Iterator<Item = &'a [Value]> {
    let (max_id, max_list) = (info.max_id, info.max_list.unwrap_or(list.len()).max(1));
    list.chunk_by(move |a, b| {
        let fits = |c| id(c).is_some_and(|i| max_id.is_none_or(|m| i.len() <= m));
        fits(a) == fits(b)
    })
    .filter(move |run| id(&run[0]).is_some_and(|i| max_id.is_none_or(|m| i.len() <= m)))
    .flat_map(move |run| run.chunks(max_list))
}

/// The server's list as the key takes it: whole, or only the credential the key knows when
/// the whole is too long for it.
fn known(
    key: &mut dyn Key,
    info: &Info,
    op: &Operation,
    token: Option<&Token>,
    ask: &dyn Ask,
) -> Result<Vec<Value>, Error> {
    let mut parts = fitting(info, &op.list).peekable();
    let Some(first) = parts.next() else {
        return Ok(Vec::new());
    };
    if parts.peek().is_none() {
        return Ok(first.to_vec());
    }
    for part in std::iter::once(first).chain(parts) {
        if ask.stopped() {
            return Err(Error::Stopped);
        }
        match silent(key, op, part, token) {
            Ok(answer) => {
                let found = get(&answer, 1).and_then(id).or(match part {
                    [only] => id(only),
                    _ => None,
                });
                return Ok(found.map(descriptor).into_iter().collect());
            }
            Err(Error::Key(status::NO_CREDENTIALS)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Vec::new())
}

/// Asks the key about `list` without a touch.
fn silent(
    key: &mut dyn Key,
    op: &Operation,
    list: &[Value],
    token: Option<&Token>,
) -> Result<Value, Error> {
    let asked = Operation {
        register: false,
        extensions: None,
        ..op.clone()
    };
    let options = vec![("up".into(), Value::Bool(false))];
    // A hash of nothing: this answer is not for the server.
    let hash = if op.probe {
        &op.client_data_hash[..]
    } else {
        &[0; 32]
    };
    let params = asked.params(list.to_vec(), options, hash, token);
    command(key, GET_ASSERTION, Some(params), &|| false, &mut || {})
}

impl Operation {
    fn params(
        &self,
        list: Vec<Value>,
        options: Vec<(Value, Value)>,
        hash: &[u8],
        token: Option<&Token>,
    ) -> Vec<(Value, Value)> {
        let hashed = Value::Bytes(hash.to_vec());
        // Keys of the list, the extensions, the options and the proof; in order, as CTAP wants.
        let (mut out, [l, e, o, p]) = if self.register {
            let mut out = vec![(number(1), hashed)];
            out.extend(self.about.iter().cloned());
            (out, [5, 6, 7, 8])
        } else {
            let site = self.site.as_str().into();
            (vec![(number(1), site), (number(2), hashed)], [3, 4, 5, 6])
        };
        if !list.is_empty() {
            out.push((number(l), Value::Array(list)));
        }
        if let Some(extensions) = &self.extensions {
            out.push((number(e), extensions.clone()));
        }
        if !options.is_empty() {
            out.push((number(o), Value::Map(options)));
        }
        if let Some(t) = token {
            let proof = pin::sign(t.protocol, &t.secret, hash);
            out.push((number(p), Value::Bytes(proof)));
            out.push((number(p + 1), number(t.protocol)));
        }
        out
    }
}

/// Asks for the PIN until the key takes it (or will not take another one).
fn ask_pin(
    key: &mut dyn Key,
    info: &Info,
    op: &Operation,
    ask: &mut dyn Ask,
) -> Result<Token, Error> {
    let protocol = info
        .protocol
        .ok_or(Error::Protocol("no PIN protocol in common"))?;
    let mut wrong = false;
    loop {
        let left = client_pin(key, protocol, 1, Vec::new())
            .ok()
            .and_then(|a| get(&a, 3).and_then(byte));
        if left == Some(0) {
            return Err(Error::Key(status::PIN_BLOCKED));
        }
        let pin = ask.pin(left, wrong).ok_or(Error::Stopped)?;
        match get_token(key, info, op, protocol, &pin) {
            Err(Error::Key(status::PIN_INVALID)) => wrong = true,
            done => return done,
        }
    }
}

fn get_token(
    key: &mut dyn Key,
    info: &Info,
    op: &Operation,
    protocol: u8,
    pin: &str,
) -> Result<Token, Error> {
    // New keys each time, as the key changes its own after a wrong PIN.
    let answer = client_pin(key, protocol, 2, Vec::new())?;
    let theirs = get(&answer, 1).ok_or(Error::Protocol("no public key"))?;
    let shared = pin::Shared::new(protocol, theirs)?;
    let hash = shared.encrypt(&pin::hash(pin)[..])?;
    let mut params = vec![
        (number(3), shared.public.clone()),
        (number(6), Value::Bytes(hash)),
    ];
    let subcommand = if info.scoped_tokens {
        // Register, sign in, or both: a long list of excluded credentials is asked about first.
        let permissions = match op.register {
            true if op.list.is_empty() => 1,
            true => 3,
            false => 2,
        };
        params.push((number(9), number(permissions)));
        params.push((number(10), op.site.as_str().into()));
        9
    } else {
        5
    };
    let answer = client_pin(key, protocol, subcommand, params)?;
    let secret = get(&answer, 2)
        .and_then(Value::as_bytes)
        .ok_or(Error::Protocol("no token"))?;
    Ok(Token {
        protocol,
        secret: shared.decrypt(secret)?,
    })
}

fn client_pin(
    key: &mut dyn Key,
    protocol: u8,
    subcommand: u8,
    more: Vec<(Value, Value)>,
) -> Result<Value, Error> {
    let mut params = vec![
        (number(1), number(protocol)),
        (number(2), number(subcommand)),
    ];
    params.extend(more);
    command(key, CLIENT_PIN, Some(params), &|| false, &mut || {})
}

#[cfg(test)]
mod tests;
