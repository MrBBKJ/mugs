//! The newer way to get the picture (MS-RDPEGFX, Windows 8 and later): its own dynamic channel,
//! where a resize does not stop the session, so the sound goes on. IronRDP decodes it into the
//! session's image. H.264 is decoded by the system on the graphics card (`h264`); where that is
//! not there the server is told so and sends its other codecs.

use std::collections::BTreeMap;

use ironrdp_egfx::annex_b::{AccessUnit, NalUnits, SequenceParameterSet, nal_unit_type};
use ironrdp_egfx::client::{BitmapUpdate, GraphicsPipelineClient, GraphicsPipelineHandler};
use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder, Yuv420Frame};
use ironrdp_egfx::pdu::{
    CapabilitiesV8Flags, CapabilitiesV81Flags, CapabilitiesV104Flags, CapabilitiesV107Flags,
    CapabilitySet,
};

pub fn client() -> GraphicsPipelineClient {
    // `MUGS_RDP_H264=0` turns it off, to compare.
    let h264 = h264::AVAILABLE && std::env::var_os("MUGS_RDP_H264").is_none_or(|v| v != "0");
    let notes = Notes {
        h264,
        ..Notes::default()
    };
    let decoder = h264.then(|| Box::<Card>::default() as Box<dyn H264Decoder>);
    GraphicsPipelineClient::new(Box::new(notes), decoder)
}

/// The system's H.264 decoder, made anew whenever the stream's parameter sets change.
#[derive(Default)]
struct Card {
    /// By their ids, as the stream last sent them.
    sps: BTreeMap<u8, Vec<u8>>,
    pps: BTreeMap<u8, Vec<u8>>,
    /// The parameter sets changed since `decoder` was made.
    stale: bool,
    decoder: Option<h264::Decoder>,
    /// For the trial: pictures and the time they took.
    pictures: u32,
    time: std::time::Duration,
}

impl Card {
    fn picture(&mut self, data: &[u8]) -> Result<h264::Picture, String> {
        let converted;
        let data = if ironrdp_egfx::pdu::is_avc_format(data) {
            converted = ironrdp_egfx::pdu::avc_to_annex_b(data);
            &converted
        } else {
            data
        };
        let unit = AccessUnit::parse(data);
        for (known, new) in [(&mut self.sps, &unit.sps), (&mut self.pps, &unit.pps)] {
            for (&id, &set) in new {
                if known.get(&id).is_none_or(|k| k != set) {
                    known.insert(id, set.to_vec());
                    self.stale = true;
                }
            }
        }
        // Only a key picture can start a decoder; until then the old one goes on.
        if unit.is_idr() && (self.stale || self.decoder.is_none()) {
            self.decoder = None;
            self.decoder = Some(self.start()?);
            self.stale = false;
        }
        let decoder = self.decoder.as_mut().ok_or("no key picture yet")?;
        let slices: Vec<&[u8]> = NalUnits::new(data)
            .filter(|n| matches!(nal_unit_type(n), Some(1..=5)))
            .collect();
        decoder.decode(&slices)
    }

    fn start(&self) -> Result<h264::Decoder, String> {
        let mut full_range = false;
        let max = u32::from(crate::MAX_SIDE);
        for set in self.sps.values() {
            let set = SequenceParameterSet::parse(set).ok_or("invalid parameter set")?;
            if set.width > max || set.height > max {
                return Err("picture from the server is too large".into());
            }
            full_range = set.full_range == Some(true);
        }
        let sps: Vec<&[u8]> = self.sps.values().map(Vec::as_slice).collect();
        let pps: Vec<&[u8]> = self.pps.values().map(Vec::as_slice).collect();
        let decoder = h264::Decoder::new(&sps, &pps, full_range)?;
        eprintln!(
            "graphics: H.264 decoded by the {}",
            if decoder.on_the_card() {
                "graphics card"
            } else {
                "processor"
            }
        );
        Ok(decoder)
    }
}

impl H264Decoder for Card {
    fn decode(&mut self, data: &[u8]) -> DecoderResult<DecodedFrame> {
        self.decode_yuv420(data).map(|p| p.to_rgba())
    }

