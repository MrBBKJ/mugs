//! Monospace fonts installed on this computer, for the font field of the host editor (a WebView
//! cannot list local fonts). Read on request with `fontdb` (fontconfig paths on Linux, the
//! Windows and macOS font folders); nothing is cached, so a font installed meanwhile shows up.

use std::collections::BTreeSet;

/// More would not help a list in a form.
const MAX_FAMILIES: usize = 1000;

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
    fn this_computer_lists_only_valid_names() {
        // Whatever is installed (maybe nothing on a build machine): every name is saveable.
        let list = system_fonts();
        assert!(list.len() <= MAX_FAMILIES);
        assert!(list.iter().all(|n| model::check_font_family(n)));
    }
}
