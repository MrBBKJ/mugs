//! Comparing two versions of the vault file (this device's and the one in the sync folder).
//! Versions are told apart by [`Document::history`]: no clocks, no merging. When neither
//! continues the other, the user picks one; [`diff`] says what differs, by name only.

#[macro_use]
extern crate lang;

use std::collections::HashMap;

use model::{Document, Kind, Node, Settings};
use uuid::Uuid;

/// How the other version relates to ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Same,
    /// The other version continues ours (saved later elsewhere): take it.
    Newer,
    /// Ours continues the other one: the other is an older copy (e.g. restored or rolled back).
    Older,
    /// Both changed since they parted (or one has no history): the user chooses.
    Diverged,
}

pub fn relation(ours: &Document, other: &Document) -> Relation {
    match (ours.version(), other.version()) {
        (Some(a), Some(b)) if a == b => Relation::Same,
        (Some(a), Some(_)) if other.history.contains(&a) => Relation::Newer,
        (Some(_), Some(b)) if ours.history.contains(&b) => Relation::Older,
        _ => Relation::Diverged,
    }
}

/// Names (folder path) of what differs between two versions; at most [`MAX_LISTED`] each.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub only_ours: Vec<String>,
    pub only_theirs: Vec<String>,
    pub changed: Vec<String>,
    /// More differences than listed.
    pub more: bool,
}

pub const MAX_LISTED: usize = 20;
/// Names come from another device's file: shown, so kept short.
const MAX_SHOWN_CHARS: usize = 120;

pub fn diff(ours: &Document, theirs: &Document) -> Diff {
    let (a, b) = (flatten(ours), flatten(theirs));
    let mut d = Diff::default();
    let push = |list: &mut Vec<String>, name: &str, more: &mut bool| {
        if list.len() < MAX_LISTED {
            list.push(name.chars().take(MAX_SHOWN_CHARS).collect());
        } else {
            *more = true;
        }
    };
    if ours.defaults != theirs.defaults || ours.rdp_defaults != theirs.rdp_defaults {
        d.changed
            .push(trs!("Ustawienia domyślne", "Default settings").into());
    }
    if ours.snippets != theirs.snippets {
        d.changed.push(trs!("Polecenia", "Commands").into());
    }
    if ours.keymaps != theirs.keymaps {
        d.changed.push(trs!("Mapy klawiszy", "Key maps").into());
    }
    let mut ids: Vec<&Uuid> = a.keys().chain(b.keys()).collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        match (a.get(id), b.get(id)) {
            (Some(x), None) => push(&mut d.only_ours, &x.path, &mut d.more),
            (None, Some(y)) => push(&mut d.only_theirs, &y.path, &mut d.more),
            (Some(x), Some(y)) if x.record != y.record => {
                push(&mut d.changed, &y.path, &mut d.more)
            }
            _ => {}
        }
    }
    d
}

struct Flat<'a> {
    path: String,
    /// name, address, notes, settings, folder colour, parent: everything that makes a node differ.
    record: (
        &'a str,
        Option<&'a str>,
        &'a str,
        &'a Settings,
        Option<model::TabColor>,
        Option<Uuid>,
    ),
}

fn flatten(doc: &Document) -> HashMap<Uuid, Flat<'_>> {
    fn walk<'a>(
        nodes: &'a [Node],
        parent: Option<(Uuid, &str)>,
        out: &mut HashMap<Uuid, Flat<'a>>,
    ) {
        for n in nodes {
            let path = match parent {
                Some((_, p)) => format!("{p}/{}", n.name),
                None => n.name.clone(),
            };
            let address = match &n.kind {
                Kind::Host { address } => Some(address.as_str()),
                Kind::Folder { .. } => None,
            };
            let record = (
                n.name.as_str(),
                address,
                n.notes.as_str(),
                &n.settings,
                n.color,
                parent.map(|p| p.0),
            );
            if let Kind::Folder { children } = &n.kind {
                walk(children, Some((n.id, &path)), out);
            }
            out.insert(n.id, Flat { path, record });
        }
    }
    let mut out = HashMap::new();
    walk(&doc.nodes, None, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Node, Secret};

    fn saved(doc: &mut Document) -> Document {
        doc.stamp("pc", 1);
        doc.clone()
    }

    #[test]
    fn versions_are_ordered_by_history() {
        let mut base = Document::new();
        let v1 = saved(&mut base);
        let mut here = v1.clone();
        let mine = saved(&mut here);
        assert_eq!(relation(&v1, &v1), Relation::Same);
        assert_eq!(
            relation(&v1, &mine),
            Relation::Newer,
            "elsewhere continued ours"
        );
        assert_eq!(relation(&mine, &v1), Relation::Older, "a rolled-back copy");
        let mut there = v1.clone();
        let theirs = saved(&mut there);
        assert_eq!(relation(&mine, &theirs), Relation::Diverged);
        assert_eq!(relation(&theirs, &mine), Relation::Diverged);
        assert_eq!(
            relation(&Document::new(), &v1),
            Relation::Diverged,
            "no history: ask"
        );
    }

    #[test]
    fn long_histories_forget_the_oldest() {
        let mut d = Document::new();
        let first = saved(&mut d);
        for _ in 0..model::MAX_HISTORY {
            d.stamp("pc", 2);
        }
        assert_eq!(d.history.len(), model::MAX_HISTORY);
        assert_eq!(
            relation(&first, &d),
            Relation::Diverged,
            "too far apart to tell"
        );
    }

    #[test]
    fn diff_lists_names_only() {
        let mut ours = Document::new();
        let add = |doc: &mut Document, parent, node: Node| {
            let id = node.id;
            doc.add(parent, node).unwrap();
            id
        };
        let dc = add(&mut ours, None, Node::folder("DC"));
        let web = add(&mut ours, Some(dc), Node::host("web", "10.0.0.1"));
        let db = add(&mut ours, Some(dc), Node::host("db", "10.0.0.2"));
        let mut theirs = ours.clone();
        add(&mut ours, Some(dc), Node::host("new-here", "10.0.0.3"));
        theirs.remove(db).unwrap();
        theirs.settings_mut(Some(web)).unwrap().password = Some(Secret::new("hunter2".into()));
        let d = diff(&ours, &theirs);
        let mut only_ours = d.only_ours.clone();
        only_ours.sort();
        assert_eq!(only_ours, ["DC/db", "DC/new-here"]);
        assert_eq!(
            d.changed,
            ["DC/web"],
            "a password change shows as a change, not its value"
        );
        assert!(d.only_theirs.is_empty());
        assert!(!format!("{d:?}").contains("hunter2"));

        // Notes and saved commands count too (a notes-only conflict must list something).
        let mut theirs = ours.clone();
        theirs.node_mut(web).unwrap().notes = "nowa notatka".into();
        theirs.snippets.push(model::Snippet {
            id: Uuid::new_v4(),
            name: "df".into(),
            text: "df -g".into(),
            enter: true,
            target: None,
        });
        assert_eq!(diff(&ours, &theirs).changed, ["Polecenia", "DC/web"]);

        // A folder's colour too.
        let mut theirs = ours.clone();
        theirs.node_mut(dc).unwrap().color = Some(model::TabColor::Green);
        assert_eq!(diff(&ours, &theirs).changed, ["DC"]);

        // The RDP defaults are defaults too.
        let mut theirs = ours.clone();
        theirs.rdp_defaults.rdp_colors = Some(16);
        assert_eq!(diff(&ours, &theirs).changed, ["Ustawienia domyślne"]);
    }
}
