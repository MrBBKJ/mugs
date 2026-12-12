//! This computer's smart cards through the system's PC/SC service: WinSCard on Windows, the
//! PCSC framework on macOS, pcsc-lite on Linux. The values in [`Service`] are those of Windows
//! (and so of the RDP protocol); what the other two number differently is translated here.

use std::sync::Arc;

/// A PC/SC error code (`SCARD_E_…`, the same numbers on every system).
pub type Error = u32;
pub type Result<T> = std::result::Result<T, Error>;

pub const INVALID_PARAMETER: Error = 0x8010_0004;
pub const INSUFFICIENT_BUFFER: Error = 0x8010_0008;
pub const UNKNOWN_READER: Error = 0x8010_0009;
pub const TIMEOUT: Error = 0x8010_000A;
pub const NO_READERS: Error = 0x8010_002E;

/// Longest command or answer: an extended APDU (pcsc-lite's `MAX_BUFFER_SIZE_EXTENDED`).
pub const MAX_APDU: usize = 65_548;

/// Let go of a card and reset it, which also forgets a PIN entered on it.
pub const RESET_CARD: u32 = 1;

/// T=0 and T=1.
const PROTOCOL_ANY: u32 = 3;
const PROTOCOL_RAW: u32 = 0x0001_0000;
const PROTOCOL_DEFAULT: u32 = 0x8000_0000;

/// A connection to the service. A closed one is refused by PC/SC, which checks every handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context(native::Handle);

/// A card connected to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Card(native::Handle);

impl Context {
    /// For a [`Service`] of tests; PC/SC would refuse it.
    pub fn fake(n: u16) -> Self {
        Self(n.into())
    }
}

impl Card {
    /// For a [`Service`] of tests; PC/SC would refuse it.
    pub fn fake(n: u16) -> Self {
        Self(n.into())
    }
}

/// A reader to look at: what the asker knows (`current`) and what is there now (`event`,
/// `atr`), both `SCARD_STATE_…`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reader {
    pub name: String,
    pub current: u32,
    pub event: u32,
    pub atr: Vec<u8>,
}

/// What [`Service::status`] says about a card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub readers: Vec<String>,
    /// 0 (unknown) to 6 (ready).
    pub state: u32,
    pub protocol: u32,
    pub atr: Vec<u8>,
}

/// The calls the RDP process passes on. Any thread; a call may wait for the card.
pub trait Service: Send + Sync {
    fn establish(&self) -> Result<Context>;
    fn release(&self, context: Context);
    /// Names of the readers connected now (none: an empty list).
    fn readers(&self, context: Context) -> Result<Vec<String>>;
    /// Fills `event` and `atr` at once, without waiting; `Err(TIMEOUT)`: all as in `current`.
    fn look(&self, context: Context, readers: &mut [Reader]) -> Result<()>;
    /// The card and the protocol agreed on.
    fn connect(
        &self,
        context: Context,
        reader: &str,
        share: u32,
        protocols: u32,
    ) -> Result<(Card, u32)>;
    fn reconnect(&self, card: Card, share: u32, protocols: u32, how: u32) -> Result<u32>;
    fn disconnect(&self, card: Card, how: u32) -> Result<()>;
    /// Waits until no other program is in the middle of something with the card.
    fn begin(&self, card: Card) -> Result<()>;
    fn end(&self, card: Card, how: u32) -> Result<()>;
    /// Sends a command; the card's answer, at most `room` bytes.
    fn transmit(&self, card: Card, protocol: u32, command: &[u8], room: usize) -> Result<Vec<u8>>;
    fn status(&self, card: Card) -> Result<Status>;
    fn attribute(&self, card: Card, id: u32) -> Result<Vec<u8>>;
}

/// The system's service; `None`: this system has none (a Linux without pcsc-lite).
pub fn open() -> Option<Arc<dyn Service>> {
    Some(Arc::new(native::Native::load()?))
}

/// The system calls. `as` between the number types: their widths differ between systems.
#[allow(clippy::unnecessary_cast)]
mod native {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use libloading::Library;

    use super::*;

    #[cfg(target_os = "linux")]
    mod types {
        pub type Dword = std::ffi::c_ulong;
        pub type Long = std::ffi::c_long;
        pub type Handle = std::ffi::c_long;
    }
    #[cfg(target_os = "macos")]
    mod types {
        pub type Dword = u32;
        pub type Long = i32;
        pub type Handle = i32;
    }
    #[cfg(windows)]
    mod types {
        pub type Dword = u32;
        pub type Long = i32;
        pub type Handle = usize;
    }
    pub use types::Handle;
    use types::{Dword, Long};

    /// Reader names: UTF-16 on Windows, UTF-8 elsewhere.
    #[cfg(windows)]
    type Char = u16;
    #[cfg(not(windows))]
    type Char = u8;

