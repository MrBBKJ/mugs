//! This computer's smart cards (a YubiKey too) on the server: the RDPDR static channel with one
//! device, the smart card one (MS-RDPESC). Only for hosts where the user turned it on.
//!
//! The server calls PC/SC here as if the readers were its own. Each context it opens gets a
//! thread, since a call may wait for a card, or for another program to finish with it. Answers
//! are queued and the session loop sends them. Refused: changing this computer's readers, and
//! commands to the reader itself (`Control`, `SetAttrib`) rather than to the card.
//!
//! Server data is untrusted: handles are checked against what this session opened, and
//! contexts, calls and buffers are limited. Commands may hold a PIN: never printed, and the copy
//! this module keeps is wiped once sent to the card or refused (the PDU decoder's buffers are
//! not). At the end every card left open is reset, so that a PIN entered for it is
//! forgotten. One the server closed itself is left as the server asked, until the hosts file is
//! locked or the session ends: then its reader is reset too.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ironrdp_pdu::utils::{CharacterSet, encoded_multistring_len};
use ironrdp_rdpdr::backend::RdpdrBackend;
use ironrdp_rdpdr::pdu::RdpdrPdu;
use ironrdp_rdpdr::pdu::efs::{
    DeviceControlRequest, DeviceControlResponse, ServerDeviceAnnounceResponse, ServerDriveIoRequest,
};
use ironrdp_rdpdr::pdu::esc::{self, ReturnCode as Code, ScardCall as Call, ScardIoCtlCode as Io};
use ironrdp_rdpdr::pdu::esc::{CardProtocol, CardState, CardStateFlags, ScardContext, ScardHandle};
use ironrdp_svc::SvcMessage;
use scard::{Reader, Service};
use tokio::sync::Notify;
use zeroize::Zeroize as _;

/// Contexts a server may have open (every program using cards there opens one or two).
const MAX_CONTEXTS: usize = 64;
/// Cards open in one context.
const MAX_CARDS: usize = 16;
/// Calls waiting for one context's thread, and waits for a change it keeps.
const MAX_CALLS: usize = 16;
/// How often a wait for a change looks at the readers. Not one long call: the context could
/// not be used, nor the wait given up, until something changed.
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// The name that stands for "a reader was connected or disconnected"; the state's upper half
/// is the number of readers.
const ANY_READER: &str = r"\\?PnP?\Notification";
/// Readers one call may ask about (Windows itself takes 10 and the name above).
const MAX_READERS: usize = 32;
/// ATR masks in one `LocateCardsByATR`: a Windows server sends one per card type it knows,
/// which can be more than readers.
const MAX_ATR_MASKS: usize = 256;
/// Length in a request: "as much as needed".
const ANY_LENGTH: u32 = u32::MAX;
/// Bytes of a reader's name or a cache entry's (PC/SC itself stops near 128).
const MAX_NAME: usize = 256;

type Req = DeviceControlRequest<Io>;
type Output = Box<dyn esc::rpce::Encode>;

/// Answers ready to send; `ready` wakes the session loop.
#[derive(Clone, Default)]
struct Replies {
    queue: Arc<Mutex<Vec<SvcMessage>>>,
    ready: Arc<Notify>,
}

impl Replies {
    fn send(&self, reply: DeviceControlResponse) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(SvcMessage::from(RdpdrPdu::DeviceControlResponse(reply)));
        self.ready.notify_one();
    }

    fn take(&self) -> Vec<SvcMessage> {
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The device's side of the channel.
pub struct Cards {
    service: Arc<dyn Service>,
    contexts: HashMap<ScardContext, Open>,
    /// Closed by the server, still busy with a last call (it may wait for another program).
    ending: Vec<std::thread::JoinHandle<()>>,
    next: u32,
    replies: Replies,
    /// Servers asking to be told when PC/SC runs; made with the first one.
    started: Option<SyncSender<Req>>,
    /// Held by every context's thread: `ended` disconnects when the last one is done.
    alive: Option<Sender<()>>,
    ended: Receiver<()>,
    /// The hosts file is locked: every call is refused.
    locked: Arc<AtomicBool>,
    /// Set for the contexts there are now when they are let go: queued calls are not run.
    over: Arc<AtomicBool>,
    /// Readers of cards used and then left as they were (see [`watch_left`]).
    left: Option<Sender<String>>,
}

struct Open {
    calls: SyncSender<(Req, Call)>,
    thread: std::thread::JoinHandle<()>,
}

impl std::fmt::Debug for Cards {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cards")
            .field("contexts", &self.contexts.len())
            .finish_non_exhaustive()
    }
}

ironrdp_core::impl_as_any!(Cards);

impl Cards {
    /// `ready` is notified when there is something to send.
    pub fn new(service: Arc<dyn Service>, ready: Arc<Notify>, locked: Arc<AtomicBool>) -> Self {
        let (alive, ended) = channel();
        Self {
            service,
            contexts: HashMap::new(),
            ending: Vec::new(),
            next: 0,
            replies: Replies {
                queue: Arc::default(),
                ready,
            },
            started: None,
            alive: Some(alive),
            ended,
            locked,
            over: Arc::default(),
            left: None,
        }
    }

    /// The hosts file was locked: every context ends and its cards are reset (no PIN stays
    /// verified behind the lock screen). Waits still open are answered as cancelled.
    pub fn lock(&mut self) {
        std::mem::take(&mut self.over).store(true, Ordering::Release);
        self.ending
            .extend(self.contexts.drain().map(|(_, c)| c.thread));
    }

    fn establish(&mut self, req: Req, call: Call) {
        // Those that failed to open, or that the service closed.
        self.contexts.retain(|_, c| !c.thread.is_finished());
        self.ending.retain(|t| !t.is_finished());
        if self.contexts.len() + self.ending.len() >= MAX_CONTEXTS {
            return self.replies.send(call.error_response(req, Code::NoMemory));
        }
        self.next = self.next.wrapping_add(1).max(1);
        let id = ScardContext::new(self.next);
        let (calls, inbox) = sync_channel(MAX_CALLS);
        let (service, replies) = (Arc::clone(&self.service), self.replies.clone());
        let alive = self.alive.clone();
        let (locked, over) = (Arc::clone(&self.locked), Arc::clone(&self.over));
        let left = self.left.get_or_insert_with(|| {
            let (tx, readers) = channel();
            let (service, locked) = (Arc::clone(&self.service), Arc::clone(&self.locked));
            let alive = self.alive.clone();
            let _ = spawn(move || {
                let _alive = alive;
                watch_left(&*service, &locked, &readers);
            });
            tx
        });
        let left = left.clone();
        let refused = (req.clone(), self.replies.clone());
        let thread = spawn(move || {
            let _alive = alive;
            match service.establish() {
                Ok(context) => {
                    let opened = esc::EstablishContextReturn::new(Code::Success, id);
                    replies.send(esc::complete_call(req, Box::new(opened)));
                    Worker {
                        service,
                        context,
                        id,
                        cards: HashMap::new(),
                        next: 0,
                        waits: Vec::new(),
                        replies,
                        locked,
                        over,
                        left,
                    }
                    .run(&inbox);
                }
                Err(e) => replies.send(call.error_response(req, code(e))),
            }
        });
        match thread {
            Some(thread) => {
                self.contexts.insert(id, Open { calls, thread });
            }
            None => {
                let (req, replies) = refused;
                let failed =
                    esc::EstablishContextReturn::new(Code::NoMemory, ScardContext::empty());
                replies.send(esc::complete_call(req, Box::new(failed)));
            }
        }
    }

    /// Passes a call to its context's thread.
    fn pass(&mut self, id: ScardContext, req: Req, call: Call) {
        let release = req.io_control_code == Io::ReleaseContext;
        let (req, call, why) = match self.contexts.get(&id) {
            None => (req, call, Code::InvalidHandle),
            Some(open) => match open.calls.try_send((req, call)) {
                Ok(()) => {
                    if release {
                        let closed = self.contexts.remove(&id);
                        self.ending.extend(closed.map(|c| c.thread));
                    }
                    return;
                }
                Err(TrySendError::Full((req, call))) => (req, call, Code::ServerTooBusy),
                Err(TrySendError::Disconnected((req, call))) => {
                    self.contexts.remove(&id);
                    (req, call, Code::InvalidHandle)
                }
            },
        };
        let mut call = call;
        wipe(&mut call);
        self.replies.send(call.error_response(req, why));
    }

