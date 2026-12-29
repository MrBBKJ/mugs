//! Character encoding between a server (e.g. ISO-8859-2 on AIX) and the terminal (UTF-8).
//! WHATWG encodings come from `encoding_rs`; DOS/OEM, Mac and HP code pages from
//! [`crate::charsets`] tables.

use encoding_rs::{EncoderResult, Encoding, UTF_8};

use crate::charsets::{TABLES, Table};

/// An encoding a terminal session can use.
#[derive(Clone, Copy)]
pub enum Charset {
    Whatwg(&'static Encoding),
    Table(&'static Table),
}

impl Charset {
    pub const UTF8: Charset = Charset::Whatwg(UTF_8);

    /// By name or alias (case does not matter). Not UTF-16, "replacement" or ISO-2022-JP:
    /// a terminal needs an encoding that passes ASCII control bytes (ESC above all) as they are.
    pub fn for_label(label: &str) -> Option<Charset> {
        let label = label.trim();
        if let Some(t) = TABLES.iter().find(|t| {
            t.name.eq_ignore_ascii_case(label)
                || t.labels.iter().any(|l| l.eq_ignore_ascii_case(label))
        }) {
            return Some(Charset::Table(t));
        }
        let e = Encoding::for_label(label.as_bytes())?;
        (e.output_encoding() == e && e != encoding_rs::REPLACEMENT && e != encoding_rs::ISO_2022_JP)
            .then_some(Charset::Whatwg(e))
    }

    pub fn name(self) -> &'static str {
        match self {
            Charset::Whatwg(e) => e.name(),
            Charset::Table(t) => t.name,
        }
    }
}

/// Whole server text at once (a file name, a message): an incomplete character at the end
/// becomes U+FFFD instead of waiting for more, as [`Decoder`] does for a stream.
pub fn decode_whole(charset: Charset, bytes: &[u8]) -> String {
    match charset {
        Charset::Whatwg(e) => e.decode_without_bom_handling(bytes).0.into_owned(),
        // A table maps byte by byte, so nothing waits.
        Charset::Table(_) => String::from_utf8(Decoder::new(charset).decode(bytes.to_vec()))
            .expect("a table decodes to UTF-8"),
    }
}

/// Server bytes to UTF-8 for xterm. Keeps state, so a character split across reads survives.
pub enum Decoder {
    /// UTF-8 goes through untouched: xterm decodes it itself.
    Pass,
    Whatwg(encoding_rs::Decoder),
    Table(&'static Table),
}

impl Decoder {
    pub fn new(charset: Charset) -> Self {
        match charset {
            Charset::Whatwg(e) if e == UTF_8 => Decoder::Pass,
            Charset::Whatwg(e) => Decoder::Whatwg(e.new_decoder_without_bom_handling()),
            Charset::Table(t) => Decoder::Table(t),
        }
    }

