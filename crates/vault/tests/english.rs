// Own test binary (own process): switching the global language cannot race with other tests.

#[test]
fn messages_follow_the_language() {
    let dir = std::env::temp_dir();
    let refused = || vault::open_file(&dir).unwrap_err().to_string();
    assert_eq!(refused(), "to nie jest zwykły plik");
    lang::set("en");
    assert_eq!(refused(), "not a regular file");
    lang::set("pl");
    assert_eq!(refused(), "to nie jest zwykły plik");
}