    /// The server waits until this computer has a running card service (on Windows it starts
    /// with the first reader), and then opens a context. Never answered too early: the server
    /// would ask again and again.
    fn when_started(&mut self, req: Req) {
        let started = self.started.get_or_insert_with(|| {
            let (tx, requests) = sync_channel(MAX_CALLS);
            let (service, replies) = (Arc::clone(&self.service), self.replies.clone());
            let locked = Arc::clone(&self.locked);
            let _ = spawn(move || watch_start(&*service, &locked, &requests, &replies));
            tx
        });
        if let Err(TrySendError::Full(req) | TrySendError::Disconnected(req)) =
            started.try_send(req)
        {
            let busy = esc::LongReturn::new(Code::ServerTooBusy);
            self.replies.send(esc::complete_call(req, Box::new(busy)));
        }
    }

    /// Ends every thread; what they still have to say is for a channel that is gone.
    fn forget(&mut self) {
        std::mem::take(&mut self.over).store(true, Ordering::Release);
        self.ending
            .extend(self.contexts.drain().map(|(_, c)| c.thread));
        self.started = None;
        self.replies.queue = Arc::default();
    }
}

impl Drop for Cards {
    /// Gives the threads a moment to reset the cards left open: the process ends right after.
    fn drop(&mut self) {
        self.forget();
        self.left = None;
        self.alive = None;
        let _ = self.ended.recv_timeout(Duration::from_secs(1));
    }
}

/// Small stacks: the buffers are on the heap.
fn spawn(work: impl FnOnce() + Send + 'static) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("smart-card".into())
        .stack_size(512 * 1024)
        .spawn(work)
        .ok()
}

/// `SCARD_UNPOWER_CARD`.
const UNPOWER_CARD: u32 = 2;
/// Tries after the session is over, [`LAST_PAUSE`] apart: `drop` waits a second for them.
const LAST_TRIES: u32 = 8;
const LAST_PAUSE: Duration = Duration::from_millis(100);

/// Resets the cards the server used and closed without a reset, once the hosts file is locked or
/// the session is over: no PIN stays verified on them.
fn watch_left(service: &dyn Service, locked: &AtomicBool, readers: &Receiver<String>) {
    let mut left = HashSet::new();
    let mut tries = 0;
    loop {
        let over = match readers.recv_timeout(LOOK_EVERY) {
            Ok(reader) => {
                left.insert(reader);
                false
            }
            Err(e) => e == RecvTimeoutError::Disconnected,
        };
        if (over || locked.load(Ordering::Acquire))
            && !left.is_empty()
            && let Ok(context) = service.establish()
        {
            // Kept until the reset is done, or the reader is gone.
            left.retain(|reader: &String| {
                // Shared (2), by T=0 or T=1 (3).
                let reset = service
                    .connect(context, reader, 2, 3)
                    .and_then(|(card, _)| service.disconnect(card, scard::RESET_CARD));
                // SCARD_E_NO_SMARTCARD, SCARD_W_REMOVED_CARD: a card pulled out keeps no PIN.
                !matches!(reset, Ok(()) | Err(0x8010_000C | 0x8010_0069))
                    && service
                        .readers(context)
                        .map_or(true, |there| there.contains(reader))
            });
            service.release(context);
        }
        if over {
            tries += 1;
            if left.is_empty() || tries >= LAST_TRIES {
                return;
            }
            std::thread::sleep(LAST_PAUSE);
        }
    }
}

/// Cuts what is not used from a call; whether the rest is small enough to be queued or kept.
fn trim(call: &mut Call) -> bool {
    let name = |n: &str| n.len() <= MAX_NAME;
    let states =
        |s: &[esc::ReaderState]| s.len() <= MAX_READERS && s.iter().all(|s| name(&s.reader));
    match call {
        Call::GetStatusChangeCall(c) => states(&c.states),
        Call::LocateCardsByAtrCall(c) => states(&c.states) && c.atr_masks.len() <= MAX_ATR_MASKS,
        Call::ConnectCall(c) => name(&c.reader),
        // Not looked at.
        Call::ListReadersCall(c) => {
            c.groups = Vec::new();
            true
        }
        Call::GetDeviceTypeIdCall(c) => {
            c.reader_name = String::new();
            true
        }
        Call::TransmitCall(c) => {
            c.send_pci.extra_bytes = Vec::new();
            if let Some(pci) = &mut c.recv_pci {
                pci.extra_bytes = Vec::new();
            }
            c.send_buffer.len() <= scard::MAX_APDU
        }
        // Neither is looked at: there is no cache.
        Call::ReadCacheCall(c) => {
            c.lookup_name = String::new();
            c.common.card_uuid = Vec::new();
            true
        }
        Call::WriteCacheCall(c) => {
            c.lookup_name = String::new();
            c.common.card_uuid = Vec::new();
            c.common.data = Vec::new();
            true
        }
        _ => true,
    }
}

fn watch_start(
    service: &dyn Service,
    locked: &AtomicBool,
    requests: &Receiver<Req>,
    replies: &Replies,
) {
    let mut waiting = Vec::new();
    loop {
        let next = if waiting.is_empty() {
            requests.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            requests.recv_timeout(Duration::from_secs(1))
        };
        match next {
            Ok(req) => waiting.push(req),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Locked counts as not running yet.
        let established = if locked.load(Ordering::Acquire) {
            Err(u32::from(Code::NoService))
        } else {
            service.establish()
        };
        let answer = match established {
            Ok(context) => {
                service.release(context);
                Code::Success
            }
            Err(_) if waiting.len() > MAX_CALLS => Code::NoService,
            Err(_) => continue,
        };
        for req in waiting.drain(..) {
            let answer = esc::LongReturn::new(answer);
            replies.send(esc::complete_call(req, Box::new(answer)));
        }
    }
}

impl RdpdrBackend for Cards {
    fn reset(&mut self) -> ironrdp_pdu::PduResult<()> {
        self.forget();
        Ok(())
    }

    fn handle_server_device_announce_response(
        &mut self,
        _: ServerDeviceAnnounceResponse,
    ) -> ironrdp_pdu::PduResult<()> {
        Ok(())
    }

    fn handle_scard_call(
        &mut self,
        req: Req,
        call: Call,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        // The library has no call of its own for it; the event has nothing to let go of here.
        if req.io_control_code == Io::ReleaseTartedEvent {
            let done = call.error_response(req, Code::Success);
            self.replies.send(done);
            return Ok(Vec::new());
        }
        // "Tell me when PC/SC runs" is not refused but left waiting: answered early, the server
        // would ask again and again (see `when_started`).
        if self.locked.load(Ordering::Acquire) && !matches!(call, Call::AccessStartedEventCall(_)) {
            let mut call = call;
            wipe(&mut call);
            self.replies.send(call.error_response(req, Code::NoService));
            return Ok(Vec::new());
        }
        let mut call = call;
        if !trim(&mut call) {
            wipe(&mut call);
            self.replies
                .send(call.error_response(req, Code::InvalidParameter));
            return Ok(Vec::new());
        }
        let context = match &call {
            Call::AccessStartedEventCall(_) => {
                self.when_started(req);
                return Ok(Vec::new());
            }
            Call::EstablishContextCall(_) => {
                self.establish(req, call);
                return Ok(Vec::new());
            }
            Call::ContextCall(c) => c.context,
            Call::ListReaderGroupsCall(c) => c.context,
            Call::ListReadersCall(c) => c.context,
            Call::GetStatusChangeCall(c) => c.context,
            Call::LocateCardsByAtrCall(c) => c.context,
            Call::GetDeviceTypeIdCall(c) => c.context,
            Call::ReadCacheCall(c) => c.common.context,
            Call::WriteCacheCall(c) => c.common.context,
            Call::ConnectCall(c) => c.common.context,
            Call::ReconnectCall(c) => c.handle.context(),
            Call::HCardAndDispositionCall(c) => c.handle.context(),
            Call::TransmitCall(c) => c.handle.context(),
            Call::StatusCall(c) => c.handle.context(),
            Call::StateCall(c) => c.handle.context(),
            Call::GetAttribCall(c) => c.handle.context(),
            Call::GetTransmitCountCall(c) => c.handle.context(),
            Call::ControlCall(_)
            | Call::SetAttribCall(_)
            | Call::LocateCardsCall(_)
            | Call::GetReaderIconCall(_)
            | Call::ContextAndStringCall(_)
            | Call::ContextAndTwoStringCall(_)
            | Call::Unsupported => {
                self.replies
                    .send(call.error_response(req, Code::UnsupportedFeature));
                return Ok(Vec::new());
            }
        };
        self.pass(context, req, call);
        Ok(Vec::new())
    }

    /// No drive is offered, so the library passes none of these on.
    fn handle_drive_io_request(
        &mut self,
        _: ServerDriveIoRequest,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        Ok(Vec::new())
    }

    fn poll_deferred_messages(&mut self) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        Ok(self.replies.take())
    }
}

