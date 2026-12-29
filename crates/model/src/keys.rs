//! Key maps (M8): which PC key sends what, like PowerTerm's keyboard mapping.
//!
//! A host picks a built-in map or one of the document's own maps ([`KeyMapDef`]). An own
//! map is a template plus bindings that replace the template's for the same key. The
//! bytes of a terminal key (e.g. VT220 "Find" or PF1) depend on modes the server sets, so
//! they are worked out in the UI; here a terminal key is only its name ([`VT_KEYS`]).
//!
//! Maps travel in the synced file, so everything read from it is checked against the
//! limits below before use ([`KeyMapDef::sanitized`]).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Own maps per document, bindings per map, on-screen buttons and RDP remaps per map.
pub const MAX_KEYMAPS: usize = 64;
pub const MAX_BINDINGS: usize = 512;
pub const MAX_BUTTONS: usize = 32;
pub const MAX_RDP_REMAPS: usize = 128;
/// Bytes of a sent string (UTF-8), characters of a map name and of a button label.
pub const MAX_SEND_BYTES: usize = 256;
pub const MAX_KEYMAP_NAME: usize = 64;
pub const MAX_BUTTON_LABEL: usize = 24;

/// The key map a host uses. Built-in maps are templates as they are; `Custom` is one of
/// [`crate::Document::keymaps`]. Saved as `"vt220"` or `{"custom": "<id>"}`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum KeyMap {
    /// xterm.js as it is: Backspace sends DEL (0x7f).
    #[default]
    Standard,
    /// Backspace sends Ctrl+H (0x08), common on AIX and older Unix.
    BackspaceCtrlH,
    Vt100,
    Vt220,
    Vt320,
    Aixterm,
    Sco,
    Custom(Uuid),
}

/// What an own map starts from.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Template {
    #[default]
    Xterm,
    Vt100,
    Vt220,
    Vt320,
    Aixterm,
    Sco,
}

