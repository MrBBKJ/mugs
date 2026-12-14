//! Clipboard images between the app and the RDP process travel as PNG (an RGBA screenshot is
//! larger than `MAX_MESSAGE`). Both sides decode with limits checked before any allocation:
//! the RDP process relays what a server sent.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Largest PNG passed either way (under `MAX_MESSAGE`); a larger one is refused, not cut.
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = crate::MAX_MESSAGE - 64 * 1024;
/// Largest side of a clipboard image, in pixels.
pub const MAX_IMAGE_SIDE: u32 = 8192;
/// Most pixels in a clipboard image (a 5K screen fits; 64 MiB as RGBA).
pub const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

/// An image as 8-bit RGBA, rows top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Whether `width` × `height` is within the clipboard limits.
pub fn size_ok(width: u32, height: u32) -> bool {
    (1..=MAX_IMAGE_SIDE).contains(&width)
        && (1..=MAX_IMAGE_SIDE).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS
}

/// PNG of an RGBA image (fast compression first: a paste must not wait); `None` if the image
/// is outside the limits, malformed, or even its smaller PNG is over `MAX_CLIPBOARD_IMAGE_BYTES`.
pub fn to_png(image: &Rgba) -> Option<Vec<u8>> {
    if !size_ok(image.width, image.height)
        || image.pixels.len() as u64 != u64::from(image.width) * u64::from(image.height) * 4
    {
        return None;
    }
    // Fast is enough for screenshots (a few ms); a photo can need more (4K: ~2 s, 8 → 7 MiB).
    [png::Compression::Fast, png::Compression::Balanced]
        .into_iter()
        .find_map(|level| encode(image, level))
}

/// Output that refuses to grow past `MAX_CLIPBOARD_IMAGE_BYTES`: a PNG that would be too
/// large stops there, instead of being built whole (up to the image's own size) and dropped.
struct Capped(Vec<u8>);

impl std::io::Write for Capped {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self.0.len() + b.len() > MAX_CLIPBOARD_IMAGE_BYTES {
            return Err(std::io::Error::other("PNG too large"));
        }
        self.0.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn encode(image: &Rgba, level: png::Compression) -> Option<Vec<u8>> {
    let mut out = Capped(Vec::new());
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(level);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&image.pixels).ok()?;
    writer.finish().ok()?;
    Some(out.0)
}

/// RGBA from a PNG within the limits (any bit depth and color type; palette and gray expanded).
pub fn from_png(png: &[u8]) -> Option<Rgba> {
    if png.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    // The decoder allocates no more than the largest allowed image (plus its row buffers).
    let limits = png::Limits {
        bytes: (MAX_IMAGE_PIXELS * 8) as usize,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(png), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    if !size_ok(width, height) {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    // An animation frame of another size is not the image the header described.
    if (frame.width, frame.height) != (width, height) {
        return None;
    }
    let n = (width as usize) * (height as usize);
    let pixels = match frame.color_type {
        png::ColorType::Rgba => {
            buf.truncate(n * 4);
            buf
        }
        png::ColorType::Rgb => buf
            .get(..n * 3)?
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf
            .get(..n * 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[g, a]| [g, g, g, a])
            .collect(),
        png::ColorType::Grayscale => buf.get(..n)?.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None, // expanded by the transformation above
    };
    (pixels.len() == n * 4).then_some(Rgba {
        width,
        height,
        pixels,
    })
}

/// Image work done one at a time: while one runs, only the newest waiting input is kept. A
/// flood of images (a hostile server) costs one conversion and one waiting buffer, not one each.
pub struct Newest<T> {
    next: Mutex<Option<T>>,
    running: AtomicBool,
}

impl<T> Default for Newest<T> {
    fn default() -> Self {
        Newest {
            next: Mutex::new(None),
            running: AtomicBool::new(false),
        }
    }
}

impl<T: Send + 'static> Newest<T> {
    /// Keeps `input` as the newest; when no worker runs, `spawn` starts one (on a blocking
    /// thread) that calls `work` until nothing waits.
    pub fn submit(
        self: &Arc<Self>,
        input: T,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>),
        work: impl Fn(T) + Send + 'static,
    ) {
        *self.next.lock().unwrap_or_else(PoisonError::into_inner) = Some(input);
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = Arc::clone(self);
        spawn(Box::new(move || {
            // A panic in `work` would otherwise leave `running` set, and nothing more would run.
            let _stop = StopOnPanic(&me.running);
            loop {
                let job = me
                    .next
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(job) = job {
                    work(job);
                    continue;
                }
                me.running.store(false, Ordering::Release);
                // Something came in after the take: carry on, unless a new worker took over.
                let waiting = me
                    .next
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some();
                if !waiting || me.running.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
        }));
    }
}

/// Clears the flag when dropped during unwinding.
struct StopOnPanic<'a>(&'a AtomicBool);

