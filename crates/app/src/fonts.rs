//! Monospace fonts installed on this computer, for the font field of the host editor (a WebView
//! cannot list local fonts). Read on request with `fontdb` (fontconfig paths on Linux, the
//! Windows and macOS font folders) on each list or `font_faces`, so a font installed meanwhile
//! shows up; `font_face_data` reuses the files `font_faces` found (one scan per family, not one
//! per file: a scan of a Mac with many fonts takes a good part of a second).
//!
//! WebKit on macOS shows web content only the system's own fonts, not those the user installed
//! (~/Library/Fonts), and a restart does not change that. `font_faces` and `font_face_data` hand
//! such a font's files to the UI, which registers them with the `FontFace` API.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;

/// More would not help a list in a form.
const MAX_FAMILIES: usize = 1000;
/// A terminal font file is well under this; anything bigger is not read into the UI.
const MAX_FACE_BYTES: u64 = 32 * 1024 * 1024;

/// Families of the monospace fonts here, as a setting may hold them; Nerd Fonts first.
#[tauri::command(async)]
pub fn system_fonts() -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    families(
        db.faces()
            .filter(|f| f.monospaced)
            .filter_map(|f| f.families.first().map(|(name, _)| name.clone())),
    )
}

/// One file of a family, as the UI registers it (`n` asks `font_face_data` for its bytes).
#[derive(Serialize, Debug, PartialEq)]
pub struct FaceDesc {
    pub n: usize,
    pub weight: u16,
    pub italic: bool,
}

/// The files of `family` a terminal needs: the faces nearest to regular (400) and bold (700),
/// upright and italic, each file once (a variable font covers both weights). Only whole files:
/// the first face of a collection (.ttc) goes as the whole file, the others cannot be handed
/// over alone (so a family further inside a collection is not offered).
fn faces_of(db: &fontdb::Database, family: &str) -> Vec<(PathBuf, u16, bool)> {
    if !model::check_font_family(family) {
        return Vec::new();
    }
    let all: Vec<(PathBuf, u16, bool)> = db
        .faces()
        .filter(|f| {
            f.index == 0
                && f.families
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case(family))
        })
        .filter_map(|f| match &f.source {
            fontdb::Source::File(p) => {
                Some((p.clone(), f.weight.0, f.style != fontdb::Style::Normal))
            }
            #[allow(unreachable_patterns)]
            _ => None,
        })
        .collect();
    let mut picked: Vec<(PathBuf, u16, bool)> = Vec::new();
    for italic in [false, true] {
        for target in [400u16, 700] {
            let best = all
                .iter()
                .filter(|f| f.2 == italic)
                .min_by_key(|f| (f.1.abs_diff(target), f.0.clone()));
            if let Some(f) = best
                && !picked.iter().any(|p| p.0 == f.0)
            {
                picked.push(f.clone());
            }
        }
    }
    picked
}

/// The files of the family `font_faces` listed last, for `font_face_data` to hand over.
static LISTED: Mutex<Option<(String, Vec<PathBuf>)>> = Mutex::new(None);

/// Scans the system fonts for `family` and keeps what it found for `font_face_data`.
fn scan(family: &str) -> Vec<(PathBuf, u16, bool)> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let faces = faces_of(&db, family);
    let paths = faces.iter().map(|f| f.0.clone()).collect();
    *LISTED.lock().unwrap_or_else(|e| e.into_inner()) = Some((family.to_string(), paths));
    faces
}

/// The faces `font_face_data` can hand over for `family` (none for a font the WebView sees anyway,
/// as far as the backend can tell: the UI asks only for fonts it could not use).
#[tauri::command(async)]
pub fn font_faces(family: String) -> Vec<FaceDesc> {
    scan(&family)
        .into_iter()
        .enumerate()
        .map(|(n, (_, weight, italic))| FaceDesc { n, weight, italic })
        .collect()
}

