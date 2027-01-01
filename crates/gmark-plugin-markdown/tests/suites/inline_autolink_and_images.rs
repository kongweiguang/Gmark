// @author kongweiguang

//! Regression testing for inline URL auto-linking and unified inline image/link pack badge functionality.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    AssetKey, AssetState, Block, BlockKind, BlockRecord, ImageReferenceDefinition,
    ImageReferenceDefinitions, ImageTarget, InlineLink, InlineTextTree, LinkReferenceDefinition,
    LinkReferenceDefinitions, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
    parse_standalone_image,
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

/// Verify the completion of `http://`, `https://`, `www.` for raw URL parsing, and the completion of `www.` for automatic protocol headers, along with lossless round-trip processing of the original text.
#[test]
fn bare_autolinks_parse_and_roundtrip_losslessly() {
    let source =
        "访问 https://example.com/docs、http://rust-lang.org 与 www.example.com/guide?a=1&b=2。";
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
        link_spans[2]
            .link
            .as_ref()
            .map(|h| h.prompt_target.as_str()),
        Some("www.example.com/guide?a=1&b=2")
    );
    assert_eq!(
        link_spans[2].link.as_ref().map(|h| h.open_target.as_str()),
        Some("https://www.example.com/guide?a=1&b=2")
    );

    // The angle brackets automatically create links between `bracketed == true` and `<...>`.
    let bracketed = InlineTextTree::from_markdown("见 <https://example.com> 详情");
    assert_eq!(
        bracketed.serialize_markdown(),
        "见 <https://example.com> 详情"
    );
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

/// Validate the inline boundary before validating the bare URL. Reject `foohttps://...`, `a/www.b.com`, invalid domain names, and URLs contained within inline code.
#[test]
fn bare_autolinks_reject_invalid_prefix_domain_and_code() {
    for source in [
        "foohttps://example.com",
        "a/www.b.com",
        "user@www.example.com",
        "www.localhost",
        "https://intranet",
        "https://bad_domain.com",
        "`https://example.com`",
    ] {
        let tree = InlineTextTree::from_markdown(source);
        assert!(
            tree.fragments
                .iter()
                .all(|fragment| fragment.link.is_none()),
            "should not parse bare autolink in: {source:?}, got: {:?}",
            tree.fragments
        );
    }
}

