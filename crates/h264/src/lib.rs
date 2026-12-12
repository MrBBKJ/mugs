//! H.264 pictures decoded by the system (on the graphics card where it can): VideoToolbox on
//! macOS. Other systems have no decoder here yet; the caller then does without H.264.
//!
//! The stream comes from an RDP server and is untrusted: the caller checks the picture size in
//! the parameter sets before it makes a decoder.

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::Decoder;

/// Whether this system has a decoder here.
pub const AVAILABLE: bool = cfg!(target_os = "macos");

/// A decoded picture, YUV 4:2:0, with the values of the stream (no range conversion).
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// `width` bytes a row.
    pub y: Vec<u8>,
    /// `width.div_ceil(2)` bytes a row.
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// No decoder on this system.
#[cfg(not(target_os = "macos"))]
pub enum Decoder {}

#[cfg(not(target_os = "macos"))]
impl Decoder {
    pub fn new(_: &[&[u8]], _: &[&[u8]], _: bool) -> Result<Self, String> {
        Err("no H.264 decoder on this system".into())
    }

    pub fn on_the_card(&self) -> bool {
        match *self {}
    }

    pub fn decode(&mut self, _: &[&[u8]]) -> Result<Picture, String> {
        match *self {}
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Four frames of 128x96 (ffmpeg testsrc2, x264), each behind an access unit delimiter.
    const CLIP: &[u8] = include_bytes!("../tests/fixtures/clip.h264");
    /// FNV-1a of each frame's planes as ffmpeg decodes them: H.264 decoding is exact.
    const FRAMES: [u64; 4] = [
        0xd610_5be2_c262_288c,
        0x4b0c_5d24_03fc_264e,
        0x0312_3224_13e4_ea6d,
        0x7cba_0ef1_9130_675b,
    ];

    fn nals() -> Vec<&'static [u8]> {
        let mut starts: Vec<usize> = (0..CLIP.len() - 3)
            .filter(|&i| CLIP[i..i + 3] == [0, 0, 1])
            .map(|i| i + 3)
            .collect();
        starts.push(CLIP.len() + 3);
        starts
            .windows(2)
            .map(|w| {
                let nal = &CLIP[w[0]..w[1] - 3];
                let end = nal.iter().rposition(|&b| b != 0).unwrap() + 1;
                &nal[..end]
            })
            .collect()
    }

    fn of(kind: u8) -> Vec<&'static [u8]> {
        nals().into_iter().filter(|n| n[0] & 31 == kind).collect()
    }

    /// The slices of each frame.
    fn frames() -> Vec<Vec<&'static [u8]>> {
        let mut frames: Vec<Vec<&[u8]>> = Vec::new();
        for n in nals() {
            match n[0] & 31 {
                9 => frames.push(Vec::new()),
                1 | 5 => frames.last_mut().unwrap().push(n),
                _ => {}
            }
        }
        frames
    }

    fn hash(p: &Picture) -> u64 {
        [&p.y, &p.u, &p.v]
            .into_iter()
            .flatten()
            .fold(0xcbf2_9ce4_8422_2325, |h, &b| {
                (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
            })
    }

    #[test]
    fn each_picture_is_returned_at_once_and_exact() {
        let mut d = Decoder::new(&of(7)[..1], &of(8)[..1], false).unwrap();
        eprintln!("on the card: {}", d.on_the_card());
        for (frame, expected) in frames().iter().zip(FRAMES) {
            let p = d.decode(frame).unwrap();
            assert_eq!((p.width, p.height), (128, 96));
            assert_eq!(hash(&p), expected);
        }
    }

    #[test]
    fn bad_data_is_an_error_and_the_decoder_goes_on() {
        assert!(Decoder::new(&[&[0x67, 1, 2]], &[&[0x68]], false).is_err());
        assert!(Decoder::new(&[], &[], false).is_err());
        let mut d = Decoder::new(&of(7)[..1], &of(8)[..1], false).unwrap();
        assert!(d.decode(&[]).is_err());
        let _ = d.decode(&[&[0x65, 0xff, 0xff, 0xff, 0x80]]);
        let p = d.decode(&frames()[0]).unwrap();
        assert_eq!(hash(&p), FRAMES[0]);
    }
}