/// The bytes of face `n` of `family` (as listed by `font_faces`), for `new FontFace(...)`. Only
/// a file a scan found: the one `font_faces` just made, or a new one for another family.
#[tauri::command(async)]
pub fn font_face_data(family: String, n: usize) -> Result<tauri::ipc::Response, String> {
    let listed = LISTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(f, _)| *f == family)
        .map(|(_, paths)| paths.clone());
    let paths = listed.unwrap_or_else(|| scan(&family).into_iter().map(|f| f.0).collect());
    let path = paths
        .into_iter()
        .nth(n)
        .ok_or_else(|| trs!("Nie ma takiej czcionki.", "No such font.").to_string())?;
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_FACE_BYTES {
        return Err(trs!("Plik czcionki jest za duży.", "The font file is too big.").to_string());
    }
    std::fs::read(&path)
        .map(tauri::ipc::Response::new)
        .map_err(|e| e.to_string())
}

/// Unique names that pass `model::check_font_family` (others could not be saved), ordered:
/// Nerd Font "Mono" variants (icons one column wide), other Nerd Fonts, then the rest by name.
fn families(names: impl Iterator<Item = String>) -> Vec<String> {
    let unique: BTreeSet<String> = names
        .map(|n| n.trim().to_string())
        .filter(|n| model::check_font_family(n))
        // Colour emoji fonts claim a fixed pitch but are no terminal font.
        .filter(|n| !n.contains("Emoji"))
        // Hidden system families (".SF NS Mono") cannot be used by name; symbol fonts have no letters.
        .filter(|n| !n.starts_with('.') && !n.contains("Symbols Nerd Font"))
        .collect();
    let mut list: Vec<String> = unique.into_iter().collect();
    list.sort_by_key(|n| {
        (
            !n.contains("Nerd Font Mono"),
            !n.contains("Nerd Font"),
            n.to_lowercase(),
        )
    });
    list.truncate(MAX_FAMILIES);
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nerd_mono_first_and_only_names_a_setting_accepts() {
        let names = [
            "DejaVu Sans Mono",
            "AtkynsonMono Nerd Font",
            "AtkynsonMono Nerd Font Mono",
            "DejaVu Sans Mono",
            "Evil\"; font",
            "  Hack  ",
            "Noto Color Emoji",
            ".SF NS Mono",
            "Symbols Nerd Font Mono",
            "",
        ]
        .map(String::from);
        assert_eq!(
            families(names.into_iter()),
            [
                "AtkynsonMono Nerd Font Mono",
                "AtkynsonMono Nerd Font",
                "DejaVu Sans Mono",
                "Hack"
            ]
        );
    }

    #[test]
    fn faces_are_regular_bold_and_italics_each_file_once() {
        let mut db = fontdb::Database::new();
        // Whatever this computer has: at most four files per family, never a collection face.
        db.load_system_fonts();
        for family in system_fonts().iter().take(20) {
            let faces = faces_of(&db, family);
            assert!(faces.len() <= 4, "{family}: {faces:?}");
            let mut paths: Vec<_> = faces.iter().map(|f| &f.0).collect();
            paths.dedup();
            assert_eq!(paths.len(), faces.len());
        }
        assert!(faces_of(&db, "Evil\"; font").is_empty());
    }

    #[test]
    fn face_data_reads_only_files_a_scan_found() {
        // Another family than the one listed: scanned on its own, so nothing of the first leaks.
        *LISTED.lock().unwrap() = Some(("Hack".into(), vec![PathBuf::from("/etc/hosts")]));
        assert!(font_face_data("Evil\"; font".into(), 0).is_err());
        assert!(font_face_data("Brak takiej czcionki".into(), 0).is_err());
        // A family with files here (maybe none on a build machine): listed once, then read.
        let with_files = system_fonts()
            .into_iter()
            .find(|f| !font_faces(f.clone()).is_empty());
        if let Some(family) = with_files {
            font_faces(family.clone());
            assert!(font_face_data(family, 0).is_ok());
        }
    }

    #[test]
    fn this_computer_lists_only_valid_names() {
        // Whatever is installed (maybe nothing on a build machine): every name is saveable.
        let list = system_fonts();
        assert!(list.len() <= MAX_FAMILIES);
        assert!(list.iter().all(|n| model::check_font_family(n)));
    }
}
