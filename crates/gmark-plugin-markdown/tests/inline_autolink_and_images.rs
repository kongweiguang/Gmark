// @author kongweiguang

//! GFM 裸 URL 自动链接与统一行内图片/链接包图徽章回归测试。

use gmark_plugin_markdown::{Block, BlockKind, BlockRecord, InlineLink, InlineTextTree};
use gpui::{AppContext, TestAppContext};

/// 验证 `http://`、`https://`、`www.` 裸 URL 解析、`www.` 自动补全协议头及原文无损往返。
#[test]
fn bare_autolinks_parse_and_roundtrip_losslessly() {
    let source = "访问 https://example.com/docs、http://rust-lang.org 与 www.example.com/guide?a=1&b=2。";
    let tree = InlineTextTree::from_markdown(source);
    assert_eq!(tree.visible_text(), source);
    assert_eq!(tree.serialize_markdown(), source);

    let cache = tree.render_cache();
    let link_spans: Vec<_> = cache
        .spans()
        .iter()
        .filter(|span| span.link.is_some())
        .collect();
    assert_eq!(link_spans.len(), 3);

    assert_eq!(
        &cache.visible_text()[link_spans[0].range.clone()],
        "https://example.com/docs"
    );
    assert_eq!(
        link_spans[0].link.as_ref().map(|h| h.open_target.as_str()),
        Some("https://example.com/docs")
    );

    assert_eq!(
        &cache.visible_text()[link_spans[1].range.clone()],
        "http://rust-lang.org"
    );
    assert_eq!(
        link_spans[1].link.as_ref().map(|h| h.open_target.as_str()),
        Some("http://rust-lang.org")
    );

    assert_eq!(
        &cache.visible_text()[link_spans[2].range.clone()],
        "www.example.com/guide?a=1&b=2"
    );
    assert_eq!(
        link_spans[2].link.as_ref().map(|h| h.prompt_target.as_str()),
        Some("www.example.com/guide?a=1&b=2")
    );
    assert_eq!(
        link_spans[2].link.as_ref().map(|h| h.open_target.as_str()),
        Some("https://www.example.com/guide?a=1&b=2")
    );

    // 尖括号自动链接保持 `bracketed == true` 与 `<...>` 往返。
    let bracketed = InlineTextTree::from_markdown("见 <https://example.com> 详情");
    assert_eq!(bracketed.serialize_markdown(), "见 <https://example.com> 详情");
    let has_bracketed = bracketed.fragments.iter().any(|fragment| {
        matches!(
            &fragment.link,
            Some(InlineLink::Autolink {
                target,
                bracketed: true
            }) if target == "https://example.com"
        )
    });
    assert!(has_bracketed);
}

/// 验证裸 URL 前边界校验，拒绝 `foohttps://...`、`a/www.b.com` 及非法域名或行内代码内的 URL。
#[test]
fn bare_autolinks_reject_invalid_prefix_domain_and_code() {
    for source in [
        "foohttps://example.com",
        "a/www.b.com",
        "user@www.example.com",
        "www.localhost",
        "https://localhost",
        "https://bad_domain.com",
        "`https://example.com`",
    ] {
        let tree = InlineTextTree::from_markdown(source);
        assert!(
            tree.fragments.iter().all(|fragment| fragment.link.is_none()),
            "should not parse bare autolink in: {source:?}, got: {:?}",
            tree.fragments
        );
    }
}

