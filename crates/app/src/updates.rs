//! A notice about a newer version, unless the user turned it off (Settings → About). Asks only
//! GitHub and sends nothing about this computer; nothing is downloaded or installed, the notice
//! opens the release page in the browser.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::State;

use crate::file::Config;
use crate::store::Store;

type Res<T> = Result<T, String>;

/// GitHub redirects it to the newest full release (never a draft or a pre-release).
const LATEST: &str = "https://github.com/MrBBKJ/mugs/releases/latest";

/// GitHub is asked at most this often while the program runs.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Major, minor, patch.
type Version = (u32, u32, u32);

/// `v1.2.3` or `1.2.3`, nothing else.
fn parse(tag: &str) -> Option<Version> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut next = || {
        let p = parts.next()?;
        if !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        p.parse().ok()
    };
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// The version in the address GitHub redirects to.
fn from_location(location: &str) -> Option<Version> {
    parse(location.strip_prefix("https://github.com/MrBBKJ/mugs/releases/tag/")?)
}

/// `latest` as text when it is newer than `current`; a pre-release (`0.6.0-rc.1`) is older than
/// the release with its number.
fn newer(current: &str, latest: Version) -> Option<String> {
    let (number, pre) = match current.split_once('-') {
        Some((n, _)) => (n, true),
        None => (current, false),
    };
    let current = parse(number)?;
    (latest > current || (pre && latest == current))
        .then(|| format!("{}.{}.{}", latest.0, latest.1, latest.2))
}

/// For the program's own requests (GitHub): HTTPS only, no redirects followed, 15 s at most.
#[expect(
    deprecated,
    reason = "ring has no post-quantum keys, and nothing secret is asked or sent; the other \
              provider needs a C compiler"
)]
pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        // A redirect is returned as the answer, not followed.
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent("Mugs")
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .build(),
        )
        .build()
        .into()
}

/// The newest release; `None`: no network, or an answer this program does not know.
fn latest() -> Option<Version> {
    // The redirect is the answer: the page itself is not loaded.
    let answer = agent().head(LATEST).call().ok()?;
    from_location(answer.headers().get("location")?.to_str().ok()?)
}

/// The newer version's number, if there is one and the user wants to know. An error: GitHub did
/// not say.
#[tauri::command]
pub async fn update_check(store: State<'_, Store>) -> Res<Option<String>> {
    static ASKED: Mutex<Option<(Instant, Version)>> = Mutex::new(None);
    if !Config::load(&store.data).update_check {
        return Ok(None);
    }
    let known = *ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    // When it was asked, not answered: the page checks every 24 h, and a slow answer would
    // otherwise leave the remembered one fresh for that check (a day without a check).
    let asked = Instant::now();
    let version = match known {
        Some((at, v)) if at.elapsed() < EVERY => Some(v),
        _ => tauri::async_runtime::spawn_blocking(latest)
            .await
            .map_err(|e| e.to_string())?,
    };
    let version = version.ok_or(trs!(
        "Nie udało się sprawdzić, czy jest nowa wersja.",
        "Could not check for a new version."
    ))?;
    if known.is_none_or(|(at, _)| at.elapsed() >= EVERY) {
        *ASKED.lock().unwrap_or_else(PoisonError::into_inner) = Some((asked, version));
    }
    Ok(newer(env!("CARGO_PKG_VERSION"), version))
}

/// Opens the release page in the browser. The address is fixed here, never from the window.
#[tauri::command]
pub async fn update_open() -> Res<()> {
    if open_in_browser(LATEST.into()).await? {
        return Ok(());
    }
    Err(tr!(
        "Nie udało się otworzyć przeglądarki. Nowa wersja jest tutaj: {LATEST}",
        "Could not open the browser. The new version is here: {LATEST}"
    ))
}

/// Opens a web address from the terminal (Ctrl+click) in the browser. Untrusted text: only
/// http and https, and what is opened is the address as the parser writes it.
#[tauri::command]
pub async fn link_open(store: State<'_, Store>, url: String) -> Res<()> {
    store.require_unlocked()?;
    let url = web_address(&url).ok_or(trs!(
        "Tego adresu nie można otworzyć.",
        "This address cannot be opened."
    ))?;
    if open_in_browser(url).await? {
        return Ok(());
    }
    Err(trs!(
        "Nie udało się otworzyć przeglądarki.",
        "Could not open the browser."
    )
    .into())
}

