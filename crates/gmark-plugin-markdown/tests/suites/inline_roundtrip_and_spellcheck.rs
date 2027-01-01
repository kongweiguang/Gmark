// @author kongweiguang

//! Inline triggers for escaping round-trips, bare URL boundaries, pre-filling link targets, and syntax-level spelling filtering. Regression testing is also conducted.

use std::path::PathBuf;
use std::time::Duration;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, BlockRecord, InlineTextTree, MarkdownEditorSettings,
    MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView, MarkdownViewMode,
    SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    Window, div,
};
use tempfile::TempDir;

struct InlineTestHost(Entity<MarkdownView>);

impl Render for InlineTestHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// Also, there is no need to escape individual literals such as `=`, `===`, `!`, `[TOC]`, `$5`, etc. unnecessarily.
#[test]
fn escaped_inline_triggers_roundtrip_idempotently_without_over_escaping() {
    // 1) Realistic rendering example (line 18 of 00-rendering-showcase.md): Highlights should not be triggered after referencing the secondary synchronization link.
    let showcase = "行内代码 `==not highlight==` 与转义 \\==literal== 不会误触发高亮。";
    let t1 = InlineTextTree::from_markdown(showcase);
    assert!(t1.fragments.iter().all(|f| !f.style.highlight));
    assert_eq!(
        t1.visible_text(),
        "行内代码 ==not highlight== 与转义 ==literal== 不会误触发高亮。"
    );
    let md1 = t1.serialize_markdown();
    let t2 = InlineTextTree::from_markdown(&md1);
    assert_eq!(
        t2, t1,
        "second roundtrip must keep escaped ==literal== unhighlighted"
    );
    assert_eq!(t2.serialize_markdown(), md1);

    // 2) Idempotence of inline triggers across multiple rounds (mathematics, images, links, footnotes, superscripts/subscriptions, strikeouts).
    for (source, expected_visible) in [
        ("公式转义 \\$x^2\\$ 保持原样", "公式转义 $x^2$ 保持原样"),
        (
            "图片转义 \\![alt](./a.svg) 保持原样",
            "图片转义 ![alt](./a.svg) 保持原样",
        ),
        (
            "链接转义 \\[文档](./doc.md) 保持原样",
            "链接转义 [文档](./doc.md) 保持原样",
        ),
        ("脚注转义 \\[^1] 保持原样", "脚注转义 [^1] 保持原样"),
        ("脚本转义 x\\^2\\^ 与 H\\~2\\~O", "脚本转义 x^2^ 与 H~2~O"),
    ] {
        let first = InlineTextTree::from_markdown(source);
        assert_eq!(first.visible_text(), expected_visible, "source={source:?}");
        assert!(
            first.fragments.iter().all(|f| {
                !f.style.highlight
                    && !f.style.has_script()
                    && f.math.is_none()
                    && f.image.is_none()
                    && f.link.is_none()
                    && f.footnote.is_none()
            }),
            "escaped syntax must stay plain literal: {source:?}, got {:?}",
            first.fragments
        );
        let serialized_once = first.serialize_markdown();
        let second = InlineTextTree::from_markdown(&serialized_once);
        assert_eq!(
            second, first,
            "second parse drifted for {source:?} via {serialized_once:?}"
        );
        assert_eq!(
            second.serialize_markdown(),
            serialized_once,
            "third serialize not idempotent for {source:?}"
        );
    }

    // 3) Do not escape individual `=`, `===`, `!`, `[TOC]`, and currency `$5` too often.
    for plain in [
        "a = b + 1",
        "a === b",
        "Hello! World!",
        "[TOC]",
        "price is $5 or $10",
    ] {
        let tree = InlineTextTree::from_markdown(plain);
        assert_eq!(
            tree.serialize_markdown(),
            plain,
            "harmless literal must not be over-escaped: {plain:?}"
        );
    }
}

