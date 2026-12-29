//! YubiKey HMAC-SHA1 challenge-response (the "slot 2" KeePassXC also uses) over the OTP HID
//! interface, as `ykpers` and `ykman` speak it: 8-byte feature reports, a 70-byte frame
//! (64 data, slot, CRC-16) sent 7 bytes at a time, the answer read back the same way.
//!
//! The slot is set up by the user (`ykman otp chalresp --touch --generate 2`); this crate
//! only asks the key and reads its serial number. Answers are secrets: never logged, and the
//! copies this crate keeps are zeroized (hidapi's own buffers are not).
//!
//! [`fido`] is the other thing such a key does: FIDO2 sign-in, for any maker's key.

#[macro_use]
extern crate lang;

use std::time::{Duration, Instant};

use zeroize::Zeroizing;

pub mod fido;

/// Held while devices are listed and opened: hidapi keeps one list for the whole process.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn usb_lock() -> std::sync::MutexGuard<'static, ()> {
    static USB: std::sync::Mutex<()> = std::sync::Mutex::new(());
    USB.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Yubico's USB vendor id.
pub const VENDOR: u16 = 0x1050;
/// HMAC-SHA1 challenge-response in slot 2.
const SLOT_CHAL_HMAC2: u8 = 0x38;
/// Read the serial number (no touch).
const SLOT_DEVICE_SERIAL: u8 = 0x10;

const DATA: usize = 7;
const SLOT_DATA: usize = 64;
const FRAME: usize = SLOT_DATA + 6;
const WRITE_FLAG: u8 = 0x80;
const RESP_PENDING: u8 = 0x40;
const TIMEOUT_WAIT: u8 = 0x20;
const SEQUENCE_MASK: u8 = 0x1f;
const DUMMY_REPORT_WRITE: u8 = 0x8f;
/// CRC-16 of a block ending in its own (inverted, little-endian) CRC.
const CRC_OK_RESIDUAL: u16 = 0xf0b8;
/// Longest wait for an answer; the key itself gives up waiting for a touch after ~15 s.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

pub type Report = [u8; 8];

/// One 8-byte feature report each way (the report id is the transport's business).
pub trait Transport {
    fn get(&mut self) -> Result<Zeroizing<Report>, Error>;
    fn set(&mut self, report: &Report) -> Result<(), Error>;
}

impl Transport for Box<dyn Transport + Send> {
    fn get(&mut self) -> Result<Zeroizing<Report>, Error> {
        (**self).get()
    }
    fn set(&mut self, report: &Report) -> Result<(), Error> {
        (**self).set(report)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// No YubiKey with an OTP interface is connected.
    NotFound,
    /// A Yubico key is connected, but its OTP interface is off (or it has none: a Security Key).
    NoOtp,
    /// The device exists but may not be opened (Linux: no udev rule for this user; macOS: no
    /// Input Monitoring permission, needed because the OTP interface is a keyboard).
    NoAccess(String),
    /// Nobody touched the key in time.
    TouchTimeout,
    /// The key refused (slot 2 not set up for challenge-response).
    Rejected,
    /// Wrong length, bad CRC, a broken transfer.
    Protocol(String),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound => f.write_str(trs!(
                "nie znaleziono YubiKeya (podłącz klucz)",
                "no YubiKey found (plug in the key)"
            )),
            Error::NoOtp => f.write_str(trs!(
                "klucz jest podłączony, ale nie ma włączonego interfejsu OTP (włącz go w Yubico Authenticator; modele „Security Key” go nie mają)",
                "the key is connected, but its OTP interface is off (turn it on in Yubico Authenticator; “Security Key” models do not have it)"
            )),
            Error::NoAccess(_) if cfg!(target_os = "macos") => f.write_str(trs!(
                "macOS nie pozwala użyć klucza, bo widzi go jako klawiaturę. Włącz Mugs w Ustawieniach systemowych: Prywatność i ochrona, Monitorowanie wejścia. Jeśli już jest włączony (po aktualizacji), usuń go z listy przyciskiem − i dodaj ponownie. Potem uruchom Mugs ponownie",
                "macOS does not allow using the key, which it sees as a keyboard. Turn on Mugs in System Settings: Privacy & Security, Input Monitoring. If it is already on (after an update), remove it from the list with − and add it again. Then start Mugs again"
            )),
            Error::NoAccess(e) if cfg!(target_os = "linux") => f.write_str(&tr!(
                "brak dostępu do YubiKeya ({e}); potrzebna jest reguła udev dla urządzeń Yubico",
                "no access to the YubiKey ({e}); it needs a udev rule for Yubico devices"
            )),
            Error::NoAccess(e) => f.write_str(&tr!(
                "brak dostępu do YubiKeya ({e})",
                "no access to the YubiKey ({e})"
            )),
            Error::TouchTimeout => f.write_str(trs!(
                "nie dotknięto klucza na czas",
                "the key was not touched in time"
            )),
            Error::Rejected => f.write_str(trs!(
                "klucz odmówił: slot 2 nie jest ustawiony na challenge-response HMAC-SHA1 (ykman otp chalresp --touch --generate 2; zastępuje sekret w slocie 2)",
                "the key refused: slot 2 is not set up for HMAC-SHA1 challenge-response (ykman otp chalresp --touch --generate 2; replaces the secret in slot 2)"
            )),
            Error::Protocol(e) => f.write_str(&tr!(
                "błąd komunikacji z kluczem: {e}",
                "key communication error: {e}"
            )),
            Error::Io(e) => f.write_str(&tr!("błąd urządzenia: {e}", "device error: {e}")),
        }
    }
}

