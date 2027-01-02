//! `mugs name`, `ssh://` and `rdp://`: what another program (or a web page, through a link) asks
//! for. Untrusted input: parsed here, queued, and only taken by the main page once the file is
//! unlocked. Nothing connects by itself. A rejected argument is never logged.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use tauri::ipc::Channel;
use tauri::{Manager, Runtime, State};

use crate::store::Store;

/// Longest argument read.
const MAX_ARG: usize = 512;
/// Requests waiting at once: a page can open links over and over, further ones are dropped.
const MAX_WAITING: usize = 8;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Request {
    /// A host of the file, searched by name.
    Name { text: String },
    Link {
        protocol: &'static str,
        user: Option<String>,
        host: String,
        port: Option<u16>,
    },
}

/// Control and invisible direction characters: they would disguise what the user confirms.
fn disguises(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The one argument of `mugs`: a link, or else a host's name.
pub fn parse(arg: &str) -> Option<Request> {
    if arg.len() > MAX_ARG || arg.chars().any(disguises) {
        return None;
    }
    // Anything written as a link is a good link or nothing: never a name (it may hold a password).
    let scheme = arg.split_once(':').map(|(scheme, _)| scheme.trim());
    if arg.contains("://")
        || scheme.is_some_and(|s| s.eq_ignore_ascii_case("ssh") || s.eq_ignore_ascii_case("rdp"))
    {
        return link(arg);
    }
    let text = arg.trim();
    (!text.is_empty() && !text.starts_with('-')).then(|| Request::Name { text: text.into() })
}

/// `ssh://[user@]host[:port][/]` and the same for `rdp://`; no password, path or query.
fn link(arg: &str) -> Option<Request> {
    let (scheme, rest) = arg.split_once("://")?;
    let protocol = ["ssh", "rdp"]
        .into_iter()
        .find(|p| scheme.eq_ignore_ascii_case(p))?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#']) {
        return None;
    }
    let (user, server) = match rest.rsplit_once('@') {
        Some((user, server)) => (Some(user), server),
        None => (None, rest),
    };
    let user = match user {
        Some(user) => {
            let user = decode(user)?;
            // `:` is `user:password`, also when written as `%3A`.
            if user.trim().is_empty()
                || user.starts_with('-')
                || user.len() > 128
                || user.chars().any(|c| c == ':' || disguises(c))
            {
                return None;
            }
            Some(user)
        }
        None => None,
    };
    let (host, port) = if let Some(v6) = server.strip_prefix('[') {
        let (inner, after) = v6.split_once(']')?;
        let inner = inner.replace("%25", "%");
        let (address, zone) = match inner.split_once('%') {
            Some((address, zone)) => (address, Some(zone)),
            None => (inner.as_str(), None),
        };
        address.parse::<std::net::Ipv6Addr>().ok()?;
        if zone.is_some_and(|z| !plain_host(z)) {
            return None;
        }
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?),
        };
        (inner, port)
    } else {
        let (host, port) = match server.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (server, None),
        };
        if !plain_host(host) {
            return None;
        }
        (host.to_string(), port)
    };
    let port = match port {
        // Digits only: `parse` alone takes "+22".
        Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => {
            Some(p.parse::<u16>().ok().filter(|&p| p != 0)?)
        }
        Some(_) => return None,
        None => None,
    };
    model::check_address(&host).ok()?;
    Some(Request::Link {
        protocol,
        user,
        host,
        port,
    })
}

/// The characters quick connect takes, and nothing that reads as an option.
fn plain_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Percent-decoding; `None` for a broken escape or bytes that are not UTF-8.
fn decode(text: &str) -> Option<String> {
    let mut parts = text.split('%');
    let mut out = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let hex = part
            .get(..2)
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        out.push(u8::from_str_radix(hex, 16).ok()?);
        out.extend_from_slice(&part.as_bytes()[2..]);
    }
    String::from_utf8(out).ok()
}

/// The waiting requests and the page's wish to hear of new ones.
#[derive(Default)]
pub struct Launch {
    waiting: Mutex<VecDeque<Request>>,
    watcher: Mutex<Option<Channel<()>>>,
}

