//! Comparing two versions of the vault file (this device's and the one in the sync folder).
//! Versions are told apart by [`Document::history`]: no clocks, nothing merged unasked. When neither
//! continues the other, the user picks; [`diff`] says what differs, by name only, and
//! [`merge`] puts together what the user picked host by host.

#[macro_use]
extern crate lang;

use std::collections::HashMap;

use model::{Document, KeyMap, Kind, MAX_KEYMAPS, Node, Settings, TreeError};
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

/// What differs between two versions. Names are folder paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Diff {
    /// Every differing host, none left out: each one needs the user's pick.
    pub hosts: Vec<HostDiff>,
    /// Everything that is not a host (defaults, commands, key maps, folders, order), picked
    /// as one; at most [`MAX_LISTED`] names.
    pub rest: Vec<String>,
    /// The differing folders of [`Self::rest`], also those only one version has (and
    /// [`merge`] may make again): all of them, to show how their settings differ.
    pub folders: Vec<HostDiff>,
    /// More of the rest than listed.
    pub more: bool,
}

/// A host's path in each version (`None`: not there).
#[derive(Debug, PartialEq, Eq)]
pub struct HostDiff {
    pub id: Uuid,
    pub ours: Option<String>,
    pub theirs: Option<String>,
    /// In another folder (a renamed folder does not move its hosts).
    pub moved: bool,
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
        d.rest
            .push(trs!("Ustawienia domyślne", "Default settings").into());
    }
    if ours.snippets != theirs.snippets {
        d.rest.push(trs!("Polecenia", "Commands").into());
    }
    if ours.keymaps != theirs.keymaps {
        d.rest.push(trs!("Mapy klawiszy", "Key maps").into());
    }
    let mut ids: Vec<&Uuid> = a.keys().chain(b.keys()).collect();
    ids.sort();
    ids.dedup();
    // By path: the names of the rest read in tree order.
    ids.sort_by_cached_key(|id| a.get(id).or(b.get(id)).map(|f| f.path.as_str()));
    // Changed folders listed already: one whose order changed too is not listed twice.
    let mut listed = std::collections::HashSet::new();
    for id in ids {
        let (x, y) = (a.get(id), b.get(id));
        if x.map(|f| (&f.record, f.notes)) == y.map(|f| (&f.record, f.notes)) {
            continue;
        }
        if x.into_iter().chain(y).all(|f| f.is_host()) {
            d.hosts.push(HostDiff {
                id: *id,
                ours: x.map(|f| f.path.clone()),
                theirs: y.map(|f| f.path.clone()),
                moved: x.zip(y).is_some_and(|(x, y)| x.record.5 != y.record.5),
            });
            continue;
        }
        listed.insert(*id);
        d.folders.push(HostDiff {
            id: *id,
            ours: x.map(|f| f.path.clone()),
            theirs: y.map(|f| f.path.clone()),
            moved: x.zip(y).is_some_and(|(x, y)| x.record.5 != y.record.5),
        });
        // Renamed or moved: both names.
        let name = match (x, y) {
            (Some(x), Some(y)) if x.path != y.path => {
                let short = |p: &str| p.chars().take(MAX_SHOWN_CHARS).collect::<String>();
                let both = format!("{} \u{2192} {}", short(&x.path), short(&y.path));
                if d.rest.len() < MAX_LISTED {
                    d.rest.push(both);
                } else {
                    d.more = true;
                }
                continue;
            }
            (Some(f), _) | (None, Some(f)) => f.path.as_str(),
            (None, None) => continue,
        };
        push(&mut d.rest, name, &mut d.more);
    }
    d.hosts.sort_by(|x, y| {
        x.ours
            .as_ref()
            .or(x.theirs.as_ref())
            .cmp(&y.ours.as_ref().or(y.theirs.as_ref()))
    });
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
            push(&mut d.rest, name, &mut d.more);
        }
    }
    d
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MergeError {
    /// The picks are not exactly what differs: none is made for the user.
    Picks,
    Tree(TreeError),
    TooManyKeymaps,
}

