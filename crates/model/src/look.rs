//! Terminal appearance (M8 stage 4): font, colours, cursor, history, tab colour.
//!
//! Every field inherits on its own, like the other settings. Values come from the synced
//! file, so [`Appearance::check`] runs on save and [`Look`] drops anything invalid on use.

use serde::{Deserialize, Serialize};

use crate::{Inherited, Source};

pub const FONT_SIZES: std::ops::RangeInclusive<u8> = 8..=32;
pub const MAX_SCROLLBACK: u32 = 100_000;
/// Line height in percent of the font size.
pub const LINE_HEIGHTS: std::ops::RangeInclusive<u8> = 100..=200;
pub const MAX_FONT_FAMILY: usize = 64;
pub const MAX_ANSWERBACK: usize = 32;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    /// One font name; unset or unknown: the app's monospace font.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<Colors>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_style: Option<CursorStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_blink: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollback: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<u8>,
    /// Bold text in the bright colours (xterm's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold_bright: Option<bool>,
    /// A colour on the tab and around the terminal, e.g. red for production.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_color: Option<TabColor>,
}

impl Appearance {
    pub fn is_empty(&self) -> bool {
        *self == Appearance::default()
    }
}

/// A built-in colour scheme (the colours themselves live in the UI) or own colours.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(tag = "scheme", rename_all = "kebab-case")]
pub enum Colors {
    /// The colours of the program's own theme (chosen on each computer), so the terminal
    /// matches the window around it.
    #[default]
    App,
    Dark,
    Light,
    Dracula,
    SolarizedDark,
    SolarizedLight,
    Green,
    Amber,
    Vt,
    Custom(Palette),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: String,
    pub foreground: String,
    pub cursor: String,
    pub selection: String,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    pub ansi: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TabColor {
    /// No colour, also when the defaults set one.
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
}

/// National replacement character set put in G0 when a session starts (VT220 NRCS).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Nrcs {
    British,
    Dutch,
    Finnish,
    French,
    FrenchCanadian,
    German,
    Italian,
    NorwegianDanish,
    Spanish,
    Swedish,
    Swiss,
}

/// `#rrggbb`.
pub fn check_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Letters, digits, spaces and `-`, 1–64 characters (no quotes or commas: one font name).
pub fn check_font_family(f: &str) -> bool {
    let n = f.chars().count();
    n > 0
        && n <= MAX_FONT_FAMILY
        && !f.trim().is_empty()
        && f.chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '-')
}

/// Printable ASCII, at most 32 characters (sent when the server asks with ENQ).
pub fn check_answerback(a: &str) -> bool {
    a.len() <= MAX_ANSWERBACK && a.bytes().all(|b| (0x20..0x7f).contains(&b))
}

impl Palette {
    pub fn is_valid(&self) -> bool {
        [
            &self.background,
            &self.foreground,
            &self.cursor,
            &self.selection,
        ]
        .into_iter()
        .chain(&self.ansi)
        .all(|c| check_color(c))
            && self.ansi.len() == 16
    }
}

impl Colors {
    pub fn is_valid(&self) -> bool {
        match self {
            Colors::Custom(p) => p.is_valid(),
            _ => true,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LookError {
    FontFamily,
    FontSize,
    Colors,
    Scrollback,
    LineHeight,
}

impl std::fmt::Display for LookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            LookError::FontFamily => "font name: letters, digits, spaces and -, at most 64",
            LookError::FontSize => "font size out of range",
            LookError::Colors => "colours must be #rrggbb, 16 ANSI colours",
            LookError::Scrollback => "history too long",
            LookError::LineHeight => "line height out of range",
        })
    }
}

impl std::error::Error for LookError {}

impl Appearance {
    pub fn check(&self) -> Result<(), LookError> {
        if self
            .font_family
            .as_deref()
            .is_some_and(|f| !check_font_family(f))
        {
            return Err(LookError::FontFamily);
        }
        if self.font_size.is_some_and(|s| !FONT_SIZES.contains(&s)) {
            return Err(LookError::FontSize);
        }
        if self.colors.as_ref().is_some_and(|c| !c.is_valid()) {
            return Err(LookError::Colors);
        }
        if self.scrollback.is_some_and(|s| s > MAX_SCROLLBACK) {
            return Err(LookError::Scrollback);
        }
        if self.line_height.is_some_and(|h| !LINE_HEIGHTS.contains(&h)) {
            return Err(LookError::LineHeight);
        }
        Ok(())
    }
}

/// Effective appearance, each value with where it came from. Invalid values (a file from
/// another device) are skipped as if unset.
#[derive(Debug)]
pub struct Look<'a> {
    /// `None`: the app's own font.
    pub font_family: Option<Inherited<&'a str>>,
    pub font_size: Inherited<u8>,
    pub colors: Inherited<&'a Colors>,
    pub cursor_style: Inherited<CursorStyle>,
    pub cursor_blink: Inherited<bool>,
    pub scrollback: Inherited<u32>,
    pub line_height: Inherited<u8>,
    pub bold_bright: Inherited<bool>,
    pub tab_color: Option<Inherited<TabColor>>,
}

static APP: Colors = Colors::App;

