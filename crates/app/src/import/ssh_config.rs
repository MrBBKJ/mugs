//! OpenSSH client config (`~/.ssh/config`): one host per concrete `Host` name, with the
//! options that apply to it the way ssh reads them (first value wins, wildcard blocks such as
//! `Host *` included). `Match` blocks and `Include` are skipped and counted; wildcard-only
//! names make no host; tunnels and `ProxyCommand` are not imported.

use std::collections::{HashMap, HashSet};

use model::Protocol;

use super::{Host, Item, ItemKind, Jump, MAX_ITEMS, Parsed, Passwords, clean_name, clean_user};

struct Block {
    patterns: Vec<String>,
    options: Vec<(String, Vec<String>)>,
}

/// The only options read below: others are not kept (a line of each would otherwise be
/// stored, and scanned once per host).
const USED: [&str; 6] = [
    "hostname",
    "port",
    "user",
    "identityfile",
    "proxycommand",
    "proxyjump",
];
/// Pattern × name steps for all hosts together (`glob` takes at most that for one pattern).
const MATCH_BUDGET: usize = 50_000_000;
/// `Host` blocks kept at most (a file of bare `Host a` lines would otherwise fill memory).
const MAX_BLOCKS: usize = 4 * MAX_ITEMS;

/// Arguments of one line: words, with double quotes grouping.
pub(crate) fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