impl Template {
    pub const ALL: [Template; 6] = [
        Template::Xterm,
        Template::Vt100,
        Template::Vt220,
        Template::Vt320,
        Template::Aixterm,
        Template::Sco,
    ];
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct KeyMapDef {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub template: Template,
    #[serde(default)]
    pub bindings: Vec<Binding>,
    /// On-screen buttons above the terminal (like PowerTerm's Power Pad).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<Button>,
    /// RDP: physical key `from` acts as key `to` (both `KeyboardEvent.code`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rdp: Vec<RdpRemap>,
}

/// A PC key (`KeyboardEvent.code`, independent of the keyboard layout) with modifiers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub key: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ctrl: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub alt: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shift: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub meta: bool,
    pub action: Action,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Action {
    /// A key of the terminal's own keyboard, by name from [`VT_KEYS`].
    Terminal {
        key: String,
    },
    /// These characters, as typed (control characters included).
    Send {
        text: String,
    },
    /// The key does nothing (and does not reach the server).
    Nothing,
    Copy,
    Paste,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub label: String,
    pub action: Action,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RdpRemap {
    pub from: String,
    pub to: String,
}

/// Names of terminal keys. F1–F5 as xterm sends them; F6–F20, the editing keypad
/// (Find … Next) and PF1–PF4 as on a VT220; `udk-f6`… are the server-programmed keys
/// (Shift+F6… on a VT220; only with UDK allowed for the host).
pub const VT_KEYS: &[&str] = &[
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "f13",
    "f14",
    "f15",
    "f16",
    "f17",
    "f18",
    "f19",
    "f20",
    "help",
    "do",
    "udk-f6",
    "udk-f7",
    "udk-f8",
    "udk-f9",
    "udk-f10",
    "udk-f11",
    "udk-f12",
    "udk-f13",
    "udk-f14",
    "udk-f15",
    "udk-f16",
    "udk-f17",
    "udk-f18",
    "udk-f19",
    "udk-f20",
    "find",
    "insert-here",
    "remove",
    "select",
    "prev",
    "next",
    "pf1",
    "pf2",
    "pf3",
    "pf4",
    "kp-0",
    "kp-1",
    "kp-2",
    "kp-3",
    "kp-4",
    "kp-5",
    "kp-6",
    "kp-7",
    "kp-8",
    "kp-9",
    "kp-minus",
    "kp-comma",
    "kp-period",
    "kp-enter",
    "up",
    "down",
    "left",
    "right",
    "backspace",
    "tab",
    "return",
    "escape",
];

/// The one list of characters that show as nothing or change how the text around them reads:
/// control characters, text-direction controls, the other default-ignorable code points
/// (zero-width ones, joiners, BOM, variation selectors, tags) and blanks that are not a space.
/// The page mirrors it.
pub fn invisible_char(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// [`invisible_char`] for names, notes and file names, which may hold emoji and CJK variants:
/// the two emoji presentation selectors and the ideographic ones stay.
pub fn hidden_char(c: char) -> bool {
    invisible_char(c) && !matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// For text the user approves by reading it (commands): also every other kind of space,
/// which looks like a space but is not one to the shell.
pub fn unseen(c: char) -> bool {
    !matches!(c, ' ' | '\n' | '\t') && (c.is_whitespace() || invisible_char(c))
}

/// `KeyboardEvent.code`: letters and digits, 1–32 of them ("F1", "NumpadAdd", "KeyA").
pub fn check_key_code(code: &str) -> bool {
    !code.is_empty() && code.len() <= 32 && code.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyMapError {
    TooMany,
    BadName,
    TooManyBindings,
    BadKey(String),
    UnknownTerminalKey(String),
    TextTooLong,
    TooManyButtons,
    BadLabel,
    TooManyRemaps,
    /// The same key and modifiers twice in one map.
    Duplicate(String),
}

impl std::fmt::Display for KeyMapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyMapError::TooMany => write!(f, "more than {MAX_KEYMAPS} key maps"),
            KeyMapError::BadName => write!(f, "name is empty or longer than {MAX_KEYMAP_NAME}"),
            KeyMapError::TooManyBindings => write!(f, "more than {MAX_BINDINGS} bindings"),
            KeyMapError::BadKey(k) => write!(f, "not a key code: {k:?}"),
            KeyMapError::UnknownTerminalKey(k) => write!(f, "unknown terminal key: {k:?}"),
            KeyMapError::TextTooLong => write!(f, "text longer than {MAX_SEND_BYTES} bytes"),
            KeyMapError::TooManyButtons => write!(f, "more than {MAX_BUTTONS} buttons"),
            KeyMapError::BadLabel => write!(f, "label is empty or longer than {MAX_BUTTON_LABEL}"),
            KeyMapError::TooManyRemaps => write!(f, "more than {MAX_RDP_REMAPS} RDP remaps"),
            KeyMapError::Duplicate(k) => write!(f, "key bound twice: {k}"),
        }
    }
}

impl std::error::Error for KeyMapError {}

impl Action {
    fn check(&self) -> Result<(), KeyMapError> {
        match self {
            Action::Terminal { key } if !VT_KEYS.contains(&key.as_str()) => {
                Err(KeyMapError::UnknownTerminalKey(key.clone()))
            }
            Action::Send { text } if text.len() > MAX_SEND_BYTES => Err(KeyMapError::TextTooLong),
            _ => Ok(()),
        }
    }
}

impl Binding {
    fn check(&self) -> Result<(), KeyMapError> {
        if !check_key_code(&self.key) {
            return Err(KeyMapError::BadKey(self.key.clone()));
        }
        self.action.check()
    }

    /// Same key and the same modifiers.
    pub fn same_key(&self, other: &Binding) -> bool {
        (&self.key, self.ctrl, self.alt, self.shift, self.meta)
            == (&other.key, other.ctrl, other.alt, other.shift, other.meta)
    }
}

impl Button {
    fn check(&self) -> Result<(), KeyMapError> {
        let n = self.label.trim().chars().count();
        if n == 0 || n > MAX_BUTTON_LABEL || self.label.chars().any(hidden_char) {
            return Err(KeyMapError::BadLabel);
        }
        self.action.check()
    }
}

impl KeyMapDef {
    /// Every limit and name, as checked when the map is saved.
    pub fn check(&self) -> Result<(), KeyMapError> {
        let n = self.name.trim().chars().count();
        if n == 0 || n > MAX_KEYMAP_NAME || self.name.chars().any(hidden_char) {
            return Err(KeyMapError::BadName);
        }
        if self.bindings.len() > MAX_BINDINGS {
            return Err(KeyMapError::TooManyBindings);
        }
        for (i, b) in self.bindings.iter().enumerate() {
            b.check()?;
            if self.bindings[..i].iter().any(|o| o.same_key(b)) {
                return Err(KeyMapError::Duplicate(b.key.clone()));
            }
        }
        if self.buttons.len() > MAX_BUTTONS {
            return Err(KeyMapError::TooManyButtons);
        }
        self.buttons.iter().try_for_each(Button::check)?;
        if self.rdp.len() > MAX_RDP_REMAPS {
            return Err(KeyMapError::TooManyRemaps);
        }
        for r in &self.rdp {
            for k in [&r.from, &r.to] {
                if !check_key_code(k) {
                    return Err(KeyMapError::BadKey(k.clone()));
                }
            }
        }
        Ok(())
    }

    /// The map as read from a file another device wrote: entries that break a rule are
    /// dropped, lists cut to their limits, the name shortened.
    pub fn sanitized(mut self) -> Self {
        self.name = self
            .name
            .chars()
            .filter(|&c| !hidden_char(c))
            .take(MAX_KEYMAP_NAME)
            .collect();
        if self.name.trim().is_empty() {
            self.name = "?".into();
        }
        let mut kept: Vec<Binding> = Vec::new();
        for b in self.bindings {
            if kept.len() < MAX_BINDINGS
                && b.check().is_ok()
                && !kept.iter().any(|k| k.same_key(&b))
            {
                kept.push(b);
            }
        }
        self.bindings = kept;
        self.buttons.retain(|b| b.check().is_ok());
        self.buttons.truncate(MAX_BUTTONS);
        self.rdp
            .retain(|r| check_key_code(&r.from) && check_key_code(&r.to));
        self.rdp.truncate(MAX_RDP_REMAPS);
        self
    }
}

impl KeyMapDef {
    /// Whether an own binding changes what typing does, so needs a yes: it types or pastes, or
    /// takes another key than a function key over. The template's own are built in.
    pub fn guarded(&self, b: &Binding) -> bool {
        let function_key = b
            .key
            .strip_prefix('F')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
        let types = matches!(b.action, Action::Send { .. } | Action::Paste);
        (types || !function_key) && !template_bindings(self.template).contains(b)
    }

    /// The same for a button: it does nothing until pressed, so only typing and pasting.
    pub fn guarded_button(b: &Button) -> bool {
        matches!(b.action, Action::Send { .. } | Action::Paste)
    }

    /// The map without what needs a yes (RDP remaps too); the template's own stays.
    pub fn without_guarded(&self) -> Self {
        let mut m = self.clone();
        m.bindings.retain(|b| !self.guarded(b));
        m.buttons.retain(|b| !Self::guarded_button(b));
        m.rdp.clear();
        m
    }

    /// Template and own bindings merged.
    pub fn resolve(&self) -> Resolved {
        Resolved {
            bindings: merge(template_bindings(self.template), &self.bindings),
            buttons: self.buttons.clone(),
            rdp: self.rdp.clone(),
        }
    }
}

/// A map ready for a session: template and own bindings merged.
#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub bindings: Vec<Binding>,
    pub buttons: Vec<Button>,
    pub rdp: Vec<RdpRemap>,
}

fn bind(key: &str, mods: &str, action: Action) -> Binding {
    Binding {
        key: key.into(),
        ctrl: mods.contains('c'),
        alt: mods.contains('a'),
        shift: mods.contains('s'),
        meta: false,
        action,
    }
}

fn term(key: &str) -> Action {
    Action::Terminal { key: key.into() }
}

fn send(text: &str) -> Action {
    Action::Send { text: text.into() }
}

/// The numeric keypad as a VT keypad: NumLock / * - are PF1–PF4, + is the comma key.
fn vt_keypad(out: &mut Vec<Binding>) {
    for (pc, vt) in [
        ("NumLock", "pf1"),
        ("NumpadDivide", "pf2"),
        ("NumpadMultiply", "pf3"),
        ("NumpadSubtract", "pf4"),
        ("NumpadAdd", "kp-comma"),
        ("NumpadDecimal", "kp-period"),
        ("NumpadEnter", "kp-enter"),
    ] {
        out.push(bind(pc, "", term(vt)));
    }
    for d in 0..10 {
        out.push(bind(&format!("Numpad{d}"), "", term(&format!("kp-{d}"))));
    }
}

/// The bindings a template brings.
pub fn template_bindings(t: Template) -> Vec<Binding> {
    let mut out = Vec::new();
    match t {
        Template::Xterm => {}
        Template::Vt100 => {
            for n in 1..=4 {
                out.push(bind(&format!("F{n}"), "", term(&format!("pf{n}"))));
            }
            vt_keypad(&mut out);
        }
        Template::Vt220 | Template::Vt320 => {
            for n in 1..=4 {
                out.push(bind(&format!("F{n}"), "", term(&format!("pf{n}"))));
            }
            // PC F6–F12 are VT F6–F12, Shift+F1–F10 are F11–F20; with Ctrl the same
            // keys are the server-programmed ones (UDK).
            for n in 6..=12 {
                out.push(bind(&format!("F{n}"), "", term(&format!("f{n}"))));
                out.push(bind(&format!("F{n}"), "c", term(&format!("udk-f{n}"))));
            }
            for n in 1..=10 {
                out.push(bind(&format!("F{n}"), "s", term(&format!("f{}", n + 10))));
                out.push(bind(
                    &format!("F{n}"),
                    "cs",
                    term(&format!("udk-f{}", n + 10)),
                ));
            }
            for (pc, vt) in [
                ("Insert", "insert-here"),
                ("Delete", "remove"),
                ("Home", "find"),
                ("End", "select"),
                ("PageUp", "prev"),
                ("PageDown", "next"),
            ] {
                out.push(bind(pc, "", term(vt)));
            }
            vt_keypad(&mut out);
        }
        Template::Aixterm => {
            // aixterm terminfo: kf1–kf24 \E[001q…\E[024q, kbs ^H, kdch1 \E[P.
            for n in 1..=12 {
                out.push(bind(&format!("F{n}"), "", send(&format!("\x1b[{n:03}q"))));
                out.push(bind(
                    &format!("F{n}"),
                    "s",
                    send(&format!("\x1b[{:03}q", n + 12)),
                ));
            }
            for (pc, text) in [
                ("Backspace", "\x08"),
                ("Delete", "\x1b[P"),
                ("Insert", "\x1b[139q"),
                ("Home", "\x1b[H"),
                ("End", "\x1b[146q"),
                ("PageUp", "\x1b[150q"),
                ("PageDown", "\x1b[154q"),
            ] {
                out.push(bind(pc, "", send(text)));
            }
        }
        Template::Sco => {
            // scoansi terminfo: kf1–kf12 \E[M…\E[X, kf13–kf24 \E[Y…\E[j.
            let unshifted = "MNOPQRSTUVWX";
            let shifted = "YZabcdefghij";
            for (i, (u, s)) in unshifted.chars().zip(shifted.chars()).enumerate() {
                let key = format!("F{}", i + 1);
                out.push(bind(&key, "", send(&format!("\x1b[{u}"))));
                out.push(bind(&key, "s", send(&format!("\x1b[{s}"))));
            }
            for (pc, text) in [
                ("Backspace", "\x08"),
                ("Delete", "\x7f"),
                ("Insert", "\x1b[L"),
                ("Home", "\x1b[H"),
                ("End", "\x1b[F"),
                ("PageUp", "\x1b[I"),
                ("PageDown", "\x1b[G"),
            ] {
                out.push(bind(pc, "", send(text)));
            }
        }
    }
    out
}

/// Template bindings with `own` on top (an own binding replaces the one for the same key).
pub fn merge(template: Vec<Binding>, own: &[Binding]) -> Vec<Binding> {
    let mut out: Vec<Binding> = template
        .into_iter()
        .filter(|t| !own.iter().any(|o| o.same_key(t)))
        .collect();
    out.extend(own.iter().cloned());
    out
}

impl crate::Document {
    /// The bindings for `map`. A custom map that no longer exists falls back to the standard one.
    pub fn resolve_keymap(&self, map: KeyMap) -> Resolved {
        let builtin = |t| Resolved {
            bindings: template_bindings(t),
            ..Default::default()
        };
        match map {
            KeyMap::Standard => Resolved::default(),
            KeyMap::BackspaceCtrlH => Resolved {
                bindings: vec![bind("Backspace", "", send("\x08"))],
                ..Default::default()
            },
            KeyMap::Vt100 => builtin(Template::Vt100),
            KeyMap::Vt220 => builtin(Template::Vt220),
            KeyMap::Vt320 => builtin(Template::Vt320),
            KeyMap::Aixterm => builtin(Template::Aixterm),
            KeyMap::Sco => builtin(Template::Sco),
            KeyMap::Custom(id) => match self.keymaps.iter().find(|m| m.id == id) {
                None => Resolved::default(),
                Some(m) => m.resolve(),
            },
        }
    }

