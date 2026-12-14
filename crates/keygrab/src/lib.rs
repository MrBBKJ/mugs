//! Captures system key combinations (Win, Alt+Tab, Alt+Esc, Ctrl+Esc) for a focused RDP
//! session on Windows, so they reach the remote desktop instead of the local shell.
//! On other systems this is a no-op.
//!
//! The hook acts only while [`Grab::set_active`] is on (the RDP view has focus) AND the
//! foreground window belongs to this process.

/// A key taken from the OS, as a PC set-1 scancode (0xE0 in the high byte = extended).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub scancode: u16,
    pub down: bool,
}

pub const fn supported() -> bool {
    cfg!(windows)
}

// Windows virtual-key codes and low-level hook flags (same values as windows-sys), kept
// here so the decision below is testable on any system.
const VK_TAB: u32 = 0x09;
const VK_ESCAPE: u32 = 0x1B;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const LLKHF_EXTENDED: u32 = 0x01;
const LLKHF_ALTDOWN: u32 = 0x20;
const LLKHF_UP: u32 = 0x80;

/// The key to send to the session instead of the OS, if this event is a system combination.
pub fn capture(vk: u32, scan: u32, flags: u32, ctrl_down: bool) -> Option<Key> {
    let alt = flags & LLKHF_ALTDOWN != 0;
    let system = matches!(vk, VK_LWIN | VK_RWIN)
        || (vk == VK_TAB && alt)
        || (vk == VK_ESCAPE && (alt || ctrl_down));
    if !system {
        return None;
    }
    let extended = if flags & LLKHF_EXTENDED != 0 {
        0xE000
    } else {
        0
    };
    Some(Key {
        scancode: extended | (scan & 0xFF) as u16,
        down: flags & LLKHF_UP == 0,
    })
}

/// Decides, key event by key event, what the OS sees. Release events follow their press:
/// a release is kept from the OS exactly when its press was (else the OS would think the key
/// is still held, e.g. Win pressed outside the app and released inside it).
pub struct Tracker {
    /// Per virtual-key code: its press went to a session, not to the OS.
    taken: [bool; 256],
}

impl Default for Tracker {
    fn default() -> Self {
        Tracker {
            taken: [false; 256],
        }
    }
}

impl Tracker {
    /// `true` = keep the event from the OS. `active`: the grab is on and our window is in
    /// front. `deliver` sends a key to the focused session and says whether it took it.
    pub fn event(
        &mut self,
        vk: u32,
        scan: u32,
        flags: u32,
        ctrl_down: bool,
        active: bool,
        deliver: impl FnOnce(Key) -> bool,
    ) -> bool {
        let taken = &mut self.taken[(vk & 0xFF) as usize];
        let extended = if flags & LLKHF_EXTENDED != 0 {
            0xE000
        } else {
            0
        };
        let raw = |down| Key {
            scancode: extended | (scan & 0xFF) as u16,
            down,
        };
        if flags & LLKHF_UP != 0 {
            if !std::mem::take(taken) {
                return false; // the OS saw the press, so it gets the release
            }
            // Best effort: if the session is gone (or lost focus, which already released
            // its keys), there is no one to tell.
            let _ = deliver(raw(false));
            return true;
        }
        if *taken {
            // Auto-repeat of a key the session has: stays with it even if focus moved, or
            // the OS would see a held key whose release it never gets.
            let _ = deliver(raw(true));
            return true;
        }
        if !active {
            return false;
        }
        // A key no session can take (the session just ended) goes to the OS as usual.
        let Some(key) = capture(vk, scan, flags, ctrl_down) else {
            return false;
        };
        *taken = deliver(key);
        *taken
    }
}