/// `*` and `?` glob, as ssh's `match_pattern` (case-insensitive for host names).
/// Iterative, so a hostile pattern (`*a*a*a…b`) costs at most pattern × name steps.
pub(crate) fn glob(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    // The last `*` seen and where in the name it started matching.
    let mut back: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                back = Some((p, n));
                p += 1;
            }
            Some(c) if *c == '?' || c.eq_ignore_ascii_case(&name[n]) => {
                p += 1;
                n += 1;
            }
            _ => match back {
                // Let that `*` take one more character and try again.
                Some((star, from)) => {
                    back = Some((star, from + 1));
                    p = star + 1;
                    n = from + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// A `Host` line's patterns, made once: negated or not, and their characters.
pub(crate) fn compiled(patterns: &[String]) -> Vec<(bool, Vec<char>)> {
    patterns
        .iter()
        .map(|p| match p.strip_prefix('!') {
            Some(p) => (true, p.chars().collect()),
            None => (false, p.chars().collect()),
        })
        .collect()
}

/// A `Host` line matches when one pattern matches and no negated one does.
fn matches(patterns: &[(bool, Vec<char>)], name: &[char]) -> bool {
    let mut hit = false;
    for (neg, p) in patterns {
        if glob(p, name) {
            if *neg {
                return false;
            }
            hit = true;
        }
    }
    hit
}

/// Limits for a `Host` line from a file of unknown origin.
const MAX_PATTERNS: usize = 64;
const MAX_PATTERN_CHARS: usize = 256;
const MAX_WILDCARD_BLOCKS: usize = 1000;
/// Longest option value kept (OpenSSH itself reads lines up to 4096 bytes): a value shared by
/// every host is copied per host, so a long one would multiply the file (audit run-2).
const MAX_VALUE: usize = 1024;

fn concrete(pattern: &str) -> bool {
    !pattern.is_empty() && !pattern.contains(['*', '?', '!'])
}

pub(crate) fn parse(text: &str) -> Parsed {
    let mut out = Parsed {
        items: Vec::new(),
        skipped: Vec::new(),
        passwords: Passwords::None,
    };
    // Options before the first Host apply to every host.
    let mut blocks = vec![Block {
        patterns: vec!["*".into()],
        options: Vec::new(),
    }];
    let mut in_match = false;
    let (mut matches_skipped, mut includes) = (0, 0);
    let (mut wildcard_blocks, mut skipped_hosts, mut long_values) = (0, 0, 0);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, rest) = match line.find(|c: char| c.is_whitespace() || c == '=') {
            Some(i) => (
                &line[..i],
                line[i..].trim_start().trim_start_matches('=').trim(),
            ),
            None => (line, ""),
        };
        let key = key.to_ascii_lowercase();
        match key.as_str() {
            "host" => {
                in_match = false;
                let mut patterns = words(rest);
                // A file from elsewhere: bounded work per host (a wildcard block's patterns are
                // tried for each name).
                let wild = patterns.iter().any(|p| !concrete(p));
                if blocks.len() > MAX_BLOCKS {
                    // Not kept at all: its options are passed over like a Match block's.
                    skipped_hosts += 1;
                    in_match = true;
                    continue;
                }
                if patterns.len() > MAX_PATTERNS
                    || patterns
                        .iter()
                        .any(|p| p.chars().count() > MAX_PATTERN_CHARS)
                    || (wild && wildcard_blocks >= MAX_WILDCARD_BLOCKS)
                {
                    skipped_hosts += 1;
                    patterns.clear();
                } else if wild {
                    wildcard_blocks += 1;
                }
                blocks.push(Block {
                    patterns,
                    options: Vec::new(),
                });
            }
            "match" => {
                in_match = true;
                matches_skipped += 1;
            }
            "include" => includes += 1,
            _ if in_match || !USED.contains(&key.as_str()) => {}
            _ if rest.len() > MAX_VALUE => long_values += 1,
            _ => {
                // Only the first value of a block can win.
                let b = blocks.last_mut().expect("starts with the global block");
                if !b.options.iter().any(|(k, _)| *k == key) {
                    b.options.push((key, words(rest)));
                }
            }
        }
    }
    if matches_skipped > 0 {
        out.skip(
            "Match",
            tr!(
                "pominięte bloki Match: {matches_skipped}",
                "skipped Match blocks: {matches_skipped}"
            ),
        );
    }
    if skipped_hosts > 0 {
        out.skip(
            "Host",
            tr!(
                "pominięte linie Host (za dużo albo za długie wzorce): {skipped_hosts}",
                "skipped Host lines (too many or too long patterns): {skipped_hosts}"
            ),
        );
    }
    if long_values > 0 {
        out.skip(
            trs!("Opcje", "Options"),
            tr!(
                "pominięte opcje z wartością dłuższą niż {MAX_VALUE} znaków: {long_values}",
                "skipped options with a value longer than {MAX_VALUE} characters: {long_values}"
            ),
        );
    }
    if includes > 0 {
        out.skip(
            "Include",
            tr!(
                "pominięte pliki Include: {includes} (zaimportuj je osobno)",
                "skipped Include files: {includes} (import them separately)"
            ),
        );
    }

    let mut names: Vec<String> = Vec::new();
    let mut named = HashSet::new();
    for b in &blocks[1..] {
        for p in &b.patterns {
            if concrete(p) && named.insert(p.to_ascii_lowercase()) {
                names.push(p.clone());
            }
        }
    }
    // Blocks that only name hosts (most of a big file) are found by name, the others by
    // pattern: matching every block against every name took seconds for 5000 hosts.
    let mut plain: HashMap<String, Vec<usize>> = HashMap::new();
    let mut patterned = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if b.patterns.iter().all(|p| concrete(p)) {
            for p in &b.patterns {
                let list = plain.entry(p.to_ascii_lowercase()).or_default();
                if list.last() != Some(&i) {
                    list.push(i);
                }
            }
        } else {
            patterned.push(i);
        }
    }

    let compiled: HashMap<usize, Vec<(bool, Vec<char>)>> = patterned
        .iter()
        .map(|&i| (i, compiled(&blocks[i].patterns)))
        .collect();
    // The cost of one name: every pattern, each against that name.
    let per_char: usize = compiled.values().flatten().map(|(_, p)| p.len() + 1).sum();
    let mut budget = MATCH_BUDGET;
    let mut chains: Vec<(String, Vec<String>)> = Vec::new();
    for alias in &names {
        if out.items.len() >= MAX_ITEMS {
            out.skip(
                alias,
                tr!(
                    "więcej niż {MAX_ITEMS} hostów",
                    "more than {MAX_ITEMS} hosts"
                ),
            );
            continue;
        }
        let Some(name) = clean_name(alias) else {
            out.skip(
                alias,
                trs!(
                    "nazwa nie nadaje się do drzewa",
                    "the name cannot be used in the tree"
                ),
            );
            continue;
        };
        let chars: Vec<char> = alias.chars().collect();
        let cost = per_char.saturating_mul(chars.len() + 1);
        if cost > budget {
            out.skip(
                alias,
                trs!(
                    "plik za złożony (wzorce Host)",
                    "file too complex (Host patterns)"
                ),
            );
            continue;
        }
        budget -= cost;
        let mut found = plain
            .get(&alias.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        found.extend(
            patterned
                .iter()
                .copied()
                .filter(|i| matches(&compiled[i], &chars)),
        );
        found.sort_unstable();
        // First value wins, over every block that matches the name, in file order.
        let first = |key: &str| -> Option<Vec<String>> {
            found
                .iter()
                .flat_map(|&i| blocks[i].options.iter())
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let hostname = match first("hostname") {
            Some(v) if v.len() == 1 => v[0].clone(),
            Some(v) => {
                out.skip(
                    alias,
                    tr!(
                        "niepoprawny adres „{}”",
                        "invalid address “{}”",
                        v.join(" ")
                    ),
                );
                continue;
            }
            None => alias.clone(),
        };
        if hostname.replace("%%", "").replace("%h", "").contains('%') {
            out.skip(
                alias,
                tr!(
                    "adres z tokenami ssh ({hostname})",
                    "address with ssh tokens ({hostname})"
                ),
            );
            continue;
        }
        let address = hostname.replace("%h", alias).replace("%%", "%");
        let Ok(address) = model::check_address(address.trim()).map(str::to_string) else {
            out.skip(
                alias,
                tr!(
                    "niepoprawny adres „{address}”",
                    "invalid address “{address}”"
                ),
            );
            continue;
        };
        let mut host = Host {
            address,
            protocol: Some(Protocol::Ssh),
            ..Host::default()
        };
        if let Some(p) = first("port").and_then(|v| v.into_iter().next()) {
            match p.parse::<u16>() {
                Ok(p) if p > 0 => host.port = (p != 22).then_some(p),
                _ => out.skip(alias, tr!("port „{p}” pominięty", "port “{p}” skipped")),
            }
        }
        if let Some(u) = first("user").and_then(|v| v.into_iter().next()) {
            match clean_user(&u) {
                Ok(u) if u.as_deref().is_some_and(|u| u.contains('%')) => out.skip(
                    alias,
                    trs!(
                        "użytkownik z tokenami ssh pominięty",
                        "user with ssh tokens skipped"
                    ),
                ),
                Ok(u) => host.user = u,
                Err(why) => out.skip(alias, why),
            }
        }
        if let Some(k) = first("identityfile").and_then(|v| v.into_iter().next()) {
            if k.eq_ignore_ascii_case("none") {
            } else if model::is_network_path(&k) {
                // A network (UNC) or device path: Windows would contact that machine at connect
                // time, and the preview does not show key paths (audit run-2).
                out.skip(
                    alias,
                    tr!(
                        "plik klucza „{k}” w sieci pominięty",
                        "key file “{k}” on the network skipped"
                    ),
                );
            } else if k.contains('%') || !model::check_ssh_key_path(&k) {
                out.skip(
                    alias,
                    tr!("plik klucza „{k}” pominięty", "key file “{k}” skipped"),
                );
            } else {
                host.ssh_key = Some(k);
            }
        }
        if first("proxycommand").is_some() {
            out.skip(
                alias,
                trs!(
                    "ProxyCommand pominięte (host bez bastionu)",
                    "ProxyCommand skipped (host without a jump host)"
                ),
            );
        }
        if let Some(j) = first("proxyjump").and_then(|v| v.into_iter().next()) {
            if j.eq_ignore_ascii_case("none") {
                host.jump = Some(Jump::Direct);
            } else {
                // user@host:port → host; each hop must be a host of this file.
                if j.contains(['@', ':']) {
                    out.skip(
                        alias,
                        tr!(
                            "ProxyJump {j}: użytkownik i port bastionu wzięte z jego bloku Host",
                            "ProxyJump {j}: the jump host's user and port come from its own Host block"
                        ),
                    );
                }
                let hops: Vec<String> = j
                    .split(',')
                    .map(|h| {
                        let h = h.rsplit('@').next().unwrap_or(h);
                        h.split(':').next().unwrap_or(h).to_string()
                    })
                    .collect();
                chains.push((name.clone(), hops));
            }
        }
        out.items.push(Item {
            name,
            notes: String::new(),
            kind: ItemKind::Host(Box::new(host)),
        });
    }

    // ProxyJump a,b: the host goes through b, and b through a. b gets that bastion only when
    // every chain agrees on what comes before b and b names no way of its own; otherwise b
    // stays as it is (other hosts may go through b directly) and it is listed.
    let mut index = HashMap::new();
    for (i, item) in out.items.iter().enumerate() {
        index.entry(item.name.to_ascii_lowercase()).or_insert(i);
    }
    let find = |n: &str| index.get(&n.to_ascii_lowercase()).copied();
    let canonical = |items: &[Item], n: &str| items[find(n).expect("checked")].name.clone();
    let mut before: Vec<(String, Vec<Option<String>>)> = Vec::new();
    let mut before_at: HashMap<String, usize> = HashMap::new();
    for (name, hops) in chains {
        if let Some(missing) = hops.iter().find(|h| find(h).is_none()) {
            out.skip(
                &name,
                tr!(
                    "bastion „{missing}” spoza pliku: host bez bastionu",
                    "jump host “{missing}” is not in the file: host without a jump host"
                ),
            );
            continue;
        }
        let at = find(&name).expect("just added");
        let last = canonical(&out.items, hops.last().expect("split gives one"));
        if let ItemKind::Host(h) = &mut out.items[at].kind {
            h.jump = Some(Jump::Via(last));
        }
        for (i, hop) in hops.iter().enumerate() {
            let hop = canonical(&out.items, hop);
            let prev = i.checked_sub(1).map(|j| canonical(&out.items, &hops[j]));
            match before_at.get(&hop) {
                Some(&j) => before[j].1.push(prev),
                None => {
                    before_at.insert(hop.clone(), before.len());
                    before.push((hop, vec![prev]));
                }
            }
        }
    }
    for (hop, prevs) in before {
        let at = find(&hop).expect("checked");
        let own = matches!(&out.items[at].kind, ItemKind::Host(h) if h.jump.is_some());
        match (&prevs[0], prevs.iter().all(|p| *p == prevs[0])) {
            (None, true) => {}
            (Some(p), true) if !own => {
                if let ItemKind::Host(h) = &mut out.items[at].kind {
                    h.jump = Some(Jump::Via(p.clone()));
                }
            }
            (Some(_), true) => out.skip(
                &hop,
                trs!(
                    "ma już własny bastion, łańcuch ProxyJump go nie zmienia",
                    "already has its own jump host, the ProxyJump chain does not change it"
                ),
            ),
            (_, false) => out.skip(
                &hop,
                trs!(
                    "różne łańcuchy ProxyJump prowadzą przez ten host: bastion ustaw sam",
                    "different ProxyJump chains go through this host: set the jump host yourself"
                ),
            ),
        }
    }
    // A loop (a through b, b through a) would never connect: cut it where it closes. A host
    // reached by an earlier walk is known to end without one.
    let mut walked = vec![0; out.items.len()];
    for start in 0..out.items.len() {
        if walked[start] != 0 {
            continue;
        }
        let mut at = start;
        walked[at] = start + 1;
        while let ItemKind::Host(h) = &out.items[at].kind {
            let Some(Jump::Via(v)) = &h.jump else { break };
            let Some(next) = find(v) else {
                break;
            };
            if walked[next] != 0 && walked[next] != start + 1 {
                break;
            }
            if walked[next] == start + 1 {
                let name = out.items[at].name.clone();
                if let ItemKind::Host(h) = &mut out.items[at].kind {
                    h.jump = None;
                }
                out.skip(
                    &name,
                    trs!(
                        "bastiony tworzą pętlę: host bez bastionu",
                        "the jump hosts form a loop: host without a jump host"
                    ),
                );
                break;
            }
            walked[next] = start + 1;
            at = next;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host<'a>(p: &'a Parsed, name: &str) -> &'a Host {
        let i = p.items.iter().find(|i| i.name == name).unwrap();
        match &i.kind {
            ItemKind::Host(h) => h,
            ItemKind::Folder(_) => panic!("folder"),
        }
    }

    #[test]
    fn hosts_take_options_as_ssh_reads_them() {
        let p = parse(
            r#"
# comment
User global
Host bastion
    HostName bastion.example.com
    Port 2222
Host web web-alias
    Hostname=10.0.0.5
    User deploy
    IdentityFile "~/.ssh/id web"
    ProxyJump admin@bastion:2222
Host db
    HostName %h.corp
    ProxyJump inner,bastion
Host inner
    ProxyJump none
Host *.wild !x
    User nobody
Match host foo
    User skipped
Host evil
    HostName a b
Host far
    ProxyJump unknown
Include ~/.ssh/config.d/*
Host *
    User fallback
    Port 22
"#,
        );
        let names: Vec<_> = p.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["bastion", "web", "web-alias", "db", "inner", "far"]);
        let b = host(&p, "bastion");
        assert_eq!(
            (b.address.as_str(), b.port, b.user.as_deref()),
            ("bastion.example.com", Some(2222), Some("global"))
        );
        let w = host(&p, "web");
        assert_eq!(
            (w.address.as_str(), w.user.as_deref()),
            ("10.0.0.5", Some("global")),
            "first value wins"
        );
        assert_eq!(w.ssh_key.as_deref(), Some("~/.ssh/id web"));
        assert_eq!(w.jump, Some(Jump::Via("bastion".into())));
        let d = host(&p, "db");
        assert_eq!(d.address, "db.corp");
        assert_eq!(
            d.jump,
            Some(Jump::Via("bastion".into())),
            "the last hop is the nearest"
        );
        assert_eq!(
            host(&p, "inner").jump,
            Some(Jump::Direct),
            "own ProxyJump none is kept"
        );
        assert_eq!(host(&p, "far").jump, None);
        let why: Vec<_> = p
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.name, s.why))
            .collect();
        assert!(why.iter().any(|w| w.starts_with("Match")), "{why:?}");
        assert!(why.iter().any(|w| w.starts_with("Include")), "{why:?}");
        assert!(why.iter().any(|w| w.starts_with("evil")), "{why:?}");
        assert!(why.iter().any(|w| w.starts_with("far")), "{why:?}");
        assert!(
            why.iter()
                .any(|w| w.starts_with("web: ProxyJump admin@bastion:2222")),
            "the hop's own user and port are not taken: {why:?}"
        );
        assert!(
            why.iter().any(|w| w.starts_with("bastion: różne łańcuchy")),
            "web goes through bastion directly, db through inner first: {why:?}"
        );
        assert_eq!(host(&p, "bastion").jump, None);
    }

    #[test]
    fn hostile_patterns_cost_little() {
        let star = |s: &str| s.chars().collect::<Vec<_>>();
        assert!(glob(&star("w*b?.corp"), &star("WEB1.corp")));
        assert!(glob(&star("*"), &star("")) && !glob(&star("a*"), &star("")));
        assert!(!glob(&star("*a*b"), &star("aaaa")) && glob(&star("*a*b"), &star("xaxb")));
        // Exponential for a recursive matcher; here a few thousand steps.
        let t = std::time::Instant::now();
        let evil = format!("{}b", "*a".repeat(40));
        assert!(!glob(&star(&evil), &star(&"a".repeat(200))));
        assert!(t.elapsed() < std::time::Duration::from_millis(200));
        // Too many wildcard blocks: the rest are skipped and counted.
        let many: String = (0..1500)
            .map(|i| format!("Host x{i}*\n User u\n"))
            .collect();
        let p = parse(&format!("{many}Host real\n"));
        assert!(p.items.iter().any(|i| i.name == "real"));
        assert!(
            p.skipped
                .iter()
                .any(|s| s.why.contains("pominięte linie Host"))
        );
    }

    #[test]
    fn long_shared_values_do_not_multiply_the_file() {
        // One value for every host (global block, then a wildcard), many hosts: what is kept
        // stays near the size of the file (audit run-2 saw 1600 times the file).
        let hosts: String = (0..2000).map(|i| format!("Host h{i}\n")).collect();
        let long = |key: &str| format!("{key} {}\n", "x".repeat(1 << 16));
        for head in [
            long("Port"),
            long("ProxyJump"),
            format!("Host *\n{}", long("HostName")),
            format!("HostName {}\n", "%h".repeat(500)),
        ] {
            let aliases: String = (0..2000)
                .map(|i| format!("Host {}{i:04}\n", "a".repeat(250)))
                .collect();
            let text = format!("{head}{hosts}{aliases}");
            let p = parse(&text);
            let kept: usize = p.skipped.iter().map(|s| s.name.len() + s.why.len()).sum();
            assert!(
                kept < 2 * text.len(),
                "{} B kept for {} B",
                kept,
                text.len()
            );
        }
        let p = parse(&format!("Port {}\nHost a\n", "1".repeat(2000)));
        assert!(p.skipped.iter().any(|s| s.why.contains("dłuższą niż 1024")));
    }

    #[test]
    fn network_key_paths_are_not_imported() {
        for k in [
            r"~/\\srv\s\k",
            "~///srv/s/k",
            r"\\attacker\share\key",
            r"\\?\UNC\a\b\k",
            r"\??\UNC\a\b\k",
            r"\\.\pipe\x",
            "//attacker/share/key",
            r"\/attacker/share/key",
            r"/\attacker\share\key",
        ] {
            let p = parse(&format!("Host t\nHostName 127.0.0.1\nIdentityFile {k}\n"));
            assert_eq!(host(&p, "t").ssh_key, None, "{k}");
            assert!(p.skipped.iter().any(|s| s.why.contains("w sieci")), "{k}");
        }
        let p = parse("Host t\nHostName 127.0.0.1\nIdentityFile ~/.ssh/id_ed25519\n");
        assert_eq!(host(&p, "t").ssh_key.as_deref(), Some("~/.ssh/id_ed25519"));
    }

    #[test]
    fn chains_set_the_hops_and_loops_are_cut() {
        let p = parse("Host t\n ProxyJump a,b\nHost a\nHost b\n");
        assert_eq!(host(&p, "t").jump, Some(Jump::Via("b".into())));
        assert_eq!(host(&p, "b").jump, Some(Jump::Via("a".into())));
        assert_eq!(host(&p, "a").jump, None);
        let p = parse(
            "Host a\n ProxyJump b\nHost b\n ProxyJump a\nHost x\u{202e}y\nHost h\n User \u{1b}[31m\n",
        );
        let jumps: Vec<_> = ["a", "b"]
            .iter()
            .map(|n| host(&p, n).jump.clone())
            .collect();
        assert!(jumps.contains(&None), "{jumps:?}");
        assert!(
            p.items.iter().all(|i| i.name != "xy"),
            "a bidi name is no address"
        );
        assert_eq!(host(&p, "h").user, None, "control characters refused");
    }

    #[test]
    fn a_long_loop_is_cut_once() {
        // Each host through the next, the last through the first: followed once, not once
        // per host (that took minutes for 5000).
        let n = MAX_ITEMS;
        let text: String = (0..n)
            .map(|i| {
                format!(
                    "Host h{i}
 ProxyJump h{}
",
                    (i + 1) % n
                )
            })
            .collect();
        let p = parse(&text);
        assert_eq!(p.items.len(), n);
        assert_eq!(p.skipped.len(), 1, "{:?}", p.skipped);
        assert_eq!(host(&p, "h0").jump, Some(Jump::Via("h1".into())));
        assert_eq!(
            host(&p, &format!("h{}", n - 1)).jump,
            None,
            "cut where it closes"
        );
    }
}