    /// Adds or replaces an own map (checked first).
    pub fn save_keymap(&mut self, map: KeyMapDef) -> Result<(), KeyMapError> {
        map.check()?;
        if let Some(m) = self.keymaps.iter_mut().find(|m| m.id == map.id) {
            *m = map;
        } else if self.keymaps.len() >= MAX_KEYMAPS {
            return Err(KeyMapError::TooMany);
        } else {
            self.keymaps.push(map);
        }
        Ok(())
    }

    /// Removes an own map; hosts and folders that used it go back to inheriting.
    pub fn remove_keymap(&mut self, id: Uuid) -> bool {
        let before = self.keymaps.len();
        self.keymaps.retain(|m| m.id != id);
        fn clear(s: &mut crate::Settings, id: Uuid) {
            if s.keymap == Some(KeyMap::Custom(id)) {
                s.keymap = None;
            }
        }
        fn walk(nodes: &mut [crate::Node], id: Uuid) {
            for n in nodes {
                clear(&mut n.settings, id);
                if let crate::Kind::Folder { children } = &mut n.kind {
                    walk(children, id);
                }
            }
        }
        clear(&mut self.defaults, id);
        clear(&mut self.rdp_defaults, id);
        walk(&mut self.nodes, id);
        self.keymaps.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Document, Node};

