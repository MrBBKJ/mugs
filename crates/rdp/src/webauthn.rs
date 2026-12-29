//! FIDO2 security keys for programs on the server: the WebAuthn dynamic channel (MS-RDPEWA).
//! Windows opens the channel for a question or two and closes it again.
//!
//! This process only reads the request and passes it to the app, which asks the user and the
//! key; the PIN never comes here. Server data is untrusted: lengths are limited, and a request
//! that cannot be read is answered with an error instead of ending the session.
//!
//! Windows lets no other program talk to a key. There the app only says whether the request may
//! go on, and the system's own `webauthn.dll` gets it here, as in mstsc: it shows the site, asks
//! for the PIN and the touch, and makes the answer. The app can withdraw the request until then.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ironrdp_core::ReadCursor;
use ironrdp_dvc::{DvcChannelListener, DvcClientProcessor, DvcMessage, DvcProcessor};
use ironrdp_pdu::PduResult;
use ironrdp_rdpewa::{
    Attachment, CHANNEL_NAME, DeviceInfo, E_FAIL, E_INVALIDARG, E_NOTIMPL, RdpewaRequest,
    RdpewaResponse, RpcCommand, S_OK, UserVerification, WebAuthnPara, WebAuthnResponsePayload,
    WebAuthnSubcommand,
    pdu::{CborKey, CborValue, decode_all, decode_value, encode_to_vec, encoded_size},
};
use ironrdp_svc::SvcMessage;
use rdp_proto::{Event, KeyAnswer, KeyRequest, KeyVerify, MAX_KEY_BYTES};
use tokio::sync::mpsc;

/// HRESULT of ERROR_BUSY: another request waits for the user.
const BUSY: u32 = 0x8007_00aa;
/// The version of Windows' own WebAuthn interface this answers like (Windows 11 22H2).
const API_VERSION: u32 = 4;
/// Channels a server may have open at once.
const MAX_OPEN: usize = 16;
/// An empty CBOR list.
const NOTHING: u8 = 0x80;
/// How long the system asks at least, at most, and when the server does not say (ms).
const MIN_TIMEOUT: u64 = 30_000;
const MAX_TIMEOUT: u64 = 600_000;
const DEFAULT_TIMEOUT: u64 = 120_000;
/// Seconds no new request is taken after the first, second... refusal or timeout in a row; one
/// more than these and none is taken until [`FORGET`] has passed.
const QUIET: [u64; 4] = [0, 2, 8, 30];
/// The refusals are forgotten after this long with neither a new one nor a request turned away.
const FORGET: Duration = Duration::from_secs(5 * 60);
/// What says "one of these is on the key already", no refusal: CTAP's status, and NTE_EXISTS
/// should Windows tell it as an error of its own.
const EXCLUDED: u8 = 0x19;
const EXISTS: u32 = 0x8009_000f;

/// Gives a whole request to the system and waits for its whole answer.
type System = Arc<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

#[cfg(windows)]
fn system() -> Option<System> {
    Some(Arc::new(|request| {
        ironrdp_dvc_com_plugin::process_webauthn_dll_request(request)
            .map_err(|e| eprintln!("security key: {e}"))
            .ok()
    }))
}

#[cfg(not(windows))]
fn system() -> Option<System> {
    None
}

/// The session's side: questions for the app, and where their answers go.
pub struct Keys {
    asked: Asked,
    pub events: mpsc::UnboundedReceiver<Event>,
    /// The system's answers, for [`Keys::send`].
    pub done: mpsc::UnboundedReceiver<(u32, RdpewaResponse)>,
    done_tx: mpsc::UnboundedSender<(u32, RdpewaResponse)>,
}

/// Shared with the channels.
#[derive(Clone)]
struct Asked {
    state: Arc<Mutex<State>>,
    events: mpsc::UnboundedSender<Event>,
    /// Windows: what talks to the key instead of the app.
    system: Option<System>,
    /// The hosts file is locked: what is refused then is not the user's no.
    locked: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    last: u32,
    /// The request the app has now and the channel it came on.
    waiting: Option<(u32, u32)>,
    open: usize,
    /// The waiting request for the system, and the message that cancels it.
    whole: Option<(Vec<u8>, Vec<u8>)>,
    /// What the system has, also when nobody waits for it any more; no other until it ends.
    running: Option<u32>,
    /// The message that cancels what the system has; used once.
    cancel: Option<Vec<u8>>,
    /// The request whose end still counts (not a silent probe), until it has one.
    asked: Option<u32>,
    /// Requests refused in a row, until when the next one waits, and when they are forgotten.
    refused: usize,
    quiet: Option<Instant>,
    forget: Option<Instant>,
}

impl State {
    /// A request ended with a no (the user's, a timeout, or the server took it back).
    fn refusal(&mut self) {
        self.refused = self.refused.saturating_add(1);
        let now = Instant::now();
        let wait = QUIET.get(self.refused - 1);
        self.quiet = wait.map(|s| now + Duration::from_secs(*s));
        self.forget = Some(now + FORGET);
    }

    /// Whether a new request is turned away; a silent `probe` does not put off the forgetting.
    fn silenced(&mut self, probe: bool) -> bool {
        let now = Instant::now();
        if self.forget.is_some_and(|t| now >= t) {
            (self.refused, self.quiet, self.forget) = (0, None, None);
        }
        let silenced = self.refused > QUIET.len() || self.quiet.is_some_and(|t| now < t);
        if silenced && !probe {
            self.forget = Some(now + FORGET);
        }
        silenced
    }
}