/// Regression validation: GFM bare URLs support `http(s)://localhost` (including ports), `}` balanced curly braces, and the removal of the isolated `;` at the end.
#[test]
fn bare_autolinks_support_localhost_brace_balancing_and_trailing_semicolons() {
    // 1) `http://` and `https://` allow access from the local host (case-insensitive, includes ports and paths). However, `www.localhost` still refuses such requests.
    let local =
        "本地接口 http://localhost:3000/api 与 https://localhost 与 HTTP://LOCALHOST:8080/health。";
    let tree = InlineTextTree::from_markdown(local);
    assert_eq!(tree.serialize_markdown(), local);
    let links: Vec<_> = tree
        .fragments
        .iter()
        .filter(|f| f.link.is_some())
        .map(|f| f.text.as_str())
        .collect();
    assert_eq!(
        links,
        vec![
            "http://localhost:3000/api",
            "https://localhost",
            "HTTP://LOCALHOST:8080/health",
        ]
    );

    // 2) `{https://example.com}` removes the unbalanced components of `}`, while `https://api.example.com/users/{id}` retains those components that are balanced in `{id}`.
    let wrapped = "配置 {https://example.com} 与模板 https://api.example.com/users/{id} 详情";
    let wrapped_tree = InlineTextTree::from_markdown(wrapped);
    assert_eq!(wrapped_tree.serialize_markdown(), wrapped);
    let wrapped_links: Vec<_> = wrapped_tree
        .fragments
        .iter()
        .filter(|f| f.link.is_some())
        .map(|f| f.text.as_str())
        .collect();
    assert_eq!(
        wrapped_links,
        vec!["https://example.com", "https://api.example.com/users/{id}",]
    );

    // 3) The isolated `;` at the end is removed uniformly. Similarly, when `&entity;` is followed by `;`, they are also removed one by one.
    let semicolons = "见 https://example.com/docs; 以及 https://example.com/a?x=1&amp;; 后续";
    let semi_tree = InlineTextTree::from_markdown(semicolons);
    assert_eq!(semi_tree.serialize_markdown(), semicolons);
    let semi_links: Vec<_> = semi_tree
        .fragments
        .iter()
        .filter(|f| f.link.is_some())
        .map(|f| f.text.as_str())
        .collect();
    assert_eq!(
        semi_links,
        vec!["https://example.com/docs", "https://example.com/a?x=1"]
    );
}

/// Regression verification: `selection_link_destination` supports automatic linking of raw URLs and brackets, automatically filling in the target URL for the selection link editor.
#[test]
fn selection_link_destination_prefills_autolink_open_target() {
    let bare = InlineTextTree::from_markdown("访问 www.example.com/guide 详情");
    let start = bare.visible_text().find("www.example.com/guide").unwrap();
    let end = start + "www.example.com/guide".len();
    assert_eq!(
        bare.selection_link_destination(start..end).as_deref(),
        Some("https://www.example.com/guide")
    );
    // Returns None for mixed selections that combine regular text with automatic links.
    assert_eq!(bare.selection_link_destination(0..end), None);

    let local = InlineTextTree::from_markdown("http://localhost:3000/api");
    assert_eq!(
        local
            .selection_link_destination(0..local.visible_len())
            .as_deref(),
        Some("http://localhost:3000/api")
    );

    let bracketed = InlineTextTree::from_markdown("见 <https://example.com/docs> 详情");
    let b_start = bracketed
        .visible_text()
        .find("https://example.com/docs")
        .unwrap();
    let b_end = b_start + "https://example.com/docs".len();
    assert_eq!(
        bracketed
            .selection_link_destination(b_start..b_end)
            .as_deref(),
        Some("https://example.com/docs")
    );
}

