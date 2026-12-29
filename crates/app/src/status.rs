//! "Status hostów": a TCP connect to every host of the tree, every so often (off by default).
//! The page only picks how often and reads the results: the addresses come from the open file,
//! never from it. Nothing is sent over the connection.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use model::{Document, Group, Kind, NO_JUMP, Node, Protocol};
use tauri::{AppHandle, Manager as _, State};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::file::Config;
use crate::store::Store;

/// Minutes between rounds; 0 = off. The shortest is one minute: servers ban frequent callers.
pub(crate) const CHOICES: [u32; 4] = [0, 1, 5, 15];
const FLOOR: Duration = Duration::from_secs(60);
const AT_ONCE: usize = 8;
const PER_ROUND: usize = 1024;
const PORTS_PER_ADDRESS: usize = 8;
/// Between two starts, so a round is no burst.
const GAP: Duration = Duration::from_millis(50);
/// Above `tcp`'s time for one of several addresses, so the next one still gets its try.
const TIMEOUT: Duration = Duration::from_secs(8);

type Target = (String, u16);

pub(crate) struct Reach {
    minutes: AtomicU32,
    /// By address and port, not by host: an edited host is unknown until it is tried.
    found: Mutex<HashMap<Target, bool>>,
    /// When the last round ended. Reset only by a lock (unlocking takes the password or the
    /// key, and checks at once): off/on must not beat the floor.
    finished: Mutex<Option<Instant>>,
}

impl Reach {
    pub(crate) fn new(minutes: u32) -> Self {
        let minutes = if CHOICES.contains(&minutes) {
            minutes
        } else {
            0
        };
        Reach {
            minutes: AtomicU32::new(minutes),
            found: Default::default(),
            finished: Default::default(),
        }
    }

    pub(crate) fn set_minutes(&self, minutes: u32) {
        self.minutes.store(minutes, Ordering::Relaxed);
        if minutes == 0 {
            self.found().clear();
        }
    }

    pub(crate) fn minutes(&self) -> u32 {
        self.minutes.load(Ordering::Relaxed)
    }

    fn found(&self) -> MutexGuard<'_, HashMap<Target, bool>> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finished(&self) -> MutexGuard<'_, Option<Instant>> {
        self.finished.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// At once after a lock; with nothing to show (just switched on) after the floor, else
    /// after the chosen time.
    fn due(&self, now: Instant) -> bool {
        let minutes = if self.found().is_empty() {
            1
        } else {
            self.minutes()
        };
        self.finished()
            .is_none_or(|t| now.duration_since(t) >= FLOOR * minutes)
    }
}

/// Where a host is reached directly; `None` behind a bastion (or a broken chain of them), or
/// with an address the editor would refuse. Read off the node itself, not through `jump_chain`
/// and `effective`, which search the tree anew for every host.
fn direct(doc: &Document, node: &Node, address: &str) -> Option<Target> {
    let own = &node.settings;
    let group = own.protocol.unwrap_or(Protocol::Ssh).group();
    let defaults = doc.defaults_of(group);
    // RDP never goes through a bastion; a host naming itself (or "none") connects directly.
    let jump = own.jump.or(defaults.jump);
    if group != Group::Rdp && jump.is_some_and(|j| j != NO_JUMP && j != node.id) {
        return None;
    }
    let protocol = own.protocol.or(defaults.protocol).unwrap_or(match group {
        Group::Terminal => Protocol::Ssh,
        Group::Rdp => Protocol::Rdp,
    });
    let port = own
        .port
        .or(defaults.port)
        .unwrap_or(protocol.default_port());
    let address = model::check_address(address).ok()?;
    Some((address.to_owned(), port))
}

fn hosts(nodes: &[Node], f: &mut impl FnMut(&Node, &str)) {
    for n in nodes {
        match &n.kind {
            Kind::Folder { children } => hosts(children, f),
            Kind::Host { address } => f(n, address),
        }
    }
}

/// Each address and port once, however many entries name it. A hosts file is not to be
/// trusted with a port scan: the ports of one address and the whole round are capped, what is
/// left out stays unknown.
fn targets(doc: &Document) -> BTreeSet<Target> {
    let mut all = BTreeSet::new();
    hosts(&doc.nodes, &mut |n, address| {
        all.extend(direct(doc, n, address))
    });
    // Counted by the server, however the file spells it.
    // shortcut: several DNS names of one IP still count apart; resolve here if that is abused.
    let mut ports = HashMap::<String, usize>::new();
    all.into_iter()
        .filter(|(address, _)| {
            let n = ports.entry(tcp::canonical(address)).or_default();
            *n += 1;
            *n <= PORTS_PER_ADDRESS
        })
        .take(PER_ROUND)
        .collect()
}

/// Checking is on and the file is open.
fn allowed(store: &Store) -> bool {
    store.reach.minutes() != 0 && store.lock().is_some()
}

/// The targets of a round that should start now. Locked or off: the results go.
fn next_round(store: &Store) -> Option<BTreeSet<Target>> {
    let reach = &store.reach;
    let open = store.lock();
    if open.is_none() {
        *reach.finished() = None;
    }
    let Some(open) = open.as_ref().filter(|_| reach.minutes() != 0) else {
        reach.found().clear();
        return None;
    };
    reach.due(Instant::now()).then(|| targets(&open.doc))
}

async fn up((host, port): &Target) -> bool {
    matches!(
        tokio::time::timeout(TIMEOUT, tcp::connect(host, *port)).await,
        Ok(Ok(_))
    )
}

/// Tries `targets`, a few at a time, reporting each. Once `go` says no, nothing more is
/// started and what is under way is dropped.
async fn round(
    targets: BTreeSet<Target>,
    go: impl Fn() -> bool,
    mut found: impl FnMut(Target, bool),
) {
    let mut rest = targets.into_iter();
    let mut set = JoinSet::new();
    loop {
        if !go() {
            return;
        }
        while set.len() < AT_ONCE
            && let Some(t) = rest.next()
        {
            tokio::time::sleep(GAP).await;
            if !go() {
                return;
            }
            set.spawn(async move {
                let ok = up(&t).await;
                (t, ok)
            });
        }
        // Wakes now and then to notice a lock while every try hangs.
        match tokio::time::timeout(Duration::from_secs(1), set.join_next()).await {
            Ok(Some(Ok((t, ok)))) if go() => found(t, ok),
            Ok(None) => return,
            _ => {}
        }
    }
}

async fn check(store: &Store, targets: BTreeSet<Target>) {
    let reach = &store.reach;
    round(
        targets.clone(),
        || allowed(store),
        |t, ok| {
            reach.found().insert(t, ok);
        },
    )
    .await;
    if allowed(store) {
        reach.found().retain(|t, _| targets.contains(t));
    } else {
        reach.found().clear();
    }
    *reach.finished() = Some(Instant::now());
}

pub(crate) fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            interval.tick().await;
            let handle = app.clone();
            // The store lock may be held by a slow save: not on an async thread.
            let next =
                tauri::async_runtime::spawn_blocking(move || next_round(&handle.state::<Store>()));
            let Ok(Some(targets)) = next.await else {
                continue;
            };
            // On its own thread too: `round` keeps asking the store lock whether to go on.
            let handle = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                tauri::async_runtime::block_on(check(&handle.state::<Store>(), targets));
            })
            .await;
        }
    });
}