impl Drop for StopOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn while_one_conversion_runs_only_the_newest_input_waits() {
        let newest = Arc::new(Newest::<u32>::default());
        let started = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(Mutex::new(Vec::new()));
        for i in 1..=3 {
            let (started, done) = (started.clone(), done.clone());
            newest.submit(
                i,
                move |worker| started.lock().unwrap().push(worker),
                move |n| done.lock().unwrap().push(n),
            );
        }
        let mut workers = std::mem::take(&mut *started.lock().unwrap());
        assert_eq!(workers.len(), 1, "one worker for the flood");
        (workers.pop().unwrap())();
        assert_eq!(
            *done.lock().unwrap(),
            vec![3],
            "only the newest was converted"
        );
        // Idle again: the next input starts a worker.
        let s2 = started.clone();
        newest.submit(4, move |w| s2.lock().unwrap().push(w), |_| {});
        assert_eq!(started.lock().unwrap().len(), 1);
    }

    #[test]
    fn png_round_trip_keeps_every_pixel_and_refuses_what_is_too_large() {
        // Odd width, every pixel different: a flipped row or swapped channel shows.
        let (w, h) = (5u32, 3u32);
        let pixels: Vec<u8> = (0..w * h * 4).map(|i| (i * 7 % 251) as u8).collect();
        let image = Rgba {
            width: w,
            height: h,
            pixels,
        };
        assert_eq!(from_png(&to_png(&image).unwrap()), Some(image));

        assert!(!size_ok(MAX_IMAGE_SIDE + 1, 1));
        assert!(!size_ok(0, 10));
        assert!(!size_ok(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE), "too many pixels");
        assert!(size_ok(5120, 2880), "a 5K screen");
        let bad = Rgba {
            width: 2,
            height: 2,
            pixels: vec![0; 15],
        };
        assert_eq!(to_png(&bad), None, "wrong buffer length");
        assert_eq!(from_png(b"not a png"), None);
        assert_eq!(from_png(&vec![0; MAX_CLIPBOARD_IMAGE_BYTES + 1]), None);
    }

    #[test]
    fn an_image_whose_png_would_be_too_large_is_refused() {
        // Noise does not compress: about 9 MiB of PNG, over the limit at both levels.
        let (w, h) = (2048u32, 1150u32);
        let mut x = 0x2545_f491u32;
        let pixels = (0..w * h * 4)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let image = Rgba {
            width: w,
            height: h,
            pixels,
        };
        assert_eq!(to_png(&image), None);
        let mut c = Capped(Vec::new());
        use std::io::Write as _;
        assert!(c.write_all(&vec![0; MAX_CLIPBOARD_IMAGE_BYTES]).is_ok());
        assert!(c.write_all(&[0]).is_err(), "not one byte more");
    }

    #[test]
    fn a_png_claiming_a_huge_size_is_refused_before_decoding() {
        // A valid 1×1 PNG whose header then says 60000×60000 (checksum fixed up).
        let mut png = to_png(&Rgba {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 4],
        })
        .unwrap();
        // IHDR data starts at byte 16: width, height (big-endian), then its CRC at 29..33.
        png[16..20].copy_from_slice(&60000u32.to_be_bytes());
        png[20..24].copy_from_slice(&60000u32.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(from_png(&png), None);
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
}
