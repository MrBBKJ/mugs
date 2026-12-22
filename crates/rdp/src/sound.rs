//! The server's sound: plain PCM is asked for, so Windows converts and nothing is decoded here;
//! the blocks go to the app, which plays them in the webview. Windows sends it on a dynamic
//! channel (AUDIO_PLAYBACK_DVC), older servers on the static one (RDPSND); both are offered and
//! the server takes one.

use std::borrow::Cow;

use ironrdp_rdpsnd::client::{Rdpsnd, RdpsndClientHandler, RdpsndDvc};
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};
use tokio::sync::mpsc;

/// One block of 16-bit little-endian PCM, `channels` interleaved, at `rate` Hz.
#[derive(Debug)]
pub struct Block {
    pub rate: u32,
    pub channels: u16,
    pub pcm: Vec<u8>,
}

/// Blocks waiting for the session loop; when it falls behind, newer blocks are dropped (a
/// gap in the sound, never an unbounded queue).
pub const QUEUE: usize = 32;

const fn pcm(rate: u32) -> AudioFormat {
    AudioFormat {
        format: WaveFormat::PCM,
        n_channels: 2,
        n_samples_per_sec: rate,
        n_avg_bytes_per_sec: rate * 4,
        n_block_align: 4,
        bits_per_sample: 16,
        data: None,
    }
}

/// CD quality first; 22.05 kHz for a server that offers no better.
static FORMATS: [AudioFormat; 2] = [pcm(44_100), pcm(22_050)];
/// A slow link: the lower rate first (the server may still take the other).
static LOW_FORMATS: [AudioFormat; 2] = [pcm(22_050), pcm(44_100)];

/// Most sound blocks passed on in a second. Windows sends a few to some tens; a server
/// sending thousands of tiny ones would have the webview make an audio node for each.
const MAX_BLOCKS: u32 = 200;

/// Counts blocks in the current second.
#[derive(Default)]
pub struct Rate {
    since: Option<std::time::Instant>,
    blocks: u32,
}

impl Rate {
    pub fn allows(&mut self, now: std::time::Instant) -> bool {
        if self
            .since
            .is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_secs(1))
        {
            (self.since, self.blocks) = (Some(now), 0);
        }
        self.blocks = self.blocks.saturating_add(1);
        self.blocks <= MAX_BLOCKS
    }
}

#[derive(Debug)]
struct Speaker(mpsc::Sender<Block>, bool);

impl RdpsndClientHandler for Speaker {
    fn get_formats(&self) -> &[AudioFormat] {
        if self.1 { &LOW_FORMATS } else { &FORMATS }
    }

    fn wave(&mut self, format: &AudioFormat, _ts: u32, data: Cow<'_, [u8]>) {
        // Only what was advertised: 16-bit PCM, whole frames, not oversized.
        let frame = usize::from(format.n_channels) * 2;
        if format.format != WaveFormat::PCM
            || format.bits_per_sample != 16
            || !(1..=2).contains(&format.n_channels)
            || !(8_000..=48_000).contains(&format.n_samples_per_sec)
            || data.is_empty()
            || !data.len().is_multiple_of(frame)
            || data.len() > rdp_proto::MAX_AUDIO_BYTES
        {
            return;
        }
        let _ = self.0.try_send(Block {
            rate: format.n_samples_per_sec,
            channels: format.n_channels,
            pcm: data.into_owned(),
        });
    }

    // The volume stays the computer's own.
    fn set_volume(&mut self, _: VolumePdu) {}

    fn set_pitch(&mut self, _: PitchPdu) {}

    fn close(&mut self) {}
}

/// The server's list of formats (SNDC_FORMATS): starts the sound, or starts it over.
const FORMATS_MESSAGE: u8 = 7;
/// An empty Training message.
const TRAINING: [u8; 8] = [6, 0, 4, 0, 0, 0, 0, 0];

/// Takes the server's messages in any order and drops what cannot be processed, instead of
/// failing the whole session. IronRDP turns the sound off until the end of the session when
/// anything but the formats comes first, or anything but a Training after them.
#[derive(Debug)]
struct AnyOrder {
    channel: &'static str,
    /// The formats were agreed on.
    started: bool,
    /// Message types noted so far, a bit each.
    seen: [u64; 4],
}

impl AnyOrder {
    const fn new(channel: &'static str) -> Self {
        Self {
            channel,
            started: false,
            seen: [0; 4],
        }
    }

