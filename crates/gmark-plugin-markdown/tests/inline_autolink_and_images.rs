// @author kongweiguang

//! GFM 裸 URL 自动链接与统一行内图片/链接包图徽章回归测试。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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
        "https://intranet",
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

/// 验证行内图片（直链与参考式）是一等公民、不合并相邻图片片段、不误伤转义与行内代码，并完整保留独立图片 `{width=N%}`。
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

    // 相邻行内图片不得在 normalize_fragments 中被合并。
    let adjacent = InlineTextTree::from_markdown("![a](a.svg)![b](b.svg)");
    assert_eq!(adjacent.fragments.len(), 2);
    assert!(adjacent.fragments[0].image.is_some());
    assert!(adjacent.fragments[1].image.is_some());
    assert_eq!(adjacent.serialize_markdown(), "![a](a.svg)![b](b.svg)");

    // 行内代码与转义形式不得被解析为行内图片。
    let literal = InlineTextTree::from_markdown("`![a](a.svg)` 与 \\![b](b.svg)");
    assert!(
        literal
            .fragments
            .iter()
            .all(|fragment| fragment.image.is_none())
    );

    // 独立成行图片及 `{width=50%}` 仍保持无损往返与 StandaloneImage 识别。
    let standalone = "![封面](./cover_img.png){width=50%}";
    let standalone_tree = InlineTextTree::from_markdown(standalone);
    assert_eq!(standalone_tree.serialize_markdown(), standalone);
    let parsed_standalone = parse_standalone_image(&standalone_tree.visible_text());
    assert!(parsed_standalone.is_some());
    assert_eq!(parsed_standalone.map(|s| s.width_percent), Some(50));
}

/// 验证 `[![alt](img)](url)` 链接包图徽章让 `InlineImage` 与 `InlineLink` 正交共存且偏移映射精确。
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
        frag.link.as_ref().map(|link| link.open_target().into_owned()),
        Some("https://github.com/kongweiguang/gmark".to_owned())
    );

    let map = tree.markdown_offset_map();
    assert_eq!(map.markdown(), badge);
    let visible_len = tree.visible_len();
    assert_eq!(map.visible_to_markdown_offset(0), 1);
    assert_eq!(map.visible_to_markdown_offset(visible_len), 1 + visible_len);
    assert_eq!(map.markdown_to_visible_offset(0), 0);
    assert_eq!(map.markdown_to_visible_offset(badge.len()), visible_len);

    // 同一链接内混合正文与图片徽章，完整往返。
    let mixed = "[版本 ![v1](./v1_badge.svg) 说明](https://example.com/releases)";
    let mixed_tree = InlineTextTree::from_markdown(mixed);
    assert_eq!(mixed_tree.serialize_markdown(), mixed);
    assert_eq!(mixed_tree.fragments.len(), 3);
    assert!(mixed_tree.fragments.iter().all(|f| f.link.is_some()));
    assert!(mixed_tree.fragments[0].image.is_none());
    assert!(mixed_tree.fragments[1].image.is_some());
    assert!(mixed_tree.fragments[2].image.is_none());

    // 参考式链接包裹参考式图片。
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

/// 验证段落与标题内行内本地图片/徽章的请求收集、独立图去重及世代安全资产状态更新。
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
            // 旧世代 key 不得污染当前状态。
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

/// 端到端验证普通段落与表格单元格内的本地行内图片及链接包图徽章统一走 `AssetManager` 解码、
/// 克制行高渲染并保留透明棋盘底纹。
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

    // 段落链接包图徽章与表格单元格行内图片均应由 AssetManager 解码就绪。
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

    // 验证链接包图徽章渲染了统一选择器且行高保持克制，同时保留透明棋盘底纹。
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

/// 回归验证：行内图片失败重试请求在 `sync_image_focus_state` 与 `sync_image_runtime` 后不得被清零，
/// 且同一块/窗口内重复引用同一缺失路径时重试占位胶囊拥有唯一 `ElementId`、可安全渲染。
#[gpui::test]
async fn inline_image_retry_request_survives_focus_sync_and_duplicate_missing_paths_render_safely(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let missing_path = dir.path().join("missing-badge.png");

    // 1) 块级状态回归：行内图片失败后请求重试，经历失焦/聚焦同步与运行时同步后仍保留给调度器消费。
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

            // 移除所有行内图片后，残留重试标记会被清理。
            block.request_image_retry(cx);
            block.record.set_title(InlineTextTree::plain("纯文本"));
            block.sync_render_cache();
            assert!(!block.image_retry_requested);
        });
    });

    // 2) 真实 GPUI 视图回归：同段出现两次相同缺失路径时不因重复 ElementId 冲突。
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

