//! H.264 pictures decoded by the system, on the graphics card where it can: VideoToolbox on
//! macOS, Media Foundation on Windows, GStreamer on Linux. Where none works (`available`) the
//! caller does without H.264.
//!
//! The stream comes from an RDP server and is untrusted: `sps::check` looks at the parameter sets
//! before a decoder gets them.

use std::sync::OnceLock;

mod sps;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "mac.rs"]
mod system;
#[cfg(windows)]
#[allow(unsafe_code)]
#[path = "win.rs"]
mod system;
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
#[path = "linux.rs"]
mod system;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
#[path = "none.rs"]
mod system;

pub use system::Decoder;

/// The longest side of a picture, as in the RDP client.
const MAX_SIDE: usize = 8192;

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

/// Where the planes of an NV12 picture are in a buffer, and which part of it is shown.
#[cfg_attr(target_os = "macos", allow(dead_code))]
struct Nv12 {
    /// Bytes a row, the same for both planes.
    stride: usize,
    /// Rows of the first plane before the second one starts.
    rows: usize,
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
impl Nv12 {
    /// The planes copied out of `data`; `None` if they do not fit in it.
    fn picture(&self, data: &[u8]) -> Option<Picture> {
        let &Self {
            stride,
            rows,
            width,
            height,
            ..
        } = self;
        // Colours are shared by 2x2 points, so the shown part starts at an even one.
        let (left, top) = (self.left & !1, self.top & !1);
        let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
        if width == 0
            || height == 0
            || left.checked_add(half_width * 2)? > stride
            || top.checked_add(height)? > rows
        {
            return None;
        }
        let row = |n: usize, bytes: usize| {
            let start = n.checked_mul(stride)?.checked_add(left)?;
            data.get(start..start.checked_add(bytes)?)
        };
        let mut p = Picture {
            width,
            height,
            y: Vec::with_capacity(width * height),
            u: Vec::with_capacity(half_width * half_height),
            v: Vec::with_capacity(half_width * half_height),
        };
        for n in 0..height {
            p.y.extend(row(top + n, width)?);
        }
        for n in 0..half_height {
            let pairs = row(rows + top / 2 + n, half_width * 2)?;
            p.u.extend(pairs.iter().step_by(2));
            p.v.extend(pairs.iter().skip(1).step_by(2));
        }
        Some(p)
    }
}

/// NAL units as a stream writes them one after another (Annex B).
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn with_start_codes(nals: &[&[u8]]) -> Vec<u8> {
    let mut data = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
    for nal in nals {
        data.extend([0, 0, 0, 1]);
        data.extend(*nal);
    }
    data
}

/// Whether pictures can be decoded here: tried once, on a small clip, before a server is told
/// that it may send H.264.
pub fn available() -> bool {
    static WORKS: OnceLock<bool> = OnceLock::new();
    *WORKS.get_or_init(system::works)
}

/// What GStreamer lacks to use the graphics card of this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The plugin "va", for Intel and AMD.
    Va,
    /// The plugin "nvcodec", for NVIDIA with its own driver.
    Nvidia,
}

/// Why `available` says no, if a plugin to install would help (Linux only).
pub fn missing() -> Option<Missing> {
    #[cfg(target_os = "linux")]
    if !available() {
        return system::missing();
    }
    None
}

/// The graphics cards here that a GStreamer plugin serves (Linux only), each as its maker
/// (`intel`, `amd`, `nvidia`) and whether the plugin is there.
pub fn cards() -> Vec<(&'static str, bool)> {
    #[cfg(target_os = "linux")]
    return system::cards();
    #[cfg(not(target_os = "linux"))]
    Vec::new()
}

/// Four frames of 128x96 (ffmpeg testsrc2, VideoToolbox), each behind an access unit delimiter.
/// The stream does not say that its pictures come in order, as a server's may not: a decoder that
/// would wait for later pictures fails here and not in a session.
mod clip {
    use super::Decoder;

    const CLIP: &[u8] = include_bytes!("../clip.h264");
    /// FNV-1a of each frame's planes as ffmpeg decodes them: H.264 decoding is exact.
    const FRAMES: [u64; 4] = [
        0x27ce_55bb_bf25_c8f4,
        0xf256_a030_b754_ff5b,
        0x5844_e9c2_6bf2_3d0e,
        0x4b41_e402_40f8_6eba,
    ];

