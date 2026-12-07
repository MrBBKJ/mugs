//! Clipboard bitmaps in the Windows DIB format (CF_DIB): a BITMAPINFOHEADER (or a longer V4/V5
//! header) and the pixel rows. Server data is untrusted: sizes are checked (with checked
//! arithmetic) before anything is allocated, and only plain 24/32-bit images are accepted.

use rdp_proto::image::{Rgba, size_ok};

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const HEADER: usize = 40;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// RGBA (opaque: CF_DIB has no defined alpha) from a server's DIB, or `None` if it is not a
/// 24/32-bit uncompressed bitmap within the clipboard limits.
pub fn to_rgba(dib: &[u8]) -> Option<Rgba> {
    let header = u32_at(dib, 0)? as usize;
    let width = i32::from_le_bytes(dib.get(4..8)?.try_into().ok()?);
    let height = i32::from_le_bytes(dib.get(8..12)?.try_into().ok()?);
    let bits = u16_at(dib, 14)?;
    let compression = u32_at(dib, 16)?;
    let colors = u32_at(dib, 32)? as usize;
    if header < HEADER || header > dib.len() || width <= 0 || height == 0 {
        return None;
    }
    let (w, h) = (width.unsigned_abs(), height.unsigned_abs());
    if !size_ok(w, h) || !matches!(bits, 24 | 32) {
        return None;
    }
    // The three colour masks follow a 40-byte header; longer headers hold them inside.
    let masks_at = HEADER;
    let mut data = header;
    match compression {
        BI_RGB => {}
        BI_BITFIELDS if bits == 32 => {
            if header == HEADER {
                data = data.checked_add(12)?;
            }
            let masks = (
                u32_at(dib, masks_at)?,
                u32_at(dib, masks_at + 4)?,
                u32_at(dib, masks_at + 8)?,
            );
            // Only the usual layout (as BI_RGB); anything else is refused, not guessed.
            if masks != (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) {
                return None;
            }
        }
        _ => return None,
    }
    // A colour table is allowed (and skipped) for these depths; at most 256 entries.
    if colors > 256 {
        return None;
    }
    data = data.checked_add(colors * 4)?;
    let px = usize::from(bits / 8);
    let stride = (w as usize).checked_mul(px)?.checked_add(3)? & !3;
    let end = data.checked_add(stride.checked_mul(h as usize)?)?;
    let rows = dib.get(data..end)?;
    let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for y in 0..h as usize {
        // Positive height: rows bottom-up.
        let row = if height > 0 { h as usize - 1 - y } else { y };
        let line = &rows[row * stride..row * stride + (w as usize) * px];
        for p in line.chunks_exact(px) {
            pixels.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
    }
    Some(Rgba {
        width: w,
        height: h,
        pixels,
    })
}

/// A 32-bit bottom-up DIB for a server (no alpha: pixels are put on white first).
pub fn from_rgba(image: &Rgba) -> Option<Vec<u8>> {
    let (w, h) = (image.width as usize, image.height as usize);
    if !size_ok(image.width, image.height) || image.pixels.len() != w * h * 4 {
        return None;
    }
    let size = u32::try_from(w * h * 4).ok()?;
    let mut out = Vec::with_capacity(HEADER + w * h * 4);
    out.extend_from_slice(&(HEADER as u32).to_le_bytes());
    out.extend_from_slice(&i32::try_from(w).ok()?.to_le_bytes());
    out.extend_from_slice(&i32::try_from(h).ok()?.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&BI_RGB.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&[0; 16]); // resolution, colour table: none
    let over_white =
        |c: u8, a: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
    for y in (0..h).rev() {
        for &[r, g, b, a] in image.pixels[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0 {
            out.extend_from_slice(&[over_white(b, a), over_white(g, a), over_white(r, a), 0]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(w: u32, h: u32) -> Rgba {
        // Every pixel different, opaque: a flipped row or a swapped channel shows.
        let pixels = (0..w * h)
            .flat_map(|i| [(i * 3) as u8, (i * 5 + 1) as u8, (i * 7 + 2) as u8, 255])
            .collect();
        Rgba {
            width: w,
            height: h,
            pixels,
        }
    }

    #[test]
    fn a_bitmap_goes_out_and_back_unchanged() {
        let image = pattern(5, 3);
        assert_eq!(to_rgba(&from_rgba(&image).unwrap()), Some(image));
    }

    #[test]
    fn twenty_four_bit_rows_are_padded_and_top_down_works() {
        // 3×2, 24-bit, top-down (negative height): rows of 9 bytes padded to 12.
        let mut dib = vec![0; HEADER];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&3i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-2i32).to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 0, 0]);
        dib.extend_from_slice(&[10, 11, 12, 13, 14, 15, 16, 17, 18, 0, 0, 0]);
        let rgba = to_rgba(&dib).unwrap();
        assert_eq!((rgba.width, rgba.height), (3, 2));
        assert_eq!(
            &rgba.pixels[..4],
            &[3, 2, 1, 255],
            "BGR → RGB, first row first"
        );
        assert_eq!(&rgba.pixels[12..16], &[12, 11, 10, 255]);
    }

    #[test]
    fn hostile_bitmaps_are_refused() {
        let good = from_rgba(&pattern(4, 4)).unwrap();
        let with = |at: usize, v: &[u8]| {
            let mut d = good.clone();
            d[at..at + v.len()].copy_from_slice(v);
            d
        };
        assert!(to_rgba(&good[..good.len() - 1]).is_none(), "cut short");
        assert!(
            to_rgba(&with(4, &100_000i32.to_le_bytes())).is_none(),
            "too wide"
        );
        assert!(
            to_rgba(&with(8, &(-100_000i32).to_le_bytes())).is_none(),
            "too tall"
        );
        assert!(
            to_rgba(&with(4, &(-4i32).to_le_bytes())).is_none(),
            "negative width"
        );
        assert!(
            to_rgba(&with(14, &8u16.to_le_bytes())).is_none(),
            "8-bit palette"
        );
        assert!(to_rgba(&with(16, &1u32.to_le_bytes())).is_none(), "RLE");
        assert!(
            to_rgba(&with(0, &u32::MAX.to_le_bytes())).is_none(),
            "header length"
        );
        assert!(
            to_rgba(&with(32, &u32::MAX.to_le_bytes())).is_none(),
            "colour table"
        );
        // Bit fields with an unusual layout: refused, not guessed.
        let mut odd = with(16, &BI_BITFIELDS.to_le_bytes());
        odd.splice(
            HEADER..HEADER,
            [0, 0, 0, 0xFF, 0, 0xFF, 0, 0, 0, 0, 0xFF, 0],
        );
        assert!(to_rgba(&odd).is_none());
        // The usual bit fields: read like BI_RGB.
        let mut usual = with(16, &BI_BITFIELDS.to_le_bytes());
        usual.splice(
            HEADER..HEADER,
            [0, 0, 0xFF, 0, 0, 0xFF, 0, 0, 0xFF, 0, 0, 0],
        );
        assert_eq!(to_rgba(&usual), to_rgba(&good));
        assert!(to_rgba(&[]).is_none());
    }

    #[test]
    fn transparency_is_put_on_white() {
        let half = Rgba {
            width: 1,
            height: 1,
            pixels: vec![0, 0, 0, 128],
        };
        let back = to_rgba(&from_rgba(&half).unwrap()).unwrap();
        assert_eq!(back.pixels, vec![127, 127, 127, 255]);
    }
}