impl Launch {
    fn waiting(&self) -> std::sync::MutexGuard<'_, VecDeque<Request>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn signal(&self) {
        let watcher = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(watcher) = watcher.as_ref() {
            let _ = watcher.send(());
        }
    }

    pub fn push(&self, arg: &str) {
        let Some(request) = parse(arg) else { return };
        {
            let mut waiting = self.waiting();
            if waiting.len() >= MAX_WAITING {
                return;
            }
            waiting.push_back(request);
        }
        self.signal();
    }

    /// The arguments after the program's path: exactly one is a request. More are not: a link
    /// that broke out of its quotes on the way here, or a name that was not quoted.
    pub fn push_args<S: AsRef<std::ffi::OsStr>>(&self, args: impl IntoIterator<Item = S>) {
        let mut args = args.into_iter();
        if let (Some(one), None) = (args.next(), args.next())
            && let Some(one) = one.as_ref().to_str()
        {
            self.push(one);
        }
    }
}

/// Brings the main window up, for a second start or a link; before it exists, nothing.
pub fn show<R: Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
}

/// Takes the next request; with the file locked it stays.
#[tauri::command]
pub fn launch_next(store: State<'_, Store>, launch: State<'_, Launch>) -> Option<Request> {
    store.require_unlocked().ok()?;
    launch.waiting().pop_front()
}

/// `on_request` hears of each new request, and at once if one already waits.
#[tauri::command]
pub fn launch_watch(launch: State<'_, Launch>, on_request: Channel<()>) {
    *launch
        .watcher
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(on_request);
    if !launch.waiting().is_empty() {
        launch.signal();
    }
}

/// Started from a terminal: goes on as a new process of its own group with no terminal, so the
/// shell gets its prompt back and closing the terminal ends no session. The new one has no
/// terminal, so it does not start another. If it cannot start, this one goes on.
#[cfg(unix)]
pub fn detach_from_terminal() {
    use std::io::IsTerminal as _;
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};
    let terminal = std::io::stdin().is_terminal()
        || std::io::stdout().is_terminal()
        || std::io::stderr().is_terminal();
    if tauri::is_dev() || !terminal {
        return;
    }
    // Resolved: started through a link (`/usr/local/bin/mugs`), macOS would miss the bundle.
    let Ok(mut program) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return;
    };
    // An AppImage's mount goes with this process: the image itself starts again. `APPIMAGE`
    // alone may be another program's (a terminal run from an AppImage).
    if let (Some(image), Some(dir)) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR"))
        && !dir.is_empty()
        && program.starts_with(&dir)
    {
        program = image.into();
    }
    let started = Command::new(program)
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if started.is_ok() {
        std::process::exit(0);
    }
}

/// One instance on macOS, where the plugin's socket has a fixed name in `/tmp` that another
/// user of the computer could take first: ours lies in the data folder, private to the user.
#[cfg(any(target_os = "macos", all(test, unix)))]
pub mod instance {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::time::Duration;

    /// Hands `arg` (empty: just show yourself) to the running instance; `false` if none runs.
    pub fn forward(socket: &Path, arg: &str) -> bool {
        UnixStream::connect(socket).is_ok_and(|mut other| other.write_all(arg.as_bytes()).is_ok())
    }