/// The `rest` version with every differing host as picked: whole, never field by field, so
/// a password or a command cannot end up beside settings the user did not see it with.
/// `rest` is given exactly when [`Diff::rest`] lists something.
///
/// A `jump` (or Proxmox entry) that was not kept stays named, as after deleting it: the
/// connection is then refused, never made directly.
pub fn merge(
    ours: &Document,
    theirs: &Document,
    picks: &HashMap<Uuid, Side>,
    rest: Option<Side>,
) -> Result<Document, MergeError> {
    let d = diff(ours, theirs);
    if rest.is_some() == d.rest.is_empty()
        || picks.len() != d.hosts.len()
        || !d.hosts.iter().all(|h| picks.contains_key(&h.id))
    {
        return Err(MergeError::Picks);
    }
    let base = rest.unwrap_or(Side::Ours);
    let doc = |side| match side {
        Side::Ours => ours,
        Side::Theirs => theirs,
    };
    let (fa, fb) = (flatten(ours), flatten(theirs));
    let mut out = doc(base).clone();
    for host in &d.hosts {
        let id = host.id;
        let side = picks[&id];
        if side == base {
            continue;
        }
        let (from, flat) = (doc(side), if side == Side::Ours { &fa } else { &fb });
        let Some(node) = from.find(id) else {
            out.remove(id).map_err(MergeError::Tree)?;
            continue;
        };
        let parent = flat[&id].record.5;
        let there = if base == Side::Ours { &fa } else { &fb };
        if there.get(&id).is_some_and(|f| f.record.5 == parent) {
            // Where it is: the order stays.
            *out.node_mut(id).map_err(MergeError::Tree)? = node.clone();
        } else {
            // shortcut: a moved or added host goes to the end of its folder.
            if out.find(id).is_some() {
                out.remove(id).map_err(MergeError::Tree)?;
            }
            // Folders the other version does not have are made again, empty.
            let mut chain = Vec::new();
            let mut up = parent;
            while let Some(p) = up.filter(|p| out.find(*p).is_none()) {
                chain.push(p);
                up = flat[&p].record.5;
            }
            for folder in chain.into_iter().rev() {
                let f = from
                    .find(folder)
                    .ok_or(MergeError::Tree(TreeError::NotFound))?;
                let shell = Node {
                    id: f.id,
                    name: f.name.clone(),
                    settings: f.settings.clone(),
                    notes: f.notes.clone(),
                    connection_notes: Vec::new(),
                    color: f.color,
                    kind: Kind::Folder {
                        children: Vec::new(),
                    },
                };
                out.add(flat[&folder].record.5, shell)
                    .map_err(MergeError::Tree)?;
            }
            out.add(parent, node.clone()).map_err(MergeError::Tree)?;
        }
        if let Some(KeyMap::Custom(map)) = node.settings.keymap
            && !out.keymaps.iter().any(|m| m.id == map)
            && let Some(map) = from.keymaps.iter().find(|m| m.id == map)
        {
            if out.keymaps.len() >= MAX_KEYMAPS {
                return Err(MergeError::TooManyKeymaps);
            }
            out.keymaps.push(map.clone());
        }
    }
    // Both versions lead to this one, and a password retired in either stays retired.
    out.history.clone_from(&ours.history);
    if let Some(v) = theirs.version()
        && !out.history.contains(&v)
    {
        out.history.push(v);
    }
    out.retired_salts.clone_from(&ours.retired_salts);
    for salt in &theirs.retired_salts {
        out.retire_salt(*salt);
    }
    Ok(out)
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
    /// Notes about single connections, compared too: a host differing only there is picked.
    notes: &'a [model::ConnectionNote],
}