    fn own(name: &str, template: Template, bindings: Vec<Binding>) -> KeyMapDef {
        KeyMapDef {
            id: Uuid::new_v4(),
            name: name.into(),
            template,
            bindings,
            buttons: vec![],
            rdp: vec![],
        }
    }

    #[test]
    fn templates_only_use_known_keys_and_never_bind_a_key_twice() {
        for t in Template::ALL {
            let m = own("t", t, template_bindings(t));
            assert_eq!(m.check(), Ok(()), "{t:?}");
        }
        let vt = template_bindings(Template::Vt220);
        let find = |key: &str, mods: &str| {
            vt.iter()
                .find(|b| b.same_key(&bind(key, mods, Action::Nothing)))
                .map(|b| b.action.clone())
        };
        assert_eq!(find("F1", ""), Some(term("pf1")));
        assert_eq!(find("F1", "s"), Some(term("f11")));
        assert_eq!(find("F10", "s"), Some(term("f20")));
        assert_eq!(find("F6", "c"), Some(term("udk-f6")));
        assert_eq!(find("Home", ""), Some(term("find")));
        assert_eq!(find("Numpad7", ""), Some(term("kp-7")));
        assert_eq!(find("F5", ""), None, "F5 stays as xterm sends it");
        let aix = template_bindings(Template::Aixterm);
        assert!(aix.contains(&bind("F1", "", send("\x1b[001q"))));
        assert!(aix.contains(&bind("F12", "s", send("\x1b[024q"))));
        assert!(aix.contains(&bind("Backspace", "", send("\x08"))));
        let sco = template_bindings(Template::Sco);
        assert!(sco.contains(&bind("F12", "", send("\x1b[X"))));
        assert!(sco.contains(&bind("F12", "s", send("\x1b[j"))));
    }