    fn nals() -> impl Iterator<Item = &'static [u8]> {
        let starts: Vec<usize> = (3..CLIP.len())
            .filter(|&i| CLIP[i - 3..i] == [0, 0, 1])
            .collect();
        (0..starts.len()).map(move |n| {
            let end = starts.get(n + 1).map_or(CLIP.len(), |next| next - 3);
            let nal = &CLIP[starts[n]..end];
            // The rest are zeros before the next start code.
            let len = nal.iter().rposition(|&b| b != 0).map_or(0, |last| last + 1);
            &nal[..len]
        })
    }

    pub fn of(kind: u8) -> Vec<&'static [u8]> {
        nals()
            .filter(|n| n.first().is_some_and(|b| b & 31 == kind))
            .take(1)
            .collect()
    }

    /// The slices of each frame.
    pub fn frames() -> Vec<Vec<&'static [u8]>> {
        let mut frames: Vec<Vec<&[u8]>> = Vec::new();
        for n in nals() {
            match n.first().map(|b| b & 31) {
                Some(9) => frames.push(Vec::new()),
                Some(1 | 5) => {
                    if let Some(frame) = frames.last_mut() {
                        frame.push(n);
                    }
                }
                _ => {}
            }
        }
        frames
    }

    /// The decoder after the whole clip, if every picture came at once and was right.
    pub fn decodes(
        make: impl FnOnce(&[&[u8]], &[&[u8]], bool) -> Result<Decoder, String>,
    ) -> Result<Decoder, String> {
        let mut d = make(&of(7), &of(8), false)?;
        for (n, (frame, expected)) in frames().iter().zip(FRAMES).enumerate() {
            let p = d.decode(frame).map_err(|e| format!("picture {n}: {e}"))?;
            let hash = [&p.y, &p.u, &p.v]
                .into_iter()
                .flatten()
                .fold(0xcbf2_9ce4_8422_2325, |h: u64, &b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
                });
            if (p.width, p.height) != (128, 96) || hash != expected {
                return Err(format!("picture {n} is wrong ({}x{})", p.width, p.height));
            }
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows "N" and Server have no decoder, and then there is nothing to test.
    /// `MUGS_TEST_H264=1`: there must be one.
    #[cfg(any(target_os = "macos", windows))]
    fn none_here() -> bool {
        let none = cfg!(windows)
            && Decoder::new(&clip::of(7), &clip::of(8), false).is_err()
            && std::env::var_os("MUGS_TEST_H264").is_none();
        if none {
            eprintln!("skipped, not installed");
        }
        none
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn each_picture_is_returned_at_once_and_exact() {
        if none_here() {
            return;
        }
        let d = clip::decodes(Decoder::new).unwrap();
        eprintln!("on the card: {}", d.on_the_card());
        assert!(available());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_set_that_says_the_order_changes_no_picture() {
        clip::decodes(|sps, pps, full| Decoder::new(&[&sps::in_order(sps[0]).unwrap()], pps, full))
            .unwrap();
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn bad_data_is_an_error_and_the_decoder_goes_on() {
        if none_here() {
            return;
        }
        assert!(Decoder::new(&[], &[], false).is_err());
        let mut d = clip::decodes(Decoder::new).unwrap();
        assert!(d.decode(&[]).is_err());
        let _ = d.decode(&[&[0x65, 0xff, 0xff, 0xff, 0x80]]);
        let p = d.decode(&clip::frames()[0]).unwrap();
        assert_eq!((p.width, p.height), (128, 96));
    }

    #[test]
    fn only_planes_inside_the_buffer_are_read() {
        let layout = Nv12 {
            stride: 4,
            rows: 4,
            left: 0,
            top: 0,
            width: 3,
            height: 3,
        };
        let data: Vec<u8> = (0..24).collect();
        let p = layout.picture(&data).unwrap();
        assert_eq!(p.y, [0, 1, 2, 4, 5, 6, 8, 9, 10]);
        assert_eq!((p.u, p.v), (vec![16, 18, 20, 22], vec![17, 19, 21, 23]));
        assert!(layout.picture(&data[..23]).is_none());
        for bad in [
            Nv12 { width: 5, ..layout },
            Nv12 {
                height: 5,
                ..layout
            },
            Nv12 { left: 2, ..layout },
            Nv12 { top: 2, ..layout },
            Nv12 { width: 0, ..layout },
            Nv12 {
                stride: usize::MAX,
                ..layout
            },
        ] {
            assert!(bad.picture(&data).is_none());
        }
    }
}