    pub fn decode(&mut self, bytes: Vec<u8>) -> Vec<u8> {
        match self {
            Decoder::Pass => bytes,
            Decoder::Whatwg(d) => {
                let capacity = d
                    .max_utf8_buffer_length(bytes.len())
                    .unwrap_or(bytes.len() * 3 + 16);
                let mut out = String::with_capacity(capacity);
                let _ = d.decode_to_string(&bytes, &mut out, false);
                out.into_bytes()
            }
            Decoder::Table(t) => {
                let mut out = String::with_capacity(bytes.len() * 2);
                for b in bytes {
                    out.push(if b < 0x80 {
                        char::from(b)
                    } else {
                        t.high[usize::from(b - 0x80)]
                    });
                }
                out.into_bytes()
            }
        }
    }
}

/// Whether `text` reaches the server as it reads: in some encodings the bytes of other
/// characters hold ASCII ones (Shift_JIS `ポ` ends in `|`), and a missing character turns
/// into `?`, so a command would not be the one shown.
pub fn sent_as_shown(charset: Charset, text: &str) -> bool {
    encode(charset, text)
        .into_iter()
        .filter(u8::is_ascii)
        .eq(text.bytes().filter(u8::is_ascii))
}

/// `Some` when the bytes would not read as shown ([`sent_as_shown`]): `text` as decoded back,
/// which may look the same (Shift_JIS `ポ` holds a `|` byte).
pub fn read_as(charset: Charset, text: &str) -> Option<String> {
    (!sent_as_shown(charset, text)).then(|| decode_whole(charset, &encode(charset, text)))
}

/// Keyboard text to server bytes. Characters the encoding cannot represent become `?`.
pub fn encode(charset: Charset, text: &str) -> Vec<u8> {
    let encoding = match charset {
        Charset::Table(t) => {
            return text
                .chars()
                .map(|c| {
                    if c.is_ascii() {
                        c as u8
                    } else {
                        t.high
                            .iter()
                            .position(|&h| h == c && h != char::REPLACEMENT_CHARACTER)
                            .map_or(b'?', |i| 0x80 + i as u8)
                    }
                })
                .collect();
        }
        Charset::Whatwg(e) => e,
    };
    if encoding == UTF_8 {
        return text.as_bytes().to_vec();
    }
    let mut encoder = encoding.new_encoder();
    let mut out = Vec::with_capacity(text.len() + 16);
    let mut rest = text;
    loop {
        let capacity = encoder
            .max_buffer_length_from_utf8_without_replacement(rest.len())
            .unwrap_or(rest.len() * 4 + 16);
        let mut buf = vec![0u8; capacity];
        let (result, read, written) =
            encoder.encode_from_utf8_without_replacement(rest, &mut buf, true);
        out.extend_from_slice(&buf[..written]);
        rest = &rest[read..];
        match result {
            EncoderResult::InputEmpty => return out,
            EncoderResult::Unmappable(_) => out.push(b'?'),
            EncoderResult::OutputFull => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::{GBK, ISO_8859_2};

    #[test]
    fn text_whose_bytes_would_read_as_other_characters_is_told() {
        let sent = |label, text| sent_as_shown(Charset::for_label(label).unwrap(), text);
        for (label, text) in [
            ("shift_jis", "echo \u{30dd}sh"), // ends in 0x7c: a pipe
            ("euc-jp", "echo \u{a5}"),        // a backslash
            ("iso-8859-2", "echo \u{20ac}"),  // missing: `?`
        ] {
            assert!(!sent(label, text), "{label}");
            assert!(sent(label, "sudo -i\n\techo a|b"), "{label}: plain ASCII");
        }
        let latin2 = Charset::for_label("iso-8859-2").unwrap();
        assert_eq!(read_as(latin2, "a \u{20ac}").as_deref(), Some("a ?"));
        assert_eq!(read_as(latin2, "zażółć"), None);
        let sjis = Charset::for_label("shift_jis").unwrap();
        let pipe = "echo \u{30dd}sh";
        assert_eq!(read_as(sjis, pipe).as_deref(), Some(pipe));
        assert!(sent("iso-8859-2", "echo zażółć"));
        assert!(sent("utf-8", "echo zażółć \u{20ac}"));
    }

    #[test]
    fn polish_letters_round_trip_through_iso_8859_2() {
        let wire = encode(Charset::Whatwg(ISO_8859_2), "zażółć");
        assert_eq!(wire, [b'z', b'a', 0xBF, 0xF3, 0xB3, 0xE6]);
        assert_eq!(
            Decoder::new(Charset::Whatwg(ISO_8859_2)).decode(wire),
            "zażółć".as_bytes()
        );
    }

    #[test]
    fn unmappable_characters_become_question_marks() {
        assert_eq!(encode(Charset::Whatwg(ISO_8859_2), "a€b✓"), b"a?b?");
    }

    #[test]
    fn a_character_split_across_reads_is_kept() {
        let mut d = Decoder::new(Charset::Whatwg(GBK));
        let wire = encode(Charset::Whatwg(GBK), "中");
        let mut text = d.decode(wire[..1].to_vec());
        text.extend(d.decode(wire[1..].to_vec()));
        assert_eq!(text, "中".as_bytes());
    }

    #[test]
    fn a_cut_character_at_the_end_of_whole_text_is_shown() {
        let sjis = Charset::for_label("shift_jis").unwrap();
        assert_eq!(decode_whole(sjis, b"a\x82"), "a\u{fffd}");
        assert_eq!(decode_whole(Charset::UTF8, b"a\xc5"), "a\u{fffd}");
        assert_eq!(decode_whole(sjis, &encode(sjis, "\u{30dd}")), "\u{30dd}");
    }

    #[test]
    fn utf8_passes_through_unchanged() {
        let raw = b"\xc5\xbc partial \xc3".to_vec();
        assert_eq!(Decoder::new(Charset::UTF8).decode(raw.clone()), raw);
        assert_eq!(encode(Charset::UTF8, "żółw"), "żółw".as_bytes());
    }

    #[test]
    fn dos_and_mac_code_pages_round_trip() {
        let cp852 = Charset::for_label("CP852").unwrap();
        assert_eq!(cp852.name(), "IBM852");
        // Polish letters in CP852: ą 0xA5, ł 0x88, ż 0xBE, Ś 0x97.
        let wire = encode(cp852, "ąłżŚ ok");
        assert_eq!(wire, [0xA5, 0x88, 0xBE, 0x97, b' ', b'o', b'k']);
        assert_eq!(Decoder::new(cp852).decode(wire), "ąłżŚ ok".as_bytes());
        // Box drawing in CP437, as old menus draw frames.
        let cp437 = Charset::for_label("437").unwrap();
        assert_eq!(
            Decoder::new(cp437).decode(vec![0xC9, 0xCD, 0xBB]),
            "╔═╗".as_bytes()
        );
        assert_eq!(encode(cp437, "€"), b"?");
        assert_eq!(Charset::for_label("x-mac-ce").unwrap().name(), "x-mac-ce");
        // Control bytes stay control bytes (escape sequences pass).
        assert_eq!(Decoder::new(cp437).decode(b"\x1b[0m".to_vec()), b"\x1b[0m");
    }

    /// The names in the host editor's list (`ENCODINGS` in api.ts).
    fn offered() -> Vec<&'static str> {
        let api = include_str!("../../../ui/src/lib/api.ts");
        let start = api.find("export const ENCODINGS").unwrap();
        let block = &api[start..start + api[start..].find("\n];").unwrap()];
        block
            .split("['")
            .skip(1)
            .map(|rest| &rest[..rest.find('\'').unwrap()])
            .collect()
    }

    #[test]
    fn every_encoding_the_editor_offers_is_accepted() {
        let names = offered();
        assert!(names.len() > 50, "{names:?}");
        for n in names {
            let c = Charset::for_label(n).unwrap_or_else(|| panic!("{n} is not accepted"));
            assert_eq!(c.name(), n, "the editor shows the canonical name");
        }
    }

    #[test]
    fn escape_sequences_pass_in_every_offered_encoding() {
        for n in offered() {
            let c = Charset::for_label(n).unwrap();
            assert_eq!(
                Decoder::new(c).decode(b"\x1b[0m".to_vec()),
                b"\x1b[0m",
                "{n}"
            );
            assert_eq!(encode(c, "\x1b[A\x0e\x0f"), b"\x1b[A\x0e\x0f", "{n}");
        }
    }

    #[test]
    fn labels_resolve_to_terminal_encodings_only() {
        assert_eq!(Charset::for_label(" latin2 ").unwrap().name(), "ISO-8859-2");
        assert!(Charset::for_label("utf-16le").is_none());
        assert!(Charset::for_label("replacement").is_none());
        assert!(Charset::for_label("iso-2022-jp").is_none());
        assert!(Charset::for_label("nie-ma").is_none());
        // Every table is complete and its names are unique.
        let mut names: Vec<_> = TABLES.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TABLES.len());
    }
}