    #[test]
    fn own_bindings_replace_the_template_and_missing_maps_fall_back() {
        let mut doc = Document::new();
        let m = own(
            "AIX",
            Template::Vt220,
            vec![
                bind("F1", "", send("hello\r")),
                bind("KeyQ", "ca", Action::Nothing),
            ],
        );
        let id = m.id;
        doc.save_keymap(m).unwrap();
        let r = doc.resolve_keymap(KeyMap::Custom(id));
        let f1: Vec<_> = r
            .bindings
            .iter()
            .filter(|b| b.key == "F1" && !b.shift && !b.ctrl)
            .collect();
        assert_eq!(f1.len(), 1);
        assert_eq!(f1[0].action, send("hello\r"));
        assert!(
            r.bindings.iter().any(|b| b.action == term("f11")),
            "rest of the template stays"
        );
        assert_eq!(
            r.bindings.len(),
            template_bindings(Template::Vt220).len() + 1
        );
        assert_eq!(
            doc.resolve_keymap(KeyMap::Custom(Uuid::new_v4())),
            Resolved::default()
        );
        assert_eq!(
            doc.resolve_keymap(KeyMap::BackspaceCtrlH).bindings,
            vec![bind("Backspace", "", send("\x08"))]
        );
    }

    #[test]
    fn limits_are_enforced_on_save_and_applied_on_load() {
        let mut doc = Document::new();
        let bad = [
            own("", Template::Xterm, vec![]),
            own(&"x".repeat(MAX_KEYMAP_NAME + 1), Template::Xterm, vec![]),
            own("a\nb", Template::Xterm, vec![]),
            own("prod\u{202e}dorp", Template::Xterm, vec![]),
            own("m", Template::Xterm, vec![bind("F 1", "", Action::Nothing)]),
            own("m", Template::Xterm, vec![bind("F1", "", term("rm -rf"))]),
            own(
                "m",
                Template::Xterm,
                vec![bind("F1", "", send(&"x".repeat(MAX_SEND_BYTES + 1)))],
            ),
            own(
                "m",
                Template::Xterm,
                vec![bind("F1", "", Action::Copy), bind("F1", "", Action::Paste)],
            ),
            own(
                "m",
                Template::Xterm,
                vec![bind("F1", "", Action::Nothing); MAX_BINDINGS + 1],
            ),
        ];
        for m in bad {
            assert!(doc.save_keymap(m.clone()).is_err(), "{m:?}");
        }
        assert!(doc.keymaps.is_empty());
        for i in 0..MAX_KEYMAPS {
            doc.save_keymap(own(&format!("m{i}"), Template::Xterm, vec![]))
                .unwrap();
        }
        assert_eq!(
            doc.save_keymap(own("one more", Template::Xterm, vec![])),
            Err(KeyMapError::TooMany)
        );

        // A file from elsewhere: bad entries are dropped, not trusted.
        let mut m = own("x\u{7}y\u{2066}", Template::Vt220, vec![]);
        m.bindings = vec![
            bind("F1", "", send("ok")),
            bind("F1", "", send("duplicate")),
            bind("F2", "", term("nonsense")),
            bind("F3", "", send(&"x".repeat(MAX_SEND_BYTES + 1))),
        ];
        m.buttons = vec![
            Button {
                label: "ls".into(),
                action: send("ls\r"),
            },
            Button {
                label: "".into(),
                action: Action::Nothing,
            },
            Button {
                label: "a\u{202e}b".into(),
                action: Action::Nothing,
            },
        ];
        m.rdp = vec![
            RdpRemap {
                from: "CapsLock".into(),
                to: "ControlLeft".into(),
            },
            RdpRemap {
                from: "x y".into(),
                to: "KeyA".into(),
            },
        ];
        let mut doc = Document::new();
        doc.keymaps = vec![m.clone(); MAX_KEYMAPS + 3];
        let json = doc.to_json();
        let back = Document::from_json(&json).unwrap();
        assert_eq!(back.keymaps.len(), MAX_KEYMAPS);
        let k = &back.keymaps[0];
        assert_eq!(k.name, "xy");
        assert_eq!(k.bindings, vec![bind("F1", "", send("ok"))]);
        assert_eq!(k.buttons.len(), 1);
        assert_eq!(k.rdp.len(), 1);
        assert_eq!(k.check(), Ok(()));
    }