/// 回归验证：所有转义行内语法（`\==literal==`、`\$x\$`、`\![alt](src)`、`\[label](./doc.md)`、`\[^1]`、
/// `x\^2\^`、`H\~2\~O`）经过多轮 `from_markdown -> serialize_markdown -> from_markdown` 保持 100% 幂等，
/// 且不对单个 `=`、`===`、`!`、`[TOC]`、`$5` 等无害字面量过度转义。
#[test]
fn escaped_inline_triggers_roundtrip_idempotently_without_over_escaping() {
    // 1) 真实复现句（00-rendering-showcase.md 第 18 行）：二次同步链接引用后不得触发高亮。
    let showcase = "行内代码 `==not highlight==` 与转义 \\==literal== 不会误触发高亮。";
    let t1 = InlineTextTree::from_markdown(showcase);
    assert!(t1.fragments.iter().all(|f| !f.style.highlight));
    assert_eq!(
        t1.visible_text(),
        "行内代码 ==not highlight== 与转义 ==literal== 不会误触发高亮。"
    );
    let md1 = t1.serialize_markdown();
    let t2 = InlineTextTree::from_markdown(&md1);
    assert_eq!(t2, t1, "second roundtrip must keep escaped ==literal== unhighlighted");
    assert_eq!(t2.serialize_markdown(), md1);

    // 2) 全量行内触发符多轮往返幂等性（数学、图片、链接、脚注、上下标、删除线）。
    for (source, expected_visible) in [
        ("公式转义 \\$x^2\\$ 保持原样", "公式转义 $x^2$ 保持原样"),
        ("图片转义 \\![alt](./a.svg) 保持原样", "图片转义 ![alt](./a.svg) 保持原样"),
        ("链接转义 \\[文档](./doc.md) 保持原样", "链接转义 [文档](./doc.md) 保持原样"),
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

    // 3) 不对单个 `=`、`===`、`!`、`[TOC]`、货币 `$5` 过度转义。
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

/// 回归验证：GFM 裸 URL 支持 `http(s)://localhost`（含端口）、`}` 花括号配平与末尾孤立 `;` 剥离。
#[test]
fn bare_autolinks_support_localhost_brace_balancing_and_trailing_semicolons() {
    // 1) `http://` 与 `https://` 允许 localhost（大小写不敏感、含端口与路径），但 `www.localhost` 仍拒绝。
    let local = "本地接口 http://localhost:3000/api 与 https://localhost 与 HTTP://LOCALHOST:8080/health。";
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

    // 2) `{https://example.com}` 剥离未配平 `}`，而 `https://api.example.com/users/{id}` 保留配平 `{id}`。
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
        vec![
            "https://example.com",
            "https://api.example.com/users/{id}",
        ]
    );

    // 3) 末尾孤立 `;` 统一剥离，且 `&entity;` 后再跟 `;` 时依次剥离干净。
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

/// 回归验证：`selection_link_destination` 支持裸 URL 与尖括号自动链接，为选区链接编辑器自动预填目标 URL。
#[test]
fn selection_link_destination_prefills_autolink_open_target() {
    let bare = InlineTextTree::from_markdown("访问 www.example.com/guide 详情");
    let start = bare.visible_text().find("www.example.com/guide").unwrap();
    let end = start + "www.example.com/guide".len();
    assert_eq!(
        bare.selection_link_destination(start..end).as_deref(),
        Some("https://www.example.com/guide")
    );
    // 跨普通文本与自动链接的混合选区返回 None。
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
        bracketed.selection_link_destination(b_start..b_end).as_deref(),
        Some("https://example.com/docs")
    );
}

/// 回归验证：拼写检查语义过滤丢弃行内代码、图片路径、公式、脚注、自动链接及展开链接目标上的误报，
/// 同时保留普通正文与 `[文字](url)` 链接可读文本的拼写诊断。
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

    // 1) 非展开态：仅普通正文与普通链接标签命中拼写诊断；代码/图片/公式/脚注/自动链接与独立图均被过滤。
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

    // 2) 聚焦展开 `[mispelled link](https://example.com/mispelled_slug)`：URL 目标与定界符绝不标红。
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
                block.display_text().contains("https://example.com/mispelled_slug"),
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

/// 回归验证：正文段落内的透明 SVG 徽章不再套用灰白棋盘底纹，干净融入正文背景。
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