/// Reachable or not, by host id; a host without an entry is unknown. `None`: off or locked.
/// Not on the window's thread: the store lock may be held by a slow save.
#[tauri::command(async)]
pub fn host_status(store: State<'_, Store>) -> Option<HashMap<Uuid, bool>> {
    if store.reach.minutes() == 0 {
        return None;
    }
    let open = store.lock();
    let doc = &open.as_ref()?.doc;
    let found = store.reach.found();
    let mut out = HashMap::new();
    hosts(&doc.nodes, &mut |n, address| {
        if let Some(&up) = direct(doc, n, address).and_then(|t| found.get(&t)) {
            out.insert(n.id, up);
        }
    });
    Some(out)
}

#[tauri::command]
pub fn settings_host_check(store: State<'_, Store>, minutes: u32) -> Result<(), String> {
    store.require_unlocked()?;
    if !CHOICES.contains(&minutes) {
        return Err(lang::trs!(
            "Niedozwolony czas sprawdzania hostów.",
            "This host check time is not allowed."
        )
        .into());
    }
    let mut config = Config::load(&store.data);
    config.host_check_minutes = minutes;
    config.save(&store.data)?;
    store.reach.set_minutes(minutes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    #[test]
    fn a_target_per_direct_address_and_port() {
        let mut doc = Document::new();
        let bastion = Node::host("bastion", "b.example");
        let jump = bastion.id;
        let mut behind = Node::host("behind", "inner.example");
        behind.settings.jump = Some(jump);
        let mut telnet = Node::host("telnet", "t.example");
        telnet.settings.protocol = Some(model::Protocol::Telnet);
        let mut own = Node::host("own port", "a.example");
        own.settings.port = Some(2222);
        let mut folder = Node::folder("f");
        let Kind::Folder { children } = &mut folder.kind else {
            unreachable!()
        };
        children.extend([behind, telnet, own]);
        for n in [
            bastion,
            folder,
            Node::host("a", "a.example"),
            Node::host("twin", "a.example"),
        ] {
            doc.add(None, n).unwrap();
        }
        let want = [
            ("a.example", 22),
            ("a.example", 2222),
            ("b.example", 22),
            ("t.example", 23),
        ];
        assert_eq!(targets(&doc), want.map(|(a, p)| (a.to_owned(), p)).into());

        // A bastion from the defaults: only the bastion itself is direct.
        doc.defaults_of_mut(model::Group::Terminal).jump = Some(jump);
        assert_eq!(targets(&doc), [("b.example".to_owned(), 22)].into());
    }

    #[test]
    fn direct_agrees_with_the_jump_chain() {
        let mut doc = Document::new();
        let bastion = Node::host("bastion", "b.example");
        let folder = Node::folder("f");
        let jumps = [
            None,
            Some(NO_JUMP),
            Some(bastion.id),
            Some(folder.id),
            Some(Uuid::new_v4()),
        ];
        let protocols = [None, Some(Protocol::Telnet), Some(Protocol::Rdp)];
        let jump_to = bastion.id;
        doc.add(None, bastion).unwrap();
        doc.add(None, folder).unwrap();
        for (i, jump) in jumps.into_iter().enumerate() {
            for (k, protocol) in protocols.into_iter().enumerate() {
                let mut n = Node::host("h", &format!("h{i}-{k}.example"));
                (n.settings.jump, n.settings.protocol) = (jump, protocol);
                doc.add(None, n).unwrap();
            }
        }
        let mut own = Node::host("itself", "self.example");
        (own.settings.jump, own.settings.port) = (Some(own.id), Some(2200));
        doc.add(None, own).unwrap();
        for default in [None, Some(jump_to)] {
            doc.defaults_of_mut(Group::Terminal).jump = default;
            doc.defaults_of_mut(Group::Rdp).jump = default;
            hosts(&doc.nodes, &mut |n, address| {
                let chain = doc.jump_chain(n.id).is_ok_and(|c| c.is_empty());
                let port = doc.effective(Some(n.id), false).unwrap().port.value;
                let want = chain.then(|| (address.to_owned(), port));
                assert_eq!(direct(&doc, n, address), want, "{address} {default:?}");
            });
        }
    }

    #[test]
    fn a_hosts_file_cannot_make_a_port_scan() {
        let mut doc = Document::new();
        let mut add = |address: &str, port| {
            let mut n = Node::host("h", "x.example");
            n.kind = Kind::Host {
                address: address.to_owned(),
            };
            n.settings.port = Some(port);
            doc.add(None, n).unwrap();
        };
        for port in 1..=20 {
            add("a.example", port);
        }
        // Other spellings of one server share its cap.
        for port in 1..=20 {
            add(
                ["10.0.0.1", "::ffff:10.0.0.1", "10.1", "012.0.0.1"][port % 4],
                port as u16,
            );
            add(["A.Example", "a.example."][port % 2], 100 + port as u16);
        }
        add("bad address", 22);
        add("x.example/../", 22);
        for i in 0..PER_ROUND {
            add(&format!("h{i}.example"), 22);
        }
        let got = targets(&doc);
        assert_eq!(got.len(), PER_ROUND);
        assert_eq!(
            got.iter()
                .filter(|t| tcp::canonical(&t.0) == "a.example")
                .count(),
            PORTS_PER_ADDRESS
        );
        assert_eq!(
            got.iter()
                .filter(|t| tcp::canonical(&t.0) == "10.0.0.1")
                .count(),
            PORTS_PER_ADDRESS
        );
        assert!(got.iter().all(|t| model::check_address(&t.0).is_ok()));
    }

    #[test]
    fn locked_nothing_is_tried_and_results_go() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_owned());
        store.reach.minutes.store(1, Ordering::Relaxed);
        store.reach.found().insert(("a".into(), 22), true);
        *store.reach.finished() = Some(Instant::now());
        assert!(next_round(&store).is_none() && !allowed(&store));
        assert!(store.reach.found().is_empty());
        // The next unlock checks at once, however short the lock was.
        assert!(store.reach.due(Instant::now()));
    }

    #[test]
    fn the_setter_refuses_while_locked() {
        use tauri::Manager as _;
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_app();
        app.manage(Store::new(dir.path().to_owned()));
        assert!(settings_host_check(app.state::<Store>(), 1).is_err());
        assert_eq!(app.state::<Store>().reach.minutes(), 0);
    }

    #[tokio::test]
    async fn open_and_closed_ports_with_nothing_sent() {
        let open = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open_port = open.local_addr().unwrap().port();
        let closed_port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let at = |p| ("127.0.0.1".to_owned(), p);
        let mut got = HashMap::new();
        round(
            [at(open_port), at(closed_port)].into(),
            || true,
            |t, ok| {
                got.insert(t, ok);
            },
        )
        .await;
        assert_eq!(
            got,
            [(at(open_port), true), (at(closed_port), false)].into()
        );
        let (mut peer, _) = open.accept().await.unwrap();
        assert_eq!(peer.read(&mut [0; 1]).await.unwrap(), 0);

        // Not allowed (locked, or switched off): no connection at all.
        round([at(open_port)].into(), || false, |_, _| panic!("tried")).await;
        let more = tokio::time::timeout(Duration::from_millis(200), open.accept()).await;
        assert!(more.is_err());
    }

    #[test]
    fn never_more_often_than_the_floor() {
        let reach = Reach::new(15);
        let now = Instant::now();
        assert!(reach.due(now));
        *reach.finished() = Some(now);
        // Nothing to show (off/on): the floor, not the chosen time.
        assert!(!reach.due(now + FLOOR / 2));
        assert!(reach.due(now + FLOOR));
        reach.found().insert(("a".into(), 22), true);
        assert!(!reach.due(now + FLOOR * 14));
        assert!(reach.due(now + FLOOR * 15));
        // A hand-edited config cannot ask for another time.
        assert_eq!(Reach::new(2).minutes(), 0);
    }
}