impl Asked {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whoever asks the user is told to stop; the app still answers, unless the channel is gone.
    fn stop(&self) {
        let mut state = self.state();
        if let Some((id, _)) = state.waiting {
            let _ = self.events.send(Event::SecurityKeyStopped(id));
        }
        // Not for the system any more, if the app has just allowed it.
        state.whole = None;
        self.cancel(&mut state);
    }

    /// Takes the system's window away, if it has one open.
    fn cancel(&self, state: &mut State) {
        let (Some(system), Some(id)) = (self.system.clone(), state.running) else {
            return;
        };
        let Some(cancel) = state.cancel.take() else {
            return;
        };
        let asked = self.clone();
        let _ = std::thread::Builder::new().spawn(move || {
            // Again when it came before the system had the request.
            for _ in 0..5 {
                system(&cancel);
                std::thread::sleep(std::time::Duration::from_secs(1));
                if asked.state().running != Some(id) {
                    return;
                }
            }
        });
    }
}

impl Keys {
    /// `locked`: whether the hosts file is.
    pub fn new(locked: Arc<AtomicBool>) -> Self {
        let mut keys = Self::with(system());
        keys.asked.locked = locked;
        keys
    }

    fn with(system: Option<System>) -> Self {
        let (tx, events) = mpsc::unbounded_channel();
        let (done_tx, done) = mpsc::unbounded_channel();
        let asked = Asked {
            state: Arc::default(),
            events: tx,
            system,
            locked: Arc::default(),
        };
        Keys {
            asked,
            events,
            done,
            done_tx,
        }
    }

    /// For a new connection. The one before is gone, and with it whoever waited.
    pub fn listener(&self) -> Listener {
        self.asked.stop();
        let mut state = self.asked.state();
        state.waiting = None;
        state.whole = None;
        state.open = 0;
        Listener(self.asked.clone())
    }

    /// The session is closing: the system's window goes, and a late answer is not sent.
    pub fn close(&mut self) {
        self.asked.stop();
        self.asked.state().waiting = None;
    }

    /// The app lets the system have request `id`; what it answers comes on `done`.
    pub fn pass_on(&self, id: u32) {
        let Some(system) = self.asked.system.clone() else {
            return;
        };
        let mut state = self.asked.state();
        if state.waiting.is_none_or(|w| w.0 != id) {
            return;
        }
        let Some((request, cancel)) = state.whole.take() else {
            return;
        };
        let (asked, done) = (self.asked.clone(), self.done_tx.clone());
        // A thread of its own: it waits for the user.
        let started = std::thread::Builder::new().spawn(move || {
            let answer = system(&request);
            let mut state = asked.state();
            (state.running, state.cancel) = (None, None);
            drop(state);
            let _ = asked.events.send(Event::SecurityKeyDone(id));
            let answer = answer
                .and_then(|a| RdpewaResponse::decode(&a).ok())
                .map(|mut a| {
                    eprintln!("security key: Windows answered {:#010x}", a.hresult);
                    match without_path(&a.payload) {
                        Some(payload) => a.payload = payload,
                        None if a.payload.is_empty() => {}
                        // The path may be in there: nothing of it goes to the server.
                        None => {
                            eprintln!("security key: an answer that cannot be read, not sent");
                            let why = if a.hresult == S_OK { E_FAIL } else { a.hresult };
                            a = RdpewaResponse::from_hresult(why);
                        }
                    }
                    a
                });
            let failed = || RdpewaResponse::from_hresult(E_FAIL);
            let _ = done.send((id, answer.unwrap_or_else(failed)));
        });
        // The thread waits for `state` before it clears these.
        if started.is_ok() {
            (state.running, state.cancel) = (Some(id), Some(cancel));
        } else {
            let failed = RdpewaResponse::from_hresult(E_FAIL);
            let _ = self.done_tx.send((id, failed));
            let _ = self.asked.events.send(Event::SecurityKeyDone(id));
        }
    }

    /// The app's answer as channel data; nothing when nobody waits for it any more. An answer to
    /// what the system has is a no (the user's, or the hosts file was locked).
    pub fn answer(&self, id: u32, answer: KeyAnswer) -> Vec<SvcMessage> {
        self.send(id, response(answer))
    }

    /// The same for an answer ready to go.
    pub fn send(&self, id: u32, response: RdpewaResponse) -> Vec<SvcMessage> {
        let mut state = self.asked.state();
        // A key's own no comes as success, its status in the first byte.
        let status = WebAuthnResponsePayload::decode(&response.payload).ok();
        let status = status.and_then(|p| p.response.first().copied());
        // Once for each request, also when its channel is gone by now.
        if state.asked.take_if(|a| *a == id).is_some() {
            let done = response.hresult == S_OK;
            // "No such credential" (0x2e) is what a site asks of key after key.
            let excused = matches!(response.hresult, BUSY | EXISTS)
                || matches!(status, Some(0x2e | EXCLUDED))
                || self.asked.locked.load(Ordering::Acquire);
            if done && status == Some(0) {
                (state.refused, state.quiet, state.forget) = (0, None, None);
            } else if (!done || status.is_some_and(|s| s != 0)) && !excused {
                state.refusal();
            }
        }
        let Some((_, channel)) = state.waiting.take_if(|w| w.0 == id) else {
            return Vec::new();
        };
        state.whole = None;
        if state.running == Some(id) {
            self.asked.cancel(&mut state);
        }
        drop(state);
        let response: DvcMessage = Box::new(response);
        ironrdp_dvc::encode_dvc_messages(
            channel,
            vec![response],
            ironrdp_svc::ChannelFlags::empty(),
        )
        .unwrap_or_default()
    }
}