    /// Takes what later starts forward. A socket left by a run that crashed is replaced.
    pub fn listen(socket: &Path, on_other: impl Fn(&str) + Send + 'static) -> std::io::Result<()> {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket)?;
        std::thread::spawn(move || {
            for other in listener.incoming().flatten() {
                let _ = other.set_read_timeout(Some(Duration::from_secs(2)));
                let mut arg = String::new();
                // One byte over the limit, so that a longer one is refused, not cut.
                if other
                    .take(super::MAX_ARG as u64 + 1)
                    .read_to_string(&mut arg)
                    .is_ok()
                {
                    on_other(&arg);
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(protocol: &'static str, user: Option<&str>, host: &str, port: Option<u16>) -> Request {
        Request::Link {
            protocol,
            user: user.map(Into::into),
            host: host.into(),
            port,
        }
    }

    #[test]
    fn links_and_names_are_read() {
        for (arg, wanted) in [
            ("ssh://host", to("ssh", None, "host", None)),
            (
                "SSH://root@10.0.0.1:2222/",
                to("ssh", Some("root"), "10.0.0.1", Some(2222)),
            ),
            (
                "rdp://CORP%5Cadmin@win01:3389",
                to("rdp", Some("CORP\\admin"), "win01", Some(3389)),
            ),
            (
                "rdp://CORP\\Jan%20Kowalski@win01",
                to("rdp", Some("CORP\\Jan Kowalski"), "win01", None),
            ),
            ("ssh://a%40b@h", to("ssh", Some("a@b"), "h", None)),
            ("ssh://[::1]:22", to("ssh", None, "::1", Some(22))),
            (
                "ssh://[fe80::1%25eth0]/",
                to("ssh", None, "fe80::1%eth0", None),
            ),
        ] {
            assert_eq!(parse(arg), Some(wanted), "{arg}");
        }
        for name in ["web01", " Serwer baz ", "root@host", "C:\\x"] {
            let wanted = Request::Name {
                text: name.trim().into(),
            };
            assert_eq!(parse(name), Some(wanted));
        }
    }

    #[test]
    fn what_is_not_plain_is_refused() {
        let long = format!("ssh://{}", "a".repeat(600));
        for arg in [
            "",
            "   ",
            "-h",
            "-psn_0_12345",
            "--x=ssh://h",
            "ssh://root:secret@h",
            "ssh://root:@h",
            "ssh://root%3Asecret@h",
            "ssh://-oProxyCommand=x@h",
            "ssh://%2Dl@h",
            "ssh://@h",
            "ssh://u@-h",
            "ssh://",
            "ssh://h:0",
            "ssh://h:65536",
            "ssh://h:+22",
            "ssh://h:",
            "ssh://h:22:23",
            "ssh://::1",
            "ssh://[::1",
            "ssh://[::1]x",
            "ssh://[host]",
            "ssh://h/path",
            "ssh://h?x",
            "ssh://h#x",
            "ssh://h x",
            "ssh://h%20x",
            "ssh://a%0Ab@h",
            "ssh://a%E2%80%AEb@h",
            "ssh://a%zz@h",
            "ssh://a%ff@h",
            "rdp://full%20address=s:h:3389",
            "telnet://h",
            "ssh:web01",
            "SSH:u:p@h",
            "rdp:h",
            "file:///etc/passwd",
            "ssh://h\n",
            "name\u{202e}",
            long.as_str(),
        ] {
            assert_eq!(parse(arg), None, "{arg:?}");
        }
    }

    #[test]
    fn the_queue_takes_one_argument_and_only_so_many() {
        let launch = Launch::default();
        launch.push_args::<&str>([]);
        launch.push_args(["ssh://h", "-x"]);
        launch.push_args(["ssh://u:p@h"]);
        assert!(launch.waiting().is_empty());
        for _ in 0..MAX_WAITING + 3 {
            launch.push_args(["web01"]);
        }
        assert_eq!(launch.waiting().len(), MAX_WAITING);
    }

    #[test]
    fn the_request_is_told_as_the_page_reads_it() {
        let link = parse("rdp://h:1").unwrap();
        assert_eq!(
            serde_json::to_value(link).unwrap(),
            serde_json::json!({"kind": "link", "protocol": "rdp", "user": null, "host": "h", "port": 1})
        );
        assert_eq!(
            serde_json::to_value(parse("a b").unwrap()).unwrap(),
            serde_json::json!({"kind": "name", "text": "a b"})
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_second_start_hands_its_argument_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("instance.sock");
        assert!(!instance::forward(&socket, "web01"), "nobody runs");
        // Left by a crashed run.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(!instance::forward(&socket, "web01"));
        let (tx, rx) = std::sync::mpsc::channel();
        instance::listen(&socket, move |arg| tx.send(arg.to_string()).unwrap()).unwrap();
        assert!(instance::forward(&socket, "ssh://h"));
        let got = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(got, "ssh://h");
    }
}
