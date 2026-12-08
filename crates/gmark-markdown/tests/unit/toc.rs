// @author kongweiguang

use std::borrow::Cow;

use super::{percent_decode_link_component, slugify};

#[test]
fn percent_decode_preserves_plain_strings_without_allocation() {
    assert!(matches!(
        percent_decode_link_component("plain-guide.md"),
        Cow::Borrowed("plain-guide.md")
    ));
    assert!(matches!(
        percent_decode_link_component("中文路径/文档.md"),
        Cow::Borrowed("中文路径/文档.md")
    ));
}

#[test]
fn percent_decode_decodes_ascii_and_utf8_sequences() {
    assert_eq!(
        percent_decode_link_component("my%20guide%2Ffile.md"),
        "my guide/file.md"
    );
    assert_eq!(
        percent_decode_link_component("%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98"),
        "中文-标题"
    );
    assert_eq!(
        percent_decode_link_component("docs/%e4%b8%ad%e6%96%87%20file.md"),
        "docs/中文 file.md"
    );
}

#[test]
fn percent_decode_keeps_invalid_escapes_and_non_utf8_bytes_verbatim() {
    assert_eq!(percent_decode_link_component("100%完成"), "100%完成");
    assert_eq!(percent_decode_link_component("a%2"), "a%2");
    assert_eq!(percent_decode_link_component("a%ZZb"), "a%ZZb");
    assert_eq!(percent_decode_link_component("a%FFb"), "a%FFb");
    assert_eq!(percent_decode_link_component("a%FF%20b"), "a%FF b");
    assert_eq!(percent_decode_link_component("a%E4%B8%20b"), "a%E4%B8 b");
    assert_eq!(percent_decode_link_component("%E4%B8"), "%E4%B8");
    assert_eq!(
        percent_decode_link_component("%E4%B8%AD%FF%E6%96%87"),
        "中%FF文"
    );
}

#[test]
fn slugify_preserves_unicode_and_underscores() {
    assert_eq!(slugify("Hello World"), "hello-world");
    assert_eq!(slugify("API_Reference v2"), "api_reference-v2");
    assert_eq!(slugify("中文 标题"), "中文-标题");
    assert_eq!(slugify("!!!"), "section");
}