fn response(answer: KeyAnswer) -> RdpewaResponse {
    if answer.hresult != S_OK {
        return RdpewaResponse::from_hresult(answer.hresult);
    }
    let payload = WebAuthnResponsePayload {
        device_info: DeviceInfo {
            max_msg_size: answer.max_message,
            max_serialized_large_blob_array: answer.max_large_blob,
            provider_type: "Hid".into(),
            provider_name: "MugsSecurityKeyProvider".into(),
            // Not the path here: it says what is plugged in where.
            device_path: String::new(),
            manufacturer: String::new(),
            product: answer.product,
            aa_guid: answer.aaguid,
            uv_status: answer.built_in_verification.into(),
            uv_retries: 3,
            transports: answer.transports,
            resident_key: None,
        },
        status: 0,
        response: answer.ctap,
    };
    match payload.encode() {
        Ok(bytes) => RdpewaResponse::with_payload(S_OK, bytes),
        Err(_) => RdpewaResponse::from_hresult(E_FAIL),
    }
}

/// A request that everyone reads the same way: no key twice, nothing after its end, no number
/// written longer than needed. Our check and the system's reader must see one site.
fn unambiguous(bytes: &[u8]) -> Option<CborValue> {
    fn floats(v: &CborValue) -> bool {
        match v {
            CborValue::Float(_) => true,
            CborValue::Array(all) => all.iter().any(floats),
            CborValue::Map(all) => all.values().any(floats),
            _ => false,
        }
    }
    let value = decode_all(bytes).ok()?;
    // What was dropped or shortened in reading is missing from the size. Only floats grow.
    (!floats(&value) && encoded_size(&value) == bytes.len()).then_some(value)
}

/// The entries of a map of at most 23, in their order, with the bytes of each value.
fn entries(map: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let (head, rest) = map.split_first()?;
    let mut src = ReadCursor::new(rest);
    let count = head.checked_sub(0xa0).filter(|n| *n < 24)?;
    (0..count)
        .map(|_| {
            let CborValue::Text(key) = decode_value(&mut src).ok()? else {
                return None;
            };
            let start = src.pos();
            decode_value(&mut src).ok()?;
            Some((key, rest[start..src.pos()].to_vec()))
        })
        .collect()
}

/// The map of [`entries`].
fn map(entries: &[(String, Vec<u8>)]) -> Option<Vec<u8>> {
    let count = u8::try_from(entries.len()).ok().filter(|n| *n < 24)?;
    let mut out = vec![0xa0 + count];
    for (key, value) in entries {
        out.extend(encode_to_vec(&CborValue::Text(key.clone())).ok()?);
        out.extend(value);
    }
    Some(out)
}

fn set(entries: &mut Vec<(String, Vec<u8>)>, key: &str, value: &CborValue) -> Option<()> {
    let value = encode_to_vec(value).ok()?;
    match entries.iter_mut().find(|(k, _)| k == key) {
        Some((_, old)) => *old = value,
        None => entries.push((key.into(), value)),
    }
    Some(())
}

/// The answer without where the key is plugged in; `None`: it cannot be read.
fn without_path(payload: &[u8]) -> Option<Vec<u8>> {
    let mut all = entries(payload)?;
    let empty = encode_to_vec(&CborValue::Text(String::new())).ok()?;
    for (_, device) in all.iter_mut().filter(|(k, _)| k == "deviceInfo") {
        let mut info = entries(device)?;
        for (_, path) in info.iter_mut().filter(|(k, _)| k == "devicePath") {
            path.clone_from(&empty);
        }
        *device = map(&info)?;
    }
    map(&all)
}

/// The request as the system gets it, and the message that cancels it. `None`: it can be read
/// in two ways, or says two sites. The order stays as it came.
#[expect(deprecated, reason = "only the random source of ring is used")]
fn for_system(
    whole: &[u8],
    request: &RdpewaRequest,
    ctap: &[u8],
    register: bool,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let get = |map: &CborValue, key| match map {
        CborValue::Map(m) => m.get(&key).cloned(),
        _ => None,
    };
    let params = unambiguous(ctap)?;
    let site = if register {
        get(&get(&params, CborKey::Int(2))?, CborKey::text("id"))
    } else {
        get(&params, CborKey::Int(1))
    };
    let Some(CborValue::Text(site)) = site else {
        return None;
    };
    if request.rp_id.as_ref().is_some_and(|outer| *outer != site) {
        return None;
    }
    unambiguous(whole)?;

    let mut all = entries(whole)?;
    // Only what is read here: the system must not act on a field nobody looked at.
    let outer = [
        "command",
        "flags",
        "rpId",
        "timeout",
        "transactionId",
        "clientDataJSON",
        "webAuthNPara",
        "request",
    ];
    all.retain(|(k, _)| outer.contains(&k.as_str()));
    let timeout = match u64::from(request.timeout_ms) {
        0 => DEFAULT_TIMEOUT,
        ms => ms.clamp(MIN_TIMEOUT, MAX_TIMEOUT),
    };
    set(&mut all, "timeout", &CborValue::Unsigned(timeout))?;
    let para = all.iter().find(|(k, _)| k == "webAuthNPara");
    let mut para = para.map_or(Some(Vec::new()), |(_, v)| entries(v))?;
    // Not `uiOrigin`, a name from the server next to the site it is really for, nor anything we
    // do not know: it could change whom the signature is for.
    let known = ["requireResidentKey", "userVerification", "attestation"];
    para.retain(|(k, _)| known.contains(&k.as_str()));
    // Keys plugged in, not passkeys kept on this computer.
    let plugged_in = Attachment::CrossPlatform.as_u32().into();
    set(&mut para, "attachment", &CborValue::Unsigned(plugged_in))?;
    // Our own number, so that it can always be cancelled.
    let mut id = vec![0; 16];
    let random = rustls::crypto::ring::default_provider().secure_random;
    random.fill(&mut id).ok()?;
    set(&mut para, "cancellationId", &CborValue::Bytes(id.clone()))?;
    let para = map(&para)?;
    match all.iter_mut().find(|(k, _)| k == "webAuthNPara") {
        Some((_, old)) => *old = para,
        None => all.push(("webAuthNPara".into(), para)),
    }
    Some((map(&all)?, cancel(id)?))
}

