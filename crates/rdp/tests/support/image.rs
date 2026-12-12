// Clipboard and sound test data, shared by tests/session.rs and the test server
// (crates/rdp-testserver, which includes this file by path): both sides must agree on it.

/// The file the test server puts on its clipboard.
#[allow(dead_code)]
pub const SERVER_FILE: &[u8] = b"zawartosc pliku z serwera\n";

/// The sound block the test server plays once the client takes sound: two stereo frames of
/// 16-bit PCM at 44.1 kHz.
#[allow(dead_code)]
pub const SERVER_SOUND: &[u8] = &[0x00, 0x40, 0x00, 0xc0, 0xff, 0x7f, 0x01, 0x80];

/// Width, height and RGBA pixels: odd width, over 1 MiB as RGBA, every pixel different (a
/// flipped row or a swapped channel shows), opaque.
pub fn rgba() -> (u32, u32, Vec<u8>) {
    let (width, height) = (401u32, 701u32);
    let pixels = (0..width * height)
        .flat_map(|i| [(i * 3) as u8, (i * 5 + 1) as u8, (i / 7) as u8, 255])
        .collect();
    (width, height, pixels)
}

/// The test image as a DIB: `bits` 24 (rows padded to 4 bytes) or 32, bottom-up.
#[allow(dead_code)] // only the server builds DIBs
pub fn dib(bits: u16) -> Vec<u8> {
    let (w, h, pixels) = rgba();
    let (w, h) = (w as usize, h as usize);
    let px = usize::from(bits / 8);
    let stride = (w * px + 3) & !3;
    let mut d = Vec::new();
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&(w as i32).to_le_bytes());
    d.extend_from_slice(&(h as i32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&bits.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&((stride * h) as u32).to_le_bytes());
    d.extend_from_slice(&[0; 16]);
    for y in (0..h).rev() {
        let start = d.len();
        for p in pixels[y * w * 4..(y + 1) * w * 4].chunks(4) {
            d.extend_from_slice(&[p[2], p[1], p[0]]);
            if bits == 32 {
                d.push(0);
            }
        }
        d.resize(start + stride, 0);
    }
    d
}
