// @author kongweiguang

//! Phase F Regression Test Suite: F1 style tokens with inline code colors; F2 media
//! cards/links/inline elements; F3 Obsidian for per-span analysis; F4 left gutter `+`/`⋮⋮` and
//! grouped `/` menus, along with floating selection bars.

use std::sync::Arc;

use gmark_application::{EditorSettingsState, OpenEntryPoint};
use gmark_config::{AttachmentDisplayMode, ImageDisplayMode, MediaDisplayPreferences};
use gmark_document_core::FormatId;
use gmark_markdown::{StandardMediaKind, classify_standard_media_link, parse_standard_media_link};
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, BlockRecord, EditingCommandId, InlineFormat, InlineTextTree,
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    ResolvedMediaPresentation, SharedMarkdownViewState, SharedRenderAssetManager,
    media_extension_badge, resolve_media_presentation,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{
    DocumentCommand, DocumentOpenRequest, PaneItemEventSink, PluginFactoryRegistry, Workbench,
};
use gpui::{
    App, AppContext, Context, Entity, IntoElement, KeyDownEvent, Keystroke, ParentElement, Render,
    Styled, TestAppContext, VisualTestContext, Window, div, px,
};
use tempfile::TempDir;

struct BlockStackHarness {
    blocks: Vec<Entity<Block>>,
}

impl Render for BlockStackHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(900.0))
            .px(px(72.0))
            .py(px(24.0))
            .flex()
            .flex_col()
            .children(self.blocks.iter().cloned())
    }
}

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_markdown_in_workbench<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (
    TempDir,
    Entity<Workbench>,
    Entity<MarkdownView>,
    &'a mut VisualTestContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let file_path = dir.path().join("phase-f.md");
    std::fs::write(&file_path, content).expect("write markdown");
    cx.update(init_test_globals);
    let (workbench, vcx) = cx.add_window_view(|_window, cx| {
        let weak_wb = cx.entity().downgrade();
        let event_sink: PaneItemEventSink = Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        });
        let mut registry = PluginFactoryRegistry::new();
        registry
            .register(
                MarkdownPluginFactory::new(MarkdownOpenOptions {
                    event_sink: Some(event_sink),
                    ..MarkdownOpenOptions::default()
                })
                .into_arc(),
            )
            .expect("register markdown plugin");
        Workbench::with_factories(Arc::new(registry), cx)
    });
    let md_view = vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.open_document(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    file_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                None,
                window,
                cx,
            )
            .expect("open markdown");
            wb.focused_item()
                .expect("focused item")
                .view()
                .downcast::<MarkdownView>()
                .expect("downcast markdown view")
        })
    });
    vcx.run_until_parked();
    (dir, workbench, md_view, vcx)
}

/// F1: Switches between `default` / `editorial` / `compact` style presets for real-time-driven
/// headings, code blocks, and Callouts. The background of inline code is independent of the
/// background of the code block (`inline_code_bg`).
#[gpui::test]
async fn f1_markdown_style_presets_drive_live_layout_and_inline_code_color(
    cx: &mut TestAppContext,
) {
    let doc = "# 样式标题\n\n混排含 `inline_code` 与 $x^2$ 正文\n\n> [!NOTE] 提示\n> Callout 正文\n\n```rust\nfn main() {}\n```\n";
    let (_dir, _wb, _md_view, vcx) = open_markdown_in_workbench(doc, cx);

    vcx.read(|cx| {
        let theme = cx.global::<ThemeManager>().current_arc();
        assert_ne!(theme.colors.inline_code_bg, theme.colors.code_bg);
    });
    assert!(vcx.debug_bounds("inline-code-run").is_some());

    let measure = |vcx: &mut VisualTestContext, style_id: &str| {
        vcx.update(|window, cx| {
            cx.global_mut::<ThemeManager>()
                .set_markdown_style_by_id(style_id)
                .expect("apply builtin markdown style");
            window.refresh();
        });
        vcx.run_until_parked();
        (
            f32::from(vcx.debug_bounds("heading-level-1").expect("h1").size.height),
            f32::from(
                vcx.debug_bounds("callout-surface")
                    .expect("callout")
                    .size
                    .height,
            ),
            f32::from(
                vcx.debug_bounds("code-block-surface")
                    .expect("code")
                    .size
                    .height,
            ),
        )
    };

    let (h1_compact, callout_compact, code_compact) = measure(vcx, "compact");
    let (h1_default, _, _) = measure(vcx, "default");
    let (h1_editorial, callout_editorial, code_editorial) = measure(vcx, "editorial");

    assert!(h1_editorial > h1_default && h1_default > h1_compact);
    assert!(callout_editorial > callout_compact);
    assert!(code_editorial > code_compact);
}

