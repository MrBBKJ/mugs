//! CTAPHID: CTAP2 messages in 64-byte USB reports (CTAP 2.1, section 11.2).

use std::time::{Duration, Instant};

use super::{Error, Key};

const REPORT: usize = 64;
const BROADCAST: [u8; 4] = [0xff; 4];
const INIT: u8 = 0x06;
const CBOR: u8 = 0x10;
const CANCEL: u8 = 0x11;
const KEEPALIVE: u8 = 0x3b;
const ERROR: u8 = 0x3f;
/// Marks the first report of a message.
const FIRST: u8 = 0x80;
/// Keepalive status: the key waits for a touch (or a fingerprint).
const WANTS_USER: u8 = 2;
/// Data in the first and in each further report.
const FIRST_DATA: usize = REPORT - 7;
const NEXT_DATA: usize = REPORT - 5;
/// What sequence numbers 0..=127 allow.
const MAX_DATA: usize = FIRST_DATA + 128 * NEXT_DATA;
/// A key says at least "still working" several times a second.
const SILENCE: Duration = Duration::from_secs(3);
/// How long a key may take to confirm that it stopped.
const STOPPING: Duration = Duration::from_secs(2);

/// 64-byte reports both ways.
pub trait Reports {
    fn write(&mut self, report: &[u8; REPORT]) -> Result<(), Error>;
    /// The next report, or `None` after a short wait.
    fn read(&mut self) -> Result<Option<[u8; REPORT]>, Error>;
}

/// An open key and its own channel on it (others may be using the key at the same time).
pub struct Channel<R> {
    reports: R,
    id: [u8; 4],
}

impl<R: Reports> Channel<R> {
    pub fn open(mut reports: R) -> Result<Self, Error> {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|e| Error::Io(e.to_string()))?;
        send(&mut reports, BROADCAST, INIT, &nonce)?;
        let start = Instant::now();
        while start.elapsed() < SILENCE {
            // Answers to other programs' INIT come here too: ours has our nonce.
            if let Some(r) = reports.read()?
                && r[..4] == BROADCAST
                && r[4] == FIRST | INIT
                && r[7..15] == nonce
            {
                let id = [r[15], r[16], r[17], r[18]];
                return Ok(Channel { reports, id });
            }
        }
        Err(Error::Protocol("no answer to INIT"))
    }

    /// The next report on our channel.
    fn report(&mut self, limit: Duration) -> Result<[u8; REPORT], Error> {
        let start = Instant::now();
        while start.elapsed() < limit {
            if let Some(r) = self.reports.read()?
                && r[..4] == self.id
            {
                return Ok(r);
            }
        }
        Err(Error::Protocol("the key stopped answering"))
    }

    /// The rest of the message that starts in `first`.
    fn message(&mut self, first: &[u8; REPORT]) -> Result<Vec<u8>, Error> {
        let len = usize::from(u16::from_be_bytes([first[5], first[6]]));
        if len > MAX_DATA {
            return Err(Error::Protocol("message too long"));
        }
        let mut data = first[7..7 + len.min(FIRST_DATA)].to_vec();
        let mut seq = 0u8;
        while data.len() < len {
            let r = self.report(SILENCE)?;
            if r[4] != seq {
                return Err(Error::Protocol("message out of order"));
            }
            data.extend_from_slice(&r[5..5 + (len - data.len()).min(NEXT_DATA)]);
            seq = seq.wrapping_add(1);
        }
        Ok(data)
    }
}

