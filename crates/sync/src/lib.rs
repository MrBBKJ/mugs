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
    // Changed nodes listed already: a folder whose order changed too is not listed twice.
    let mut listed = std::collections::HashSet::new();
    for id in ids {
        match (a.get(id), b.get(id)) {
            (Some(x), None) => push(&mut d.only_ours, &x.path, &mut d.more),
            (None, Some(y)) => push(&mut d.only_theirs, &y.path, &mut d.more),
            (Some(x), Some(y)) if x.record != y.record => {
                // Renamed or moved: both names, each card shows one of them.
                let short = |p: &str| p.chars().take(MAX_SHOWN_CHARS).collect::<String>();
                let name = if x.path == y.path {
                    short(&y.path)
                } else {
                    format!("{} \u{2192} {}", short(&x.path), short(&y.path))
                };
                listed.insert(*id);
                if d.changed.len() < MAX_LISTED {
                    d.changed.push(name);
                } else {
                    d.more = true;
                }
            }
            _ => {}
        }
    }
    // Order is the user's data too (manual order): a conflict from moving hosts around only
    // must list something. Per folder, the nodes both versions have, in each one's order.
    let (oa, ob) = (orders(ours), orders(theirs));
    let mut parents: Vec<&Option<Uuid>> = oa.keys().filter(|p| ob.contains_key(*p)).collect();
    parents.sort();
    for parent in parents {
        let common = |list: &[Uuid], other: &[Uuid]| -> Vec<Uuid> {
            let other: std::collections::HashSet<&Uuid> = other.iter().collect();
            list.iter()
                .filter(|id| other.contains(id))
                .copied()
                .collect()
        };
        let (la, lb) = (&oa[parent], &ob[parent]);
        if common(la, lb) != common(lb, la) && !parent.is_some_and(|id| listed.contains(&id)) {
            let name = match parent {
                None => trs!("Kolejność w drzewie", "Tree order"),
                Some(id) => b.get(id).map_or("", |f| f.path.as_str()),
            };
            push(&mut d.changed, name, &mut d.more);
        }
    }
    d
}

/// Each folder's children ids (`None`: the top level), in order.
fn orders(doc: &Document) -> HashMap<Option<Uuid>, Vec<Uuid>> {
    fn walk(nodes: &[Node], parent: Option<Uuid>, out: &mut HashMap<Option<Uuid>, Vec<Uuid>>) {
        out.insert(parent, nodes.iter().map(|n| n.id).collect());
        for n in nodes {
            if let Kind::Folder { children } = &n.kind {
                walk(children, Some(n.id), out);
            }
        }
    }
    let mut out = HashMap::new();
    walk(&doc.nodes, None, &mut out);
    out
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
            // Cut while built (the parent's is cut already): names come from another device's
            // file, and full paths of a long name times many children would not fit in memory.
            let path: String = match parent {
                Some((_, p)) => p
                    .chars()
                    .chain(std::iter::once('/'))
                    .chain(n.name.chars())
                    .take(MAX_SHOWN_CHARS)
                    .collect(),
                None => n.name.chars().take(MAX_SHOWN_CHARS).collect(),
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

        // Renamed in one version: both names, ours first.
        let mut theirs = ours.clone();
        theirs.node_mut(web).unwrap().name = "www".into();
        assert_eq!(diff(&ours, &theirs).changed, ["DC/web \u{2192} DC/www"]);

        // A folder's colour too.
        let mut theirs = ours.clone();
        theirs.node_mut(dc).unwrap().color = Some(model::TabColor::Green);
        assert_eq!(diff(&ours, &theirs).changed, ["DC"]);

        // Only the order changed.
        let mut theirs = ours.clone();
        if let Kind::Folder { children } = &mut theirs.node_mut(dc).unwrap().kind {
            children.reverse();
        }
        assert_eq!(diff(&ours, &theirs).changed, ["DC"]);

        // The RDP defaults are defaults too.
        let mut theirs = ours.clone();
        theirs.rdp_defaults.rdp_colors = Some(16);
        assert_eq!(diff(&ours, &theirs).changed, ["Ustawienia domyślne"]);
    }

    #[test]
    fn long_names_from_another_device_are_cut_while_paths_are_built() {
        let mut ours = Document::new();
        let mut theirs = ours.clone();
        let mut folder = Node::folder("x");
        folder.name = "f".repeat(1 << 20);
        let folder_id = folder.id;
        theirs.nodes.push(folder);
        for i in 0..2000 {
            let host = Node::host(&format!("h{i}"), "10.0.0.1");
            if let Kind::Folder { children } = &mut theirs.node_mut(folder_id).unwrap().kind {
                children.push(host);
            }
        }
        ours.stamp("pc", 1);
        let d = diff(&ours, &theirs);
        assert!(d.more);
        assert!(
            d.only_theirs
                .iter()
                .all(|p| p.chars().count() <= MAX_SHOWN_CHARS)
        );
    }
}