/// F2 (Pure Function Matrix): Compatibility with all combinations of pure standard CommonMark media links and historical `"gmark:resource"` silent categories.
#[test]
fn f2_media_display_preferences_matrix_covers_standard_and_legacy_links() {
    let img = parse_standard_media_link("![架构图](./arch.png)", None).expect("image");
    let video = classify_standard_media_link("[演示视频](./demo.mp4)", None).expect("video");
    let audio = classify_standard_media_link("[会议录音](./clip.mp3)", None).expect("audio");
    let file = classify_standard_media_link("[规格文档](./spec.pdf)", None).expect("file");
    let legacy_video =
        classify_standard_media_link(r#"[旧视频](./old.mp4 "gmark:resource;type=video")"#, None)
            .expect("legacy video");
    let legacy_file = classify_standard_media_link(r#"[旧附件](./old.zip "gmark:resource")"#, None)
        .expect("legacy file");

    assert_eq!(img.kind, StandardMediaKind::Image);
    assert_eq!(video.kind, StandardMediaKind::Video);
    assert_eq!(audio.kind, StandardMediaKind::Audio);
    assert_eq!(file.kind, StandardMediaKind::File);
    assert_eq!(legacy_video.kind, StandardMediaKind::Video);
    assert!(legacy_video.is_legacy_resource_marker);
    assert_eq!(legacy_file.kind, StandardMediaKind::File);
    assert_eq!(media_extension_badge("./demo.mp4", video.kind), "MP4");
    assert_eq!(media_extension_badge("./clip.mp3", audio.kind), "MP3");
    assert_eq!(media_extension_badge("./spec.pdf", file.kind), "PDF");

    let all_cards = MediaDisplayPreferences {
        image_mode: ImageDisplayMode::Card,
        video_audio_mode: AttachmentDisplayMode::Card,
        file_mode: AttachmentDisplayMode::Card,
    };
    assert_eq!(
        resolve_media_presentation(&img, all_cards),
        ResolvedMediaPresentation::ImageCard
    );
    assert_eq!(
        resolve_media_presentation(&video, all_cards),
        ResolvedMediaPresentation::AttachmentCard(StandardMediaKind::Video)
    );
    assert_eq!(
        resolve_media_presentation(&audio, all_cards),
        ResolvedMediaPresentation::AttachmentCard(StandardMediaKind::Audio)
    );
    assert_eq!(
        resolve_media_presentation(&file, all_cards),
        ResolvedMediaPresentation::AttachmentCard(StandardMediaKind::File)
    );

    let all_links = MediaDisplayPreferences {
        image_mode: ImageDisplayMode::Link,
        video_audio_mode: AttachmentDisplayMode::Link,
        file_mode: AttachmentDisplayMode::Link,
    };
    assert_eq!(
        resolve_media_presentation(&img, all_links),
        ResolvedMediaPresentation::ImageLink
    );
    assert_eq!(
        resolve_media_presentation(&video, all_links),
        ResolvedMediaPresentation::AttachmentLink(StandardMediaKind::Video)
    );
    assert_eq!(
        resolve_media_presentation(&audio, all_links),
        ResolvedMediaPresentation::AttachmentLink(StandardMediaKind::Audio)
    );
    assert_eq!(
        resolve_media_presentation(&legacy_file, all_links),
        ResolvedMediaPresentation::AttachmentLink(StandardMediaKind::File)
    );
}

/// F2 (GPUI Real Render and Writing Cleanliness): Dynamically switches between
/// `MediaDisplayPreferences` for real-time image rendering and attachment rendering.
/// Drag-and-drop/resource insertion ensures 100% output of pure standard CommonMark format (zero
/// `gmark:resource` / `{width=N%}`).
#[gpui::test]
async fn f2_live_media_display_preferences_render_and_insert_pure_commonmark(
    cx: &mut TestAppContext,
) {
    let doc = "![架构图](./arch.png)\n\n[演示视频](./demo.mp4)\n\n[语音备忘](./clip.mp3)\n\n[架构文档](./spec.pdf)\n\n[历史附件](./old.zip \"gmark:resource\")\n";
    let (dir, _wb, md_view, vcx) = open_markdown_in_workbench(doc, cx);

    let set_media_prefs = |vcx: &mut VisualTestContext, prefs: MediaDisplayPreferences| {
        vcx.update(|window, cx| {
            let state = EditorSettingsState {
                media_display: prefs,
                ..EditorSettingsState::default()
            };
            MarkdownEditorSettings::set(state, cx);
            window.refresh();
        });
        vcx.run_until_parked();
    };

    // Default: Images in inline format, audio/video cards, and file links.
    set_media_prefs(vcx, MediaDisplayPreferences::default());
    assert!(vcx.debug_bounds("rendered-image-content").is_some());
    assert!(vcx.debug_bounds("media-image-card").is_none());
    assert!(vcx.debug_bounds("resource-card").is_some());
    assert!(vcx.debug_bounds("media-attachment-link").is_some());

    // All Cards
    set_media_prefs(
        vcx,
        MediaDisplayPreferences {
            image_mode: ImageDisplayMode::Card,
            video_audio_mode: AttachmentDisplayMode::Card,
            file_mode: AttachmentDisplayMode::Card,
        },
    );
    assert!(vcx.debug_bounds("media-image-card").is_some());
    assert!(vcx.debug_bounds("media-image-open").is_some());
    assert!(vcx.debug_bounds("resource-card").is_some());
    assert!(vcx.debug_bounds("media-attachment-link").is_none());

    // All Links
    set_media_prefs(
        vcx,
        MediaDisplayPreferences {
            image_mode: ImageDisplayMode::Link,
            video_audio_mode: AttachmentDisplayMode::Link,
            file_mode: AttachmentDisplayMode::Link,
        },
    );
    assert!(vcx.debug_bounds("media-image-link").is_some());
    assert!(vcx.debug_bounds("media-image-card").is_none());
    assert!(vcx.debug_bounds("media-attachment-link").is_some());
    assert!(vcx.debug_bounds("resource-card").is_none());

    // Inserting images and local videos: Compatible with standard CommonMark standards; no proprietary tags required.
    let sample_png = dir.path().join("shot.png");
    let sample_mp4 = dir.path().join("demo-new.mp4");
    std::fs::write(&sample_png, b"png").expect("write png");
    std::fs::write(&sample_mp4, b"mp4").expect("write mp4");
    vcx.update(|_window, cx| {
        md_view.update(cx, |view, cx| {
            assert!(view.insert_dropped_image(&sample_png, cx));
            assert!(view.insert_dropped_image(&sample_mp4, cx));
        });
    });
    let saved_text = vcx.read(|cx| md_view.read(cx).document().text());
    let tail = saved_text
        .rsplit_once("gmark:resource")
        .map(|(_, r)| r)
        .unwrap_or(&saved_text);
    assert!(tail.contains("![shot.png]("));
    assert!(tail.contains("[demo-new.mp4]("));
    assert!(!tail.contains("gmark:resource") && !tail.contains("{width="));
}

/// F3: Obsidian reveals each span separately-only the span where the caret is located is expanded,
/// while the rest remain rendered. The syntax is safe and there is no offset misalignment. The
/// preview never reveals syntax symbols.
#[gpui::test]
async fn f3_obsidian_per_span_reveal_and_preview_ime_invariants(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let cx = cx.add_empty_window();
    let block = cx.new(|cx| {
        Block::with_record(
            cx,
            BlockRecord::new(
                BlockKind::Paragraph,
                InlineTextTree::from_markdown(
                    "Lead **bold** mid *ital* ==mark== `code` [doc](https://example.com) tail",
                ),
            ),
        )
    });

    // The caret lands inside **bold**: Only the bold text `**` is displayed, while the rest of the span text remains rendered as usual.
    block.update(cx, |blk, _cx| {
        blk.selected_range = 7..7;
        blk.sync_inline_projection_for_focus(true);
        assert!(blk.has_active_inline_projection());
        let displayed = blk.display_text();
        assert!(displayed.contains("**bold**"));
        assert!(!displayed.contains("*ital*"));
        assert!(!displayed.contains("==mark=="));
        assert!(!displayed.contains("`code`"));
        assert!(!displayed.contains("https://example.com"));
        assert_eq!(blk.projected_delimiter_ranges().len(), 2);
    });

    // Caret movement in place ==mark==: Only `==...==` is highlighted and bolded; other elements are automatically restored to their original state.
    block.update(cx, |blk, _cx| {
        blk.clear_inline_projection();
        let mark_start = blk.display_text().find("mark").expect("mark");
        blk.selected_range = (mark_start + 1)..(mark_start + 1);
        blk.sync_inline_projection_for_focus(true);
        assert!(blk.display_text().contains("==mark=="));
        assert!(!blk.display_text().contains("**bold**"));
    });

    // Caret moves to the link [doc](https://example.com): Only when the link is expanded, the target URL will be displayed.
    block.update(cx, |blk, _cx| {
        blk.clear_inline_projection();
        let doc_start = blk.display_text().find("doc").expect("doc");
        blk.selected_range = (doc_start + 1)..(doc_start + 1);
        blk.sync_inline_projection_for_focus(true);
        assert!(blk.display_text().contains("[doc](https://example.com)"));
        assert!(!blk.display_text().contains("==mark=="));
    });

    // Plain text and preview are read-only formats, and never reveal any information.
    block.update(cx, |blk, _cx| {
        blk.clear_inline_projection();
        blk.selected_range = 1..1;
        blk.sync_inline_projection_for_focus(true);
        assert!(!blk.has_active_inline_projection());

        blk.set_read_only(true);
        blk.selected_range = 7..7;
        blk.sync_inline_projection_for_focus(true);
        assert!(!blk.has_active_inline_projection());
        assert!(!blk.display_text().contains("**"));
    });

    // Unclosed syntax safety fallback (zero panic)
    let unclosed = cx.new(|cx| {
        Block::with_record(
            cx,
            BlockRecord::new(
                BlockKind::Paragraph,
                InlineTextTree::from_markdown("broken **unclosed ==mark and [link("),
            ),
        )
    });
    unclosed.update(cx, |blk, _cx| {
        blk.selected_range = 10..10;
        blk.sync_inline_projection_for_focus(true);
        assert!(blk.display_text().contains("broken"));
    });
}

/// F4: Left Gutter `+`/`⋮⋮` is strictly aligned with the left gutter without any offset, and the
/// anchor is properly positioned; `+` inserts an empty section and activates `/` menu; Block
/// conversion/copy/delete, grouping, `/` menu filtering, and floating selection bar
/// wrapping/unwrapping (Preview hidden). Complete end-to-end operation.
#[gpui::test]
async fn f4_gutter_alignment_slash_menu_and_selection_toolbar(cx: &mut TestAppContext) {
    cx.update(init_test_globals);
    let (heading, paragraph) = cx.update(|cx| {
        let heading = cx.new(|cx| {
            let mut b = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Heading { level: 1 },
                    InlineTextTree::plain("对齐锚点标题"),
                ),
            );
            b.presentation_fold_key = Some("h1:anchor".into());
            b
        });
        let paragraph =
            cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("正文对齐校验段落")));
        (heading, paragraph)
    });
    let (_harness, vcx) = cx.add_window_view(|_window, _cx| BlockStackHarness {
        blocks: vec![heading.clone(), paragraph.clone()],
    });
    vcx.run_until_parked();

    let gutter = vcx
        .debug_bounds("block-context-gutter")
        .expect("left gutter");
    let add_btn = vcx.debug_bounds("block-context-add").expect("+ button");
    let fold_slot = vcx.debug_bounds("heading-fold-slot").expect("fold slot");
    let heading_title = vcx
        .debug_bounds("heading-fold-title")
        .expect("heading title");
    assert!(gutter.right() <= fold_slot.left() && add_btn.right() <= heading_title.left());
    let (h_left, p_left) = vcx.read(|cx| {
        (
            heading.read(cx).last_bounds.expect("h").left(),
            paragraph.read(cx).last_bounds.expect("p").left(),
        )
    });
    assert!((f32::from(h_left) - f32::from(p_left)).abs() < 0.5);

    // Live MarkdownView: `+` inserts empty sections, opens `/` menu, filters and submits Callouts, as well as copies and deletes blocks.
    let (_dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("第一段文本\n\n第二段文本", cx);
    let first_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestInsertBlockBelowWithSlashMenu);
        });
    });
    vcx.run_until_parked();
    let inserted = vcx.read(|cx| {
        let blocks = md_view.read(cx).tree().visible_blocks();
        assert_eq!(blocks.len(), 3);
        blocks[1].entity.clone()
    });
    vcx.read(|cx| {
        assert_eq!(inserted.read(cx).display_text(), "");
        assert!(!inserted.read(cx).slash_menu_filtered_commands().is_empty());
    });
    vcx.update(|_window, cx| {
        inserted.update(cx, |blk, cx| {
            blk.replace_text_in_visible_range(0..0, "/callout", None, false, cx);
            blk.refresh_slash_menu(cx);
            assert!(
                blk.slash_menu_filtered_commands()
                    .contains(&EditingCommandId::CalloutNote)
            );
            assert!(blk.commit_slash_menu(cx));
        });
    });
    vcx.run_until_parked();
    assert!(vcx.read(|cx| matches!(inserted.read(cx).kind(), BlockKind::Callout(_))));

    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::DuplicateBlock,
            });
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| md_view.read(cx).tree().visible_blocks().len()),
        4
    );
    vcx.update(|_window, cx| {
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestEditingCommand {
                command: EditingCommandId::DeleteBlock,
            });
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| md_view.read(cx).tree().visible_blocks().len()),
        3
    );

    // Floating Selection Bar: Live Packaging/Cancel Packaging, Bold/Highlight/InlineMath, Escape/Preview Hide
    let target = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[0].entity.clone());
    vcx.update(|window, cx| {
        target.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.selected_range = 0..6;
            blk.refresh_selection_toolbar();
            assert!(blk.selection_toolbar_visible());
            blk.toggle_inline_format(InlineFormat::Bold, cx);
            assert!(blk.record.title.serialize_markdown().contains("**第一**"));
            blk.toggle_inline_format(InlineFormat::Bold, cx);
            assert!(!blk.record.title.serialize_markdown().contains("**第一**"));
            blk.toggle_inline_format(InlineFormat::Highlight, cx);
            assert!(blk.record.title.serialize_markdown().contains("==第一=="));
            blk.toggle_inline_format(InlineFormat::Highlight, cx);
            assert!(!blk.record.title.serialize_markdown().contains("==第一=="));
            blk.insert_inline_math(cx);
            assert!(blk.record.title.serialize_markdown().contains("$第一$"));
            blk.insert_inline_math(cx);
            assert!(!blk.record.title.serialize_markdown().contains("$第一$"));
            let esc = KeyDownEvent {
                keystroke: Keystroke::parse("escape").expect("esc"),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(blk.handle_selection_toolbar_key(&esc, window, cx));
            assert!(!blk.selection_toolbar_visible());
        });
    });

    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("block-context-gutter").is_none());
    assert!(vcx.debug_bounds("selection-toolbar").is_none());
}