impl<R: Reports> Key for Channel<R> {
    fn cbor(
        &mut self,
        command: &[u8],
        stop: &dyn Fn() -> bool,
        touch: &mut dyn FnMut(),
    ) -> Result<Vec<u8>, Error> {
        send(&mut self.reports, self.id, CBOR, command)?;
        let (mut heard, mut stopping, mut asked) = (Instant::now(), None, false);
        loop {
            if stopping.is_none() && stop() {
                send(&mut self.reports, self.id, CANCEL, &[])?;
                stopping = Some(Instant::now());
            }
            if stopping.is_some_and(|s| s.elapsed() > STOPPING) {
                return Err(Error::Stopped);
            }
            if heard.elapsed() > SILENCE {
                return Err(Error::Protocol("the key stopped answering"));
            }
            let Some(r) = self.reports.read()? else {
                continue;
            };
            if r[..4] != self.id {
                continue;
            }
            heard = Instant::now();
            match r[4] {
                c if c == FIRST | KEEPALIVE => {
                    if r[7] == WANTS_USER && !asked {
                        asked = true;
                        touch();
                    }
                }
                c if c == FIRST | CBOR => {
                    let answer = self.message(&r)?;
                    // It stopped (or had just finished): either way nobody waits for it.
                    return if stopping.is_some() {
                        Err(Error::Stopped)
                    } else {
                        Ok(answer)
                    };
                }
                c if c == FIRST | ERROR => {
                    return Err(Error::Io(format!("CTAPHID 0x{:02x}", r[7])));
                }
                _ => return Err(Error::Protocol("unexpected report")),
            }
        }
    }
}