fn web_address(text: &str) -> Option<String> {
    // Before parsing: the parser drops tabs and newlines and trims the ends without a word.
    let bad = |c: char| c.is_control() || c.is_whitespace();
    if text.contains(bad) {
        return None;
    }
    let url = tauri::Url::parse(text).ok()?;
    // A quote left as it is (none is expected) would end up in a Windows command line.
    (matches!(url.scheme(), "http" | "https") && !url.as_str().contains(['"', ' ']))
        .then(|| url.into())
}

/// Whether the system's opener said it worked.
async fn open_in_browser(url: String) -> Res<bool> {
    let opened = tauri::async_runtime::spawn_blocking(move || browser(&url).status())
        .await
        .map_err(|e| e.to_string())?;
    Ok(opened.is_ok_and(|s| s.success()))
}

#[cfg(target_os = "macos")]
fn browser(url: &str) -> std::process::Command {
    let mut c = std::process::Command::new("/usr/bin/open");
    c.arg(url);
    c
}

// Not through cmd: `&` and `%` mean nothing to rundll32.
#[cfg(windows)]
fn browser(url: &str) -> std::process::Command {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut c =
        std::process::Command::new(std::path::Path::new(&root).join("System32\\rundll32.exe"));
    c.args(["url.dll,FileProtocolHandler", url]);
    c
}

#[cfg(not(any(target_os = "macos", windows)))]
fn browser(url: &str) -> std::process::Command {
    let mut c = std::process::Command::new("xdg-open");
    c.arg(url);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_number_is_newer() {
        assert_eq!(newer("0.6.0", (0, 6, 1)).as_deref(), Some("0.6.1"));
        assert_eq!(newer("0.9.0", (0, 10, 0)).as_deref(), Some("0.10.0"));
        assert_eq!(newer("0.6.0", (0, 6, 0)), None);
        assert_eq!(newer("0.6.0", (0, 5, 9)), None);
        assert_eq!(newer("0.6.0-rc.1", (0, 6, 0)).as_deref(), Some("0.6.0"));
        assert_eq!(newer("0.6.0-rc.1", (0, 5, 4)), None);
    }

    #[test]
    fn only_a_release_of_this_program_is_accepted() {
        let tag = "https://github.com/MrBBKJ/mugs/releases/tag/";
        assert_eq!(from_location(&format!("{tag}v0.5.3")), Some((0, 5, 3)));
        for bad in [
            "v0.5",
            "v0.5.3.1",
            "v0.5.3-rc.1",
            "v+1.0.0",
            "v..",
            "",
            "v1.0.99999999999",
        ] {
            assert_eq!(from_location(&format!("{tag}{bad}")), None, "{bad}");
        }
        assert_eq!(from_location("https://example.com/v9.9.9"), None);
        assert_eq!(
            from_location("https://github.com/MrBBKJ/mugs/releases"),
            None
        );
    }

    #[test]
    fn only_web_addresses_are_opened() {
        assert_eq!(
            web_address("HTTP://Example.com/a?b=1&c=%20#d").as_deref(),
            Some("http://example.com/a?b=1&c=%20#d")
        );
        assert_eq!(
            web_address("https://example.com/\"&calc").as_deref(),
            Some("https://example.com/%22&calc")
        );
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "ssh://host",
            "-a",
            "example.com",
            "https://exa\"mple.com/",
            "https://example.com/a b",
            " https://example.com",
            "https://exam\nple.com",
            "https://example.com/\t",
            "https://example.com/\u{0}",
            "https://example.com/\u{1b}[0m",
            "https://example.com/\u{85}",
        ] {
            assert_eq!(web_address(bad), None, "{bad:?}");
        }
    }

    /// Run by hand: asks GitHub.
    #[test]
    #[ignore = "needs the internet"]
    fn github_names_the_newest_release() {
        assert!(latest().is_some());
    }
}
