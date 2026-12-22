//! The OS clipboard (text, images, and the list of copied files). Kept in the long-lived app process: on X11 the copied
//! text disappears when the program that set it exits, so the RDP process must not own it.

use std::sync::{Mutex, OnceLock, PoisonError};

use rdp_proto::MAX_CLIPBOARD_BYTES;

fn clipboard() -> &'static Mutex<Option<arboard::Clipboard>> {
    static CLIPBOARD: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
    // No display (CI, headless): stays None and every call is a no-op.
    CLIPBOARD.get_or_init(|| Mutex::new(arboard::Clipboard::new().ok()))
}

/// Current local text, if any and within the limit.
pub fn text() -> Option<String> {
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    let text = guard.as_mut()?.get_text().ok()?;
    (text.len() <= MAX_CLIPBOARD_BYTES).then_some(text)
}

/// Local text for a paste into a terminal, with a reason when there is none to paste.
pub fn text_checked() -> Result<String, String> {
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    let c = guard
        .as_mut()
        .ok_or(trs!("Brak schowka systemowego.", "No system clipboard."))?;
    let text = c
        .get_text()
        .map_err(|_| trs!("Schowek nie zawiera tekstu.", "The clipboard has no text."))?;
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err(tr!(
            "Tekst w schowku jest za duży (ponad {} MiB).",
            "The clipboard text is too large (over {} MiB).",
            MAX_CLIPBOARD_BYTES >> 20
        ));
    }
    Ok(text)
}

/// Files copied in a file manager (paths), if the clipboard holds any.
pub fn files() -> Vec<std::path::PathBuf> {
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    guard
        .as_mut()
        .and_then(|c| c.get().file_list().ok())
        .unwrap_or_default()
}

/// Puts files on the local clipboard, to paste in the file manager.
pub fn set_files(paths: &[std::path::PathBuf]) -> Result<(), String> {
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    let c = guard
        .as_mut()
        .ok_or(trs!("Brak schowka systemowego.", "No system clipboard."))?;
    c.set().file_list(paths).map_err(|e| {
        tr!(
            "Nie można ustawić schowka: {e}",
            "Cannot set the clipboard: {e}"
        )
    })
}

/// The local clipboard image as RGBA, if there is one within the clipboard image limits.
pub fn image() -> Option<rdp_proto::image::Rgba> {
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    let i = guard.as_mut()?.get_image().ok()?;
    let (width, height) = (u32::try_from(i.width).ok()?, u32::try_from(i.height).ok()?);
    rdp_proto::image::size_ok(width, height).then(|| rdp_proto::image::Rgba {
        width,
        height,
        pixels: i.bytes.into_owned(),
    })
}

/// Puts a server image (a PNG from the RDP process, decoded within the limits) on the local
/// clipboard, off the caller's thread, one at a time (a flood keeps only the newest), and only
/// if `still` says so once decoded (the session may have lost focus meanwhile).
pub fn set_image_png(png: Vec<u8>, still: crate::sessions::Focused) {
    type Job = (Vec<u8>, crate::sessions::Focused);
    static NEWEST: OnceLock<std::sync::Arc<rdp_proto::image::Newest<Job>>> = OnceLock::new();
    NEWEST.get_or_init(Default::default).submit(
        (png, still),
        |w| drop(tauri::async_runtime::spawn_blocking(w)),
        |(png, still): Job| {
            let Some(i) = rdp_proto::image::from_png(&png) else {
                return;
            };
            if !still() {
                return;
            }
            let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(c) = guard.as_mut() {
                let _ = c.set_image(arboard::ImageData {
                    width: i.width as usize,
                    height: i.height as usize,
                    bytes: i.pixels.into(),
                });
            }
        },
    );
}

/// Puts text the user copied in a terminal on the local clipboard. Unlike [`set_text`] it
/// says when it cannot: otherwise the next paste would bring back what was there before.
pub fn set_text_checked(text: String) -> Result<(), String> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err(tr!(
            "Zaznaczenie jest za duże do schowka (ponad {} MiB).",
            "The selection is too large for the clipboard (over {} MiB).",
            MAX_CLIPBOARD_BYTES >> 20
        ));
    }
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    let c = guard
        .as_mut()
        .ok_or(trs!("Brak schowka systemowego.", "No system clipboard."))?;
    c.set_text(text).map_err(|e| {
        tr!(
            "Nie można ustawić schowka: {e}",
            "Cannot set the clipboard: {e}"
        )
    })
}

/// Puts server text on the local clipboard (already size-limited by the RDP process).
pub fn set_text(text: String) {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return;
    }
    let mut guard = clipboard().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(c) = guard.as_mut() {
        let _ = c.set_text(text);
    }
}