/// One context of the server's, on its own thread.
struct Worker {
    service: Arc<dyn Service>,
    context: scard::Context,
    id: ScardContext,
    cards: HashMap<ScardHandle, Card>,
    next: u32,
    waits: Vec<Wait>,
    replies: Replies,
    locked: Arc<AtomicBool>,
    over: Arc<AtomicBool>,
    left: Sender<String>,
}

struct Card {
    card: scard::Card,
    reader: String,
    /// Commands sent to it (the server asks, to see whether its own cache is still right).
    sent: u32,
}

/// A wait for a change of the readers.
struct Wait {
    req: Req,
    call: Call,
    states: Vec<esc::ReaderState>,
    until: Option<Instant>,
}

impl Worker {
    fn run(mut self, calls: &Receiver<(Req, Call)>) {
        let mut look = Instant::now();
        loop {
            // Also while the session loop cannot say so (a reactivation that does not end).
            if self.stopped() {
                return self.cancel(calls);
            }
            let wait = match self.waits.is_empty() {
                true => LOOK_EVERY,
                false => look.saturating_duration_since(Instant::now()),
            };
            match calls.recv_timeout(wait) {
                Ok((req, mut call)) => {
                    // Locked or let go while it waited here (or behind a call that took long).
                    if self.stopped() {
                        wipe(&mut call);
                        self.replies.send(call.error_response(req, Code::Cancelled));
                        continue;
                    }
                    let last = req.io_control_code == Io::ReleaseContext;
                    self.call(req, call);
                    if last {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return self.cancel(calls),
            }
            if !self.waits.is_empty() && Instant::now() >= look && !self.stopped() {
                for w in std::mem::take(&mut self.waits) {
                    self.wait(w);
                }
                look = Instant::now() + LOOK_EVERY;
            }
        }
    }

    fn stopped(&self) -> bool {
        self.locked.load(Ordering::Acquire) || self.over.load(Ordering::Acquire)
    }

    /// Answers what waits and what is queued as cancelled; the cards are reset on drop.
    fn cancel(&mut self, calls: &Receiver<(Req, Call)>) {
        for w in std::mem::take(&mut self.waits) {
            let cancelled = w.call.error_response(w.req, Code::Cancelled);
            self.replies.send(cancelled);
        }
        for (req, mut call) in calls.try_iter() {
            wipe(&mut call);
            self.replies.send(call.error_response(req, Code::Cancelled));
        }
    }

    fn call(&mut self, req: Req, mut call: Call) {
        if let Call::GetStatusChangeCall(c) = &mut call {
            if c.states.len() > MAX_READERS {
                let refused = call.error_response(req, Code::InvalidParameter);
                return self.replies.send(refused);
            }
            let wait = Wait {
                req,
                states: std::mem::take(&mut c.states),
                until: (c.timeout != u32::MAX)
                    .then(|| Instant::now() + Duration::from_millis(c.timeout.into())),
                call,
            };
            return self.wait(wait);
        }
        let reply = match self.answer(req.io_control_code, &mut call) {
            Ok(output) => esc::complete_call(req, output),
            Err(why) => call.error_response(req, why),
        };
        self.replies.send(reply);
    }

    /// Answers a wait if something changed or its time is up, or keeps it.
    fn wait(&mut self, mut w: Wait) {
        let changed = self.look(&mut w.states);
        let result = match changed {
            Ok(true) => Code::Success,
            Ok(false) if w.until.is_some_and(|t| t <= Instant::now()) => Code::Timeout,
            Ok(false) if self.waits.len() < MAX_CALLS => return self.waits.push(w),
            Ok(false) => Code::NoMemory,
            Err(e) => code(e),
        };
        self.replies.send(match result {
            Code::Success | Code::Timeout => {
                let states = w.states.into_iter().map(|s| s.common).collect();
                let out = esc::GetStatusChangeReturn::new(result, states);
                esc::complete_call(w.req, Box::new(out))
            }
            why => w.call.error_response(w.req, why),
        });
    }

    /// Fills in what the readers look like now; whether that differs from what the server knows.
    fn look(&self, states: &mut [esc::ReaderState]) -> scard::Result<bool> {
        let mut changed = false;
        let mut readers = Vec::new();
        let count = match states.iter().any(|s| is_any_reader(&s.reader)) {
            true => self.service.readers(self.context)?.len() as u32,
            false => 0,
        };
        for s in &mut *states {
            let now = s.common.current_state.bits();
            if is_any_reader(&s.reader) {
                let differs = now >> 16 != count;
                changed |= differs;
                let flag = if differs { STATE_CHANGED } else { 0 };
                s.common.event_state = CardStateFlags::from_bits_retain(count << 16 | flag);
            } else {
                readers.push(Reader {
                    name: s.reader.clone(),
                    current: now,
                    ..Default::default()
                });
            }
        }
        if readers.is_empty() {
            return Ok(changed);
        }
        let looked = match self.service.look(self.context, &mut readers) {
            // A reader is gone (a YubiKey pulled out): pcsc-lite refuses the whole question,
            // while the server has to hear about that one reader.
            Err(scard::UNKNOWN_READER) => {
                let there = self.service.readers(self.context)?;
                let (mut here, gone): (Vec<_>, Vec<_>) =
                    readers.iter_mut().partition(|r| there.contains(&r.name));
                for r in gone {
                    let known = r.current & STATE_UNKNOWN != 0;
                    changed |= !known;
                    r.event = STATE_UNKNOWN | if known { 0 } else { STATE_CHANGED };
                }
                let mut asked: Vec<Reader> = here.iter().map(|r| (**r).clone()).collect();
                let looked = match asked.is_empty() {
                    true => Err(scard::TIMEOUT),
                    false => self.service.look(self.context, &mut asked),
                };
                for (r, now) in here.iter_mut().zip(asked) {
                    **r = now;
                }
                looked
            }
            looked => looked,
        };
        match looked {
            Ok(()) => changed = true,
            Err(scard::TIMEOUT) => {}
            Err(e) => return Err(e),
        }
        let real = states.iter_mut().filter(|s| !is_any_reader(&s.reader));
        for (s, r) in real.zip(readers) {
            s.common.event_state = CardStateFlags::from_bits_retain(r.event);
            let n = r.atr.len().min(s.common.atr.len());
            s.common.atr = [0; 36];
            s.common.atr[..n].copy_from_slice(&r.atr[..n]);
            s.common.atr_length = n as u32;
        }
        Ok(changed)
    }

    fn card(&mut self, handle: ScardHandle) -> Result<&mut Card, Code> {
        self.cards.get_mut(&handle).ok_or(Code::InvalidHandle)
    }

    fn answer(&mut self, io: Io, call: &mut Call) -> Result<Output, Code> {
        let service = Arc::clone(&self.service);
        let done = || Ok(Box::new(esc::LongReturn::new(Code::Success)) as Output);
        match call {
            Call::ContextCall(_) => {
                // `IsValidContext`: it is, or the call would not have got here.
                if io != Io::IsValidContext {
                    for w in self.waits.drain(..) {
                        let given_up = w.call.error_response(w.req, Code::Cancelled);
                        self.replies.send(given_up);
                    }
                }
                if io == Io::ReleaseContext {
                    self.close();
                }
                done()
            }
            Call::ListReaderGroupsCall(c) => Ok(names(
                vec!["SCard$DefaultReaders".into()],
                c.groups_is_null,
                c.groups_size,
                charset(io),
            )),
            Call::ListReadersCall(c) => {
                let readers = service.readers(self.context).map_err(code)?;
                if readers.is_empty() {
                    return Err(Code::NoReadersAvailable);
                }
                Ok(names(
                    readers,
                    c.readers_is_null,
                    c.readers_size,
                    charset(io),
                ))
            }
            Call::LocateCardsByAtrCall(c) => {
                if c.states.len() > MAX_READERS || c.atr_masks.len() > MAX_ATR_MASKS {
                    return Err(Code::InvalidParameter);
                }
                self.look(&mut c.states).map_err(code)?;
                let states = std::mem::take(&mut c.states).into_iter().map(|s| {
                    let mut s = s.common;
                    if c.atr_masks.iter().any(|m| matches(&s, m)) {
                        s.event_state |= CardStateFlags::SCARD_STATE_ATRMATCH;
                    }
                    s
                });
                Ok(Box::new(esc::GetStatusChangeReturn::new(
                    Code::Success,
                    states.collect(),
                )))
            }
            // USB, as every reader here may be.
            Call::GetDeviceTypeIdCall(_) => Ok(Box::new(esc::GetDeviceTypeIdReturn::new(
                Code::Success,
                0x20,
            ))),
            // No cache: the server reads the card again.
            Call::ReadCacheCall(_) => Err(Code::CacheItemNotFound),
            Call::WriteCacheCall(_) => done(),
            Call::ConnectCall(c) => {
                if self.cards.len() >= MAX_CARDS {
                    return Err(Code::NoMemory);
                }
                let (card, protocol) = service
                    .connect(
                        self.context,
                        &c.reader,
                        c.common.share_mode,
                        c.common.preferred_protocols.bits(),
                    )
                    .map_err(code)?;
                self.next = self.next.wrapping_add(1).max(1);
                let handle = ScardHandle::new(self.id, self.next);
                let reader = c.reader.clone();
                self.cards.insert(
                    handle,
                    Card {
                        card,
                        reader,
                        sent: 0,
                    },
                );
                Ok(Box::new(esc::ConnectReturn::new(
                    Code::Success,
                    handle,
                    CardProtocol::from_bits_retain(protocol),
                )))
            }
            Call::ReconnectCall(c) => {
                let card = self.card(c.handle)?.card;
                let protocols = c.preferred_protocols.bits();
                let protocol = service
                    .reconnect(card, c.share_mode, protocols, c.initialization)
                    .map_err(code)?;
                Ok(Box::new(esc::ReconnectReturn::new(
                    Code::Success,
                    CardProtocol::from_bits_retain(protocol),
                )))
            }
            Call::HCardAndDispositionCall(c) => {
                let card = self.card(c.handle)?.card;
                match io {
                    Io::BeginTransaction => service.begin(card),
                    Io::EndTransaction => service.end(card, c.disposition),
                    // A refused disposition (invalid value or parameter) leaves it open, still
                    // counted and reset at the end; closed, or gone with its reader, forgotten.
                    Io::Disconnect => {
                        let r = service.disconnect(card, c.disposition);
                        if !matches!(r, Err(0x8010_0011 | 0x8010_0004))
                            && let Some(gone) = self.cards.remove(&c.handle)
                            // Left (or ejected, which most readers cannot do): still powered.
                            && !matches!(c.disposition, scard::RESET_CARD | UNPOWER_CARD)
                            && gone.sent > 0
                        {
                            let _ = self.left.send(gone.reader);
                        }
                        r
                    }
                    _ => return Err(Code::UnsupportedFeature),
                }
                .map_err(code)?;
                done()
            }
            Call::TransmitCall(c) => {
                // May hold a PIN: wiped on every way out.
                let command = zeroize::Zeroizing::new(std::mem::take(&mut c.send_buffer));
                let open = self.card(c.handle)?;
                open.sent = open.sent.wrapping_add(1);
                let card = open.card;
                // The answer has to go somewhere: asking for its length alone would run the
                // command, and the next call would run it again.
                if c.recv_buffer_is_null {
                    return Err(Code::InvalidParameter);
                }
                let protocol = c.send_pci.protocol.bits();
                let room = c.recv_length as usize;
                let answer = service.transmit(card, protocol, &command, room);
                let pci = c.recv_pci.take().map(|_| esc::SCardIORequest {
                    protocol: CardProtocol::from_bits_retain(protocol),
                    extra_bytes_length: 0,
                    extra_bytes: Vec::new(),
                });
                Ok(Box::new(esc::TransmitReturn::new(
                    Code::Success,
                    pci,
                    answer.map_err(code)?,
                )))
            }
            Call::StatusCall(c) => {
                let s = service.status(self.card(c.handle)?.card).map_err(code)?;
                let (state, protocol) =
                    (state(s.state), CardProtocol::from_bits_retain(s.protocol));
                let mut atr = [0; 32];
                let n = s.atr.len().min(atr.len());
                atr[..n].copy_from_slice(&s.atr[..n]);
                let charset = charset(io);
                let size = encoded_multistring_len(&s.readers, charset) as u32;
                Ok(Box::new(
                    match room(
                        c.reader_names_is_null,
                        c.reader_length,
                        chars(size, charset),
                    ) {
                        Room::Fits => esc::StatusReturn::new(
                            Code::Success,
                            s.readers,
                            state,
                            protocol,
                            atr,
                            n as u32,
                            charset,
                        ),
                        Room::LengthOnly(result) => esc::StatusReturn::names_probe(
                            result, size, state, protocol, atr, n as u32, charset,
                        ),
                    },
                ))
            }
            Call::StateCall(c) => {
                let s = service.status(self.card(c.handle)?.card).map_err(code)?;
                let (state, protocol) =
                    (state(s.state), CardProtocol::from_bits_retain(s.protocol));
                let n = s.atr.len() as u32;
                Ok(Box::new(match room(c.atr_is_null, c.atr_length, n) {
                    Room::Fits => esc::StateReturn::new(Code::Success, state, protocol, s.atr),
                    Room::LengthOnly(result) => {
                        esc::StateReturn::atr_probe(result, state, protocol, n)
                    }
                }))
            }
            Call::GetAttribCall(c) => {
                let card = self.card(c.handle)?.card;
                let value = match c.attr_id {
                    // The reader's name in UTF-16, which only Windows gives.
                    FRIENDLY_NAME_W => {
                        let names = service.status(card).map_err(code)?.readers;
                        let name = names.first().map(String::as_str).unwrap_or_default();
                        let units = name.encode_utf16().chain([0]);
                        units.flat_map(u16::to_le_bytes).collect()
                    }
                    id => service.attribute(card, id).map_err(code)?,
                };
                let n = value.len() as u32;
                Ok(Box::new(match room(c.attr_is_null, c.attr_length, n) {
                    Room::Fits => esc::GetAttribReturn::new(Code::Success, value),
                    Room::LengthOnly(result) => esc::GetAttribReturn::attr_probe(result, n),
                }))
            }
            Call::GetTransmitCountCall(c) => {
                let sent = self.card(c.handle)?.sent;
                Ok(Box::new(esc::GetTransmitCountReturn::new(
                    Code::Success,
                    sent,
                )))
            }
            // Not passed here (`handle_scard_call`).
            _ => Err(Code::UnsupportedFeature),
        }
    }

    /// Resets the cards left open (a PIN entered is forgotten).
    fn close(&mut self) {
        for (_, c) in self.cards.drain() {
            let _ = self.service.disconnect(c.card, scard::RESET_CARD);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.close();
        self.service.release(self.context);
    }
}

/// `SCARD_STATE_CHANGED`.
const STATE_CHANGED: u32 = 2;
/// `SCARD_STATE_UNKNOWN`.
const STATE_UNKNOWN: u32 = 4;
/// `SCARD_ATTR_DEVICE_FRIENDLY_NAME_W`.
const FRIENDLY_NAME_W: u32 = 0x7FFF_0005;

fn is_any_reader(name: &str) -> bool {
    name.eq_ignore_ascii_case(ANY_READER)
}

/// Whether the card in a reader is the one a mask describes.
fn matches(state: &esc::ReaderStateCommonCall, m: &esc::LocateCardsAtrMask) -> bool {
    let n = m.atr_length as usize;
    n > 0
        && state.atr_length == m.atr_length
        && n <= m.atr.len()
        && (0..n).all(|i| state.atr[i] & m.mask[i] == m.atr[i] & m.mask[i])
}

/// How an answer of variable length goes back.
enum Room {
    Fits,
    /// Only its length: that was the question (`Success`), or the server's buffer is too small.
    LengthOnly(Code),
}

fn room(is_null: bool, length: u32, needed: u32) -> Room {
    match length {
        _ if is_null => Room::LengthOnly(Code::Success),
        0 => Room::LengthOnly(Code::Success),
        ANY_LENGTH => Room::Fits,
        n if n < needed => Room::LengthOnly(Code::InsufficientBuffer),
        _ => Room::Fits,
    }
}

fn names(list: Vec<String>, is_null: bool, length: u32, charset: CharacterSet) -> Output {
    let size = encoded_multistring_len(&list, charset) as u32;
    Box::new(match room(is_null, length, chars(size, charset)) {
        Room::Fits => esc::ListReadersReturn::new(Code::Success, list, charset),
        Room::LengthOnly(result) => esc::ListReadersReturn::probe(result, size, charset),
    })
}

fn chars(bytes: u32, charset: CharacterSet) -> u32 {
    match charset {
        CharacterSet::Unicode => bytes / 2,
        CharacterSet::Ansi => bytes,
    }
}

fn charset(io: Io) -> CharacterSet {
    match io {
        Io::ListReadersA | Io::ListReaderGroupsA | Io::StatusA => CharacterSet::Ansi,
        _ => CharacterSet::Unicode,
    }
}

fn state(n: u32) -> CardState {
    match n {
        1 => CardState::Absent,
        2 => CardState::Present,
        3 => CardState::Swallowed,
        4 => CardState::Powered,
        5 => CardState::Negotiable,
        6 => CardState::SpecificMode,
        _ => CardState::Unknown,
    }
}

/// A command that is not sent (it may hold a PIN).
fn wipe(call: &mut Call) {
    if let Call::TransmitCall(c) = call {
        c.send_buffer.zeroize();
    }
}

/// A PC/SC error as the protocol names it.
fn code(e: scard::Error) -> Code {
    const KNOWN: [Code; 34] = [
        Code::InternalError,
        Code::Cancelled,
        Code::InvalidHandle,
        Code::InvalidParameter,
        Code::NoMemory,
        Code::InsufficientBuffer,
        Code::UnknownReader,
        Code::Timeout,
        Code::SharingViolation,
        Code::NoSmartcard,
        Code::UnknownCard,
        Code::CantDispose,
        Code::ProtoMismatch,
        Code::NotReady,
        Code::InvalidValue,
        Code::SystemCancelled,
        Code::CommError,
        Code::InvalidAtr,
        Code::NotTransacted,
        Code::ReaderUnavailable,
        Code::Shutdown,
        Code::PciTooSmall,
        Code::ReaderUnsupported,
        Code::DuplicateReader,
        Code::CardUnsupported,
        Code::NoService,
        Code::ServiceStopped,
        Code::UnsupportedFeature,
        Code::NoReadersAvailable,
        Code::UnsupportedCard,
        Code::UnresponsiveCard,
        Code::UnpoweredCard,
        Code::ResetCard,
        Code::RemovedCard,
    ];
    KNOWN
        .into_iter()
        .find(|c| u32::from(*c) == e)
        .unwrap_or(Code::UnknownError)
}

#[cfg(test)]
mod tests {
    use crate::devices::SafeRdpdr;
    use ironrdp_rdpdr::pdu::efs::{DeviceIoRequest, MajorFunction, MinorFunction};
    use ironrdp_svc::SvcProcessor as _;
    use scard::Status;

    use super::*;

    const YUBIKEY: &str = "Yubico YubiKey OTP+FIDO+CCID";
    const ATR: [u8; 3] = [0x3B, 0xFD, 0x13];
    const PRESENT: u32 = 0x20;
    const EMPTY: u32 = 0x10;

    /// A reader whose card can be pulled out; writes down what is done with the card.
    #[derive(Default)]
    struct Fake {
        stopped: Mutex<bool>,
        empty: Mutex<bool>,
        /// The whole reader is pulled out.
        gone: Mutex<bool>,
        done: Mutex<Vec<String>>,
        /// Holds `begin` (another program has the card).
        busy: Mutex<()>,
        /// Another program holds the card: no new connection.
        taken: Mutex<bool>,
    }

    impl Fake {
        fn note(&self, what: impl Into<String>) {
            self.done.lock().unwrap().push(what.into());
        }
    }

    impl Service for Fake {
        fn establish(&self) -> scard::Result<scard::Context> {
            if *self.stopped.lock().unwrap() {
                return Err(0x8010_001D);
            }
            Ok(scard::Context::fake(1))
        }
        fn release(&self, _: scard::Context) {
            self.note("release");
        }
        fn readers(&self, _: scard::Context) -> scard::Result<Vec<String>> {
            Ok(match *self.gone.lock().unwrap() {
                true => vec!["Inny czytnik".into()],
                false => vec![YUBIKEY.into()],
            })
        }
        fn look(&self, _: scard::Context, readers: &mut [Reader]) -> scard::Result<()> {
            let now = if *self.empty.lock().unwrap() {
                EMPTY
            } else {
                PRESENT
            };
            let mut changed = false;
            for r in readers {
                if !self.readers(scard::Context::fake(1))?.contains(&r.name) {
                    return Err(scard::UNKNOWN_READER);
                }
                let differs = r.current & !STATE_CHANGED != now;
                changed |= differs;
                r.event = now | if differs { STATE_CHANGED } else { 0 };
                r.atr = if now == PRESENT { ATR.into() } else { vec![] };
            }
            if changed { Ok(()) } else { Err(scard::TIMEOUT) }
        }
        fn connect(
            &self,
            _: scard::Context,
            reader: &str,
            _: u32,
            _: u32,
        ) -> scard::Result<(scard::Card, u32)> {
            assert_eq!(reader, YUBIKEY);
            if *self.empty.lock().unwrap() {
                self.note("connect to no card");
                return Err(0x8010_000C);
            }
            if *self.taken.lock().unwrap() {
                self.note("connect refused");
                return Err(0x8010_000B);
            }
            self.note("connect");
            Ok((scard::Card::fake(7), 2))
        }
        fn reconnect(&self, _: scard::Card, _: u32, _: u32, _: u32) -> scard::Result<u32> {
            Ok(2)
        }
        fn disconnect(&self, _: scard::Card, how: u32) -> scard::Result<()> {
            // As pcsc-lite: an unknown disposition leaves the card open.
            if how > 3 {
                return Err(0x8010_0011);
            }
            self.note(format!("disconnect {how}"));
            Ok(())
        }
        fn begin(&self, _: scard::Card) -> scard::Result<()> {
            drop(self.busy.lock().unwrap());
            Ok(())
        }
        fn end(&self, _: scard::Card, _: u32) -> scard::Result<()> {
            Ok(())
        }
        fn transmit(
            &self,
            _: scard::Card,
            protocol: u32,
            command: &[u8],
            room: usize,
        ) -> scard::Result<Vec<u8>> {
            assert_eq!(protocol, 2);
            self.note(format!("transmit {command:02x?}"));
            if room < 2 {
                return Err(scard::INSUFFICIENT_BUFFER);
            }
            Ok(vec![0x90, 0x00])
        }
        fn status(&self, _: scard::Card) -> scard::Result<Status> {
            Ok(Status {
                readers: vec![YUBIKEY.into()],
                state: 6,
                protocol: 2,
                atr: ATR.into(),
            })
        }
        fn attribute(&self, _: scard::Card, _: u32) -> scard::Result<Vec<u8>> {
            Ok(b"Yubico\0".into())
        }
    }

    fn cards() -> (Arc<Fake>, Cards) {
        let fake = Arc::new(Fake::default());
        let cards = Cards::new(fake.clone(), Arc::default(), Arc::default());
        (fake, cards)
    }

    fn req(io: Io) -> Req {
        DeviceControlRequest {
            header: DeviceIoRequest {
                device_id: 1,
                file_id: 1,
                completion_id: 9,
                major_function: MajorFunction::DeviceControl,
                minor_function: MinorFunction::from(0),
            },
            output_buffer_length: 2048,
            input_buffer_length: 0,
            io_control_code: io,
        }
    }

    /// The next answer: its return code and what follows it.
    fn reply(cards: &mut Cards) -> (u32, Vec<u8>) {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let mut got = cards.poll_deferred_messages().unwrap();
            assert!(got.len() <= 1, "one call, one answer");
            if let Some(m) = got.pop() {
                return parse(&m.encode_unframed_pdu().unwrap());
            }
            assert!(Instant::now() < until, "no answer");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// RDPDR header, device, completion, status, length (20 bytes), then RPC headers (16).
    fn parse(pdu: &[u8]) -> (u32, Vec<u8>) {
        assert_eq!(pdu[..4], *b"rDCI");
        assert_eq!(pdu[8..16], [9, 0, 0, 0, 0, 0, 0, 0], "our call, succeeded");
        let code = u32::from_le_bytes(pdu[36..40].try_into().unwrap());
        (code, pdu[40..].to_vec())
    }

    fn ask(cards: &mut Cards, io: Io, call: Call) -> (u32, Vec<u8>) {
        assert!(cards.handle_scard_call(req(io), call).unwrap().is_empty());
        reply(cards)
    }

    fn open(cards: &mut Cards) -> ScardContext {
        let call = Call::EstablishContextCall(esc::EstablishContextCall {
            scope: esc::Scope::System,
        });
        let (code, rest) = ask(cards, Io::EstablishContext, call);
        assert_eq!(code, 0);
        ScardContext::from_opaque(&rest[12..16]).unwrap()
    }

    fn connect(cards: &mut Cards, context: ScardContext) -> ScardHandle {
        let call = Call::ConnectCall(esc::ConnectCall {
            reader: YUBIKEY.into(),
            common: esc::ConnectCommon {
                context,
                share_mode: 2,
                preferred_protocols: CardProtocol::SCARD_PROTOCOL_TX,
            },
        });
        let (code, rest) = ask(cards, Io::ConnectW, call);
        assert_eq!(code, 0);
        ScardHandle::from_opaque(context, &rest[rest.len() - 4..]).unwrap()
    }

    fn transmit(handle: ScardHandle, length: u32) -> Call {
        Call::TransmitCall(esc::TransmitCall {
            handle,
            send_pci: esc::SCardIORequest {
                protocol: CardProtocol::SCARD_PROTOCOL_T1,
                extra_bytes_length: 0,
                extra_bytes: Vec::new(),
            },
            send_length: 4,
            send_buffer: vec![0, 0xA4, 4, 0],
            recv_pci: None,
            recv_buffer_is_null: length == 0,
            recv_length: length,
        })
    }

    fn wait(context: ScardContext, reader: &str, current: u32, timeout: u32) -> Call {
        Call::GetStatusChangeCall(esc::GetStatusChangeCall {
            context,
            timeout,
            states_ptr_length: 1,
            states_ptr: 1,
            states_length: 1,
            states: vec![esc::ReaderState {
                reader: reader.into(),
                common: esc::ReaderStateCommonCall {
                    current_state: CardStateFlags::from_bits_retain(current),
                    event_state: CardStateFlags::empty(),
                    atr_length: 0,
                    atr: [0; 36],
                },
            }],
        })
    }

    fn context_call(context: ScardContext) -> Call {
        Call::ContextCall(esc::ContextCall { context })
    }

    /// State and ATR of the only reader in an answer to a wait.
    fn seen(rest: &[u8]) -> (u32, Vec<u8>) {
        let s = &rest[12..];
        let n = s[8] as usize;
        (
            u32::from_le_bytes(s[4..8].try_into().unwrap()),
            s[12..12 + n].to_vec(),
        )
    }

    #[test]
    fn a_command_reaches_the_card_and_its_answer_goes_back() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        let (code, rest) = ask(&mut cards, Io::Transmit, transmit(handle, 258));
        assert_eq!(code, 0);
        assert!(rest.windows(2).any(|w| w == [0x90, 0x00]));
        // Without room for an answer the command is not run at all.
        let (code, _) = ask(&mut cards, Io::Transmit, transmit(handle, 0));
        assert_eq!(code, u32::from(Code::InvalidParameter));
        let sent = fake.done.lock().unwrap().clone();
        assert_eq!(sent, ["connect", "transmit [00, a4, 04, 00]"]);
    }

    #[test]
    fn a_locked_file_resets_the_cards_and_refuses_calls() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        // A wait with nothing to report yet: it is answered when the cards are let go.
        let waiting = wait(context, YUBIKEY, PRESENT, u32::MAX);
        cards
            .handle_scard_call(req(Io::GetStatusChangeW), waiting)
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        cards.locked.store(true, Ordering::Release);
        cards.lock();
        assert_eq!(reply(&mut cards).0, u32::from(Code::Cancelled));
        let (code, _) = ask(&mut cards, Io::Transmit, transmit(handle, 258));
        assert_eq!(code, u32::from(Code::NoService));
        drop(cards);
        let done = fake.done.lock().unwrap().clone();
        assert!(
            done.iter().any(|d| d.starts_with("disconnect")),
            "reset: {done:?}"
        );
        assert!(!done.iter().any(|d| d.starts_with("transmit")), "{done:?}");
    }

    fn begin(handle: ScardHandle, disposition: u32) -> Call {
        Call::HCardAndDispositionCall(esc::HCardAndDispositionCall {
            handle,
            disposition,
        })
    }

    fn eventually(fake: &Fake, what: &str) {
        let until = Instant::now() + Duration::from_secs(5);
        while !fake.done.lock().unwrap().iter().any(|d| d == what) {
            assert!(Instant::now() < until, "no {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_call_queued_before_the_lock_is_not_run() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        let busy = fake.busy.lock().unwrap();
        cards
            .handle_scard_call(req(Io::BeginTransaction), begin(handle, 0))
            .unwrap();
        cards
            .handle_scard_call(req(Io::Transmit), transmit(handle, 258))
            .unwrap();
        // Locked and unlocked while the call before it still waits for the card.
        cards.lock();
        drop(busy);
        eventually(&fake, "disconnect 1");
        let done = fake.done.lock().unwrap().clone();
        assert!(!done.iter().any(|d| d.starts_with("transmit")), "{done:?}");
    }

    #[test]
    fn a_locked_file_resets_the_cards_without_the_session_loop() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        connect(&mut cards, context);
        cards.locked.store(true, Ordering::Release);
        eventually(&fake, "disconnect 1");
    }

    #[test]
    fn a_card_left_after_use_is_reset_on_lock_and_at_the_end() {
        // Left, and ejected.
        for (lock, how) in [(true, 0), (false, 0), (true, 3)] {
            let (fake, mut cards) = cards();
            let context = open(&mut cards);
            let handle = connect(&mut cards, context);
            ask(&mut cards, Io::Transmit, transmit(handle, 258));
            ask(&mut cards, Io::Disconnect, begin(handle, how));
            ask(&mut cards, Io::ReleaseContext, context_call(context));
            assert!(!fake.done.lock().unwrap().contains(&"disconnect 1".into()));
            if lock {
                cards.locked.store(true, Ordering::Release);
                eventually(&fake, "disconnect 1");
            } else {
                drop(cards);
                assert!(fake.done.lock().unwrap().contains(&"disconnect 1".into()));
            }
        }
    }

    #[test]
    fn a_reset_that_failed_is_tried_again() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        ask(&mut cards, Io::Transmit, transmit(handle, 258));
        ask(&mut cards, Io::Disconnect, begin(handle, 0));
        *fake.taken.lock().unwrap() = true;
        cards.locked.store(true, Ordering::Release);
        eventually(&fake, "connect refused");
        *fake.taken.lock().unwrap() = false;
        eventually(&fake, "disconnect 1");
    }

    #[test]
    fn a_card_pulled_out_is_not_tried_again() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        ask(&mut cards, Io::Transmit, transmit(handle, 258));
        ask(&mut cards, Io::Disconnect, begin(handle, 0));
        *fake.empty.lock().unwrap() = true;
        cards.locked.store(true, Ordering::Release);
        eventually(&fake, "connect to no card");
        std::thread::sleep(LOOK_EVERY * 3);
        let done = fake.done.lock().unwrap();
        let tries = done.iter().filter(|d| *d == "connect to no card");
        assert_eq!(tries.count(), 1);
    }

    #[test]
    fn a_reader_that_is_gone_is_not_tried_again() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        ask(&mut cards, Io::Transmit, transmit(handle, 258));
        ask(&mut cards, Io::Disconnect, begin(handle, 0));
        *fake.taken.lock().unwrap() = true;
        cards.locked.store(true, Ordering::Release);
        eventually(&fake, "connect refused");
        *fake.gone.lock().unwrap() = true;
        let tries = || {
            let done = fake.done.lock().unwrap();
            done.iter().filter(|d| *d == "connect refused").count()
        };
        std::thread::sleep(LOOK_EVERY * 3);
        let before = tries();
        std::thread::sleep(LOOK_EVERY * 3);
        assert_eq!(tries(), before);
    }

