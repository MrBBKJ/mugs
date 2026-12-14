//! What a stream makes the decoder allocate, read from its sequence parameter set (H.264,
//! 7.3.2.1.1) before any decoder sees it. The size shown may be a small part of the coded one.

use crate::MAX_SIDE;

/// The most 16x16 blocks the pictures a decoder keeps may have together: the limit of the
/// highest level (6.2), about 270 MB.
const MAX_KEPT_BLOCKS: u64 = 696_320;

/// An error if a picture of this stream is too large, keeps too many others in memory, or is not
/// 8-bit 4:2:0.
pub fn check(sps: &[u8]) -> Result<(), String> {
    let coded = read(sps).ok_or("invalid H.264 parameter set")?;
    let max = MAX_SIDE as u64 / 16;
    if !coded.plain {
        return Err("H.264 picture format not supported".into());
    }
    if coded.width > max
        || coded.height > max
        || coded.width * coded.height * coded.kept.max(1) > MAX_KEPT_BLOCKS
    {
        return Err("H.264 picture from the server is too large".into());
    }
    Ok(())
}

/// The sets a decoder may get: each checked, and saying how many pictures it keeps (the
/// server's own VUI could make the decoder keep more than `check` allowed for).
pub fn checked(sps: &[&[u8]]) -> Result<Vec<Vec<u8>>, String> {
    sps.iter()
        .map(|set| {
            check(set)?;
            in_order(set).ok_or_else(|| "invalid H.264 parameter set".into())
        })
        .collect()
}

/// The same set saying that pictures come in the order they are shown, as in an RDP session.
/// Microsoft's decoder otherwise holds them back, waiting for ones to show earlier. The rest of
/// the optional part (VUI) goes: only colours and times that the decoder does not need.
pub fn in_order(sps: &[u8]) -> Option<Vec<u8>> {
    let coded = read(sps)?;
    let mut bits = Bits {
        data: unescaped(sps)?,
        at: 0,
    };
    let mut out: Vec<bool> = (0..coded.vui)
        .map(|_| bits.bit().map(|b| b == 1))
        .collect::<Option<_>>()?;
    let ue = |out: &mut Vec<bool>, n: u64| {
        let len = u64::BITS - (n + 1).leading_zeros();
        out.extend((1..len).map(|_| false));
        out.extend((0..len).rev().map(|i| (n + 1) >> i & 1 == 1));
    };
    out.push(true); // VUI follows
    out.extend([false; 8]); // none of its other parts
    out.extend([true, true]); // limits follow; motion may point outside the picture
    // No limits on sizes and motion, no picture out of order, as many kept as it says.
    for n in [0, 0, 16, 16, 0, coded.kept] {
        ue(&mut out, n);
    }
    out.push(true); // the end
    let mut set = vec![*sps.first()?];
    let mut zeros = 0;
    for byte in out.chunks(8) {
        let byte = (0..8).fold(0, |n, i| n << 1 | u8::from(byte.get(i) == Some(&true)));
        if zeros >= 2 && byte <= 3 {
            set.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        set.push(byte);
    }
    Some(set)
}

struct Coded {
    /// In blocks of 16x16 points.
    width: u64,
    height: u64,
    /// Earlier pictures kept for the next ones.
    kept: u64,
    /// 8 bits and 4:2:0.
    plain: bool,
    /// Where the optional part (VUI) starts, in bits past the header byte.
    vui: usize,
}

struct Bits {
    data: Vec<u8>,
    at: usize,
}

impl Bits {
    fn bit(&mut self) -> Option<u64> {
        let byte = *self.data.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(u64::from(bit))
    }

    fn bits(&mut self, count: u32) -> Option<u64> {
        (0..count).try_fold(0, |n, _| Some(n << 1 | self.bit()?))
    }

    /// Exp-Golomb, unsigned.
    fn ue(&mut self) -> Option<u64> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 32 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.bits(zeros)?)
    }

    /// Exp-Golomb, signed.
    fn se(&mut self) -> Option<i64> {
        let n = i64::try_from(self.ue()?).ok()?;
        Some(if n % 2 == 1 { n / 2 + 1 } else { -(n / 2) })
    }

    fn scaling_list(&mut self, size: usize) -> Option<()> {
        let (mut last, mut next) = (8, 8);
        for _ in 0..size {
            if next != 0 {
                next = (last + self.se()?).rem_euclid(256);
            }
            if next != 0 {
                last = next;
            }
        }
        Some(())
    }
}

/// Past the header byte; a 3 after two zeros is only there to keep start codes out.
fn unescaped(sps: &[u8]) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(sps.len());
    let mut zeros = 0;
    for &b in sps.get(1..)? {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        data.push(b);
    }
    Some(data)
}

