//! Notes kept with a host or folder, and the library of saved commands (snippets). Both live
//! in the encrypted file and sync with it, so what another device wrote is cleaned on load.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Document, Kind, Node, hidden_char};

/// Notes of one node, in bytes.
pub const MAX_NOTES: usize = 16 * 1024;
pub const MAX_SNIPPETS: usize = 256;
pub const MAX_SNIPPET_NAME: usize = 64;
/// A snippet's text, in bytes.
pub const MAX_SNIPPET_TEXT: usize = 4096;

/// A note about one connection: its text in bytes, how many a host keeps, all texts together.
pub const MAX_CONNECTION_NOTE: usize = 4096;
pub const MAX_CONNECTION_NOTES: usize = 200;
pub const MAX_ALL_CONNECTION_NOTES: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConnectionNote {
    pub id: Uuid,
    pub text: String,
    /// When it was written (Unix seconds).
    pub at: u64,
    /// When that connection started; `None`: written outside a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_at: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NoteError {
    NotAHost,
    Empty,
    TooLong,
    /// The host has its [`MAX_CONNECTION_NOTES`].
    Full,
    /// The file holds its [`MAX_ALL_CONNECTION_NOTES`].
    FileFull,
}

impl Document {
    /// Nothing is cut or dropped to make room: over a limit is an error.
    pub fn add_connection_note(
        &mut self,
        host: Uuid,
        text: &str,
        at: u64,
        connected_at: Option<u64>,
    ) -> Result<Uuid, NoteError> {
        fn total(nodes: &[Node]) -> usize {
            nodes
                .iter()
                .map(|n| {
                    let own: usize = n.connection_notes.iter().map(|c| c.text.len()).sum();
                    own + total(n.children())
                })
                .sum()
        }
        let text = clean_text(text);
        if text.trim().is_empty() {
            return Err(NoteError::Empty);
        }
        if text.len() > MAX_CONNECTION_NOTE {
            return Err(NoteError::TooLong);
        }
        let used = total(&self.nodes);
        let node = self.node_mut(host).map_err(|_| NoteError::NotAHost)?;
        if !matches!(node.kind, Kind::Host { .. }) {
            return Err(NoteError::NotAHost);
        }
        if node.connection_notes.len() >= MAX_CONNECTION_NOTES {
            return Err(NoteError::Full);
        }
        if used + text.len() > MAX_ALL_CONNECTION_NOTES {
            return Err(NoteError::FileFull);
        }
        let id = Uuid::new_v4();
        node.connection_notes.push(ConnectionNote {
            id,
            text,
            at,
            connected_at,
        });
        Ok(id)
    }
}

/// Line ends (the Unicode line and paragraph separators too) become `\n`; hidden and control characters other than new lines and tabs go
/// (no bidi tricks, nothing a terminal would act on when a note is shown).
pub fn clean_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\r' | '\u{2028}' | '\u{2029}' => '\n',
            c => c,
        })
        .filter(|&c| c == '\n' || c == '\t' || !hidden_char(c))
        .collect()
}

/// The longest start of `s` that fits in `max` bytes (whole characters).
pub fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

/// A saved command, sent to a session with a click.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub id: Uuid,
    pub name: String,
    /// Sent as typed; each new line becomes Enter (CR).
    pub text: String,
    /// Enter after the text.
    #[serde(default)]
    pub enter: bool,
    /// Only for this host, or the hosts in this folder; `None`: every host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Uuid>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SnippetError {
    Name,
    Text,
}

impl Snippet {
    /// Checked when saved (an error for the user, nothing is cut).
    pub fn check(&self) -> Result<(), SnippetError> {
        let name = self.name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_SNIPPET_NAME
            || name.chars().any(hidden_char)
        {
            return Err(SnippetError::Name);
        }
        if self.text.is_empty()
            || self.text.len() > MAX_SNIPPET_TEXT
            || clean_text(&self.text) != self.text.replace("\r\n", "\n")
        {
            return Err(SnippetError::Text);
        }
        Ok(())
    }

    /// From another device's file: cleaned and cut to the limits; `None` when nothing is left.
    pub fn sanitized(mut self) -> Option<Self> {
        self.name = cut(
            self.name.chars().filter(|&c| !hidden_char(c)).collect(),
            MAX_SNIPPET_NAME * 4,
        );
        self.name = self.name.chars().take(MAX_SNIPPET_NAME).collect();
        self.text = cut(clean_text(&self.text), MAX_SNIPPET_TEXT);
        (!self.name.trim().is_empty() && !self.text.is_empty()).then_some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snippet(name: &str, text: &str) -> Snippet {
        Snippet {
            id: Uuid::new_v4(),
            name: name.into(),
            text: text.into(),
            enter: true,
            target: None,
        }
    }

    #[test]
    fn notes_lose_hidden_characters_but_keep_lines() {
        let dirty = "a\r\nb\rc\u{202e}d\u{1b}[31m\te";
        assert_eq!(clean_text(dirty), "a\nb\ncd[31m\te");
        assert_eq!(cut("żółw".into(), 3), "ż");
        assert_eq!(clean_text("a\u{2028}b\u{2029}c"), "a\nb\nc");
        let variant = "葛\u{e0100}\u{fe0f}";
        assert_eq!(clean_text(variant), variant);
        assert!(crate::unseen('\u{e0100}') && !hidden_char('\u{e01ef}'));
    }

    #[test]
    fn snippets_are_checked_on_save_and_cleaned_on_load() {
        assert_eq!(snippet("df", "df -g").check(), Ok(()));
        assert_eq!(snippet("df", "a\r\nb").check(), Ok(()));
        assert_eq!(snippet(" ", "x").check(), Err(SnippetError::Name));
        assert_eq!(snippet("a\u{202e}", "x").check(), Err(SnippetError::Name));
        assert_eq!(snippet("df", "").check(), Err(SnippetError::Text));
        assert_eq!(snippet("df", "\u{1b}[2J").check(), Err(SnippetError::Text));
        assert_eq!(
            snippet("df", &"x".repeat(MAX_SNIPPET_TEXT + 1)).check(),
            Err(SnippetError::Text)
        );
        let s = snippet(&"n".repeat(100), "ls\u{1b}\nwho")
            .sanitized()
            .unwrap();
        assert_eq!(s.name.chars().count(), MAX_SNIPPET_NAME);
        let lines = snippet("df", "a\u{2028}b").sanitized().unwrap();
        assert_eq!(lines.text, "a\nb");
        assert_eq!(s.text, "ls\nwho");
        assert_eq!(snippet("\u{202e}", "x").sanitized(), None);
    }
}