impl std::error::Error for Error {}

/// CRC-16 (ISO 13239, as ykpers' `yubikey_crc16`).
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &b in data {
        crc ^= u16::from(b);
        for _ in 0..8 {
            let low = crc & 1;
            crc >>= 1;
            if low != 0 {
                crc ^= 0x8408;
            }
        }
    }
    crc
}

/// The key's serial number (no touch needed).
pub fn serial(t: &mut impl Transport) -> Result<u32, Error> {
    let answer = exchange(t, SLOT_DEVICE_SERIAL, &[], &mut || {})?;
    let data = checked(&answer, 4)?;
    Ok(u32::from_be_bytes([data[0], data[1], data[2], data[3]]))
}

/// HMAC-SHA1 of `challenge` with slot 2's secret. `touch` is called once the key waits for
/// a touch (to tell the user).
pub fn challenge_response(
    t: &mut impl Transport,
    challenge: &[u8; SLOT_DATA],
    touch: &mut dyn FnMut(),
) -> Result<Zeroizing<[u8; 20]>, Error> {
    let answer = exchange(t, SLOT_CHAL_HMAC2, challenge, touch)?;
    let data = checked(&answer, 20)?;
    let mut out = Zeroizing::new([0u8; 20]);
    out.copy_from_slice(&data[..20]);
    Ok(out)
}

/// The first `len` bytes of an answer whose CRC follows them.
fn checked(answer: &[u8], len: usize) -> Result<&[u8], Error> {
    if answer.len() < len + 2 {
        return Err(Error::Protocol(tr!(
            "krótka odpowiedź ({} B)",
            "short answer ({} B)",
            answer.len()
        )));
    }
    if crc16(&answer[..len + 2]) != CRC_OK_RESIDUAL {
        return Err(Error::Protocol(
            trs!("zła suma kontrolna odpowiedzi", "bad answer checksum").into(),
        ));
    }
    Ok(&answer[..len])
}

/// Sends one command frame and reads the answer (the bytes of every answer report).
fn exchange(
    t: &mut impl Transport,
    slot: u8,
    data: &[u8],
    touch: &mut dyn FnMut(),
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut frame = [0u8; FRAME];
    frame[..data.len()].copy_from_slice(data);
    frame[SLOT_DATA] = slot;
    let crc = crc16(&frame[..SLOT_DATA]).to_le_bytes();
    frame[SLOT_DATA + 1..SLOT_DATA + 3].copy_from_slice(&crc);
    let result = send_frame(t, &frame).and_then(|()| read_answer(t, touch));
    // The challenge was in it.
    zeroize::Zeroize::zeroize(&mut frame);
    result
}