/// Verify the separation of trailing punctuation marks in GFM, the retention of paired parentheses in Wiki, and the separation of Chinese punctuation boundaries from entity semicolons at the end.
#[test]
fn bare_autolinks_trim_trailing_punctuation_and_balance_parens() {
    // Paired brackets are retained. Outer brackets that are not balanced are separated from the period. Stricты in URLs are not escaped.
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

    // The end entity `&amp;` has been removed.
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

    // Follow the Chinese punctuation marks, parentheses, and emphasis markers closely.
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

/// It has been verified that when entering text at the beginning or end of an automatic link, the new text will not be incorrectly incorporated into the automatic link.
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

/// Verify that the block of projection skips empty delimiters in the URL, and ensures that the text entered at the end does not contaminate the semantic meaning of the link.
#[gpui::test]
async fn bare_autolink_skips_empty_projection_delimiters_and_edits_cleanly(
    cx: &mut TestAppContext,
) {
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
            assert_eq!(
                block.record.title.serialize_markdown(),
                "https://a.com 你好"
            );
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

/// Verify that inline images (directly linked and referenced) are treated as primary elements, that adjacent image segments are not merged, that any errors in escaping or inline code are corrected, and that independent images like `{width=N%}` are fully preserved.
#[test]
fn inline_image_first_class_parsing_normalization_and_roundtrip() {
    let source = "前缀 ![icon](./my_icon.svg) 中间 ![logo][brand] 后缀";
    let tree = InlineTextTree::from_markdown(source);
    assert!(tree.has_mixed_inline_visuals());
    assert_eq!(tree.visible_text(), source);
    assert_eq!(tree.serialize_markdown(), source);

    let image_fragments: Vec<_> = tree
        .fragments
        .iter()
        .filter(|fragment| fragment.image.is_some())
        .collect();
    assert_eq!(image_fragments.len(), 2);
    assert_eq!(
        image_fragments[0].image.as_ref().map(|i| i.source.as_str()),
        Some("![icon](./my_icon.svg)")
    );
    assert_eq!(
        image_fragments[0].image.as_ref().map(|i| &i.syntax.target),
        Some(&ImageTarget::Direct {
            src: "./my_icon.svg".to_owned(),
            title: None,
        })
    );
    assert_eq!(
        image_fragments[1].image.as_ref().map(|i| &i.syntax.target),
        Some(&ImageTarget::Reference {
            label: "brand".to_owned(),
        })
    );

    // Images within the same inline cannot be merged in normalize_fragments.
    let adjacent = InlineTextTree::from_markdown("![a](a.svg)![b](b.svg)");
    assert_eq!(adjacent.fragments.len(), 2);
    assert!(adjacent.fragments[0].image.is_some());
    assert!(adjacent.fragments[1].image.is_some());
    assert_eq!(adjacent.serialize_markdown(), "![a](a.svg)![b](b.svg)");

    // Inline code and escaped forms must not be interpreted as inline images.
    let literal = InlineTextTree::from_markdown("`![a](a.svg)` 与 \\![b](b.svg)");
    assert!(
        literal
            .fragments
            .iter()
            .all(|fragment| fragment.image.is_none())
    );

    // Images that are independent and form separate rows, along with `{width=50%}`, continue to be recognized as having lossless properties, just like StandaloneImage.
    let standalone = "![封面](./cover_img.png){width=50%}";
    let standalone_tree = InlineTextTree::from_markdown(standalone);
    assert_eq!(standalone_tree.serialize_markdown(), standalone);
    let parsed_standalone = parse_standalone_image(&standalone_tree.visible_text());
    assert!(parsed_standalone.is_some());
    assert_eq!(parsed_standalone.map(|s| s.width_percent), Some(50));
}

/// Verify that the mapping of the `[![alt](img)](url)` link package badge ensures that `InlineImage` and `InlineLink` can coexist orthogonally, with precise offset mapping.
#[test]
fn linked_image_badge_coexists_orthogonally_with_exact_offset_map() {
    let badge = "[![CI](https://example.com/ci_badge.svg)](https://github.com/kongweiguang/gmark)";
    let tree = InlineTextTree::from_markdown(badge);
    assert!(tree.has_mixed_inline_visuals());
    assert_eq!(tree.fragments.len(), 1);
    let frag = &tree.fragments[0];
    assert_eq!(
        frag.image.as_ref().map(|img| img.source.as_str()),
        Some("![CI](https://example.com/ci_badge.svg)")
    );
    assert_eq!(
        frag.link
            .as_ref()
            .map(|link| link.open_target().into_owned()),
        Some("https://github.com/kongweiguang/gmark".to_owned())
    );

    let map = tree.markdown_offset_map();
    assert_eq!(map.markdown(), badge);
    let visible_len = tree.visible_len();
    assert_eq!(map.visible_to_markdown_offset(0), 1);
    assert_eq!(map.visible_to_markdown_offset(visible_len), 1 + visible_len);
    assert_eq!(map.markdown_to_visible_offset(0), 0);
    assert_eq!(map.markdown_to_visible_offset(badge.len()), visible_len);

    // The same link combines text and image badges together, providing a complete experience from start to finish.
    let mixed = "[版本 ![v1](./v1_badge.svg) 说明](https://example.com/releases)";
    let mixed_tree = InlineTextTree::from_markdown(mixed);
    assert_eq!(mixed_tree.serialize_markdown(), mixed);
    assert_eq!(mixed_tree.fragments.len(), 3);
    assert!(mixed_tree.fragments.iter().all(|f| f.link.is_some()));
    assert!(mixed_tree.fragments[0].image.is_none());
    assert!(mixed_tree.fragments[1].image.is_some());
    assert!(mixed_tree.fragments[2].image.is_none());

    // Reference-based links refer to reference images.
    let mut link_refs: LinkReferenceDefinitions = HashMap::new();
    link_refs.insert(
        "repo".to_owned(),
        LinkReferenceDefinition {
            destination: "https://github.com/kongweiguang/gmark".to_owned(),
            title: None,
        },
    );
    let ref_badge = "[![logo][brand]][repo]";
    let ref_tree = InlineTextTree::from_markdown_with_link_references(ref_badge, &link_refs);
    assert_eq!(ref_tree.serialize_markdown(), ref_badge);
    assert_eq!(ref_tree.fragments.len(), 1);
    assert!(ref_tree.fragments[0].image.is_some());
    assert_eq!(
        ref_tree.fragments[0]
            .link
            .as_ref()
            .map(|l| l.open_target().into_owned()),
        Some("https://github.com/kongweiguang/gmark".to_owned())
    );
}

/// Verify the collection of requests for inline local images/badges within headings, deduplicate duplicate images, and update the status of security assets across generations.
#[gpui::test]
async fn inline_image_asset_requests_and_generation_safe_state_updates(cx: &mut TestAppContext) {
    let base_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    let expected_svg = base_dir.join("gmark-icon.svg");
    let expected_png = base_dir.join("gmark-icon-32.png");
    let mut img_refs: ImageReferenceDefinitions = HashMap::new();
    img_refs.insert(
        "icon".to_owned(),
        ImageReferenceDefinition {
            src: "gmark-icon-32.png".to_owned(),
            title: None,
        },
    );

    let paragraph = cx.update(|cx| {
        cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown(
                        "徽章 [![GMark](gmark-icon.svg)](https://example.com) 与 ![图标][icon] 重复 ![GMark](gmark-icon.svg)",
                    ),
                ),
            );
            block.set_runtime_context(
                Some(base_dir.clone()),
                Arc::new(img_refs.clone()),
                Arc::default(),
                Arc::default(),
            );
            block
        })
    });

    let standalone = cx.update(|cx| {
        cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown("![独立图](gmark-icon.svg){width=60%}"),
                ),
            );
            block.set_runtime_context(
                Some(base_dir.clone()),
                Arc::new(img_refs.clone()),
                Arc::default(),
                Arc::default(),
            );
            block
        })
    });

    cx.update(|cx| {
        paragraph.update(cx, |block, _cx| {
            let requests = block.local_inline_image_requests();
            assert_eq!(requests.len(), 2, "duplicate local inline image paths should deduplicate");
            assert_eq!(requests[0].path, expected_svg);
            assert_eq!(requests[1].path, expected_png);

            let key = AssetKey::new("doc/1/1/gmark-icon.svg#inline-image", "v1", 64, 64);
            let stale_key = AssetKey::new("doc/1/0/gmark-icon.svg#inline-image", "v0", 64, 64);
            assert!(block.bind_inline_image_asset_state(
                expected_svg.clone(),
                key.clone(),
                AssetState::Loading {
                    generation: 1,
                    last_good: None,
                },
            ));
            // The keys from the old generation must not contaminate the current state.
            assert!(!block.set_inline_image_asset_state(
                &stale_key,
                AssetState::Failed {
                    generation: 0,
                    error: "stale".to_owned(),
                    last_good: None,
                },
            ));
            assert!(block.set_inline_image_asset_state(
                &key,
                AssetState::Failed {
                    generation: 1,
                    error: "decode err".to_owned(),
                    last_good: None,
                },
            ));
            let image_syntax = block.record.title.fragments[1]
                .image
                .as_ref()
                .map(|img| img.syntax.clone())
                .expect("linked badge fragment must carry image syntax");
            let runtime = block
                .inline_image_runtime_for_syntax(&image_syntax)
                .expect("inline image runtime should resolve local SVG");
            assert_eq!(runtime.asset_key.as_ref(), Some(&key));
            assert_eq!(runtime.asset_state.error_message(), Some("decode err"));
        });

        standalone.update(cx, |block, _cx| {
            assert!(block.renders_as_standalone_image());
            assert!(
                block.local_inline_image_requests().is_empty(),
                "standalone image must stay on standalone image_runtime without duplicating inline requests"
            );
        });
    });
}

