//! The newer way to get the picture (MS-RDPEGFX, Windows 8 and later): its own dynamic channel,
//! where a resize does not stop the session, so the sound goes on. IronRDP decodes it into the
//! session's image. H.264 is decoded by the system on the graphics card (`h264`); where that is
//! not there the server is told so and sends its other codecs.

use std::collections::BTreeMap;

use ironrdp_egfx::annex_b::{AccessUnit, NalUnits, SequenceParameterSet, nal_unit_type};
use ironrdp_egfx::client::{GraphicsPipelineClient, GraphicsPipelineHandler};
use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder, Yuv420Frame};
use ironrdp_egfx::pdu::{
    CapabilitiesV8Flags, CapabilitiesV81Flags, CapabilitiesV104Flags, CapabilitiesV107Flags,
    CapabilitySet,
};

/// `MUGS_RDP_H264=0` turns it off, to compare.
fn h264_wanted() -> bool {
    std::env::var_os("MUGS_RDP_H264").is_none_or(|v| v != "0")
}

/// What to install so that the graphics card here decodes H.264.
pub fn missing_plugin() -> Option<rdp_proto::Event> {
    let missing = h264_wanted().then(h264::missing)??;
    Some(rdp_proto::Event::MissingPlugin {
        nvidia: missing == h264::Missing::Nvidia,
    })
}

pub fn client() -> GraphicsPipelineClient {
    let h264 = h264_wanted() && h264::available();
    let decoder = h264.then(|| Box::<Card>::default() as Box<dyn H264Decoder>);
    GraphicsPipelineClient::new(Box::new(Offer { h264 }), decoder)
}

/// Pictures in a row a decoder may fail before it is given up.
const MAX_FAILED: u8 = 3;

/// The longest parameter set kept (a sequence set with scaling lists stays well below).
const MAX_SET: usize = 4096;

/// The system's H.264 decoder, made anew whenever the stream's parameter sets change.
#[derive(Default)]
struct Card {
    /// By their ids, as the stream last sent them.
    sps: BTreeMap<u8, Vec<u8>>,
    pps: BTreeMap<u8, Vec<u8>>,
    /// The parameter sets changed since `decoder` was made, or it failed: the next key picture
    /// starts a new one.
    stale: bool,
    decoder: Option<h264::Decoder>,
    /// Pictures in a row that gave an error.
    failed: u8,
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
        // Kept until the next reset, up to 256 of each: a long one is refused for this picture
        // (the decoder and its state stay as they were).
        if unit
            .sps
            .values()
            .chain(unit.pps.values())
            .any(|set| set.len() > MAX_SET)
        {
            return Err("parameter set too long".into());
        }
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
        let picture = decoder.decode(&slices);
        if picture.is_ok() {
            self.failed = 0;
        } else {
            self.stale = true;
            self.failed += 1;
            // Each try may take long (Linux waits for the picture): no more until a key picture.
            if self.failed >= MAX_FAILED {
                self.failed = 0;
                self.decoder = None;
            }
        }
        picture
    }

    fn start(&self) -> Result<h264::Decoder, String> {
        let mut full_range = false;
        for set in self.sps.values() {
            let set = SequenceParameterSet::parse(set).ok_or("invalid parameter set")?;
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
        let p = self.picture(data).map_err(|e| {
            eprintln!("graphics: H.264 picture skipped: {e}");
            DecoderError::msg(e)
        })?;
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

/// Says what the client takes.
struct Offer {
    /// H.264 may be offered.
    h264: bool,
}

impl GraphicsPipelineHandler for Offer {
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

    fn on_close(&mut self) {
        eprintln!("graphics: the newer channel closed");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Four frames of 128x96, each behind an access unit delimiter (see `crates/h264`).
    const CLIP: &[u8] = include_bytes!("../../h264/clip.h264");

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