fn send_frame(t: &mut impl Transport, frame: &[u8; FRAME]) -> Result<(), Error> {
    // Read first: on macOS the first report is the one refused without the permission.
    t.get()?;
    for (seq, part) in frame.chunks(DATA).enumerate() {
        // Parts of zeros may be skipped, except the first and the last.
        if seq != 0 && seq != FRAME / DATA - 1 && part.iter().all(|&b| b == 0) {
            continue;
        }
        let mut report = Zeroizing::new([0u8; 8]);
        report[..DATA].copy_from_slice(part);
        report[DATA] = WRITE_FLAG | seq as u8;
        wait_writable(t)?;
        t.set(&report)?;
    }
    Ok(())
}

fn wait_writable(t: &mut impl Transport) -> Result<(), Error> {
    for _ in 0..40 {
        if t.get()?[DATA] & WRITE_FLAG == 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(Error::Protocol(
        trs!("klucz nie przyjmuje danych", "the key does not accept data").into(),
    ))
}

fn read_answer(
    t: &mut impl Transport,
    touch: &mut dyn FnMut(),
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let start = Instant::now();
    // Room for the longest answer taken (70 bytes): never moved, so no copy is left behind.
    let mut answer = Zeroizing::new(Vec::with_capacity(SLOT_DATA + DATA));
    let mut seq = 0u8;
    let mut waiting_for_touch = false;
    loop {
        if start.elapsed() > ANSWER_TIMEOUT {
            reset(t);
            return Err(Error::TouchTimeout);
        }
        let report = t.get()?;
        let status = report[DATA];
        if status & RESP_PENDING != 0 {
            if status & SEQUENCE_MASK == seq {
                answer.extend_from_slice(&report[..DATA]);
                seq += 1;
                if answer.len() > 64 {
                    reset(t);
                    return Err(Error::Protocol(
                        trs!("za długa odpowiedź", "answer too long").into(),
                    ));
                }
            } else if status & SEQUENCE_MASK == 0 {
                reset(t);
                return Ok(answer);
            }
        } else if status == 0 {
            // A status report: no answer is coming.
            if !answer.is_empty() {
                return Err(Error::Protocol(
                    trs!("przerwana odpowiedź", "answer cut short").into(),
                ));
            }
            if waiting_for_touch {
                return Err(Error::TouchTimeout);
            }
            return Err(Error::Rejected);
        } else {
            if status & TIMEOUT_WAIT != 0 && !waiting_for_touch {
                waiting_for_touch = true;
                touch();
            }
            std::thread::sleep(Duration::from_millis(if waiting_for_touch {
                100
            } else {
                20
            }));
        }
    }
}

/// Ends reading an answer (the key starts over at sequence 0).
fn reset(t: &mut impl Transport) {
    let mut report = [0u8; 8];
    report[DATA] = DUMMY_REPORT_WRITE;
    let _ = t.set(&report);
}

/// What a failed report means. macOS opens the key without the Input Monitoring permission and
/// only refuses the first report, with kIOReturnNotPermitted.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn device_error(e: String) -> Error {
    if e.contains("0xE00002E2") {
        Error::NoAccess(e)
    } else {
        Error::Io(e)
    }
}

/// A connected YubiKey's OTP interface over HID.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
pub struct Device(hidapi::HidDevice);

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
impl Device {
    /// The first YubiKey with an OTP (keyboard) interface.
    pub fn open() -> Result<Device, Error> {
        let mut all = Self::open_all()?;
        Ok(all.swap_remove(0))
    }