fn read(sps: &[u8]) -> Option<Coded> {
    let mut r = Bits {
        data: unescaped(sps)?,
        at: 0,
    };
    let profile = r.bits(8)?;
    r.bits(16)?; // constraints, level
    r.ue()?; // id
    let mut plain = true;
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        let chroma = r.ue()?;
        if chroma == 3 {
            r.bit()?;
        }
        plain = chroma == 1 && r.ue()? == 0 && r.ue()? == 0;
        if !plain {
            return Some(Coded {
                width: 0,
                height: 0,
                kept: 0,
                plain,
                vui: 0,
            });
        }
        r.bit()?; // lossless bypass
        if r.bit()? == 1 {
            for list in 0..8 {
                if r.bit()? == 1 {
                    r.scaling_list(if list < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.ue()?; // bits of the frame number
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.bit()?;
            r.se()?;
            r.se()?;
            for _ in 0..r.ue().filter(|&n| n <= 255)? {
                r.se()?;
            }
        }
        _ => {}
    }
    let kept = r.ue()?;
    r.bit()?; // gaps
    let width = r.ue()? + 1;
    let rows = r.ue()? + 1;
    // Interlaced: the height is that of one field.
    let frames_only = r.bit()?;
    let height = rows * (2 - frames_only);
    if frames_only == 0 {
        r.bit()?;
    }
    r.bit()?; // direct 8x8
    if r.bit()? == 1 {
        for _ in 0..4 {
            r.ue()?; // cut off at each side
        }
    }
    (kept <= 16).then_some(Coded {
        width,
        height,
        kept,
        plain,
        vui: r.at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A main profile set with this coded size in blocks, shown as 64x64.
    fn set(width: u64, height: u64, kept: u64, frames_only: u64) -> Vec<u8> {
        let mut bits = String::new();
        let ue = |bits: &mut String, n: u64| {
            let digits = format!("{:b}", n + 1);
            bits.push_str(&"0".repeat(digits.len() - 1));
            bits.push_str(&digits);
        };
        for n in [0, 0, 2, kept] {
            ue(&mut bits, n);
        }
        bits.push('0');
        ue(&mut bits, width - 1);
        ue(&mut bits, height - 1);
        bits.push(char::from(b'0' + frames_only as u8));
        if frames_only == 0 {
            bits.push('0');
        }
        bits.push_str("11"); // direct 8x8, cropped
        for n in [0, width * 8 - 32, 0, height * 8 - 32] {
            ue(&mut bits, n);
        }
        bits.push_str("01");
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let mut sps = vec![0x67, 77, 0, 62];
        let mut zeros = 0;
        for byte in bits.as_bytes().chunks(8) {
            let b = byte.iter().fold(0, |n, &c| n << 1 | (c - b'0'));
            if zeros >= 2 && b <= 3 {
                sps.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            sps.push(b);
        }
        sps
    }

    #[test]
    fn the_coded_size_counts_not_the_shown_one() {
        assert!(check(&set(142, 82, 4, 1)).is_ok());
        assert!(check(&set(512, 512, 2, 1)).is_ok());
        for (bad, why) in [
            (set(1024, 1024, 1, 1), "wide and high"),
            (set(4, 1024, 1, 1), "high"),
            (set(4, 512, 1, 0), "high in two fields"),
            (set(512, 512, 16, 1), "many kept"),
            (set(4, 4, 17, 1), "more than the format allows"),
        ] {
            assert!(check(&bad).is_err(), "{why}");
        }
    }

    #[test]
    fn a_set_says_its_pictures_come_in_order() {
        for set in [set(142, 82, 4, 1), set(4, 64, 1, 0)] {
            let new = in_order(&set).unwrap();
            let (old, now) = (read(&set).unwrap(), read(&new).unwrap());
            assert_eq!(
                (old.width, old.height, old.kept),
                (now.width, now.height, now.kept)
            );
            // 1, eight times 0, 11, and 1 1 000010001 000010001 1 (no picture out of order).
            let mut bits = Bits {
                data: unescaped(&new).unwrap(),
                at: now.vui,
            };
            assert_eq!(bits.bits(11), Some(0b100_0000_0011));
            let said: Vec<_> = (0..6).map(|_| bits.ue().unwrap()).collect();
            assert_eq!(said, [0, 0, 16, 16, 0, old.kept]);
            assert_eq!(in_order(&new).unwrap(), new, "said once");
        }
    }

    #[test]
    fn a_broken_set_is_refused() {
        let good = set(142, 82, 4, 1);
        for len in 0..9 {
            assert!(check(&good[..len]).is_err(), "{len}");
            assert!(in_order(&good[..len]).is_none(), "{len}");
        }
        // Any bytes: an answer, never a panic.
        for b in 0..=255 {
            let _ = (check(&[b; 64]), in_order(&[b; 64]));
        }
        assert!(check(&[0; 4096]).is_err());
    }
}