/// PC set-1 scancodes by DOM `KeyboardEvent.code` (the names RDP key swaps in a key map use),
/// row by row as in `ui/src/lib/scancodes.ts`; a test keeps the two tables equal.
#[rustfmt::skip]
const SCANCODES: &[(&[&str], u16)] = &[
    (&["Escape"], 0x01),
    (&["Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9", "Digit0", "Minus", "Equal", "Backspace"], 0x02),
    (&["Tab", "KeyQ", "KeyW", "KeyE", "KeyR", "KeyT", "KeyY", "KeyU", "KeyI", "KeyO", "KeyP", "BracketLeft", "BracketRight", "Enter", "ControlLeft"], 0x0F),
    (&["KeyA", "KeyS", "KeyD", "KeyF", "KeyG", "KeyH", "KeyJ", "KeyK", "KeyL", "Semicolon", "Quote", "Backquote", "ShiftLeft", "Backslash"], 0x1E),
    (&["KeyZ", "KeyX", "KeyC", "KeyV", "KeyB", "KeyN", "KeyM", "Comma", "Period", "Slash", "ShiftRight", "NumpadMultiply", "AltLeft", "Space", "CapsLock"], 0x2C),
    (&["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "NumLock", "ScrollLock"], 0x3B),
    (&["Numpad7", "Numpad8", "Numpad9", "NumpadSubtract", "Numpad4", "Numpad5", "Numpad6", "NumpadAdd", "Numpad1", "Numpad2", "Numpad3", "Numpad0", "NumpadDecimal"], 0x47),
    (&["IntlBackslash"], 0x56), (&["F11"], 0x57), (&["F12"], 0x58),
    // Brazilian (ABNT2) and Japanese (JIS) keys, and F13-F24.
    (&["NumpadEqual"], 0x59),
    (&["F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23"], 0x64),
    (&["KanaMode"], 0x70), (&["IntlRo"], 0x73), (&["F24"], 0x76), (&["Convert"], 0x79),
    (&["NonConvert"], 0x7B), (&["IntlYen"], 0x7D), (&["NumpadComma"], 0x7E),
    (&["NumpadEnter"], 0xE01C), (&["ControlRight"], 0xE01D), (&["NumpadDivide"], 0xE035),
    (&["PrintScreen"], 0xE037), (&["AltRight"], 0xE038), (&["Home"], 0xE047),
    (&["ArrowUp"], 0xE048), (&["PageUp"], 0xE049), (&["ArrowLeft"], 0xE04B),
    (&["ArrowRight"], 0xE04D), (&["End"], 0xE04F), (&["ArrowDown"], 0xE050),
    (&["PageDown"], 0xE051), (&["Insert"], 0xE052), (&["Delete"], 0xE053),
    (&["MetaLeft"], 0xE05B), (&["MetaRight"], 0xE05C), (&["ContextMenu"], 0xE05D),
];

/// The scancode of a `KeyboardEvent.code` name, if it is a known PC key.
pub fn scancode(code: &str) -> Option<u16> {
    SCANCODES.iter().find_map(|(row, first)| {
        let i = row.iter().position(|c| *c == code)?;
        Some(first + u16::try_from(i).ok()?)
    })
}

/// A key map's RDP swaps (`from` acts as `to`, by `KeyboardEvent.code`) as scancode pairs, so
/// captured system keys (Win, Alt+Tab) are swapped like the ones the page sends. Unknown names
/// are skipped, as the page does.
pub fn swaps<'a>(remaps: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<(u16, u16)> {
    remaps
        .into_iter()
        .filter_map(|(from, to)| Some((scancode(from)?, scancode(to)?)))
        .collect()
}

/// `key` after the swaps: press and release of one key are swapped alike. A key swapped twice
/// takes the last swap, as the page's `Map` does.
pub fn swapped(key: Key, swaps: &[(u16, u16)]) -> Key {
    let scancode = swaps
        .iter()
        .rev()
        .find(|(from, _)| *from == key.scancode)
        .map_or(key.scancode, |(_, to)| *to);
    Key { scancode, ..key }
}

/// The keyboard grab. One per process; starting it twice is a no-op.
pub struct Grab(());

impl Grab {
    /// Installs the hook (Windows) and sends captured keys to `sink`, which says whether a
    /// session took the key. Only a key that was taken is kept from the local system.
    pub fn start(sink: impl Fn(Key) -> bool + Send + Sync + 'static) -> Grab {
        #[cfg(windows)]
        win::start(sink);
        #[cfg(not(windows))]
        drop(sink);
        Grab(())
    }

    /// On while an RDP session has focus.
    pub fn set_active(&self, on: bool) {
        #[cfg(windows)]
        win::set_active(on);
        #[cfg(not(windows))]
        let _ = on;
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION,
        KBDLLHOOKSTRUCT, MSG, SetWindowsHookExW, WH_KEYBOARD_LL,
    };

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static TRACKER: LazyLock<Mutex<super::Tracker>> = LazyLock::new(Mutex::default);
    static SINK: OnceLock<Box<dyn Fn(super::Key) -> bool + Send + Sync>> = OnceLock::new();

    pub fn start(sink: impl Fn(super::Key) -> bool + Send + Sync + 'static) {
        if SINK.set(Box::new(sink)).is_err() {
            return;
        }
        // A low-level hook runs on the installing thread, which must pump messages.
        let _ = std::thread::Builder::new()
            .name("keygrab".into())
            .spawn(|| {
                // SAFETY: plain Win32 calls; `hook` is a valid `HOOKPROC`, `msg` is a valid out-pointer.
                unsafe {
                    let hook = SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(hook),
                        GetModuleHandleW(std::ptr::null()),
                        0,
                    );
                    if hook.is_null() {
                        return;
                    }
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
                }
            });
    }

    pub fn set_active(on: bool) {
        ACTIVE.store(on, Ordering::Relaxed);
    }

    /// The foreground window belongs to this process (not another app the user switched to).
    fn ours() -> bool {
        // SAFETY: GetForegroundWindow has no preconditions; `pid` is a valid out-pointer.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            pid == GetCurrentProcessId()
        }
    }

    unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            // SAFETY: for WH_KEYBOARD_LL with HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
            let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
            // SAFETY: no preconditions.
            let ctrl = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL)) } < 0;
            let active = ACTIVE.load(Ordering::Relaxed) && ours();
            let deliver = |k| SINK.get().is_some_and(|sink| sink(k));
            // Only the hook thread uses it: never contended.
            let keep = TRACKER
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .event(kb.vkCode, kb.scanCode, kb.flags, ctrl, active, deliver);
            if keep {
                // The local shell never sees it.
                return 1;
            }
        }
        // SAFETY: passing the event on unchanged, as required.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: u32 = LLKHF_EXTENDED;
    const UP: u32 = LLKHF_EXTENDED | LLKHF_UP;

    #[test]
    fn a_release_follows_its_press() {
        let mut t = Tracker::default();
        let mut sent = Vec::new();
        // Win pressed while the app was not in front: the OS has it, and gets the release.
        assert!(!t.event(VK_LWIN, 0x5B, DOWN, false, false, |_| panic!()));
        assert!(!t.event(VK_LWIN, 0x5B, UP, false, true, |_| panic!()));
        // Pressed in the session: kept from the OS, and so is its release, even after the
        // grab went off in between.
        assert!(t.event(VK_LWIN, 0x5B, DOWN, false, true, |k| {
            sent.push(k);
            true
        }));
        assert!(t.event(VK_LWIN, 0x5B, UP, false, false, |k| {
            sent.push(k);
            true
        }));
        assert_eq!(
            sent,
            [
                Key {
                    scancode: 0xE05B,
                    down: true
                },
                Key {
                    scancode: 0xE05B,
                    down: false
                }
            ]
        );
        // Alt+Tab where Alt is let go first: the Tab release no longer looks like Alt+Tab,
        // but its press was taken, so it is still kept from the OS.
        assert!(t.event(VK_TAB, 0x0F, LLKHF_ALTDOWN, false, true, |_| true));
        assert!(t.event(VK_TAB, 0x0F, LLKHF_UP, false, true, |_| true));
        // Held Win auto-repeats after focus moved away: still the session's, release too.
        assert!(t.event(VK_LWIN, 0x5B, DOWN, false, true, |_| true));
        assert!(
            t.event(VK_LWIN, 0x5B, DOWN, false, false, |_| false),
            "repeat not to the OS"
        );
        assert!(t.event(VK_LWIN, 0x5B, UP, false, false, |_| false));
        assert!(
            !t.event(VK_LWIN, 0x5B, DOWN, false, false, |_| panic!()),
            "next press: OS"
        );
    }

    #[test]
    fn undeliverable_keys_reach_the_system() {
        let mut t = Tracker::default();
        assert!(
            !t.event(VK_LWIN, 0x5B, DOWN, false, true, |_| false),
            "no session took it"
        );
        assert!(
            !t.event(VK_LWIN, 0x5B, UP, false, true, |_| panic!()),
            "so the OS gets the release"
        );
        assert!(!t.event(0x41, 0x1E, 0, false, true, |_| panic!(
            "ordinary key: not captured"
        )));
    }

    #[test]
    fn system_combinations_are_captured_with_scancodes() {
        assert_eq!(
            capture(VK_LWIN, 0x5B, LLKHF_EXTENDED, false),
            Some(Key {
                scancode: 0xE05B,
                down: true
            })
        );
        assert_eq!(
            capture(VK_LWIN, 0x5B, LLKHF_EXTENDED | LLKHF_UP, false),
            Some(Key {
                scancode: 0xE05B,
                down: false
            })
        );
        assert_eq!(
            capture(VK_TAB, 0x0F, LLKHF_ALTDOWN, false),
            Some(Key {
                scancode: 0x0F,
                down: true
            })
        );
        assert_eq!(
            capture(VK_ESCAPE, 0x01, 0, true),
            Some(Key {
                scancode: 0x01,
                down: true
            }),
            "Ctrl+Esc"
        );
        assert_eq!(
            capture(VK_ESCAPE, 0x01, LLKHF_ALTDOWN, false),
            Some(Key {
                scancode: 0x01,
                down: true
            })
        );
    }

    #[test]
    fn the_scancode_table_matches_the_pages_table() {
        // Same parse as the page's `row()`: a row of names from a first scancode, or one pair.
        let ts = include_str!("../../../ui/src/lib/scancodes.ts");
        let hex = |s: &str| u16::from_str_radix(s.trim().trim_start_matches("0x"), 16).unwrap();
        let quoted = |s: &str| -> Vec<String> {
            s.split('\'')
                .skip(1)
                .step_by(2)
                .map(str::to_string)
                .collect()
        };
        let mut page = Vec::new();
        for line in ts.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("...row([") {
                let (names, first) = rest.split_once("],").unwrap();
                let first = hex(first.trim_end_matches("),"));
                for (i, n) in quoted(names).into_iter().enumerate() {
                    page.push((n, first + i as u16));
                }
            } else if let Some(rest) = line.strip_prefix("['") {
                let (name, code) = rest.split_once("',").unwrap();
                page.push((name.to_string(), hex(code.trim_end_matches("],"))));
            }
        }
        let ours: Vec<(String, u16)> = SCANCODES
            .iter()
            .flat_map(|(row, first)| {
                row.iter()
                    .enumerate()
                    .map(move |(i, c)| (c.to_string(), first + i as u16))
            })
            .collect();
        assert_eq!(page.len(), 123, "the page's table was read whole");
        assert_eq!(ours, page);
    }

    #[test]
    fn captured_keys_are_swapped_like_the_pages_keys() {
        let s = swaps([
            ("MetaLeft", "ControlLeft"),
            ("Tab", "KeyQ"),
            ("Nope", "Tab"),
        ]);
        assert_eq!(s, [(0xE05B, 0x1D), (0x0F, 0x10)], "unknown names skipped");
        for down in [true, false] {
            let win = Key {
                scancode: 0xE05B,
                down,
            };
            assert_eq!(
                swapped(win, &s),
                Key {
                    scancode: 0x1D,
                    down
                }
            );
        }
        let twice = swaps([("Tab", "KeyQ"), ("Tab", "KeyW")]);
        let tab = Key {
            scancode: 0x0F,
            down: true,
        };
        assert_eq!(swapped(tab, &twice).scancode, 0x11, "the last one wins");
        let esc = Key {
            scancode: 0x01,
            down: true,
        };
        assert_eq!(swapped(esc, &s), esc, "not swapped: unchanged");
    }

    #[test]
    fn ordinary_keys_pass_through_to_the_window() {
        assert_eq!(capture(VK_TAB, 0x0F, 0, false), None, "plain Tab");
        assert_eq!(capture(VK_ESCAPE, 0x01, 0, false), None, "plain Esc");
        assert_eq!(capture(0x41, 0x1E, LLKHF_ALTDOWN, true), None, "Ctrl+Alt+A");
    }
}
