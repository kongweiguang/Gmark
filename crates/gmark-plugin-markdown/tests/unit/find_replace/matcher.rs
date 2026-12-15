// @author kongweiguang

use super::*;

#[test]
fn complex_regex_requires_regex_enabled_and_limits_match() {
    let literal = MarkdownFindOptions::default();
    let regex = MarkdownFindOptions {
        regex: true,
        ..MarkdownFindOptions::default()
    };
    assert!(!is_complex_regex_search("abc", literal, 1024 * 1024));
    assert!(!is_complex_regex_search("abc", regex, 128));
    assert!(is_complex_regex_search(
        "abc",
        regex,
        COMPLEX_REGEX_TEXT_BYTES
    ));
    assert!(is_complex_regex_search(
        &"a".repeat(COMPLEX_REGEX_QUERY_BYTES),
        regex,
        16
    ));
    assert!(is_complex_regex_search("(a+)+|(b+)+|c|d", regex, 16));
}

#[test]
fn invalid_regex_is_reported_synchronously_before_background_dispatch() {
    let regex = MarkdownFindOptions {
        regex: true,
        ..MarkdownFindOptions::default()
    };
    assert!(validate_regex_pattern("[unclosed", regex).is_err());
    assert!(validate_regex_pattern("abc+", regex).is_ok());
    assert!(validate_regex_pattern("[unclosed", MarkdownFindOptions::default()).is_ok());
    assert!(
        compute_find_matches("abc abc", "abc", regex)
            .expect("simple regex")
            .len()
            == 2
    );
}