    /// `process`: IronRDP's own, which returns the answers to send.
    fn take<T>(
        &mut self,
        payload: &[u8],
        mut process: impl FnMut(&[u8]) -> ironrdp_pdu::PduResult<Vec<T>>,
    ) -> Vec<T> {
        let kind = payload.first().copied().unwrap_or_default();
        let (word, bit) = (usize::from(kind / 64), 1u64 << (kind % 64));
        if self.seen[word] & bit == 0 {
            self.seen[word] |= bit;
            let (channel, len) = (self.channel, payload.len());
            eprintln!("sound: {channel}: first message of type {kind}, {len} bytes");
        }
        let formats = kind == FORMATS_MESSAGE;
        if formats && self.started {
            eprintln!("sound: {}: the server starts over", self.channel);
        }
        if !self.started && !formats {
            return Vec::new();
        }
        let answer = process(payload).unwrap_or_else(|e| {
            eprintln!("sound: skipped a PDU: {}", crate::error_chain(&e));
            Vec::new()
        });
        // Agreed on: a Training of our own (its answer is not sent) makes IronRDP ready for
        // whatever comes next, the server's own Training too.
        if formats && !answer.is_empty() {
            self.started = true;
            let _ = process(&TRAINING);
        }
        answer
    }
}

/// The static channel.
#[derive(Debug)]
pub struct SafeRdpsnd(Rdpsnd, AnyOrder);

impl SafeRdpsnd {
    pub fn new(blocks: mpsc::Sender<Block>, low: bool) -> Self {
        Self(
            Rdpsnd::new(Box::new(Speaker(blocks, low))),
            AnyOrder::new("static"),
        )
    }
}

ironrdp_core::impl_as_any!(SafeRdpsnd);

impl ironrdp_svc::SvcProcessor for SafeRdpsnd {
    fn channel_name(&self) -> ironrdp_pdu::gcc::ChannelName {
        self.0.channel_name()
    }
    fn compression_condition(&self) -> ironrdp_svc::CompressionCondition {
        self.0.compression_condition()
    }
    fn start(&mut self) -> ironrdp_pdu::PduResult<Vec<ironrdp_svc::SvcMessage>> {
        self.0.start()
    }
    fn process(&mut self, payload: &[u8]) -> ironrdp_pdu::PduResult<Vec<ironrdp_svc::SvcMessage>> {
        Ok(self.1.take(payload, |p| self.0.process(p)))
    }
}

impl ironrdp_svc::SvcClientProcessor for SafeRdpsnd {}

/// The dynamic channel.
pub struct SafeRdpsndDvc(RdpsndDvc, AnyOrder, std::sync::Arc<()>);

/// Sound channels open at once: Windows opens the next one before it closes the old one.
const MAX_OPEN: usize = 4;

impl SafeRdpsndDvc {
    /// `open`: shared by the channels of one session, to count them.
    pub fn new(blocks: mpsc::Sender<Block>, open: std::sync::Arc<()>, low: bool) -> Self {
        Self(
            RdpsndDvc::new(Box::new(Speaker(blocks, low))),
            AnyOrder::new("dynamic"),
            open,
        )
    }
}

ironrdp_core::impl_as_any!(SafeRdpsndDvc);

impl ironrdp_dvc::DvcProcessor for SafeRdpsndDvc {
    fn channel_name(&self) -> &str {
        self.0.channel_name()
    }
    /// Far above a block of sound; a longer message closes the channel.
    fn max_message_size(&self) -> Option<usize> {
        Some(1024 * 1024)
    }
    fn start(&mut self, id: u32) -> ironrdp_pdu::PduResult<Vec<ironrdp_dvc::DvcMessage>> {
        // One more is held by whoever makes the channels.
        if std::sync::Arc::strong_count(&self.2) > MAX_OPEN + 1 {
            return Err(ironrdp_pdu::pdu_other_err!("too many sound channels"));
        }
        eprintln!("sound: dynamic channel opened");
        self.1 = AnyOrder::new("dynamic");
        self.0.start(id)
    }
    fn process(
        &mut self,
        id: u32,
        payload: &[u8],
    ) -> ironrdp_pdu::PduResult<Vec<ironrdp_dvc::DvcMessage>> {
        Ok(self.1.take(payload, |p| self.0.process(id, p)))
    }
    fn close(&mut self, id: u32) {
        eprintln!("sound: dynamic channel closed");
        self.0.close(id);
    }
}