    /// Room for an ATR in [`State`].
    const ATR: usize = if cfg!(windows) { 36 } else { 33 };

    /// `SCARD_READERSTATE`.
    #[cfg_attr(target_os = "macos", repr(C, packed))]
    #[cfg_attr(not(target_os = "macos"), repr(C))]
    #[derive(Clone, Copy)]
    struct State {
        reader: *const Char,
        user: *mut c_void,
        current: Dword,
        event: Dword,
        atr_len: Dword,
        atr: [u8; ATR],
    }

    /// `SCARD_IO_REQUEST`.
    #[repr(C)]
    struct Pci {
        protocol: Dword,
        length: Dword,
    }

    /// The calls that take or give a name have a UTF-16 version on Windows.
    const NAMES: &str = if cfg!(windows) { "W\0" } else { "\0" };

    macro_rules! api {
        ($($field:ident = $name:literal $end:expr, ($($arg:ty),*);)*) => {
            struct Api {
                $($field: unsafe extern "system" fn($($arg),*) -> Long,)*
                /// Keeps the functions above loaded.
                _library: Library,
            }

            impl Api {
                /// # Safety
                /// `library` must be the system's PC/SC library.
                unsafe fn new(library: Library) -> Option<Self> {
                    // SAFETY: the signatures are those of winscard.h on this system.
                    unsafe {
                        Some(Self {
                            $($field: *library.get([$name, $end].concat().as_bytes()).ok()?,)*
                            _library: library,
                        })
                    }
                }
            }
        };
    }

    api! {
        establish = "SCardEstablishContext" "\0", (Dword, *const c_void, *const c_void, *mut Handle);
        release = "SCardReleaseContext" "\0", (Handle);
        readers = "SCardListReaders" NAMES, (Handle, *const Char, *mut Char, *mut Dword);
        look = "SCardGetStatusChange" NAMES, (Handle, Dword, *mut State, Dword);
        connect = "SCardConnect" NAMES, (Handle, *const Char, Dword, Dword, *mut Handle, *mut Dword);
        reconnect = "SCardReconnect" "\0", (Handle, Dword, Dword, Dword, *mut Dword);
        disconnect = "SCardDisconnect" "\0", (Handle, Dword);
        begin = "SCardBeginTransaction" "\0", (Handle);
        end = "SCardEndTransaction" "\0", (Handle, Dword);
        transmit = "SCardTransmit" "\0", (Handle, *const Pci, *const u8, Dword, *mut Pci, *mut u8, *mut Dword);
        status = "SCardStatus" NAMES, (Handle, *mut Char, *mut Dword, *mut Dword, *mut Dword, *mut u8, *mut Dword);
        attribute = "SCardGetAttrib" "\0", (Handle, Dword, *mut u8, *mut Dword);
    }

    pub struct Native(Api);

    impl Native {
        pub fn load() -> Option<Self> {
            // SAFETY: the system's own library, at a place only the system writes to.
            #[cfg(windows)]
            let library = unsafe {
                use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library};
                Library::load_with_flags("winscard.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)
            }
            .ok()?
            .into();
            // SAFETY: as above; on Linux found the way every program finds its libraries.
            #[cfg(not(windows))]
            let library = unsafe {
                Library::new(if cfg!(target_os = "macos") {
                    "/System/Library/Frameworks/PCSC.framework/PCSC"
                } else {
                    "libpcsclite.so.1"
                })
            }
            .ok()?;
            // SAFETY: that library.
            unsafe { Api::new(library) }.map(Self)
        }
    }

    fn check(status: Long) -> Result<()> {
        match status as u32 {
            0 => Ok(()),
            e => Err(e),
        }
    }

    /// Ends with a zero, as PC/SC expects; a name with one inside is none of its names.
    fn name(s: &str) -> Result<Vec<Char>> {
        #[cfg(windows)]
        let mut v: Vec<Char> = s.encode_utf16().collect();
        #[cfg(not(windows))]
        let mut v: Vec<Char> = s.into();
        if v.contains(&0) {
            return Err(INVALID_PARAMETER);
        }
        v.push(0);
        Ok(v)
    }

    /// Names one after another, each ended with a zero, the list with an empty one.
    fn list(names: &[Char]) -> Vec<String> {
        names
            .split(|&c| c == 0)
            .take_while(|n| !n.is_empty())
            .map(|n| {
                #[cfg(windows)]
                return String::from_utf16_lossy(n);
                #[cfg(not(windows))]
                return String::from_utf8_lossy(n).into_owned();
            })
            .collect()
    }

    /// The first `n` of `v`, or all of it, should PC/SC say more.
    fn filled<T>(v: &[T], n: Dword) -> &[T] {
        &v[..(n as usize).min(v.len())]
    }