    #[test]
    fn a_reset_that_failed_is_tried_again_at_the_end() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        ask(&mut cards, Io::Transmit, transmit(handle, 258));
        ask(&mut cards, Io::Disconnect, begin(handle, 0));
        ask(&mut cards, Io::ReleaseContext, context_call(context));
        *fake.taken.lock().unwrap() = true;
        let other = Arc::clone(&fake);
        let free = std::thread::spawn(move || {
            eventually(&other, "connect refused");
            *other.taken.lock().unwrap() = false;
        });
        drop(cards);
        free.join().unwrap();
        assert!(fake.done.lock().unwrap().contains(&"disconnect 1".into()));
    }

    #[test]
    fn too_long_names_and_commands_are_not_queued() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        let long = "x".repeat(MAX_NAME + 1);
        let (code, _) = ask(
            &mut cards,
            Io::GetStatusChangeW,
            wait(context, &long, 0, u32::MAX),
        );
        assert_eq!(code, u32::from(Code::InvalidParameter));
        let mut huge = transmit(handle, 258);
        if let Call::TransmitCall(c) = &mut huge {
            c.send_buffer = vec![0; scard::MAX_APDU + 1];
        }
        let (code, _) = ask(&mut cards, Io::Transmit, huge);
        assert_eq!(code, u32::from(Code::InvalidParameter));
        assert_eq!(*fake.done.lock().unwrap(), ["connect"]);
    }

    #[test]
    fn a_wait_for_pcsc_is_answered_only_after_the_unlock() {
        let (_, mut cards) = cards();
        cards.locked.store(true, Ordering::Release);
        let event = Call::AccessStartedEventCall(esc::ScardAccessStartedEventCall);
        cards
            .handle_scard_call(req(Io::AccessStartedEvent), event)
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(cards.poll_deferred_messages().unwrap().is_empty());
        cards.locked.store(false, Ordering::Release);
        assert_eq!(reply(&mut cards).0, 0);
    }

    #[test]
    fn cards_left_open_are_reset_when_the_session_ends() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        connect(&mut cards, context);
        drop(cards);
        // Already done: the process may end at once.
        let done = fake.done.lock().unwrap().clone();
        assert_eq!(done, ["connect", "disconnect 1", "release"]);
    }

    #[test]
    fn handles_of_others_and_dangerous_calls_are_refused() {
        let (fake, mut cards) = cards();
        let invalid = u32::from(Code::InvalidHandle);
        let unknown = ScardContext::new(77);
        let (code, _) = ask(&mut cards, Io::IsValidContext, context_call(unknown));
        assert_eq!(code, invalid);
        let (a, b) = (open(&mut cards), open(&mut cards));
        let card = connect(&mut cards, a);
        // A card of context `a` named as one of `b`.
        let stolen = ScardHandle::from_opaque(b, card.as_bytes()).unwrap();
        let (code, _) = ask(&mut cards, Io::Transmit, transmit(stolen, 258));
        assert_eq!(code, invalid);
        let control = Call::ControlCall(esc::ControlCall {
            handle: card,
            control_code: 1,
            in_buffer: Vec::new(),
            out_buffer_is_null: false,
            out_buffer_size: 10,
        });
        let (code, _) = ask(&mut cards, Io::Control, control);
        assert_eq!(code, u32::from(Code::UnsupportedFeature));
        assert_eq!(*fake.done.lock().unwrap(), ["connect"]);
        // Closed: gone with its cards.
        assert_eq!(ask(&mut cards, Io::ReleaseContext, context_call(a)).0, 0);
        let (code, _) = ask(&mut cards, Io::Transmit, transmit(card, 258));
        assert_eq!(code, invalid);
    }

    #[test]
    fn a_wait_ends_with_the_change_the_time_or_a_cancel() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        // What is there now differs from "unaware": answered at once, with the card's ATR.
        let first = wait(context, YUBIKEY, 0, u32::MAX);
        let (code, rest) = ask(&mut cards, Io::GetStatusChangeW, first);
        assert_eq!((code, seen(&rest)), (0, (PRESENT | 2, ATR.to_vec())));
        // Nothing changes: the time given passes.
        let timed = wait(context, YUBIKEY, PRESENT, 1);
        let (code, _) = ask(&mut cards, Io::GetStatusChangeW, timed);
        assert_eq!(code, u32::from(Code::Timeout));
        // The card is pulled out while the server waits; the context stays usable meanwhile.
        let long = wait(context, YUBIKEY, PRESENT, u32::MAX);
        cards
            .handle_scard_call(req(Io::GetStatusChangeW), long)
            .unwrap();
        let (code, _) = ask(&mut cards, Io::IsValidContext, context_call(context));
        assert_eq!(code, 0);
        *fake.empty.lock().unwrap() = true;
        let (code, rest) = reply(&mut cards);
        assert_eq!((code, seen(&rest)), (0, (EMPTY | 2, vec![])));
        // A new reader is asked about with a name of its own; one is known, so this waits.
        let any = wait(context, ANY_READER, 1 << 16, u32::MAX);
        cards
            .handle_scard_call(req(Io::GetStatusChangeW), any)
            .unwrap();
        cards
            .handle_scard_call(req(Io::Cancel), context_call(context))
            .unwrap();
        let mut codes = [reply_one(&mut cards), reply_one(&mut cards)];
        codes.sort_unstable();
        assert_eq!(codes, [0, u32::from(Code::Cancelled)]);
    }

    #[test]
    fn a_reader_pulled_out_during_a_wait_is_reported_not_an_error() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let long = wait(context, YUBIKEY, PRESENT, u32::MAX);
        cards
            .handle_scard_call(req(Io::GetStatusChangeW), long)
            .unwrap();
        *fake.gone.lock().unwrap() = true;
        let (code, rest) = reply(&mut cards);
        assert_eq!((code, seen(&rest)), (0, (STATE_UNKNOWN | 2, vec![])));
        // Known to be gone, and another reader still there: nothing new until the time is up.
        let mut both = wait(context, YUBIKEY, STATE_UNKNOWN, 1);
        if let Call::GetStatusChangeCall(c) = &mut both {
            let mut other = c.states[0].clone();
            other.reader = "Inny czytnik".into();
            other.common.current_state = CardStateFlags::from_bits_retain(PRESENT);
            c.states.push(other);
        }
        let (code, _) = ask(&mut cards, Io::GetStatusChangeW, both);
        assert_eq!(code, u32::from(Code::Timeout));
    }

    /// As [`reply`], when two answers may be ready together: puts the others back.
    fn reply_one(cards: &mut Cards) -> u32 {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let mut got = cards.replies.take();
            if !got.is_empty() {
                let first = got.remove(0);
                cards.replies.queue.lock().unwrap().splice(..0, got);
                return parse(&first.encode_unframed_pdu().unwrap()).0;
            }
            assert!(Instant::now() < until, "no answer");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_server_cannot_open_contexts_or_queue_calls_without_end() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let card = connect(&mut cards, context);
        for _ in 1..MAX_CONTEXTS {
            open(&mut cards);
        }
        let more = Call::EstablishContextCall(esc::EstablishContextCall {
            scope: esc::Scope::System,
        });
        let (code, _) = ask(&mut cards, Io::EstablishContext, more);
        assert_eq!(code, u32::from(Code::NoMemory));
        // Another program has the card: calls on this context wait, up to a limit.
        let busy = fake.busy.lock().unwrap();
        let begin = || {
            Call::HCardAndDispositionCall(esc::HCardAndDispositionCall {
                handle: card,
                disposition: 0,
            })
        };
        for _ in 0..MAX_CALLS * 3 {
            cards
                .handle_scard_call(req(Io::BeginTransaction), begin())
                .unwrap();
        }
        assert_eq!(reply_one(&mut cards), u32::from(Code::ServerTooBusy));
        drop(busy);
    }

    #[test]
    fn contexts_closed_while_they_wait_still_count() {
        let (fake, mut cards) = cards();
        let busy = fake.busy.lock().unwrap();
        let establish = || {
            Call::EstablishContextCall(esc::EstablishContextCall {
                scope: esc::Scope::System,
            })
        };
        for _ in 0..MAX_CONTEXTS {
            let context = open(&mut cards);
            let handle = connect(&mut cards, context);
            let begin = Call::HCardAndDispositionCall(esc::HCardAndDispositionCall {
                handle,
                disposition: 0,
            });
            cards
                .handle_scard_call(req(Io::BeginTransaction), begin)
                .unwrap();
            cards
                .handle_scard_call(req(Io::ReleaseContext), context_call(context))
                .unwrap();
        }
        assert!(cards.contexts.is_empty());
        let (code, _) = ask(&mut cards, Io::EstablishContext, establish());
        assert_eq!(code, u32::from(Code::NoMemory));
        // Starting the channel over does not help either.
        cards.reset().unwrap();
        let (code, _) = ask(&mut cards, Io::EstablishContext, establish());
        assert_eq!(code, u32::from(Code::NoMemory));
        drop(busy);
    }

    #[test]
    fn a_card_the_server_could_not_close_is_still_reset_at_the_end() {
        let (fake, mut cards) = cards();
        let context = open(&mut cards);
        let handle = connect(&mut cards, context);
        let close = |disposition| {
            Call::HCardAndDispositionCall(esc::HCardAndDispositionCall {
                handle,
                disposition,
            })
        };
        let (code, _) = ask(&mut cards, Io::Disconnect, close(7));
        assert_ne!(code, 0);
        drop(cards);
        let done = fake.done.lock().unwrap().clone();
        assert_eq!(done, ["connect", "disconnect 1", "release"]);
    }

    #[test]
    fn looking_for_cards_by_atr_is_limited_as_waiting_is() {
        let (_fake, mut cards) = cards();
        let context = open(&mut cards);
        let mask = esc::LocateCardsAtrMask {
            atr_length: 0,
            atr: [0; 36],
            mask: [0; 36],
        };
        let look = |states: usize, masks: usize| {
            let Call::GetStatusChangeCall(c) = wait(context, YUBIKEY, 0, 0) else {
                unreachable!()
            };
            Call::LocateCardsByAtrCall(esc::LocateCardsByAtrCall {
                context,
                atr_masks_ptr_length: 1,
                atr_masks_ptr: 1,
                atr_masks_length: masks as u32,
                atr_masks: vec![mask.clone(); masks],
                states_ptr_length: 1,
                states_ptr: 1,
                states_length: states as u32,
                states: vec![c.states[0].clone(); states],
            })
        };
        let (code, _) = ask(
            &mut cards,
            Io::LocateCardsByAtrW,
            look(MAX_READERS, MAX_ATR_MASKS),
        );
        assert_eq!(code, 0);
        let refused = u32::from(Code::InvalidParameter);
        let (code, _) = ask(&mut cards, Io::LocateCardsByAtrW, look(MAX_READERS + 1, 1));
        assert_eq!(code, refused);
        let (code, _) = ask(
            &mut cards,
            Io::LocateCardsByAtrW,
            look(1, MAX_ATR_MASKS + 1),
        );
        assert_eq!(code, refused);
    }

    #[test]
    fn one_call_cannot_ask_about_readers_without_end() {
        let (_fake, mut cards) = cards();
        let context = open(&mut cards);
        let many = |n| {
            let mut call = wait(context, ANY_READER, 0, 0);
            if let Call::GetStatusChangeCall(c) = &mut call {
                c.states = vec![c.states[0].clone(); n];
            }
            call
        };
        let (code, _) = ask(&mut cards, Io::GetStatusChangeW, many(MAX_READERS));
        assert_eq!(code, 0);
        let (code, _) = ask(&mut cards, Io::GetStatusChangeW, many(MAX_READERS + 1));
        assert_eq!(code, u32::from(Code::InvalidParameter));
    }

    #[test]
    fn the_server_is_told_when_the_service_starts() {
        let (fake, mut cards) = cards();
        *fake.stopped.lock().unwrap() = true;
        let event = Call::AccessStartedEventCall(esc::ScardAccessStartedEventCall);
        cards
            .handle_scard_call(req(Io::AccessStartedEvent), event)
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(cards.poll_deferred_messages().unwrap().is_empty());
        let call = Call::EstablishContextCall(esc::EstablishContextCall {
            scope: esc::Scope::System,
        });
        let (code, _) = ask(&mut cards, Io::EstablishContext, call);
        assert_eq!(code, u32::from(Code::NoService));
        *fake.stopped.lock().unwrap() = false;
        assert_eq!(reply(&mut cards).0, 0);
    }

    #[test]
    fn answers_for_a_channel_started_over_are_dropped() {
        let (_fake, mut cards) = cards();
        let context = open(&mut cards);
        let long = wait(context, YUBIKEY, PRESENT, 300);
        cards
            .handle_scard_call(req(Io::GetStatusChangeW), long)
            .unwrap();
        cards.reset().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(cards.poll_deferred_messages().unwrap().is_empty());
    }

    #[test]
    fn lengths_are_answered_as_windows_does() {
        assert!(matches!(room(true, 9, 5), Room::LengthOnly(Code::Success)));
        assert!(matches!(room(false, 0, 5), Room::LengthOnly(Code::Success)));
        let small = room(false, 4, 5);
        assert!(matches!(small, Room::LengthOnly(Code::InsufficientBuffer)));
        assert!(matches!(room(false, 5, 5), Room::Fits));
        assert!(matches!(room(false, ANY_LENGTH, 5), Room::Fits));
        assert_eq!(code(0x8010_0069), Code::RemovedCard);
        assert_eq!(code(6), Code::UnknownError);
    }

    /// A host with sound and without smart cards: the server gets its answers and no device,
    /// also after someone logs on.
    #[test]
    fn without_cards_the_channel_offers_no_device() {
        let mut channel = SafeRdpdr::empty();
        let version: &[u8] = &[1, 0, 12, 0, 4, 0, 0, 0];
        let smart_cards: &[u8] = &[1, 0, 0, 0, 5, 0, 8, 0, 1, 0, 0, 0];
        let mut sent = Vec::new();
        for (id, body) in [
            (b"nI", version),
            (b"PS", smart_cards),
            (b"CC", version),
            (b"LU", &[]),
        ] {
            for m in channel.process(&[b"rD", &id[..], body].concat()).unwrap() {
                sent.push(m.encode_unframed_pdu().unwrap());
            }
        }
        assert!(sent.len() >= 3, "the server is answered");
        for m in sent.iter().filter(|m| m[..4] == *b"rDAD") {
            assert_eq!(m[4..8], [0; 4], "no devices");
        }
        // The server asking for a smart card gets a refusal at most, never an error.
        channel.process(b"rDRI").unwrap();
    }

    /// The bytes a Windows server sends, through the library, up to the list of readers.
    #[test]
    fn the_channel_offers_the_device_and_answers_calls_from_the_wire() {
        let fake = Arc::new(Fake::default());
        let mut channel = SafeRdpdr::new(
            Some(Cards::new(fake, Arc::default(), Arc::default())),
            None,
            None,
        );
        let send = |channel: &mut SafeRdpdr, id: &[u8; 2], body: &[&[u8]]| {
            let pdu = [b"rD", &id[..], &body.concat()].concat();
            channel.process(&pdu).unwrap()
        };
        // Server announce: version 1.12, client id 4.
        let version: &[u8] = &[1, 0, 12, 0, 4, 0, 0, 0];
        assert_eq!(send(&mut channel, b"nI", &[version]).len(), 2);
        // Capabilities: one, smart cards.
        let smart_cards: &[u8] = &[1, 0, 0, 0, 5, 0, 8, 0, 1, 0, 0, 0];
        assert_eq!(send(&mut channel, b"PS", &[smart_cards]).len(), 1);
        // Client id confirmed: the devices are announced, smart cards before anyone logs on.
        let devices = send(&mut channel, b"CC", &[version]);
        let devices = devices[0].encode_unframed_pdu().unwrap();
        assert_eq!(devices[..12], *b"rDAD\x01\0\0\0\x20\0\0\0");

        let call = |io: u32, body: &[u8]| {
            let mut input = vec![1, 0x10, 8, 0, 0xCC, 0xCC, 0xCC, 0xCC];
            input.extend((body.len() as u32).to_le_bytes());
            input.extend([0; 4]);
            input.extend(body);
            let words = [1, 1, 9, 0x0E, 0, 2048, input.len() as u32, io];
            let mut irp: Vec<u8> = words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect();
            irp.extend([0; 20]);
            irp.extend(input);
            irp
        };
        let answer = |channel: &mut SafeRdpdr| {
            let cards = channel.cards().unwrap();
            reply(cards)
        };
        assert!(send(&mut channel, b"RI", &[&call(0x0009_0014, &[2, 0, 0, 0])]).is_empty());
        let (code, rest) = answer(&mut channel);
        assert_eq!(code, 0);
        let id = &rest[12..16];
        // ListReadersW: the context, no groups, a buffer as long as needed.
        let mut body = vec![4, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        body.extend([0xFF; 4]);
        body.extend([4, 0, 0, 0]);
        body.extend(id);
        send(&mut channel, b"RI", &[&call(0x0009_002C, &body)]);
        let (code, rest) = answer(&mut channel);
        assert_eq!(code, 0);
        let name: Vec<u8> = YUBIKEY.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(rest.windows(name.len()).any(|w| w == name));
        // Garbage costs only itself.
        assert!(send(&mut channel, b"RI", &[&[1, 2, 3]]).is_empty());
    }
}