pub(crate) fn resolve<'a>(chain: &[(Source, &'a crate::Settings)]) -> Look<'a> {
    fn pick<'a, T>(
        chain: &[(Source, &'a crate::Settings)],
        get: impl Fn(&'a Appearance) -> Option<T>,
    ) -> Option<Inherited<T>> {
        chain
            .iter()
            .find_map(|(from, s)| get(&s.appearance).map(|value| Inherited { value, from: *from }))
    }
    fn or<T>(v: Option<Inherited<T>>, d: T) -> Inherited<T> {
        v.unwrap_or(Inherited {
            value: d,
            from: Source::BuiltIn,
        })
    }
    Look {
        font_family: pick(chain, |a| {
            a.font_family.as_deref().filter(|f| check_font_family(f))
        }),
        font_size: or(
            pick(chain, |a| a.font_size.filter(|s| FONT_SIZES.contains(s))),
            14,
        ),
        colors: or(
            pick(chain, |a| a.colors.as_ref().filter(|c| c.is_valid())),
            &APP,
        ),
        cursor_style: or(pick(chain, |a| a.cursor_style), CursorStyle::Block),
        cursor_blink: or(pick(chain, |a| a.cursor_blink), true),
        scrollback: or(
            pick(chain, |a| a.scrollback.filter(|s| *s <= MAX_SCROLLBACK)),
            10_000,
        ),
        line_height: or(
            pick(chain, |a| {
                a.line_height.filter(|h| LINE_HEIGHTS.contains(h))
            }),
            100,
        ),
        bold_bright: or(pick(chain, |a| a.bold_bright), true),
        tab_color: pick(chain, |a| a.tab_color),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Document, Node};

    fn palette() -> Palette {
        Palette {
            background: "#000000".into(),
            foreground: "#ffffff".into(),
            cursor: "#ff0000".into(),
            selection: "#333333".into(),
            ansi: vec!["#101010".into(); 16],
        }
    }

    #[test]
    fn each_field_inherits_on_its_own_and_defaults_match_the_old_terminal() {
        let mut doc = Document::new();
        let f = Node::folder("prod");
        let mut h = Node::host("db", "10.0.0.1");
        h.settings.appearance.font_size = Some(18);
        h.settings.appearance.tab_color = Some(TabColor::Red);
        let (fid, hid) = (f.id, h.id);
        doc.add(None, f).unwrap();
        doc.add(Some(fid), h).unwrap();
        doc.defaults.appearance.cursor_style = Some(CursorStyle::Bar);
        doc.defaults.appearance.colors = Some(Colors::Custom(palette()));

        let l = doc.effective(Some(hid), false).unwrap().look;
        assert_eq!((l.font_size.value, l.font_size.from), (18, Source::Own));
        let t = l.tab_color.unwrap();
        assert_eq!((t.value, t.from), (TabColor::Red, Source::Own));
        assert_eq!(l.colors.value, &Colors::Custom(palette()));
        assert_eq!(
            (l.cursor_style.value, l.cursor_style.from),
            (CursorStyle::Bar, Source::Defaults)
        );
        assert!(l.font_family.is_none());
        assert_eq!(
            (l.scrollback.value, l.scrollback.from),
            (10_000, Source::BuiltIn)
        );
        assert_eq!(
            (
                l.line_height.value,
                l.cursor_blink.value,
                l.bold_bright.value
            ),
            (100, true, true)
        );

        // Invalid values from a file count as unset.
        let h = doc.node_mut(hid).unwrap();
        h.settings.appearance.font_size = Some(200);
        h.settings.appearance.font_family = Some("Evil\"; }".into());
        h.settings.appearance.colors = Some(Colors::Custom(Palette {
            ansi: vec![],
            ..palette()
        }));
        let l = doc.effective(Some(hid), false).unwrap().look;
        assert_eq!((l.font_size.value, l.font_size.from), (14, Source::BuiltIn));
        assert!(l.font_family.is_none());
        assert_eq!(
            l.colors.from,
            Source::Defaults,
            "the invalid own colours are skipped"
        );
    }

    #[test]
    fn checks_and_saved_form() {
        let ok = Appearance {
            font_family: Some("JetBrains Mono".into()),
            font_size: Some(16),
            colors: Some(Colors::SolarizedDark),
            scrollback: Some(MAX_SCROLLBACK),
            line_height: Some(120),
            ..Default::default()
        };
        assert_eq!(ok.check(), Ok(()));
        let bad = [
            Appearance {
                font_family: Some("a, b".into()),
                ..Default::default()
            },
            Appearance {
                font_family: Some(" ".into()),
                ..Default::default()
            },
            Appearance {
                font_size: Some(7),
                ..Default::default()
            },
            Appearance {
                scrollback: Some(MAX_SCROLLBACK + 1),
                ..Default::default()
            },
            Appearance {
                line_height: Some(99),
                ..Default::default()
            },
            Appearance {
                colors: Some(Colors::Custom(Palette {
                    background: "red".into(),
                    ..palette()
                })),
                ..Default::default()
            },
        ];
        for a in bad {
            assert!(a.check().is_err(), "{a:?}");
        }
        let json = serde_json::to_string(&Colors::Custom(palette())).unwrap();
        assert!(
            json.starts_with(r##"{"scheme":"custom","background":"#000000""##),
            "{json}"
        );
        assert_eq!(
            serde_json::to_string(&Colors::SolarizedDark).unwrap(),
            r#"{"scheme":"solarized-dark"}"#
        );
        assert!(check_answerback("AIX 01"));
        assert!(!check_answerback("a\rb"));
        assert!(!check_answerback(&"x".repeat(MAX_ANSWERBACK + 1)));
    }
}