/// Regression: spellcheck semantic filtering drops false positives on inline code, image paths, math, footnotes, autolinks, and expanded link targets,
/// while preserving spellcheck diagnostics on ordinary prose and readable `[text](url)` link labels.
#[gpui::test]
async fn spellcheck_filters_inline_syntax_spans_and_keeps_natural_link_labels(
    cx: &mut TestAppContext,
) {
    let markdown = concat!(
        "A mispelled word with [mispelled link](https://example.com/mispelled_slug), ",
        "`mispelled_code`, ![mispelled_alt](./mispelled_icon.svg), ",
        "$mispelled_math$, [^mispelled_fn], https://example.com/mispelled_url and www.mispelled.org.\n\n",
        "![mispelled_cover](./mispelled_cover.png){width=50%}\n",
    );
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("spell_semantic.md");
    std::fs::write(&md_path, markdown).expect("write md");

    cx.update(|cx: &mut App| {
        cx.set_global(ThemeManager::default());
        cx.set_global(I18nManager::default());
        VisualPreferencesManager::init(cx, Default::default());
        let mut settings = MarkdownEditorSettings::default();
        settings.state.spell_check = true;
        cx.set_global(settings);
        cx.set_global(SharedRenderAssetManager::default());
        cx.set_global(SharedMarkdownViewState::default());
    });

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let handle = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle")
    });
    let view = handle.markdown_view().clone();
    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.set_view_mode(MarkdownViewMode::Live, cx);
            v.refresh_spellcheck(cx);
        });
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| InlineTestHost(view_for_window));
    vcx.background_executor
        .advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();

    // 1) Not expanded state: Only regular text and link tags are subject to spelling checks; code/images/formulas/footnotes/automatic links as well as independent images are filtered out.
    let para_entity = vcx.read(|cx| {
        let visible = view.read(cx).tree().visible_blocks();
        let para = visible[0].entity.read(cx);
        let display = para.display_text();
        assert!(
            !para.spelling_diagnostics.is_empty(),
            "plain text and link label misspellings must still be checked"
        );
        let flagged: Vec<&str> = para
            .spelling_diagnostics
            .iter()
            .map(|d| &display[d.range.clone()])
            .collect();
        assert!(
            flagged.iter().all(|word| *word == "mispelled"),
            "syntax spans must not be flagged by spellcheck, got: {flagged:?}"
        );
        assert!(
            flagged.len() >= 2,
            "both plain text and normal markdown link label should be checked, got: {flagged:?}"
        );

        let standalone = visible[1].entity.read(cx);
        assert!(standalone.renders_as_standalone_image());
        assert!(
            standalone.spelling_diagnostics.is_empty(),
            "standalone image block must not produce spelling diagnostics, got: {:?}",
            standalone.spelling_diagnostics
        );
        visible[0].entity.clone()
    });

    // 2) Focus on `[mispelled link](https://example.com/mispelled_slug)`: The URL target and delimiters are not marked in red.
    vcx.update(|window, cx| {
        para_entity.update(cx, |block, cx| {
            let link_pos = block
                .display_text()
                .find("mispelled link")
                .expect("link label present");
            block.selected_range = link_pos..link_pos;
            block.focus_handle.focus(window, cx);
            block.sync_inline_projection_for_focus(true);
            assert!(
                block
                    .display_text()
                    .contains("https://example.com/mispelled_slug"),
                "focused link projection must expose target URL"
            );
        });
        view.update(cx, |v, cx| v.refresh_spellcheck(cx));
    });
    vcx.background_executor
        .advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();

    vcx.read(|cx| {
        let block = para_entity.read(cx);
        let display = block.display_text();
        let url_start = display
            .find("https://example.com/mispelled_slug")
            .expect("expanded URL present");
        let url_end = url_start + "https://example.com/mispelled_slug".len();
        for diag in block.spelling_diagnostics.iter() {
            assert!(
                diag.range.end <= url_start || diag.range.start >= url_end,
                "expanded link URL target must not receive spelling diagnostics: {:?} ({:?})",
                diag,
                &display[diag.range.clone()]
            );
        }
        assert!(
            block
                .spelling_diagnostics
                .iter()
                .any(|d| &display[d.range.clone()] == "mispelled"),
            "normal words and expanded link label should still be spellchecked"
        );
    });
}

