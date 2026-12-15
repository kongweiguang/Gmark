// @author kongweiguang

use super::*;

#[test]
fn converts_common_markup_without_dom() {
    let source = "<h2>Title</h2><p>Hello <em>there</em><br>line</p><ul><li>One</li><li>Two</li></ul><blockquote><p>Quote</p></blockquote><pre><code class=\"language-rust\">fn main() {}</code></pre><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>";
    let rendered = html_fragment_to_markdown(source, HtmlPasteLimits::default());
    assert_eq!(
        rendered,
        Ok("## Title\n\nHello *there*\nline\n\n- One\n- Two\n\n> Quote\n\n```rust\nfn main() {}\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 |".to_owned())
    );
}

#[test]
fn blocked_void_and_self_closing_tags_do_not_swallow_following_content() {
    let source = "<meta charset=\"utf-8\"><base href=\"https://evil.test/\"><svg/><form><p>drop</p></form><p>Kept</p>";
    assert_eq!(
        html_fragment_to_markdown(source, HtmlPasteLimits::default()),
        Ok("drop\n\nKept".to_owned())
    );
    assert_eq!(
        html_fragment_to_markdown("<p>a</p><form><p>b", HtmlPasteLimits::default()),
        Ok("a\n\nb".to_owned())
    );
    assert_eq!(
        html_fragment_to_markdown("<p>a</p><script>unclosed", HtmlPasteLimits::default()),
        Err(HtmlPasteError::UnclosedActiveContent)
    );
}

#[test]
fn drops_scripts_and_unsafe_links() {
    let source = "<script>evil()</script><p>Hello <a href=\"javascript:alert(1)\">bad</a> <a href=\"https://safe.test/x\">safe</a></p><img src=\"data:image/png;base64,AAAA\" alt=\"x\">";
    let rendered = html_fragment_to_markdown(source, HtmlPasteLimits::default());
    assert_eq!(
        rendered,
        Ok("Hello bad [safe](https://safe.test/x)".to_owned())
    );
}

#[test]
fn enforces_token_depth_and_output_budgets() {
    let source = "<b><b><b><b>x</b></b></b></b>";
    let limits = HtmlPasteLimits {
        max_depth: 3,
        ..HtmlPasteLimits::default()
    };
    assert_eq!(
        html_fragment_to_markdown(source, limits),
        Err(HtmlPasteError::TooDeep)
    );
    let output_limits = HtmlPasteLimits {
        max_output_bytes: 4,
        ..HtmlPasteLimits::default()
    };
    assert_eq!(
        html_fragment_to_markdown("<p>Hello</p>", output_limits),
        Err(HtmlPasteError::OutputTooLarge)
    );
    let token_limits = HtmlPasteLimits {
        max_tokens: 2,
        ..HtmlPasteLimits::default()
    };
    assert_eq!(
        html_fragment_to_markdown("<p>Hello</p>", token_limits),
        Err(HtmlPasteError::TooManyTokens)
    );
}

#[test]
fn escapes_text_and_preserves_safe_links() {
    let source = "<p>Hello <a href=\"./doc.md\">doc</a> <a href=\"mailto:user@example.com\">mail</a> <img src=\"https://cdn.test/a.png\" alt=\"A <b>\"></p>";
    let rendered = html_fragment_to_markdown(source, HtmlPasteLimits::default());
    assert_eq!(
        rendered,
        Ok("Hello [doc](./doc.md) [mail](mailto:user@example.com) ![A \\<b\\>](https://cdn.test/a.png)".to_owned())
    );
}
