//! The server's sound (RDPSND static channel): plain PCM is asked for, so Windows converts and
//! nothing is decoded here; the blocks go to the app, which plays them in the webview.

use std::borrow::Cow;

use ironrdp_rdpsnd::client::{Rdpsnd, RdpsndClientHandler};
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

#[derive(Debug)]
struct Speaker(mpsc::Sender<Block>);

impl RdpsndClientHandler for Speaker {
    fn get_formats(&self) -> &[AudioFormat] {
        &FORMATS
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

/// RDPSND that drops a PDU it cannot process instead of failing the whole session.
#[derive(Debug)]
pub struct SafeRdpsnd(Rdpsnd);

impl SafeRdpsnd {
    pub fn new(blocks: mpsc::Sender<Block>) -> Self {
        Self(Rdpsnd::new(Box::new(Speaker(blocks))))
    }
}

impl ironrdp_core::AsAny for SafeRdpsnd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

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
        self.0.process(payload).or_else(|e| {
            eprintln!("rdpsnd: skipped a PDU: {}", crate::error_chain(&e));
            Ok(Vec::new())
        })
    }
}

impl ironrdp_svc::SvcClientProcessor for SafeRdpsnd {}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaker() -> (Speaker, mpsc::Receiver<Block>) {
        let (tx, rx) = mpsc::channel(QUEUE);
        (Speaker(tx), rx)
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