    #[test]
    fn saved_forms_stay_readable_and_removing_a_map_clears_its_users() {
        // The M3 values still read.
        let s: crate::Settings = serde_json::from_str(r#"{"keymap":"backspace-ctrl-h"}"#).unwrap();
        assert_eq!(s.keymap, Some(KeyMap::BackspaceCtrlH));
        let id = Uuid::new_v4();
        let json = serde_json::to_string(&KeyMap::Custom(id)).unwrap();
        assert_eq!(json, format!(r#"{{"custom":"{id}"}}"#));
        assert_eq!(serde_json::to_string(&KeyMap::Vt220).unwrap(), r#""vt220""#);

        let mut doc = Document::new();
        let m = own("mine", Template::Xterm, vec![]);
        let id = m.id;
        doc.save_keymap(m).unwrap();
        let mut f = Node::folder("F");
        f.settings.keymap = Some(KeyMap::Custom(id));
        let mut h = Node::host("h", "10.0.0.1");
        h.settings.keymap = Some(KeyMap::Custom(id));
        let (fid, hid) = (f.id, h.id);
        doc.add(None, f).unwrap();
        doc.add(Some(fid), h).unwrap();
        doc.defaults.keymap = Some(KeyMap::Vt220);
        doc.rdp_defaults.keymap = Some(KeyMap::Custom(id));
        assert!(doc.remove_keymap(id));
        assert_eq!(doc.rdp_defaults.keymap, None);
        assert!(doc.keymaps.is_empty());
        assert_eq!(doc.find(fid).unwrap().settings.keymap, None);
        assert_eq!(doc.find(hid).unwrap().settings.keymap, None);
        assert_eq!(doc.defaults.keymap, Some(KeyMap::Vt220));
        assert_eq!(
            doc.effective(Some(hid), false).unwrap().keymap.value,
            KeyMap::Vt220
        );
    }
}