impl ironrdp_dvc::DvcClientProcessor for SafeRdpsndDvc {}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaker() -> (Speaker, mpsc::Receiver<Block>) {
        let (tx, rx) = mpsc::channel(QUEUE);
        (Speaker(tx, false), rx)
    }

    #[test]
    fn only_whole_16_bit_pcm_frames_pass() {
        let (mut s, mut rx) = speaker();
        s.wave(&FORMATS[0], 0, Cow::Borrowed(&[1, 2, 3, 4]));
        let b = rx.try_recv().unwrap();
        assert_eq!((b.rate, b.channels, b.pcm), (44_100, 2, vec![1, 2, 3, 4]));
        // Half a frame, another codec, 8-bit samples, too much at once: dropped.
        s.wave(&FORMATS[0], 0, Cow::Borrowed(&[1, 2]));
        let mut adpcm = pcm(44_100);
        adpcm.format = WaveFormat::ADPCM;
        s.wave(&adpcm, 0, Cow::Borrowed(&[1, 2, 3, 4]));
        let mut eight = pcm(44_100);
        eight.bits_per_sample = 8;
        s.wave(&eight, 0, Cow::Borrowed(&[1, 2, 3, 4]));
        s.wave(
            &FORMATS[0],
            0,
            Cow::Owned(vec![0; rdp_proto::MAX_AUDIO_BYTES + 4]),
        );
        assert!(rx.try_recv().is_err());
    }

    /// What Windows sends, as bytes: message type, body.
    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut m = vec![kind, 0];
        m.extend((body.len() as u16).to_le_bytes());
        m.extend(body);
        m
    }

    /// The server's formats: 44.1 kHz stereo PCM only, protocol version 8.
    fn formats() -> Vec<u8> {
        let mut b = vec![0; 14]; // flags, volume, pitch, UDP port
        b.extend([1, 0, 0, 8, 0, 0]); // one format, last block, version, pad
        b.extend([1, 0, 2, 0]); // PCM, stereo
        b.extend(44_100u32.to_le_bytes());
        b.extend(176_400u32.to_le_bytes());
        b.extend([4, 0, 16, 0, 0, 0]);
        message(7, &b)
    }

    /// Four bytes of sound in the first format (SNDC_WAVE2).
    fn wave() -> Vec<u8> {
        message(13, &[0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4])
    }

    /// Windows told of no error and went on showing its sound device, but the session stayed
    /// silent to its end.
    #[test]
    fn sound_plays_whatever_comes_before_the_training() {
        use ironrdp_dvc::DvcProcessor as _;
        use ironrdp_svc::SvcProcessor as _;
        let volume = message(3, &[0xff; 4]);
        let training = message(6, &[1, 0, 0, 0]);
        for before in [
            vec![formats(), training.clone()],
            vec![formats()],
            vec![formats(), volume.clone()],
            vec![formats(), formats(), training.clone()],
            vec![volume, formats(), training.clone()],
            vec![message(7, &[0; 3]), formats(), training],
        ] {
            let (tx, mut rx) = mpsc::channel(QUEUE);
            let mut fixed = SafeRdpsnd::new(tx.clone(), false);
            let mut dynamic = SafeRdpsndDvc::new(tx, Default::default(), false);
            // Opened, closed and opened again: the second time starts from the beginning.
            for id in [5, 6] {
                dynamic.start(id).unwrap();
                for m in &before {
                    dynamic.process(id, m).unwrap();
                }
                assert_eq!(dynamic.process(id, &wave()).unwrap().len(), 1, "{before:?}");
                dynamic.close(id);
            }
            for m in &before {
                fixed.process(m).unwrap();
            }
            assert_eq!(fixed.process(&wave()).unwrap().len(), 1, "{before:?}");
            for _ in 0..3 {
                let block = rx.try_recv().ok().map(|b| b.pcm);
                assert_eq!(block, Some(vec![1, 2, 3, 4]), "{before:?}");
            }
        }
    }

    #[test]
    fn a_flood_of_blocks_is_cut_to_the_limit() {
        let (mut rate, start) = (Rate::default(), std::time::Instant::now());
        let passed = (0..1000).filter(|_| rate.allows(start)).count();
        assert_eq!(passed, MAX_BLOCKS as usize);
        assert!(rate.allows(start + std::time::Duration::from_secs(1)));
    }

    #[test]
    fn a_full_queue_drops_instead_of_growing() {
        let (mut s, mut rx) = speaker();
        for _ in 0..QUEUE + 5 {
            s.wave(&FORMATS[1], 0, Cow::Borrowed(&[0; 4]));
        }
        let mut n = 0;
        while rx.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, QUEUE);
    }
}