    /// Every connected YubiKey with an OTP (keyboard) interface, in the system's order (at
    /// least one). One that cannot be opened is left out, unless none can.
    pub fn open_all() -> Result<Vec<Device>, Error> {
        let _usb = usb_lock();
        let api = hidapi::HidApi::new().map_err(|e| Error::Io(e.to_string()))?;
        let mut missing = Error::NotFound;
        let mut opened = Vec::new();
        for info in api.device_list().filter(|d| d.vendor_id() == VENDOR) {
            if !matches!(missing, Error::NoAccess(_)) {
                missing = Error::NoOtp;
            }
            if info.usage_page() != 1 || info.usage() != 6 {
                continue;
            }
            match info.open_device(&api) {
                Ok(device) => opened.push(Device(device)),
                Err(e) => missing = Error::NoAccess(e.to_string()),
            }
        }
        if opened.is_empty() {
            return Err(missing);
        }
        Ok(opened)
    }
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
impl Transport for Device {
    fn get(&mut self) -> Result<Zeroizing<Report>, Error> {
        let mut buf = Zeroizing::new([0u8; 9]);
        let n = self
            .0
            .get_feature_report(&mut buf[..])
            .map_err(|e| device_error(e.to_string()))?;
        // With the report id first (hidapi's convention), or without it on some systems.
        let mut r = Zeroizing::new([0u8; 8]);
        match n {
            9 => r.copy_from_slice(&buf[1..]),
            8 => r.copy_from_slice(&buf[..8]),
            _ => return Err(Error::Protocol(tr!("raport {n} B", "report {n} B"))),
        }
        Ok(r)
    }

    fn set(&mut self, report: &Report) -> Result<(), Error> {
        let mut buf = Zeroizing::new([0u8; 9]);
        buf[1..].copy_from_slice(report);
        self.0
            .send_feature_report(&buf[..])
            .map_err(|e| device_error(e.to_string()))
    }
}

/// A YubiKey in memory, answering like the real one (for tests of this crate and the app).
#[cfg(any(test, feature = "sim"))]
pub mod sim {
    use super::*;

    /// `hmac`: computes HMAC-SHA1 with the slot's secret (the tests bring their own).
    pub struct SimKey {
        pub serial: u32,
        pub hmac: fn(&[u8]) -> [u8; 20],
        /// Status reports before the answer while "waiting for a touch".
        pub touch_polls: u32,
        /// Slot 2 not set up: every challenge is refused.
        pub empty_slot: bool,
        frame: Vec<u8>,
        out: Vec<Report>,
        polls: u32,
        prog_seq: u8,
    }

    impl SimKey {
        pub fn new(serial: u32, hmac: fn(&[u8]) -> [u8; 20]) -> Self {
            SimKey {
                serial,
                hmac,
                touch_polls: 2,
                empty_slot: false,
                frame: vec![0; FRAME],
                out: Vec::new(),
                polls: 0,
                prog_seq: 3,
            }
        }

        fn answer(&mut self, data: &[u8]) {
            let mut block = data.to_vec();
            block.extend_from_slice(&(!crc16(data)).to_le_bytes());
            self.out = block
                .chunks(DATA)
                .enumerate()
                .map(|(i, c)| {
                    let mut r = [0u8; 8];
                    r[..c.len()].copy_from_slice(c);
                    r[DATA] = RESP_PENDING | i as u8;
                    r
                })
                .collect();
            // The end: pending with sequence 0.
            self.out.push([0, 0, 0, 0, 0, 0, 0, RESP_PENDING]);
        }
    }

    impl Transport for SimKey {
        fn get(&mut self) -> Result<Zeroizing<Report>, Error> {
            if !self.out.is_empty() {
                if self.polls < self.touch_polls {
                    self.polls += 1;
                    return Ok(Zeroizing::new([0, 0, 0, 0, 0, 0, 0, TIMEOUT_WAIT]));
                }
                return Ok(Zeroizing::new(self.out.remove(0)));
            }
            Ok(Zeroizing::new([0, 5, 4, 3, self.prog_seq, 0, 0, 0]))
        }