/// The message that cancels the request with this number.
fn cancel(id: Vec<u8>) -> Option<Vec<u8>> {
    let request = RdpewaRequest {
        command: RpcCommand::CancelCurOp,
        flags: 0,
        rp_id: None,
        timeout_ms: 0,
        transaction_id: Vec::new(),
        client_data_json: None,
        webauthn_para: Some(WebAuthnPara {
            cancellation_id: Some(id),
            ..WebAuthnPara::default()
        }),
        request_body: Vec::new(),
        raw: Default::default(),
    };
    request.encode().ok()
}

/// Sign in with `up: false`: only whether the key knows an account, with nobody asked.
fn silent(ctap: &[u8]) -> bool {
    let get = |map: CborValue, key| match map {
        CborValue::Map(mut m) => m.remove(&key),
        _ => None,
    };
    let up = unambiguous(ctap)
        .and_then(|p| get(p, CborKey::Int(5)))
        .and_then(|o| get(o, CborKey::text("up")));
    matches!(up, Some(CborValue::Bool(false)))
}

/// Makes a [`Channel`] each time the server opens one.
pub struct Listener(Asked);

impl DvcChannelListener for Listener {
    fn channel_name(&self) -> &str {
        CHANNEL_NAME
    }

    fn create(&mut self, _: u32) -> Option<Box<dyn DvcClientProcessor>> {
        let mut state = self.0.state();
        if state.open >= MAX_OPEN {
            return None;
        }
        state.open += 1;
        Some(Box::new(Channel(self.0.clone())))
    }
}

struct Channel(Asked);

impl Channel {
    /// The answer, or `None` when it comes later from the app.
    fn request(&self, channel: u32, data: &[u8]) -> Option<RdpewaResponse> {
        let error = |code| Some(RdpewaResponse::from_hresult(code));
        if data.len() > MAX_KEY_BYTES {
            return error(E_INVALIDARG);
        }
        // Also commands newer than the library knows.
        let Ok(request) = RdpewaRequest::decode(data) else {
            return error(E_NOTIMPL);
        };
        match request.command {
            RpcCommand::ApiVersion => Some(RdpewaResponse::with_u32(S_OK, API_VERSION)),
            // "Windows Hello on this computer": no, only keys plugged in.
            RpcCommand::Iuvpaa => Some(RdpewaResponse::with_u32(S_OK, 0)),
            // Passkeys kept on this computer, and other providers of them: none.
            RpcCommand::GetCredentials | RpcCommand::GetAuthenticatorList => {
                Some(RdpewaResponse::with_payload(S_OK, vec![NOTHING]))
            }
            RpcCommand::CancelCurOp => {
                self.0.stop();
                Some(RdpewaResponse::ok_empty())
            }
            RpcCommand::WebAuthn => {
                let Ok(body) = request.webauthn_body() else {
                    return error(E_INVALIDARG);
                };
                let register = body.subcommand == WebAuthnSubcommand::MakeCredential;
                let mut whole = None;
                if self.0.system.is_some() {
                    whole = for_system(data, &request, &body.ctap_cbor, register);
                    if whole.is_none() {
                        eprintln!("security key: a request that is not clear, refused");
                        return error(E_INVALIDARG);
                    }
                }
                let para = request.webauthn_para.unwrap_or_default();
                let mut state = self.0.state();
                if state.waiting.is_some() || state.running.is_some() {
                    return error(BUSY);
                }
                let probe = !register && silent(&body.ctap_cbor);
                if state.silenced(probe) {
                    return error(E_FAIL);
                }
                state.whole = whole;
                state.last = state.last.wrapping_add(1);
                let id = state.last;
                state.waiting = Some((id, channel));
                state.asked = (!probe).then_some(id);
                let _ = self.0.events.send(Event::SecurityKey(KeyRequest {
                    id,
                    register,
                    verify: match para.user_verification {
                        UserVerification::Required => KeyVerify::Required,
                        UserVerification::Discouraged => KeyVerify::Discouraged,
                        UserVerification::Any | UserVerification::Preferred => KeyVerify::Preferred,
                    },
                    resident: para.require_resident_key,
                    timeout_ms: request.timeout_ms,
                    ctap: body.ctap_cbor,
                }));
                None
            }
        }
    }
}

ironrdp_core::impl_as_any!(Channel);

impl DvcProcessor for Channel {
    fn channel_name(&self) -> &str {
        CHANNEL_NAME
    }

    /// Far above a request; a longer message closes the channel before it is put together.
    fn max_message_size(&self) -> Option<usize> {
        // The request wraps the CTAP parameters (at most this) in a CBOR map of its own.
        Some(2 * MAX_KEY_BYTES)
    }

    fn start(&mut self, _: u32) -> PduResult<Vec<DvcMessage>> {
        Ok(Vec::new())
    }

    fn process(&mut self, channel: u32, data: &[u8]) -> PduResult<Vec<DvcMessage>> {
        let answer = self.request(channel, data);
        Ok(answer.into_iter().map(|r| Box::new(r) as _).collect())
    }