struct InlineTestHost(Entity<MarkdownView>);

impl Render for InlineTestHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// For inline images and link packs within table cells in regular paragraphs, end-to-end validation
/// ensures that they are decoded using `AssetManager`. This approach prevents row height rendering
/// issues and preserves the transparent chessboard background.
#[gpui::test]
async fn markdown_view_decodes_and_renders_inline_images_and_linked_badges_uniformly(
    cx: &mut TestAppContext,
) {
    let icon_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    let svg_abs = icon_root
        .join("gmark-icon.svg")
        .to_string_lossy()
        .replace('\\', "/");
    let png_abs = icon_root
        .join("gmark-icon-64.png")
        .to_string_lossy()
        .replace('\\', "/");

    let markdown = format!(
        "段落徽章 [![GMark]({svg_abs})](https://github.com/kongweiguang/gmark) 与文字。\n\n\
         | 状态 | 图示 |\n\
         | --- | --- |\n\
         | 正常 | 图标 ![ok]({png_abs}) |\n"
    );

    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("inline_media.md");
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

    // The paragraph link package logo badge and the image within the table cell should be decoded by AssetManager.
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let visible = view_ref.tree().visible_blocks();

        let para = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text().contains("段落徽章"))
            .expect("paragraph with linked badge must exist");
        let para_block = para.entity.read(cx);
        assert!(
            para_block
                .inline_image_asset_states
                .values()
                .any(|(_, state)| state.last_good().is_some()),
            "paragraph linked SVG badge must decode via AssetManager"
        );

        let table = visible
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::Table)
            .expect("table block must exist");
        let table_runtime = table
            .entity
            .read(cx)
            .table_runtime
            .clone()
            .expect("table runtime must exist");
        let image_cell = table_runtime
            .rows
            .iter()
            .flatten()
            .find(|cell| cell.read(cx).display_text().contains("图标"))
            .expect("table cell with inline image must exist");
        let cell_block = image_cell.read(cx);
        assert!(cell_block.has_mixed_inline_visuals());
        assert!(
            cell_block
                .inline_image_asset_states
                .values()
                .any(|(_, state)| state.last_good().is_some()),
            "table cell inline PNG must decode via AssetManager through the unified pipeline"
        );
    });

    // Verified that the link pack badge renders with a unified selector, while maintaining a controlled row height. Additionally, a transparent chessboard background is retained.
    let linked_bounds = vcx
        .debug_bounds("inline-linked-image-run")
        .expect("linked inline badge must render");
    assert!(
        f32::from(linked_bounds.size.height) <= 32.0,
        "paragraph inline badge height must remain restrained, got {:?}",
        linked_bounds.size.height
    );
    assert!(
        vcx.debug_bounds("media-transparency-backdrop").is_some(),
        "transparent inline PNG/SVG must paint checkerboard backdrop"
    );
}

