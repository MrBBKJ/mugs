//! ZRLE (RFC 6143, 7.7.6). One zlib stream runs through all rectangles of a session, and it is
//! unpacked in portions: neither the compressed nor the unpacked data is ever held whole.

use crate::{PixelFormat, Rect, VncError, VncEvent};
use flate2::{Decompress, FlushDecompress, Status};
use std::future::Future;
use tokio::io::{AsyncRead, AsyncReadExt};
use tracing::error;

const TILE: u16 = 64;
/// The largest tile there can be: every one of its pixels as a run of its own (CPIXEL + length).
const TILE_BYTES: usize = 1 + 64 * 64 * 4;
const INPUT: usize = 16 * 1024;
const OUTPUT: usize = 64 * 1024;
/// Unpacked data skipped after the last tile.
const MAX_EXTRA: usize = 64 * 1024;

type Pixel = [u8; 4];

#[cold]
#[inline(never)]
fn bad(reason: &str) -> VncError {
    error!("ZRLE: {reason}");
    VncError::InvalidImageData
}

/// The unpacked bytes of one tile and whatever follows it.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    #[inline(always)]
    fn take(&mut self, n: usize) -> Result<&'a [u8], VncError> {
        if n > self.0.len() {
            return Err(bad("data ends inside a tile"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    #[inline(always)]
    fn byte(&mut self) -> Result<u8, VncError> {
        Ok(self.take(1)?[0])
    }

    /// A CPIXEL: the three colour bytes; the fourth is made opaque.
    #[inline(always)]
    fn pixel(&mut self) -> Result<Pixel, VncError> {
        let c = self.take(3)?;
        Ok([c[0], c[1], c[2], 255])
    }

    #[inline(always)]
    fn run(&mut self, room: usize) -> Result<usize, VncError> {
        let mut length = 1;
        loop {
            let part = self.byte()?;
            length += usize::from(part);
            if length > room {
                return Err(bad("a run goes past its tile"));
            }
            if part != 255 {
                return Ok(length);
            }
        }
    }
}

fn tile(bytes: &mut Bytes, width: usize, pixels: &mut [Pixel]) -> Result<(), VncError> {
    let kind = bytes.byte()?;
    let mut palette = [Pixel::default(); 127];
    let colours = usize::from(kind & 0x7f);
    if matches!(kind, 17..=127 | 129) {
        return Err(bad("unused subencoding"));
    }
    for colour in &mut palette[..colours] {
        *colour = bytes.pixel()?;
    }
    let colour = |index: u8| {
        palette[..colours]
            .get(usize::from(index))
            .copied()
            .ok_or_else(|| bad("colour outside the palette"))
    };
    match kind {
        0 => {
            let raw = bytes.take(pixels.len() * 3)?;
            for (pixel, c) in pixels.iter_mut().zip(raw.as_chunks::<3>().0) {
                *pixel = [c[0], c[1], c[2], 255];
            }
        }
        1 => pixels.fill(palette[0]),
        2..=16 => {
            let bits = match kind {
                2 => 1,
                3 | 4 => 2,
                _ => 4,
            };
            // Every row starts in a new byte.
            for row in pixels.chunks_mut(width) {
                let packed = bytes.take((row.len() * bits).div_ceil(8))?;
                for (pixels, &byte) in row.chunks_mut(8 / bits).zip(packed) {
                    let mut byte = byte;
                    for pixel in pixels {
                        byte = byte.rotate_left(bits as u32);
                        *pixel = colour(byte & ((1 << bits) - 1))?;
                    }
                }
            }
        }
        _ => {
            let mut at = 0;
            while at < pixels.len() {
                let (value, long) = if kind == 128 {
                    (bytes.pixel()?, true)
                } else {
                    let index = bytes.byte()?;
                    (colour(index & 0x7f)?, index & 0x80 != 0)
                };
                let length = if long {
                    bytes.run(pixels.len() - at)?
                } else {
                    1
                };
                // Most runs are short, and a fixed eight pixels are written much faster than a
                // counted few. What goes past the run is overwritten by the next ones.
                match pixels[at..].first_chunk_mut::<8>() {
                    Some(eight) if length <= 8 => *eight = [value; 8],
                    _ => pixels[at..at + length].fill(value),
                }
                at += length;
            }
        }
    }
    Ok(())
}

/// What lives only as long as the session does.
struct State {
    zlib: Decompress,
    input: Box<[u8]>,
    /// Compressed bytes read and not yet unpacked: `input[taken..filled]`.
    taken: usize,
    filled: usize,
    output: Box<[u8]>,
    /// Unpacked bytes not yet parsed: `output[start..end]`.
    start: usize,
    end: usize,
}

impl State {
    /// Unpacks until `want` bytes are ready or the rectangle's data is used up.
    /// `left` is what of that data is still on the wire.
    async fn fill<S>(&mut self, wire: &mut S, left: &mut usize, want: usize) -> Result<(), VncError>
    where
        S: AsyncRead + Unpin,
    {
        if self.end - self.start >= want {
            return Ok(());
        }
        self.output.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        while self.end < want {
            if self.taken == self.filled && *left > 0 {
                let most = INPUT.min(*left);
                let read = wire.read(&mut self.input[..most]).await?;
                if read == 0 {
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
                }
                *left -= read;
                (self.taken, self.filled) = (0, read);
            }
            let (read, written) = (self.zlib.total_in(), self.zlib.total_out());
            let status = self
                .zlib
                .decompress(
                    &self.input[self.taken..self.filled],
                    &mut self.output[self.end..],
                    FlushDecompress::None,
                )
                .map_err(|_| bad("damaged zlib stream"))?;
            let read = (self.zlib.total_in() - read) as usize;
            let written = (self.zlib.total_out() - written) as usize;
            self.taken += read;
            self.end += written;
            if status == Status::StreamEnd {
                return Err(bad("the zlib stream was ended"));
            }
            if read == 0 && written == 0 {
                if self.taken < self.filled {
                    return Err(bad("zlib makes no progress"));
                }
                if *left == 0 {
                    break;
                }
            }
        }
        Ok(())
    }
}

pub struct Decoder {
    /// Taken while a rectangle is decoded: after an error the stream cannot be continued.
    state: Option<State>,
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            state: Some(State {
                zlib: Decompress::new(true),
                input: vec![0; INPUT].into_boxed_slice(),
                taken: 0,
                filled: 0,
                output: vec![0; OUTPUT].into_boxed_slice(),
                start: 0,
                end: 0,
            }),
        }
    }

    pub async fn decode<S, F, Fut>(
        &mut self,
        format: &PixelFormat,
        rect: &Rect,
        input: &mut S,
        output_func: &F,
    ) -> Result<(), VncError>
    where
        S: AsyncRead + Unpin,
        F: Fn(VncEvent) -> Fut,
        Fut: Future<Output = Result<(), VncError>>,
    {
        crate::limits::dimensions(rect.width, rect.height)?;
        format.validate()?;
        // Only the formats whose CPIXEL is the low three bytes of a little-endian pixel.
        if format.bits_per_pixel != 32
            || format.depth > 24
            || format.true_color_flag != 1
            || format.big_endian_flag != 0
            || [
                (format.red_max, format.red_shift),
                (format.green_max, format.green_shift),
                (format.blue_max, format.blue_shift),
            ]
            .iter()
            .any(|&(max, shift)| (u64::from(max) << shift) > 0x00ff_ffff)
        {
            error!("ZRLE: unsupported pixel format");
            return Err(VncError::WrongPixelFormat);
        }
        let mut left = input.read_u32().await? as usize;
        if left > crate::limits::MAX_COMPRESSED {
            return Err(bad("compressed data over the limit"));
        }
        let mut state = self
            .state
            .take()
            .ok_or_else(|| bad("the stream is broken"))?;

        for y in (0..rect.height).step_by(usize::from(TILE)) {
            let height = TILE.min(rect.height - y);
            for x in (0..rect.width).step_by(usize::from(TILE)) {
                let width = TILE.min(rect.width - x);
                state.fill(input, &mut left, TILE_BYTES).await?;
                let mut bytes = Bytes(&state.output[state.start..state.end]);
                let mut pixels = vec![Pixel::default(); usize::from(width) * usize::from(height)];
                tile(&mut bytes, usize::from(width), &mut pixels)?;
                state.start = state.end - bytes.0.len();
                output_func(VncEvent::RawImage(
                    Rect {
                        x: rect.x.saturating_add(x),
                        y: rect.y.saturating_add(y),
                        width,
                        height,
                    },
                    pixels.into_flattened(),
                ))
                .await?;
            }
        }

        // The end of the compressed data (the flush marker) unpacks to nothing. A careless server
        // may send a little more, which is skipped; much more ends it, so a bomb is never unpacked.
        let mut extra = 0;
        loop {
            state.fill(input, &mut left, 1).await?;
            if state.start == state.end {
                break;
            }
            extra += state.end - state.start;
            if extra > MAX_EXTRA {
                return Err(bad("far more data than the rectangle holds"));
            }
            state.start = state.end;
        }
        self.state = Some(state);
        Ok(())
    }
}