        fn set(&mut self, r: &Report) -> Result<(), Error> {
            if r[DATA] == DUMMY_REPORT_WRITE {
                self.out.clear();
                return Ok(());
            }
            assert!(r[DATA] & WRITE_FLAG != 0, "a write report");
            let seq = usize::from(r[DATA] & SEQUENCE_MASK);
            if seq == 0 {
                self.frame = vec![0; FRAME];
            }
            self.frame[seq * DATA..seq * DATA + DATA].copy_from_slice(&r[..DATA]);
            if seq == FRAME / DATA - 1 {
                let crc = u16::from_le_bytes([self.frame[65], self.frame[66]]);
                assert_eq!(crc, crc16(&self.frame[..SLOT_DATA]), "frame CRC");
                self.polls = 0;
                match self.frame[SLOT_DATA] {
                    SLOT_DEVICE_SERIAL => {
                        self.polls = self.touch_polls;
                        self.answer(&self.serial.to_be_bytes());
                    }
                    SLOT_CHAL_HMAC2 if !self.empty_slot => {
                        let mac = (self.hmac)(&self.frame[..SLOT_DATA]);
                        self.answer(&mac);
                    }
                    _ => self.out.clear(),
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::SimKey;
    use super::*;

    /// By hand, with a key plugged in (no touch needed):
    /// `cargo test -p yubikey -- --ignored a_connected_key`.
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    #[ignore = "needs a YubiKey"]
    fn a_connected_key_gives_its_serial() {
        let mut key = Device::open().unwrap_or_else(|e| panic!("{e}"));
        assert_ne!(serial(&mut key).unwrap_or_else(|e| panic!("{e}")), 0);
    }
    use hmac::{Hmac, KeyInit, Mac};

    fn hmac_rfc2202(data: &[u8]) -> [u8; 20] {
        let mac = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(&[0x0b; 20]).unwrap();
        mac.chain_update(data).finalize().into_bytes().into()
    }

    #[test]
    fn crc16_matches_ykpers_and_the_residual() {
        // ykpers test vector: CRC of "123456789" (ISO 13239 without the final inversion).
        assert_eq!(crc16(b"123456789"), !0x906e);
        let mut block = b"answer".to_vec();
        block.extend_from_slice(&(!crc16(b"answer")).to_le_bytes());
        assert_eq!(crc16(&block), CRC_OK_RESIDUAL);
    }

    #[test]
    fn hmac_sha1_over_the_full_64_byte_challenge_rfc_2202() {
        // RFC 2202 test case 1 key (0x0b * 20); the key computes over all 64 bytes.
        let mut challenge = [0u8; 64];
        challenge[..8].copy_from_slice(b"Hi There");
        let mut key = SimKey::new(1234567, hmac_rfc2202);
        let mut touched = 0;
        let r = challenge_response(&mut key, &challenge, &mut || touched += 1).unwrap();
        assert_eq!(*r, hmac_rfc2202(&challenge));
        assert_eq!(touched, 1, "told once to touch the key");
        assert_eq!(serial(&mut key).unwrap(), 1234567);
        // Again: the same challenge, the same answer.
        let again = challenge_response(&mut key, &challenge, &mut || {}).unwrap();
        assert_eq!(*again, *r);
    }

    #[test]
    fn an_empty_slot_is_rejected() {
        let mut key = SimKey::new(1, hmac_rfc2202);
        key.empty_slot = true;
        key.touch_polls = 0;
        assert_eq!(
            challenge_response(&mut key, &[1; 64], &mut || {}).unwrap_err(),
            Error::Rejected
        );
    }

    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    #[test]
    fn a_report_macos_refuses_is_a_missing_permission() {
        let refused =
            "hidapi error: IOHIDDeviceGetReport failed: (0xE00002E2) (iokit/common) not permitted";
        assert!(matches!(device_error(refused.into()), Error::NoAccess(_)));
        let gone =
            "hidapi error: IOHIDDeviceGetReport failed: (0xE00002C0) (iokit/common) no such device";
        assert!(matches!(device_error(gone.into()), Error::Io(_)));
    }

    #[test]
    fn a_damaged_answer_is_refused() {
        assert!(checked(&[1, 2, 3, 4, 0, 0], 4).is_err());
        assert!(checked(&[1, 2], 4).is_err());
    }
}
