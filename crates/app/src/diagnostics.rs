//! A local log of what went wrong, for bug reports. Only fixed codes and numbers reach it:
//! never a server's or the system's text, so no password, address, name or session content.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "errors.log";
const LIMIT: usize = 64 * 1024;

static DIR: OnceLock<PathBuf> = OnceLock::new();
static WRITING: Mutex<()> = Mutex::new(());

pub fn init(dir: &Path) {
    let _ = DIR.set(dir.to_path_buf());
}

/// Panics go to the log as source file and line only: the message may hold data.
pub fn log_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(at) = info.location() {
            let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
            write(&format!("panic.{file}:{}", at.line()));
        }
        before(info);
    }));
}

/// `code` is fixed text of the program, so nothing from outside can be passed in.
pub fn record(code: &'static str) {
    write(code);
}

/// As [`record`], with the system's error number out of `message`; the rest is dropped.
pub fn record_os(code: &'static str, message: &str) {
    match os_error(message) {
        Some(n) => write(&format!("{code}:{n}")),
        None => write(code),
    }
}

fn os_error(message: &str) -> Option<i32> {
    let (_, rest) = message.split_once("(os error ")?;
    rest.split_once(')')?.0.parse().ok()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn write(code: &str) {
    if let Some(dir) = DIR.get() {
        // Not `lock`: a panic while writing must not wait for itself.
        let _one = WRITING.try_lock();
        append(&dir.join(FILE), &format!("{} {code}\n", now()), LIMIT);
    }
}

/// Keeps the newest half once the file would pass `limit`.
fn append(path: &Path, line: &str, limit: usize) {
    let mut log = std::fs::read_to_string(path).unwrap_or_default();
    if log.len() + line.len() > limit {
        let from = log.len().saturating_sub(limit / 2);
        let cut = log.as_bytes()[from..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(log.len(), |i| from + i + 1);
        log.drain(..cut);
    }
    log.push_str(line);
    let _ = std::fs::write(path, log);
}

/// Only lines the program itself could have written (the file may have been edited).
fn ours(line: &str) -> bool {
    line.len() <= 80
        && line.split_once(' ').is_some_and(|(at, code)| {
            at.bytes().all(|b| b.is_ascii_digit())
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        })
}

fn report(dir: &Path) -> String {
    let log = std::fs::read_to_string(dir.join(FILE)).unwrap_or_default();
    let mut text = format!(
        "Mugs {}\n{} {}\nwebview {}\ntime {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        tauri::webview_version().unwrap_or_else(|_| "?".into()),
        now(),
    );
    for line in log.lines().filter(|l| ours(l)) {
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// The text for "Copy diagnostics".
#[tauri::command]
pub fn diagnostics_report() -> String {
    report(DIR.get().map_or(Path::new(""), PathBuf::as_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_newest_lines_within_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        for n in 0..100 {
            append(&path, &format!("{n} ssh.network\n"), 200);
        }
        let log = std::fs::read_to_string(path).unwrap();
        assert!(log.len() <= 200);
        assert!(log.ends_with("99 ssh.network\n"));
        assert!(log.lines().all(ours));
    }

    #[test]
    fn errors_are_logged_without_passwords_addresses_names_or_server_text() {
        const SECRET: &str = "s3cret root@10.1.2.3 srv.corp.example";
        let dir = tempfile::tempdir().unwrap();
        init(dir.path());
        let names = vec![SECRET.to_string()];
        let ids = [uuid::Uuid::nil()];
        for error in [
            ssh::Error::Network(format!("{SECRET}: refused (os error 111)")),
            ssh::Error::Protocol(SECRET.into()),
            ssh::Error::KeyFile(SECRET.into()),
            ssh::Error::Kerberos(SECRET.into()),
            ssh::Error::Refused,
            ssh::Error::AuthFailed {
                tried_password: true,
                note: Some(SECRET.into()),
            },
            ssh::Error::HostKeyChanged {
                fingerprint: SECRET.into(),
                line: 1,
                user_file: false,
            },
        ] {
            crate::sessions::hop_error(ssh::HopError { hop: 0, error }, &names, &names, &ids);
        }
        record_os("rdp.failed", SECRET);
        // Lines that are not ours never leave with the report.
        append(
            &dir.path().join(FILE),
            &format!("{SECRET}\n1 {SECRET}\n"),
            LIMIT,
        );
        let text = report(dir.path());
        for code in [
            "ssh.network:111\n",
            "ssh.protocol\n",
            "ssh.key-file\n",
            "ssh.kerberos\n",
            "ssh.refused\n",
            "ssh.auth\n",
            "ssh.host-key-changed\n",
            "rdp.failed\n",
        ] {
            assert!(text.contains(code), "{code}: {text}");
        }
        for secret in SECRET.split([' ', '@']) {
            assert!(!text.contains(secret), "{text}");
        }
    }
}