fn send(to: &mut impl Reports, channel: [u8; 4], command: u8, data: &[u8]) -> Result<(), Error> {
    let len = u16::try_from(data.len())
        .ok()
        .filter(|_| data.len() <= MAX_DATA)
        .ok_or(Error::Protocol("message too long"))?;
    let (first, rest) = data.split_at(data.len().min(FIRST_DATA));
    let mut r = [0u8; REPORT];
    r[..4].copy_from_slice(&channel);
    r[4] = FIRST | command;
    r[5..7].copy_from_slice(&len.to_be_bytes());
    r[7..7 + first.len()].copy_from_slice(first);
    to.write(&r)?;
    for (seq, part) in (0u8..).zip(rest.chunks(NEXT_DATA)) {
        let mut r = [0u8; REPORT];
        r[..4].copy_from_slice(&channel);
        r[4] = seq;
        r[5..5 + part.len()].copy_from_slice(part);
        to.write(&r)?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod usb {
    use super::*;

    /// The FIDO interface of a key: not a keyboard, so macOS needs no permission for it.
    const USAGE_PAGE: u16 = 0xf1d0;
    const USAGE: u16 = 0x01;

    pub struct Usb(hidapi::HidDevice);

    impl Reports for Usb {
        fn write(&mut self, report: &[u8; REPORT]) -> Result<(), Error> {
            let mut buf = [0u8; REPORT + 1]; // report id 0 first
            buf[1..].copy_from_slice(report);
            self.0
                .write(&buf)
                .map(drop)
                .map_err(|e| Error::Io(e.to_string()))
        }

        fn read(&mut self) -> Result<Option<[u8; REPORT]>, Error> {
            let mut buf = [0u8; REPORT];
            match self.0.read_timeout(&mut buf, 100) {
                Ok(0) => Ok(None),
                Ok(REPORT) => Ok(Some(buf)),
                Ok(_) => Err(Error::Protocol("short report")),
                Err(e) => Err(Error::Io(e.to_string())),
            }
        }
    }

    /// What is plugged in.
    pub enum Found {
        None,
        /// More than one key: which one is meant is up to the user.
        Several,
        One(Box<Channel<Usb>>, String),
    }

    /// The connected FIDO2 key and its product name.
    pub fn find() -> Result<Found, Error> {
        let (device, name) = {
            let _usb = crate::usb_lock();
            let api = hidapi::HidApi::new().map_err(|e| Error::Io(e.to_string()))?;
            let mut keys = api
                .device_list()
                .filter(|d| d.usage_page() == USAGE_PAGE && d.usage() == USAGE);
            let Some(info) = keys.next() else {
                return Ok(Found::None);
            };
            if keys.next().is_some() {
                return Ok(Found::Several);
            }
            let name = info.product_string().unwrap_or_default().to_string();
            let device = info
                .open_device(&api)
                .map_err(|e| Error::NoAccess(e.to_string()))?;
            (device, name)
        };
        Ok(Found::One(Box::new(Channel::open(Usb(device))?), name))
    }
}

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
pub use usb::{Found, Usb, find};

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;

    use super::*;

    /// A key that sends back what it got, after asking for a touch.
    #[derive(Default)]
    struct Echo {
        got: Vec<u8>,
        want: usize,
        out: VecDeque<[u8; REPORT]>,
        /// Never finishes by itself.
        waits: bool,
        cancelled: bool,
    }

    const ID: [u8; 4] = [1, 2, 3, 4];

    impl Echo {
        fn say(&mut self, channel: [u8; 4], command: u8, data: &[u8]) {
            struct Out<'a>(&'a mut VecDeque<[u8; REPORT]>);
            impl Reports for Out<'_> {
                fn write(&mut self, r: &[u8; REPORT]) -> Result<(), Error> {
                    self.0.push_back(*r);
                    Ok(())
                }
                fn read(&mut self) -> Result<Option<[u8; REPORT]>, Error> {
                    unreachable!()
                }
            }
            send(&mut Out(&mut self.out), channel, command, data).unwrap();
        }
    }

    impl Reports for Echo {
        fn write(&mut self, r: &[u8; REPORT]) -> Result<(), Error> {
            match r[4] {
                c if c == FIRST | INIT => {
                    let nonce = &r[7..15];
                    // Another program's answer first.
                    self.say(BROADCAST, INIT, &[&[0u8; 8][..], &[9, 9, 9, 9]].concat());
                    self.say(BROADCAST, INIT, &[nonce, &ID, &[2, 5, 7, 1, 5]].concat());
                    return Ok(());
                }
                c if c == FIRST | CANCEL => {
                    self.cancelled = true;
                    self.say(ID, CBOR, &[0x2d]);
                    return Ok(());
                }
                c if c & FIRST != 0 => {
                    assert_eq!(r[..4], ID);
                    self.want = usize::from(u16::from_be_bytes([r[5], r[6]]));
                    self.got = r[7..].to_vec();
                }
                _ => self.got.extend_from_slice(&r[5..]),
            }
            if self.got.len() >= self.want {
                self.got.truncate(self.want);
                self.say([7; 4], KEEPALIVE, &[1]);
                self.say(ID, KEEPALIVE, &[1]);
                self.say(ID, KEEPALIVE, &[WANTS_USER]);
                self.say(ID, KEEPALIVE, &[WANTS_USER]);
                if !self.waits {
                    let got = std::mem::take(&mut self.got);
                    self.say(ID, CBOR, &got);
                }
            }
            Ok(())
        }

        fn read(&mut self) -> Result<Option<[u8; REPORT]>, Error> {
            Ok(self.out.pop_front())
        }
    }

    #[test]
    fn messages_of_every_length_come_back_whole() {
        let mut key = Channel::open(Echo::default()).unwrap();
        for len in [1, 56, 57, 58, 57 + 59, 57 + 59 + 1, 1200, MAX_DATA] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut touches = 0;
            let back = key.cbor(&data, &|| false, &mut || touches += 1).unwrap();
            assert_eq!(back, data, "{len} bytes");
            assert_eq!(touches, 1, "told once");
        }
        assert!(
            key.cbor(&vec![0; MAX_DATA + 1], &|| false, &mut || {})
                .is_err()
        );
    }

    #[test]
    fn stopping_tells_the_key() {
        let echo = Echo {
            waits: true,
            ..Echo::default()
        };
        let mut key = Channel::open(echo).unwrap();
        let touched = Cell::new(false);
        let r = key.cbor(&[4], &|| touched.get(), &mut || touched.set(true));
        assert_eq!(r, Err(Error::Stopped));
        assert!(key.reports.cancelled);
    }
}