/// Regression verification: The transparent SVG badges within the text paragraphs no longer use the gray-and-white chessboard background, allowing them to blend seamlessly into the text background.
#[gpui::test]
async fn paragraph_inline_transparent_svg_omits_checkerboard_backdrop(cx: &mut TestAppContext) {
    let icon_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    let svg_abs = icon_root
        .join("gmark-icon.svg")
        .to_string_lossy()
        .replace('\\', "/");
    let markdown =
        format!("段落徽章 [![GMark]({svg_abs})](https://github.com/kongweiguang/gmark) 与文字。\n");

    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("inline_svg_clean.md");
    std::fs::write(&md_path, &markdown).expect("write md");

    cx.update(|cx: &mut App| {
        cx.set_global(ThemeManager::default());
        cx.set_global(I18nManager::default());
        VisualPreferencesManager::init(cx, Default::default());
        cx.set_global(MarkdownEditorSettings::default());
        cx.set_global(SharedRenderAssetManager::default());
        cx.set_global(SharedMarkdownViewState::default());
    });

    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let handle = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    md_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle")
    });
    let view = handle.markdown_view().clone();
    cx.update(|cx| {
        view.update(cx, |v, cx| v.set_view_mode(MarkdownViewMode::Live, cx));
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| InlineTestHost(view_for_window));
    vcx.run_until_parked();
    vcx.run_until_parked();

    assert!(
        vcx.debug_bounds("inline-linked-image-run").is_some(),
        "paragraph linked SVG badge must render"
    );
    assert!(
        vcx.debug_bounds("media-transparency-backdrop").is_none(),
        "paragraph inline transparent SVG badge must not paint heavy checkerboard backdrop"
    );
}

#[test]
fn bare_autolink_inside_nested_highlight_and_emphasis_does_not_swallow_closing_delimiters() {
    let source = "==**https://example.com/a**== 与 ==*https://example.com/b*==";
    let tree = InlineTextTree::from_markdown(source);
    let links: Vec<_> = tree
        .fragments
        .iter()
        .filter_map(|f| {
            f.link.as_ref().map(|link| {
                (
                    f.text.as_str(),
                    link.open_target().into_owned(),
                    f.style.highlight,
                    f.style.bold,
                    f.style.italic,
                )
            })
        })
        .collect();
    assert_eq!(
        links,
        vec![
            (
                "https://example.com/a",
                "https://example.com/a".to_owned(),
                true,
                true,
                false,
            ),
            (
                "https://example.com/b",
                "https://example.com/b".to_owned(),
                true,
                false,
                true,
            ),
        ],
        "nested emphasis+highlight delimiters must stay balanced around bare URLs"
    );
}

#[test]
fn escaped_image_trigger_serializes_commonmark_safe_without_link_regression() {
    let tree = InlineTextTree::from_markdown(r"图片转义 \![alt](./a.svg) 保持原样");
    let serialized = tree.serialize_markdown();
    assert!(
        serialized.contains(r"\!\[alt](./a.svg)"),
        "serialized escaped image must also escape `[` so CommonMark/export never turns it into a link: {serialized}"
    );
    let reparsed = InlineTextTree::from_markdown(&serialized);
    assert_eq!(reparsed, tree);
}

#[gpui::test]
fn block_request_image_retry_emits_block_event_for_markdown_view(cx: &mut TestAppContext) {
    let block = cx.update(|cx| {
        cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown("![missing](./missing.png)"),
                ),
            );
            block.set_runtime_context(
                None,
                std::sync::Arc::default(),
                std::sync::Arc::default(),
                std::sync::Arc::default(),
            );
            block
        })
    });
    let saw_retry_event = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_clone = std::sync::Arc::clone(&saw_retry_event);
    let _sub = cx.update(|cx| {
        cx.subscribe(&block, move |_block, event, _cx| {
            if matches!(event, BlockEvent::RequestImageRetry) {
                saw_clone.store(true, std::sync::atomic::Ordering::Release);
            }
        })
    });
    let took_and_restored = cx.update(|cx| {
        block.update(cx, |block, cx| {
            block.request_image_retry(cx);
            let taken = block.take_image_retry_request();
            block.restore_image_retry_request();
            let restored = block.take_image_retry_request();
            taken && restored
        })
    });
    assert!(
        saw_retry_event.load(std::sync::atomic::Ordering::Acquire),
        "request_image_retry must emit BlockEvent::RequestImageRetry so MarkdownView wakes immediately"
    );
    assert!(
        took_and_restored,
        "retry request flag must be consumable and restorable when decode concurrency defers retry"
    );
}