    fn close(&mut self, channel: u32) {
        let mut state = self.0.state();
        state.open = state.open.saturating_sub(1);
        if let Some((id, _)) = state.waiting.filter(|w| w.1 == channel) {
            // Or a server would close the channel instead of waiting for the no.
            if state.asked.take_if(|a| *a == id).is_some() && !self.0.locked.load(Ordering::Acquire)
            {
                state.refusal();
            }
            drop(state);
            self.0.stop();
            let mut state = self.0.state();
            (state.waiting, state.whole) = (None, None);
        }
    }
}

impl DvcClientProcessor for Channel {}

#[cfg(test)]
mod tests {
    use ironrdp_dvc::DrdynvcClient;
    use ironrdp_rdpewa::{Attestation, WebAuthnPara, WebAuthnRequestBody};
    use ironrdp_svc::SvcProcessor as _;

    use super::*;

    /// A client as in a session, with channel data in the bytes a server sends.
    struct Wire {
        client: DrdynvcClient,
        keys: Keys,
    }

    impl Wire {
        fn new() -> Self {
            Self::with(None)
        }

        fn with(system: Option<System>) -> Self {
            let keys = Keys::with(system);
            let mut client = DrdynvcClient::new().with_listener(keys.listener());
            // DYNVC_CAPS_VERSION1.
            client.process(&[0x50, 0, 1, 0]).unwrap();
            Wire { client, keys }
        }

        fn open(&mut self, id: u8) -> Vec<u8> {
            let create = [&[0x10, id][..], CHANNEL_NAME.as_bytes(), &[0]].concat();
            bytes(self.client.process(&create).unwrap())
        }

        fn close(&mut self, id: u8) {
            self.client.process(&[0x40, id]).unwrap();
        }

        /// Sends one message; the answer without its header, if one came.
        fn say(&mut self, id: u8, data: &[u8]) -> Vec<u8> {
            let out = self.client.process(&[&[0x30, id], data].concat()).unwrap();
            content(id, &bytes(out))
        }

        /// As if the pause after the refusals had passed.
        fn later(&mut self) {
            self.keys.asked.state().quiet = None;
        }

        fn next(&mut self) -> Event {
            self.keys.events.try_recv().unwrap()
        }
    }

    fn bytes(messages: Vec<SvcMessage>) -> Vec<u8> {
        let all = messages.iter();
        all.flat_map(|m| m.encode_unframed_pdu().unwrap()).collect()
    }

    fn content(id: u8, data: &[u8]) -> Vec<u8> {
        if data.is_empty() {
            return Vec::new();
        }
        assert_eq!(data[..2], [0x30, id], "DYNVC_DATA on the same channel");
        data[2..].to_vec()
    }

    fn command(command: RpcCommand, body: Vec<u8>) -> Vec<u8> {
        let request = RdpewaRequest {
            command,
            flags: 0,
            rp_id: Some("example.com".into()),
            timeout_ms: 60_000,
            transaction_id: vec![1; 16],
            client_data_json: None,
            webauthn_para: Some(WebAuthnPara {
                user_verification: UserVerification::Required,
                attestation: Attestation::None,
                ..WebAuthnPara::default()
            }),
            request_body: body,
            raw: Default::default(),
        };
        request.encode().unwrap()
    }

    fn sign_in() -> Vec<u8> {
        let body = WebAuthnRequestBody {
            subcommand: WebAuthnSubcommand::GetAssertion,
            ctap_cbor: vec![0xa0],
        };
        command(RpcCommand::WebAuthn, body.encode())
    }

    #[test]
    fn a_request_goes_to_the_app_and_its_answer_back() {
        let mut w = Wire::new();
        assert_eq!(w.open(7)[..6], [0x10, 7, 0, 0, 0, 0], "opened");
        assert!(w.say(7, &sign_in()).is_empty(), "later");
        let Event::SecurityKey(request) = w.next() else {
            panic!("a request");
        };
        assert_eq!(request.verify, KeyVerify::Required);
        assert_eq!((request.register, request.timeout_ms), (false, 60_000));
        assert_eq!(request.ctap, [0xa0]);
        // Another one meanwhile, on another channel too.
        w.open(8);
        assert_eq!(w.say(8, &sign_in()), BUSY.to_le_bytes());

        let answer = KeyAnswer {
            ctap: vec![0x2e],
            product: "YubiKey".into(),
            ..KeyAnswer::default()
        };
        assert!(w.keys.answer(99, answer.clone()).is_empty(), "not asked");
        let out = content(7, &bytes(w.keys.answer(request.id, answer.clone())));
        let out = RdpewaResponse::decode(&out).unwrap();
        assert_eq!(out.hresult, S_OK);
        let payload = WebAuthnResponsePayload::decode(&out.payload).unwrap();
        assert_eq!(payload.response, [0x2e]);
        assert_eq!(payload.device_info.product, "YubiKey");
        assert!(w.keys.answer(request.id, answer).is_empty(), "only once");
        // And the next one is taken.
        assert!(w.say(8, &sign_in()).is_empty(), "later");
    }

    #[test]
    fn a_server_that_gives_up_stops_the_question() {
        let mut w = Wire::new();
        w.open(1);
        w.open(2);
        w.say(1, &sign_in());
        assert!(matches!(w.next(), Event::SecurityKey(_)));
        assert_eq!(
            w.say(2, &command(RpcCommand::CancelCurOp, Vec::new())),
            [0; 4]
        );
        assert_eq!(w.next(), Event::SecurityKeyStopped(1));
        let cancelled = KeyAnswer {
            hresult: 0x8009_0036,
            ..KeyAnswer::default()
        };
        let out = content(1, &bytes(w.keys.answer(1, cancelled.clone())));
        assert_eq!(out, 0x8009_0036u32.to_le_bytes());
        // The channel closed while the user was asked.
        w.say(1, &sign_in());
        assert!(matches!(w.next(), Event::SecurityKey(_)));
        w.close(1);
        assert_eq!(w.next(), Event::SecurityKeyStopped(2));
        assert!(w.keys.answer(2, cancelled).is_empty());
        // The connection was made anew.
        w.later();
        w.say(2, &sign_in());
        assert!(matches!(w.next(), Event::SecurityKey(_)));
        let _ = w.keys.listener();
        assert_eq!(w.next(), Event::SecurityKeyStopped(3));
    }

