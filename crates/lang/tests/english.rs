// Own test binary (own process): switching the global language cannot race with other tests.
use lang::{tr, trs};

#[test]
fn polish_by_default_then_english() {
    let name = "x";
    assert_eq!(trs!("tak", "yes"), "tak");
    assert_eq!(tr!("Cześć {name} {}", "Hi {name} {}", 1), "Cześć x 1");
    lang::set("en");
    assert!(lang::is_en());
    assert_eq!(trs!("tak", "yes"), "yes");
    assert_eq!(tr!("Cześć {name} {}", "Hi {name} {}", 1), "Hi x 1");
    lang::set("pl");
    assert_eq!(trs!("tak", "yes"), "tak");
}