/// Regression verification: Retry requests for inline image failures cannot be cleared after
/// `sync_image_focus_state` and `sync_image_runtime`. Additionally, when the same missing path is
/// referenced repeatedly within the same block/window, the placeholder capsule can be safely
/// rendered with a unique `ElementId`.
#[gpui::test]
async fn inline_image_retry_request_survives_focus_sync_and_duplicate_missing_paths_render_safely(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let missing_path = dir.path().join("missing-badge.png");

    // 1) Inline image regression: After the inline image fails, the request is retried. Even after synchronization between blur/focus and runtime synchronization, it remains available for scheduling.
    let block = cx.update(|cx| {
        cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown(
                        "前 ![m1](missing-badge.png) 中 ![m2](missing-badge.png) 后",
                    ),
                ),
            );
            block.set_runtime_context(
                Some(dir.path().to_path_buf()),
                Arc::default(),
                Arc::default(),
                Arc::default(),
            );
            let key = AssetKey::new("doc/1/1/missing-badge.png#inline-image", "missing", 64, 64);
            block.bind_inline_image_asset_state(
                missing_path.clone(),
                key,
                AssetState::Failed {
                    generation: 1,
                    error: "not found".to_owned(),
                    last_good: None,
                },
            );
            block
        })
    });

    cx.update(|cx| {
        block.update(cx, |block, cx| {
            block.request_image_retry(cx);
            assert!(block.image_retry_requested);
            assert!(
                !block.sync_image_focus_state(false),
                "unfocused sync must not wipe pending inline-image retry request"
            );
            assert!(block.image_retry_requested);
            assert!(!block.sync_image_focus_state(true));
            assert!(block.image_retry_requested);
            block.sync_render_cache();
            assert!(
                block.image_retry_requested,
                "sync_image_runtime must preserve retry request while inline image assets remain"
            );
            assert!(block.take_image_retry_request());
            assert!(!block.image_retry_requested);

            // After all inline images are removed, any remaining retry markers will be cleared.
            block.request_image_retry(cx);
            block.record.set_title(InlineTextTree::plain("纯文本"));
            block.sync_render_cache();
            assert!(!block.image_retry_requested);
        });
    });

    // 2) Regression of the actual GPUI view: When the same missing path appears twice in the same segment, there will be no conflict due to duplicate ElementId.
    let md_path = dir.path().join("duplicate_missing.md");
    std::fs::write(
        &md_path,
        "重复缺失 ![m1](./missing-badge.png) 与 ![m2](./missing-badge.png)。\n",
    )
    .expect("write md");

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
        vcx.debug_bounds("inline-image-fallback").is_some(),
        "duplicate missing inline images must render fallback retry pills safely"
    );
}