impl Flat<'_> {
    fn is_host(&self) -> bool {
        self.record.1.is_some()
    }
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
            let notes = n.connection_notes.as_slice();
            out.insert(
                n.id,
                Flat {
                    path,
                    record,
                    notes,
                },
            );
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

    fn add(doc: &mut Document, parent: Option<Uuid>, node: Node) -> Uuid {
        let id = node.id;
        doc.add(parent, node).unwrap();
        id
    }

    /// (path here, path there) of the differing hosts.
    fn paths(d: &Diff) -> Vec<(Option<&str>, Option<&str>)> {
        d.hosts
            .iter()
            .map(|h| (h.ours.as_deref(), h.theirs.as_deref()))
            .collect()
    }

    #[test]
    fn diff_lists_names_only() {
        let mut ours = Document::new();
        let dc = add(&mut ours, None, Node::folder("DC"));
        let web = add(&mut ours, Some(dc), Node::host("web", "10.0.0.1"));
        let db = add(&mut ours, Some(dc), Node::host("db", "10.0.0.2"));
        let mut theirs = ours.clone();
        add(&mut ours, Some(dc), Node::host("new-here", "10.0.0.3"));
        theirs.remove(db).unwrap();
        theirs.settings_mut(Some(web)).unwrap().password = Some(Secret::new("hunter2".into()));
        let d = diff(&ours, &theirs);
        assert_eq!(
            paths(&d),
            [
                (Some("DC/db"), None),
                (Some("DC/new-here"), None),
                (Some("DC/web"), Some("DC/web")),
            ]
        );
        assert!(d.rest.is_empty());
        assert!(!format!("{d:?}").contains("hunter2"));

        // Notes about connections alone count too.
        let mut theirs = ours.clone();
        theirs
            .node_mut(web)
            .unwrap()
            .connection_notes
            .push(model::ConnectionNote {
                id: Uuid::new_v4(),
                at: 1,
                connected_at: None,
                text: "dysk".into(),
            });
        assert_eq!(diff(&ours, &theirs).hosts.len(), 1);

        // Saved commands, folders, order and the RDP defaults are the rest.
        let mut theirs = ours.clone();
        theirs.snippets.push(model::Snippet {
            id: Uuid::new_v4(),
            name: "df".into(),
            text: "df -g".into(),
            enter: true,
            target: None,
        });
        assert_eq!(diff(&ours, &theirs).rest, ["Polecenia"]);
        let mut theirs = ours.clone();
        theirs.node_mut(dc).unwrap().color = Some(model::TabColor::Green);
        assert_eq!(diff(&ours, &theirs).rest, ["DC"]);
        let mut theirs = ours.clone();
        if let Kind::Folder { children } = &mut theirs.node_mut(dc).unwrap().kind {
            children.reverse();
        }
        assert_eq!(diff(&ours, &theirs).rest, ["DC"]);
        let mut theirs = ours.clone();
        theirs.rdp_defaults.rdp_colors = Some(16);
        assert_eq!(diff(&ours, &theirs).rest, ["Ustawienia domyślne"]);

        // A renamed host: each side's name.
        let mut theirs = ours.clone();
        theirs.node_mut(web).unwrap().name = "www".into();
        assert_eq!(
            paths(&diff(&ours, &theirs)),
            [(Some("DC/web"), Some("DC/www"))]
        );
    }

    fn picks(d: &Diff, side: Side) -> HashMap<Uuid, Side> {
        d.hosts.iter().map(|h| (h.id, side)).collect()
    }

    #[test]
    fn a_host_deleted_on_one_side_is_kept_or_dropped_as_picked() {
        let mut ours = Document::new();
        let db = add(&mut ours, None, Node::host("db", "10.0.0.2"));
        saved(&mut ours);
        let mut theirs = ours.clone();
        theirs.remove(db).unwrap();
        saved(&mut theirs);
        saved(&mut ours);
        let d = diff(&ours, &theirs);
        for (side, there) in [(Side::Ours, true), (Side::Theirs, false)] {
            let m = merge(&ours, &theirs, &picks(&d, side), None).unwrap();
            assert_eq!(m.find(db).is_some(), there);
            // Saved, it is newer than both.
            let m = saved(&mut m.clone());
            assert_eq!(relation(&ours, &m), Relation::Newer);
            assert_eq!(relation(&theirs, &m), Relation::Newer);
        }
        assert_eq!(
            merge(&ours, &theirs, &HashMap::new(), None).unwrap_err(),
            MergeError::Picks,
            "nothing is picked for the user"
        );
        assert_eq!(
            merge(&ours, &theirs, &picks(&d, Side::Ours), Some(Side::Ours)).unwrap_err(),
            MergeError::Picks,
        );
    }

    #[test]
    fn moved_hosts_and_hosts_changed_on_both_sides_are_taken_whole() {
        let mut ours = Document::new();
        let web = add(&mut ours, None, Node::host("web", "10.0.0.1"));
        let db = add(&mut ours, None, Node::host("db", "10.0.0.2"));
        let mut theirs = ours.clone();
        // There: into two new folders. Here and there: another password and address.
        let lab = add(&mut theirs, None, Node::folder("lab"));
        let inner = add(&mut theirs, Some(lab), Node::folder("in"));
        theirs.move_node(db, Some(inner), None).unwrap();
        theirs.settings_mut(Some(web)).unwrap().password = Some(Secret::new("there".into()));
        ours.settings_mut(Some(web)).unwrap().password = Some(Secret::new("here".into()));
        ours.settings_mut(Some(web)).unwrap().username = Some("root".into());
        let d = diff(&ours, &theirs);
        assert_eq!(d.rest, ["lab", "lab/in"]);

        // Folders as here, the hosts as there: the missing folders are made.
        let m = merge(&ours, &theirs, &picks(&d, Side::Theirs), Some(Side::Ours)).unwrap();
        assert_eq!(m.find(inner).unwrap().children()[0].id, db);
        assert_eq!(m.find(lab).unwrap().children()[0].id, inner);
        let s = &m.find(web).unwrap().settings;
        assert_eq!(s.password.as_ref().unwrap().expose(), "there");
        assert_eq!(s.username, None, "not merged field by field");

        // Folders as there, the hosts as here: the moved host goes back.
        let m = merge(&ours, &theirs, &picks(&d, Side::Ours), Some(Side::Theirs)).unwrap();
        assert!(m.nodes.iter().any(|n| n.id == db));
        assert!(m.find(inner).unwrap().children().is_empty());
        let s = &m.find(web).unwrap().settings;
        assert_eq!(s.password.as_ref().unwrap().expose(), "here");
    }

    #[test]
    fn a_bastion_not_kept_refuses_the_connection_and_a_key_map_comes_along() {
        let mut ours = Document::new();
        let web = add(&mut ours, None, Node::host("web", "10.0.0.1"));
        let mut theirs = ours.clone();
        let bastion = add(&mut theirs, None, Node::host("bastion", "10.0.0.9"));
        let map = model::KeyMapDef {
            id: Uuid::new_v4(),
            name: "moja".into(),
            template: Default::default(),
            bindings: vec![],
            buttons: vec![],
            rdp: vec![],
        };
        let s = theirs.settings_mut(Some(web)).unwrap();
        (s.jump, s.keymap) = (Some(bastion), Some(KeyMap::Custom(map.id)));
        theirs.keymaps.push(map.clone());
        let mut picks = HashMap::from([(web, Side::Theirs), (bastion, Side::Ours)]);
        let m = merge(&ours, &theirs, &picks, Some(Side::Ours)).unwrap();
        assert_eq!(m.jump_chain(web), Err(TreeError::BadJump));
        assert_eq!(m.keymaps, [map]);
        picks.insert(bastion, Side::Theirs);
        let m = merge(&ours, &theirs, &picks, Some(Side::Ours)).unwrap();
        assert_eq!(m.jump_chain(web).unwrap(), [bastion]);
    }

    #[test]
    fn every_differing_host_is_listed() {
        let ours = Document::new();
        let mut theirs = ours.clone();
        for i in 0..MAX_LISTED * 3 {
            add(&mut theirs, None, Node::host(&format!("h{i}"), "10.0.0.1"));
        }
        assert_eq!(diff(&ours, &theirs).hosts.len(), MAX_LISTED * 3);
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
        assert_eq!(d.hosts.len(), 2000);
        assert!(
            d.hosts
                .iter()
                .flat_map(|h| &h.theirs)
                .all(|p| p.chars().count() <= MAX_SHOWN_CHARS)
        );
    }
}