    fn to_native(protocols: u32) -> Dword {
        if cfg!(windows) {
            return protocols as Dword;
        }
        let raw = if protocols & PROTOCOL_RAW != 0 { 4 } else { 0 };
        match (protocols & PROTOCOL_ANY | raw) as Dword {
            0 if protocols & PROTOCOL_DEFAULT != 0 => PROTOCOL_ANY as Dword,
            p => p,
        }
    }

    fn from_native(protocol: Dword) -> u32 {
        let p = protocol as u32;
        if cfg!(windows) || p != 4 {
            p
        } else {
            PROTOCOL_RAW
        }
    }

    /// pcsc-lite and macOS give a set of bits, the highest is the state; Windows its number.
    fn state(s: Dword) -> u32 {
        let s = s as u32;
        if cfg!(windows) {
            s
        } else {
            (s & 0x7F).checked_ilog2().unwrap_or(0)
        }
    }

    impl Service for Native {
        fn establish(&self) -> Result<Context> {
            let mut h = Handle::default();
            // SCARD_SCOPE_SYSTEM: the only scope pcsc-lite has for programs.
            // SAFETY: `h` is written by the call; the other two are reserved, null.
            check(unsafe { (self.0.establish)(2, null(), null(), &mut h) })?;
            Ok(Context(h))
        }

        fn release(&self, context: Context) {
            // SAFETY: no pointers; an unknown handle is an error.
            unsafe { (self.0.release)(context.0) };
        }

        fn readers(&self, context: Context) -> Result<Vec<String>> {
            // A reader may be plugged in between asking for the length and the list.
            for _ in 0..4 {
                let mut n: Dword = 0;
                // SAFETY: no groups (all readers); no buffer: only the length is written.
                match check(unsafe { (self.0.readers)(context.0, null(), null_mut(), &mut n) }) {
                    Err(NO_READERS) => return Ok(Vec::new()),
                    r => r?,
                }
                let mut names = vec![0 as Char; (n as usize).min(64 * 1024)];
                n = names.len() as Dword;
                // SAFETY: `names` has room for `n` characters.
                match check(unsafe {
                    (self.0.readers)(context.0, null(), names.as_mut_ptr(), &mut n)
                }) {
                    Err(INSUFFICIENT_BUFFER) => continue,
                    Err(NO_READERS) => return Ok(Vec::new()),
                    r => r?,
                }
                return Ok(list(filled(&names, n)));
            }
            Err(INSUFFICIENT_BUFFER)
        }

        fn look(&self, context: Context, readers: &mut [Reader]) -> Result<()> {
            let names = readers
                .iter()
                .map(|r| name(&r.name))
                .collect::<Result<Vec<_>>>()?;
            let mut states: Vec<State> = readers
                .iter()
                .zip(&names)
                .map(|(r, name)| {
                    let mut atr = [0; ATR];
                    let n = r.atr.len().min(ATR);
                    atr[..n].copy_from_slice(&r.atr[..n]);
                    State {
                        reader: name.as_ptr(),
                        user: null_mut(),
                        current: r.current as Dword,
                        event: 0,
                        atr_len: n as Dword,
                        atr,
                    }
                })
                .collect();
            // SAFETY: as many states as said, their names live in `names`; no waiting (0).
            let result = check(unsafe {
                (self.0.look)(context.0, 0, states.as_mut_ptr(), states.len() as Dword)
            });
            if matches!(result, Ok(()) | Err(TIMEOUT)) {
                for (r, s) in readers.iter_mut().zip(states) {
                    let atr = s.atr;
                    r.event = s.event as u32;
                    r.atr = filled(&atr, s.atr_len).to_vec();
                }
            }
            result
        }

        fn connect(
            &self,
            context: Context,
            reader: &str,
            share: u32,
            protocols: u32,
        ) -> Result<(Card, u32)> {
            let reader = name(reader)?;
            let (mut card, mut active) = (Handle::default(), 0);
            // SAFETY: `reader` ends with a zero; the last two are written by the call.
            check(unsafe {
                (self.0.connect)(
                    context.0,
                    reader.as_ptr(),
                    share as Dword,
                    to_native(protocols),
                    &mut card,
                    &mut active,
                )
            })?;
            Ok((Card(card), from_native(active)))
        }

        fn reconnect(&self, card: Card, share: u32, protocols: u32, how: u32) -> Result<u32> {
            let mut active = 0;
            // SAFETY: `active` is written by the call.
            check(unsafe {
                (self.0.reconnect)(
                    card.0,
                    share as Dword,
                    to_native(protocols),
                    how as Dword,
                    &mut active,
                )
            })?;
            Ok(from_native(active))
        }

