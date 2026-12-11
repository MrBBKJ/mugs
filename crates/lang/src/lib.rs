//! Run-time language of the messages the Rust side shows to people: Polish (default) or English.

use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(false);

/// "en" selects English, anything else Polish.
pub fn set(lang: &str) {
    EN.store(lang == "en", Ordering::Relaxed);
}

pub fn is_en() -> bool {
    EN.load(Ordering::Relaxed)
}

/// `tr!("polski {x}", "English {x}", args…)`: a `String` formatted from the chosen literal.
#[macro_export]
macro_rules! tr {
    ($pl:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::is_en() { format!($en $(, $arg)*) } else { format!($pl $(, $arg)*) }
    };
}

/// `trs!("polski", "English")`: the chosen `&'static str`.
#[macro_export]
macro_rules! trs {
    ($pl:literal, $en:literal) => {
        if $crate::is_en() { $en } else { $pl }
    };
}