    #[test]
    fn other_questions_are_answered_at_once() {
        let mut w = Wire::new();
        w.open(1);
        let version = w.say(1, &command(RpcCommand::ApiVersion, Vec::new()));
        assert_eq!(version, [0, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(w.say(1, &command(RpcCommand::Iuvpaa, Vec::new())), [0; 8]);
        let list = w.say(1, &command(RpcCommand::GetCredentials, Vec::new()));
        assert_eq!(list, [0, 0, 0, 0, NOTHING]);
        // Nothing of this ends the session.
        for bad in [&b""[..], &[0xff; 40], &[0x81; 1000], &[0xa0]] {
            assert_eq!(w.say(1, bad), E_NOTIMPL.to_le_bytes());
        }
        let empty = w.say(1, &command(RpcCommand::WebAuthn, Vec::new()));
        assert_eq!(empty, E_INVALIDARG.to_le_bytes());
        assert!(w.keys.events.try_recv().is_err(), "the app heard nothing");
    }

    /// A sign-in to `site`, with `outer` as the site beside the CTAP request.
    fn sign_in_to(site: &str, outer: &str) -> RdpewaRequest {
        let map = [
            (CborKey::Int(1), CborValue::Text(site.into())),
            (CborKey::Int(2), CborValue::Bytes(vec![7; 32])),
        ];
        let ctap_cbor = encode_to_vec(&CborValue::Map(map.into())).unwrap();
        let body = WebAuthnRequestBody {
            subcommand: WebAuthnSubcommand::GetAssertion,
            ctap_cbor,
        };
        let request = command(RpcCommand::WebAuthn, body.encode());
        let mut request = RdpewaRequest::decode(&request).unwrap();
        request.rp_id = Some(outer.into());
        request
    }

    /// A system that asks until it is cancelled, and says what it got.
    fn patient() -> (System, std::sync::mpsc::Receiver<RdpewaRequest>) {
        let (heard, said) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel();
        let (heard, stopped) = (Mutex::new(heard), Mutex::new(stopped));
        let system: System = Arc::new(move |bytes: &[u8]| {
            let request = RdpewaRequest::decode(bytes).unwrap();
            let cancel = request.command == RpcCommand::CancelCurOp;
            heard.lock().unwrap().send(request).unwrap();
            if cancel {
                stop.send(()).unwrap();
                return None;
            }
            stopped.lock().unwrap().recv().unwrap();
            Some([&0x8009_0036u32.to_le_bytes()[..], &[0xa0]].concat())
        });
        (system, said)
    }

    fn cancellation(request: &RdpewaRequest) -> Vec<u8> {
        let para = request.webauthn_para.as_ref().unwrap();
        para.cancellation_id.clone().unwrap()
    }

    #[test]
    fn the_system_gets_the_request_once_the_app_allows_it() {
        let (system, said) = patient();
        let mut w = Wire::with(Some(system));
        w.open(1);
        w.open(2);
        let sign_in = sign_in_to("example.com", "example.com").encode().unwrap();
        assert!(w.say(1, &sign_in).is_empty(), "later");
        assert!(matches!(w.next(), Event::SecurityKey(_)));
        w.keys.pass_on(99);
        assert!(said.try_recv().is_err(), "not before the app's word");
        w.keys.pass_on(1);
        let got = said.recv().unwrap();
        assert_eq!(got.command, RpcCommand::WebAuthn);
        assert_eq!(w.say(2, &sign_in), BUSY.to_le_bytes());
        // The server gives up: the system too, by the number it was given here.
        let give_up = command(RpcCommand::CancelCurOp, Vec::new());
        assert_eq!(w.say(2, &give_up), [0; 4]);
        assert_eq!(w.say(2, &give_up), [0; 4]);
        assert_eq!(cancellation(&said.recv().unwrap()), cancellation(&got));
        let (id, response) = w.keys.done.blocking_recv().unwrap();
        let out = content(1, &bytes(w.keys.send(id, response)));
        assert_eq!(out, b"\x36\x00\x09\x80\xa0");
        assert!(said.try_recv().is_err(), "cancelled once");
        for _ in 0..2 {
            assert_eq!(w.next(), Event::SecurityKeyStopped(1));
        }
        assert_eq!(w.next(), Event::SecurityKeyDone(1));

        // The channel closes while the system asks: the next request waits for its end.
        assert!(w.say(1, &sign_in).is_empty(), "later");
        w.keys.pass_on(2);
        said.recv().unwrap();
        w.close(1);
        let (id, response) = w.keys.done.blocking_recv().unwrap();
        assert!(w.keys.send(id, response).is_empty(), "nobody waits");
        w.later();
        assert!(w.say(2, &sign_in).is_empty(), "taken again");
    }

    #[test]
    fn the_app_takes_the_request_back_from_the_system() {
        let (system, said) = patient();
        let mut w = Wire::with(Some(system));
        w.open(1);
        let sign_in = sign_in_to("example.com", "example.com").encode().unwrap();
        w.say(1, &sign_in);
        w.keys.pass_on(1);
        assert_eq!(said.recv().unwrap().command, RpcCommand::WebAuthn);
        // The hosts file was locked, or the user said no in the tab.
        let no = KeyAnswer {
            hresult: 0x8009_0036,
            ..KeyAnswer::default()
        };
        let out = content(1, &bytes(w.keys.answer(1, no.clone())));
        assert_eq!(out, no.hresult.to_le_bytes());
        assert_eq!(said.recv().unwrap().command, RpcCommand::CancelCurOp);
        let (id, response) = w.keys.done.blocking_recv().unwrap();
        assert!(w.keys.send(id, response).is_empty(), "answered already");
        // Given up on just before the app's word arrives.
        w.say(1, &sign_in);
        w.say(1, &command(RpcCommand::CancelCurOp, Vec::new()));
        w.keys.pass_on(2);
        assert!(said.try_recv().is_err(), "no window for it");
        assert!(!w.keys.answer(2, no).is_empty());
    }

    #[test]
    fn the_system_gets_only_what_can_be_read_one_way() {
        let mut w = Wire::with(Some(Arc::new(|_: &[u8]| None)));
        w.open(1);
        let two_sites = sign_in_to("evil.example", "good.example").encode().unwrap();
        assert_eq!(w.say(1, &two_sites), E_INVALIDARG.to_le_bytes());
        let fine = sign_in_to("example.com", "example.com").encode().unwrap();
        // The command again at the end, as another one.
        let mut twice = [&fine[..], b"\x67command\x08"].concat();
        twice[0] += 1;
        assert!(RdpewaRequest::decode(&twice).is_ok());
        assert!(unambiguous(&fine).is_some() && unambiguous(&twice).is_none());
        assert!(
            unambiguous(&[&fine[..], &[0]].concat()).is_none(),
            "more after it"
        );
        // A half float is read back longer: it could hide a key said twice.
        assert!(unambiguous(&[0x81, 0xf9, 0, 0]).is_none());
        assert!(unambiguous(&[0x81, 0x18, 1]).is_none(), "1 in two bytes");
        // The system cannot do it.
        assert!(w.say(1, &fine).is_empty());
        w.keys.pass_on(1);
        let (id, response) = w.keys.done.blocking_recv().unwrap();
        let out = content(1, &bytes(w.keys.send(id, response)));
        assert_eq!(out, E_FAIL.to_le_bytes());
    }

    #[test]
    fn the_system_gets_it_with_our_limits() {
        let mut request = sign_in_to("example.com", "example.com");
        request.timeout_ms = u32::MAX;
        let para = request.webauthn_para.as_mut().unwrap();
        para.attachment = Attachment::Platform;
        para.ui_origin = Some("https://good.example".into());
        let new = (CborKey::text("newer"), CborValue::Bool(true));
        para.extra.extend([new]);
        let read = |r: &RdpewaRequest| {
            let ctap = r.webauthn_body().unwrap().ctap_cbor;
            let (whole, cancel) = for_system(&r.encode().unwrap(), r, &ctap, false).unwrap();
            assert!(unambiguous(&whole).is_some());
            let cancel = RdpewaRequest::decode(&cancel).unwrap();
            let whole = RdpewaRequest::decode(&whole).unwrap();
            assert_eq!(cancellation(&cancel), cancellation(&whole));
            whole
        };
        let got = read(&request);
        assert_eq!(u64::from(got.timeout_ms), MAX_TIMEOUT);
        assert_ne!(cancellation(&got), cancellation(&read(&request)), "its own");
        let para = got.webauthn_para.unwrap();
        assert_eq!(para.attachment, Attachment::CrossPlatform);
        assert_eq!((para.ui_origin, para.extra.len()), (None, 0));
        assert_eq!(para.user_verification, UserVerification::Required);
        assert_eq!(
            (got.rp_id, got.request_body),
            (request.rp_id.clone(), request.request_body.clone())
        );
        // Not the server's number, and long enough to answer.
        request.timeout_ms = 1;
        let para = request.webauthn_para.as_mut().unwrap();
        para.cancellation_id = Some(vec![0; 16]);
        let got = read(&request);
        assert_ne!(cancellation(&got), [0; 16]);
        assert_eq!(u64::from(got.timeout_ms), MIN_TIMEOUT);
    }

    #[test]
    fn the_answer_does_not_say_where_the_key_is() {
        let RdpewaResponse { payload, .. } = response(KeyAnswer {
            product: "YubiKey".into(),
            ctap: vec![0, 1, 2],
            ..KeyAnswer::default()
        });
        let mut want = WebAuthnResponsePayload::decode(&payload).unwrap();
        want.device_info.device_path = r"\\?\hid#vid_1050".into();
        let out = without_path(&want.encode().unwrap()).unwrap();
        want.device_info.device_path = String::new();
        assert_eq!(WebAuthnResponsePayload::decode(&out).unwrap(), want);
        assert!(without_path(b"").is_none() && without_path(&[0xa1, 0x61]).is_none());
        // Nothing to take out is not the same as unreadable.
        assert_eq!(without_path(&[0xa0]), Some(vec![0xa0]));
    }

    #[test]
    fn channels_are_limited() {
        let mut w = Wire::new();
        for id in 1..=MAX_OPEN as u8 {
            assert_eq!(w.open(id)[2..6], [0; 4]);
        }
        assert_ne!(w.open(100)[2..6], [0; 4], "refused");
        w.close(1);
        assert_eq!(w.open(101)[2..6], [0; 4]);
    }

    #[test]
    fn refusals_make_the_server_wait_and_then_stop_the_questions() {
        let mut w = Wire::new();
        w.open(1);
        let no = KeyAnswer {
            hresult: 0x8009_0036,
            ..KeyAnswer::default()
        };
        for n in 1..=QUIET.len() + 1 {
            w.later();
            assert!(w.say(1, &sign_in()).is_empty(), "asked");
            let Event::SecurityKey(asked) = w.next() else {
                panic!("a request");
            };
            assert!(!w.keys.answer(asked.id, no.clone()).is_empty());
            // At once again: only after the first no.
            let again = w.say(1, &sign_in());
            assert_eq!(again.is_empty(), n == 1, "{n}");
            if n == 1 {
                assert!(matches!(w.next(), Event::SecurityKey(_)));
                w.keys.asked.state().waiting = None;
            }
        }
        w.later();
        assert_eq!(w.say(1, &sign_in()), E_FAIL.to_le_bytes(), "no more");

        // The key's own no (not touched in time) comes as success.
        let mut w = Wire::new();
        w.open(1);
        let denied = KeyAnswer {
            ctap: vec![0x27],
            ..KeyAnswer::default()
        };
        for id in 1..=2 {
            w.say(1, &sign_in());
            w.keys.answer(id, denied.clone());
        }
        assert_eq!(w.say(1, &sign_in()), E_FAIL.to_le_bytes());

        // Closing the channel instead of waiting for the no counts too.
        let mut w = Wire::new();
        for channel in 1..=2 {
            w.open(channel);
            w.say(channel, &sign_in());
            w.close(channel);
        }
        w.open(3);
        assert_eq!(w.say(3, &sign_in()), E_FAIL.to_le_bytes());
    }

    /// Asks, and ends the request with `answer`.
    fn ask(w: &mut Wire, request: &[u8], answer: &KeyAnswer) {
        w.later();
        assert!(w.say(1, request).is_empty(), "asked");
        let Event::SecurityKey(asked) = w.next() else {
            panic!("a request");
        };
        assert!(!w.keys.answer(asked.id, answer.clone()).is_empty());
    }

    #[test]
    fn what_the_user_did_not_refuse_is_not_counted() {
        let hresult = |hresult| KeyAnswer {
            hresult,
            ..KeyAnswer::default()
        };
        let status = |status| KeyAnswer {
            ctap: vec![status],
            ..KeyAnswer::default()
        };
        let mut w = Wire::new();
        w.open(1);
        ask(&mut w, &sign_in(), &hresult(0x8009_0036));
        for answer in [
            hresult(BUSY),
            hresult(EXISTS),
            status(EXCLUDED),
            status(0x2e),
        ] {
            ask(&mut w, &sign_in(), &answer);
        }
        w.keys.asked.locked.store(true, Ordering::Release);
        ask(&mut w, &sign_in(), &hresult(0x8009_0036));
        w.keys.asked.locked.store(false, Ordering::Release);
        assert_eq!(w.keys.asked.state().refused, 1);

        // A silent probe changes nothing, whatever it is answered with.
        let probe = probe();
        for answer in [status(0), hresult(0x8009_0036)] {
            ask(&mut w, &probe, &answer);
            assert_eq!(w.keys.asked.state().refused, 1);
        }
        ask(&mut w, &sign_in(), &status(0));
        assert_eq!(w.keys.asked.state().refused, 0, "agreed to");
    }

    fn probe() -> Vec<u8> {
        let options = CborValue::Map([(CborKey::text("up"), CborValue::Bool(false))].into());
        let map = [(CborKey::Int(5), options)];
        let body = WebAuthnRequestBody {
            subcommand: WebAuthnSubcommand::GetAssertion,
            ctap_cbor: encode_to_vec(&CborValue::Map(map.into())).unwrap(),
        };
        command(RpcCommand::WebAuthn, body.encode())
    }

    #[test]
    fn refusals_are_forgotten_after_quiet_minutes() {
        let mut w = Wire::new();
        w.open(1);
        let no = KeyAnswer {
            hresult: 0x8009_0036,
            ..KeyAnswer::default()
        };
        for _ in 0..=QUIET.len() {
            ask(&mut w, &sign_in(), &no);
        }
        w.later();
        let before = w.keys.asked.state().forget;
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(w.say(1, &probe()), E_FAIL.to_le_bytes());
        assert_eq!(w.keys.asked.state().forget, before, "a probe");
        assert_eq!(w.say(1, &sign_in()), E_FAIL.to_le_bytes());
        assert!(w.keys.asked.state().forget > before);
        w.keys.asked.state().forget = Some(Instant::now());
        assert!(w.say(1, &sign_in()).is_empty(), "asked again");
        assert_eq!(w.keys.asked.state().refused, 0);
    }

    #[test]
    fn the_system_gets_no_field_nobody_read() {
        let request = sign_in_to("example.com", "example.com");
        let ctap = request.webauthn_body().unwrap().ctap_cbor;
        let mut bytes = [&request.encode().unwrap()[..], b"\x66origin\x01"].concat();
        bytes[0] += 1;
        let (whole, _) = for_system(&bytes, &request, &ctap, false).unwrap();
        assert!(entries(&whole).unwrap().iter().all(|(k, _)| k != "origin"));
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_not_sent_on() {
        let system: System = Arc::new(|_: &[u8]| Some([&[0; 4][..], b"\\\\?\\hid"].concat()));
        let mut w = Wire::with(Some(system));
        w.open(1);
        let sign_in = sign_in_to("example.com", "example.com").encode().unwrap();
        w.say(1, &sign_in);
        w.keys.pass_on(1);
        let (id, response) = w.keys.done.blocking_recv().unwrap();
        let out = content(1, &bytes(w.keys.send(id, response)));
        assert_eq!(out, E_FAIL.to_le_bytes());
    }
}