        fn disconnect(&self, card: Card, how: u32) -> Result<()> {
            // SAFETY: no pointers.
            check(unsafe { (self.0.disconnect)(card.0, how as Dword) })
        }

        fn begin(&self, card: Card) -> Result<()> {
            // SAFETY: no pointers.
            check(unsafe { (self.0.begin)(card.0) })
        }

        fn end(&self, card: Card, how: u32) -> Result<()> {
            // SAFETY: no pointers.
            check(unsafe { (self.0.end)(card.0, how as Dword) })
        }

        fn transmit(
            &self,
            card: Card,
            protocol: u32,
            command: &[u8],
            room: usize,
        ) -> Result<Vec<u8>> {
            if command.is_empty() || command.len() > MAX_APDU {
                return Err(INVALID_PARAMETER);
            }
            let pci = Pci {
                protocol: to_native(protocol),
                length: size_of::<Pci>() as Dword,
            };
            let mut answer = vec![0; room.min(MAX_APDU)];
            let mut n = answer.len() as Dword;
            // SAFETY: lengths are those of the buffers; what the call says about the protocol
            // of the answer is not asked for (null).
            check(unsafe {
                (self.0.transmit)(
                    card.0,
                    &pci,
                    command.as_ptr(),
                    command.len() as Dword,
                    null_mut(),
                    answer.as_mut_ptr(),
                    &mut n,
                )
            })?;
            answer.truncate(n as usize);
            Ok(answer)
        }

        fn status(&self, card: Card) -> Result<Status> {
            let mut names = [0 as Char; 4096];
            let mut atr = [0; 36];
            let (mut n, mut atr_len) = (names.len() as Dword, atr.len() as Dword);
            let (mut now, mut protocol) = (0, 0);
            // SAFETY: lengths are those of the buffers; all are written by the call.
            check(unsafe {
                (self.0.status)(
                    card.0,
                    names.as_mut_ptr(),
                    &mut n,
                    &mut now,
                    &mut protocol,
                    atr.as_mut_ptr(),
                    &mut atr_len,
                )
            })?;
            Ok(Status {
                readers: list(filled(&names, n)),
                state: state(now),
                protocol: from_native(protocol),
                atr: filled(&atr, atr_len).to_vec(),
            })
        }

        fn attribute(&self, card: Card, id: u32) -> Result<Vec<u8>> {
            let mut value = vec![0; 4096];
            let mut n = value.len() as Dword;
            // SAFETY: `value` has room for `n` bytes.
            check(unsafe { (self.0.attribute)(card.0, id as Dword, value.as_mut_ptr(), &mut n) })?;
            value.truncate(n as usize);
            Ok(value)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn names_are_read_one_by_one_and_never_past_the_end() {
            let mut two = name("Yubico YubiKey").unwrap();
            two.extend(name("Drugi").unwrap());
            two.push(0);
            assert_eq!(list(&two), ["Yubico YubiKey", "Drugi"]);
            assert_eq!(list(&two[..two.len() - 3]), ["Yubico YubiKey", "Drug"]);
            assert!(list(&[]).is_empty() && list(&[0, 0]).is_empty());
            assert!(name("a\0b").is_err());
            assert_eq!(filled(&[1, 2, 3], 9), [1, 2, 3]);
        }

        #[cfg(not(windows))]
        #[test]
        fn states_and_protocols_are_those_of_windows() {
            // Present, powered and ready: the last one counts (SCARD_SPECIFICMODE, 6).
            assert_eq!(state(0x04 | 0x10 | 0x40), 6);
            assert_eq!((state(0x02), state(0x01), state(0)), (1, 0, 0));
            assert_eq!(to_native(PROTOCOL_ANY | PROTOCOL_RAW), 7);
            assert_eq!(to_native(PROTOCOL_DEFAULT), 3);
            assert_eq!(to_native(0), 0);
            assert_eq!((from_native(4), from_native(2)), (PROTOCOL_RAW, 2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real service, where there is one: no card is needed, and none is touched.
    #[test]
    fn the_systems_service_answers() {
        let Some(service) = open() else {
            if cfg!(target_os = "linux") {
                return;
            }
            panic!("Windows and macOS have PC/SC");
        };
        // Not running (a build machine): nothing more to see.
        let Ok(context) = service.establish() else {
            return;
        };
        let readers = service.readers(context).unwrap();
        println!("readers: {readers:?}");
        for name in readers {
            let mut seen = [Reader {
                name,
                ..Default::default()
            }];
            service.look(context, &mut seen).unwrap();
            assert_ne!(seen[0].event, 0);
        }
        assert!(service.connect(context, "brak takiego", 2, 3).is_err());
        service.release(context);
        assert!(service.readers(context).is_err(), "the handle is gone");
    }
}