    fn decode_yuv420(&mut self, data: &[u8]) -> DecoderResult<Yuv420Frame> {
        let started = std::time::Instant::now();
        let p = self.picture(data).map_err(|e| {
            eprintln!("graphics: H.264 picture skipped: {e}");
            DecoderError::msg(e)
        })?;
        self.time += started.elapsed();
        self.pictures += 1;
        if self.pictures == 200 {
            eprintln!(
                "graphics: H.264 {}x{}, {:.1} ms a picture",
                p.width,
                p.height,
                self.time.as_secs_f32() * 1000.0 / 200.0
            );
            (self.pictures, self.time) = (0, std::time::Duration::ZERO);
        }
        let side = |n: usize| u16::try_from(n).map_err(|e| DecoderError::new("H.264 picture", e));
        let (width, height) = (side(p.width)?, side(p.height)?);
        Yuv420Frame::new(width, height, p.y, p.width, p.u, p.v, p.width.div_ceil(2))
    }

    fn supports_yuv420(&self) -> bool {
        true
    }

    /// A new stream follows, with its own parameter sets.
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Says what the client takes, and notes for the trial what came.
#[derive(Default)]
struct Notes {
    /// H.264 may be offered.
    h264: bool,
    frames: u32,
    codecs: BTreeMap<String, (u32, usize)>,
    since: Option<std::time::Instant>,
}

impl GraphicsPipelineHandler for Notes {
    /// Newest first; the cache at its small size (16 MB).
    fn capabilities(&self) -> Vec<CapabilitySet> {
        let (mut v107, mut v104, mut v81) = (
            CapabilitiesV107Flags::SMALL_CACHE,
            CapabilitiesV104Flags::SMALL_CACHE,
            CapabilitiesV81Flags::SMALL_CACHE,
        );
        if self.h264 {
            v81 |= CapabilitiesV81Flags::AVC420_ENABLED;
        } else {
            v107 |= CapabilitiesV107Flags::AVC_DISABLED;
            v104 |= CapabilitiesV104Flags::AVC_DISABLED;
        }
        vec![
            CapabilitySet::V10_7 { flags: v107 },
            CapabilitySet::V10_6 { flags: v104 },
            CapabilitySet::V10_4 { flags: v104 },
            CapabilitySet::V8_1 { flags: v81 },
            CapabilitySet::V8 {
                flags: CapabilitiesV8Flags::SMALL_CACHE,
            },
        ]
    }

    fn on_capabilities_confirmed(&mut self, caps: &CapabilitySet) {
        eprintln!("graphics: the newer channel is on, {caps:?}");
    }

    fn on_reset_graphics(&mut self, width: u32, height: u32) {
        eprintln!("graphics: desktop {width}x{height}");
    }

    fn on_reset_graphics_rejected(&mut self, width: u32, height: u32) {
        eprintln!("graphics: desktop {width}x{height} refused");
    }

    fn on_bitmap_updated(&mut self, update: &BitmapUpdate) {
        let (n, pixels) = self
            .codecs
            .entry(format!("{:?}", update.codec_id))
            .or_default();
        *n += 1;
        *pixels += usize::from(update.width) * usize::from(update.height);
    }

    fn on_frame_complete(&mut self, _: u32) {
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        self.frames += 1;
        if self.frames == 200 {
            eprintln!(
                "graphics: 200 frames in {:.1} s; updates and pixels by codec: {:?}",
                since.elapsed().as_secs_f32(),
                self.codecs
            );
            *self = Self {
                h264: self.h264,
                ..Self::default()
            };
        }
    }

    fn on_close(&mut self) {
        eprintln!("graphics: the newer channel closed");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Four frames of 128x96, each behind an access unit delimiter (see `crates/h264`).
    const CLIP: &[u8] = include_bytes!("../../h264/tests/fixtures/clip.h264");

    fn frames() -> Vec<Vec<u8>> {
        let mut frames: Vec<Vec<u8>> = Vec::new();
        for nal in NalUnits::new(CLIP) {
            if nal_unit_type(nal) == Some(9) {
                frames.push(Vec::new());
            }
            let frame = frames.last_mut().unwrap();
            frame.extend([0, 0, 0, 1]);
            frame.extend(nal);
        }
        frames
    }

    #[test]
    fn an_h264_stream_becomes_pictures() {
        let mut card = Card::default();
        // Started in the middle: nothing to show until a key picture.
        assert!(card.decode_yuv420(&frames()[1]).is_err());
        for frame in frames() {
            let p = card.decode_yuv420(&frame).unwrap();
            assert_eq!((p.width(), p.height()), (128, 96));
        }
        card.reset();
        assert!(card.decode_yuv420(&frames()[1]).is_err());
        assert!(card.decode(&frames()[0]).is_ok(), "a new stream");
        // Garbage is refused, the stream goes on.
        assert!(card.decode_yuv420(&[0, 0, 1, 0x65, 0xff]).is_err());
        assert!(card.decode_yuv420(&frames()[0]).is_ok());
    }
}