/// 验证 GFM 尾标点剥离、Wiki 成对括号保留、中文标点边界与末尾实体分号剥离。
#[test]
fn bare_autolinks_trim_trailing_punctuation_and_balance_parens() {
    // 成对括号保留，外层非配平括号与句点剥离；URL 中的下划线不被转义。
    let wiki = "参考 (https://en.wikipedia.org/wiki/Rust_(lang)).";
    let tree = InlineTextTree::from_markdown(wiki);
    assert_eq!(tree.serialize_markdown(), wiki);
    let links: Vec<_> = tree
        .fragments
        .iter()
        .filter(|f| f.link.is_some())
        .map(|f| f.text.as_str())
        .collect();
    assert_eq!(links, vec!["https://en.wikipedia.org/wiki/Rust_(lang)"]);

    // 末尾实体 `&amp;` 剥离。
    let entity = "见 https://example.com/a?x=1&amp; 后续";
    let tree = InlineTextTree::from_markdown(entity);
    assert_eq!(tree.serialize_markdown(), entity);
    let links: Vec<_> = tree
        .fragments
        .iter()
        .filter(|f| f.link.is_some())
        .map(|f| f.text.as_str())
        .collect();
    assert_eq!(links, vec!["https://example.com/a?x=1"]);

    // 紧跟中文句号、括号与强调标记。
    let zh = "（详见 **https://example.com/rust_guide**！）";
    let tree = InlineTextTree::from_markdown(zh);
    assert_eq!(tree.serialize_markdown(), zh);
    let links: Vec<_> = tree
        .fragments
        .iter()
        .filter(|f| f.link.is_some())
        .map(|f| (f.text.as_str(), f.style.bold))
        .collect();
    assert_eq!(links, vec![("https://example.com/rust_guide", true)]);
}

/// 验证在自动链接开头或末尾输入正文时，新文本不会被错误吸附进自动链接。
#[test]
fn typing_at_autolink_boundaries_does_not_absorb_following_text() {
    let tree = InlineTextTree::from_markdown("https://a.com");
    let end = tree.visible_len();
    assert!(tree.attributes_for_insertion_at(0).link.is_none());
    assert!(tree.attributes_for_insertion_at(end).link.is_none());

    let edited = tree
        .replace_visible_range(end..end, " 你好", tree.attributes_for_insertion_at(end))
        .tree;
    assert_eq!(edited.serialize_markdown(), "https://a.com 你好");
    assert_eq!(edited.fragments.len(), 2);
    assert!(edited.fragments[0].link.is_some());
    assert_eq!(edited.fragments[0].text, "https://a.com");
    assert!(edited.fragments[1].link.is_none());
    assert_eq!(edited.fragments[1].text, " 你好");

    let prefixed = tree
        .replace_visible_range(0..0, "见 ", tree.attributes_for_insertion_at(0))
        .tree;
    assert_eq!(prefixed.serialize_markdown(), "见 https://a.com");
    assert_eq!(prefixed.fragments.len(), 2);
    assert!(prefixed.fragments[0].link.is_none());
    assert!(prefixed.fragments[1].link.is_some());
}

/// 验证块聚焦投影跳过裸 URL 空定界符，并在末尾输入正文时不污染链接语义。
#[gpui::test]
async fn bare_autolink_skips_empty_projection_delimiters_and_edits_cleanly(cx: &mut TestAppContext) {
    let bare = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown("https://a.com"),
                ),
            )
        })
    });
    let bracketed = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown("<https://a.com>"),
                ),
            )
        })
    });

    cx.update(|cx| {
        bare.update(cx, |block, cx| {
            let end = block.visible_len();
            block.selected_range = end..end;
            block.sync_inline_projection_for_focus(true);
            assert!(
                !block.has_active_inline_projection(),
                "bare autolink must not inject empty delimiter projection"
            );
            assert!(block.projected_delimiter_ranges().is_empty());

            block.replace_text_in_visible_range(end..end, " 你好", None, false, cx);
            assert_eq!(block.record.title.serialize_markdown(), "https://a.com 你好");
            assert_eq!(block.record.title.fragments.len(), 2);
            assert!(block.record.title.fragments[0].link.is_some());
            assert!(block.record.title.fragments[1].link.is_none());
        });

        bracketed.update(cx, |block, _cx| {
            let end = block.visible_len();
            block.selected_range = end..end;
            block.sync_inline_projection_for_focus(true);
            assert!(block.has_active_inline_projection());
            assert_eq!(block.display_text(), "<https://a.com>");
            assert_eq!(block.projected_delimiter_ranges().len(), 2);
        });
    });
}
