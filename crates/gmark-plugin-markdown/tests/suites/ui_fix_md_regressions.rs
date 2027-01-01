// @author kongweiguang

//! Regression tests for root-cause fixes of real desktop acceptance defects #2, #5, #6, and #8 (image natural width).
//!
//! Covers:
//! - Defect #2: multi-paragraph plain quotes (`>` separated by blank lines), nested quotes (`>>`), and mixed Callouts (with lists+tables)
//!   with zero content loss in projection and real GPUI views, painting continuous left borders;
//! - Defect #5: `~~strikethrough~~` rendering in mixed inline visual paragraphs (with super/subscripts/formulas) and completed task items;
//! - Defect #6: the 5 kinds of Callout background/left-border containers and footnote-definition containers align strictly with the plain-paragraph content column left anchor,
//!   while `MarkdownView` builds a real `FootnoteRegistry` that resolves `[^gmark]` as a superscript with bidirectional jumping;
//! - Defect #8: a 256px PNG icon without explicit `{width=N%}` renders at `min(intrinsic logical width, column width)` and keeps the transparent checkerboard backing,
//!   and an explicit `{width=60%}` SVG renders at the explicit ratio and keeps the transparent checkerboard backing.

use std::path::PathBuf;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, BlockKind, CalloutVariant, InlineTextTree, MarkdownEditorSettings,
    MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView, MarkdownViewMode,
    SharedMarkdownViewState, SharedRenderAssetManager, decode_local_image, decode_local_svg,
    natural_image_frame_width_px, parse_standalone_image,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window, div, px,
};
use tempfile::TempDir;

struct MarkdownViewHost(Entity<MarkdownView>);

impl Render for MarkdownViewHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn init_markdown_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_markdown_path_in_window(
    path: PathBuf,
    mode: MarkdownViewMode,
    cx: &mut TestAppContext,
) -> (Entity<MarkdownView>, &mut VisualTestContext) {
    cx.update(init_markdown_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let handle = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle")
    });
    let view = handle.markdown_view().clone();
    cx.update(|cx| {
        view.update(cx, |v, cx| v.set_view_mode(mode, cx));
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| MarkdownViewHost(view_for_window));
    (view, vcx)
}

fn open_markdown_view_in_window<'a>(
    source: &str,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("regression.md");
    std::fs::write(&path, source).expect("write regression md");
    let (view, vcx) = open_markdown_path_in_window(path, mode, cx);
    (dir, view, vcx)
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

/// Defect #2: multi-paragraph plain quotes, nested quotes, and mixed Callouts with lists/tables have zero loss in projection and real rendering,
/// and the quote left guide line aligns strictly with the plain-paragraph left anchor.
#[gpui::test]
async fn defect02_multiline_and_nested_quotes_plus_mixed_callout_render_without_loss(
    cx: &mut TestAppContext,
) {
    let source = concat!(
        "普通段落锚点\n\n",
        "> 好的渲染样板既展示能力，也保留足够简单的源码。\n",
        ">\n",
        "> —— Gmark 文档笔记\n\n",
        "> 外层引用\n",
        "> > 嵌套引用\n\n",
        "> [!IMPORTANT]\n",
        "> 下面这段把多个元素放在一起：\n",
        ">\n",
        "> - **重点**：一段强调文本\n",
        "> - ~~旧内容~~：删除线\n",
        ">\n",
        "> | 项目 | 状态 |\n",
        "> | --- | --- |\n",
        "> | 公式 | $a^2 + b^2 = c^2$ |\n",
    );

    let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();

    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let visible = view_ref.tree().visible_blocks();

        let multi_quote = visible
            .iter()
            .find(|v| {
                let b = v.entity.read(cx);
                b.kind() == BlockKind::Quote && b.display_text().contains("好的渲染样板既展示能力")
            })
            .expect("multi-paragraph BlockKind::Quote must exist");
        assert!(
            multi_quote
                .entity
                .read(cx)
                .display_text()
                .contains("—— Gmark 文档笔记"),
            "second paragraph inside quote must be preserved"
        );
        assert_eq!(multi_quote.entity.read(cx).visible_quote_depth, 1);

        let nested_quote = visible
            .iter()
            .find(|v| {
                let b = v.entity.read(cx);
                b.kind() == BlockKind::Quote && b.display_text().contains("嵌套引用")
            })
            .expect("nested quote block must exist");
        assert_eq!(nested_quote.entity.read(cx).visible_quote_depth, 2);

        let mixed_callout = visible
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::Callout(CalloutVariant::Important))
            .expect("mixed Callout block must not be dropped");
        let callout_anchor = mixed_callout.entity.read(cx).callout_anchor;
        assert!(callout_anchor.is_some());
        assert!(
            visible.iter().any(|v| {
                let b = v.entity.read(cx);
                b.callout_anchor == callout_anchor && b.kind() == BlockKind::BulletedListItem
            }),
            "list inside Callout must be preserved"
        );
        assert!(
            visible.iter().any(|v| {
                let b = v.entity.read(cx);
                b.callout_anchor == callout_anchor && b.kind() == BlockKind::Table
            }),
            "table inside Callout must be preserved"
        );
    });

    let guide0 = vcx
        .debug_bounds("quote-guide-0")
        .expect("outer quote guide bar must render");
    let guide1 = vcx
        .debug_bounds("quote-guide-1")
        .expect("nested quote guide bar must render");
    assert!(guide0.size.height > px(10.0));
    assert!(guide1.left() > guide0.left());

    let paragraph_left = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "普通段落锚点")
            .and_then(|v| v.entity.read(cx).last_bounds)
            .expect("anchor paragraph must paint bounds")
            .left()
    });
    assert!(
        (f32::from(guide0.left()) - f32::from(paragraph_left)).abs() < 1.0,
        "quote guide left ({:?}) must align with paragraph anchor ({:?})",
        guide0.left(),
        paragraph_left
    );
}

/// Defect #5: `~~strikethrough~~` paints the strike line in both mixed inline visual paragraphs (with super/subscripts/formulas) and completed task items.
#[gpui::test]
async fn defect05_strikethrough_renders_in_mixed_inline_paragraphs_and_checked_tasks(
    cx: &mut TestAppContext,
) {
    let showcase_line = "普通段落可以混合 **粗体**、*斜体*、***粗斜体***、~~删除线~~、<u>下划线</u>、上标 x^2^、下标 H~2~O、`inline code` 和 [普通链接](https://example.com)。";
    let parsed = InlineTextTree::from_markdown(showcase_line);
    assert!(
        parsed.has_mixed_inline_visuals(),
        "line with superscript/subscript must take mixed inline visual path"
    );
    assert!(
        parsed
            .fragments
            .iter()
            .any(|frag| frag.text == "删除线" && frag.style.strikethrough),
        "inline parser must mark ~~删除线~~ with strikethrough=true"
    );
    assert!(
        parsed
            .fragments
            .iter()
            .any(|frag| frag.text == "斜体" && frag.style.italic),
        "inline parser must mark *斜体* with italic=true"
    );

    let source = format!("{showcase_line}\n\n- [x] 已完成任务含 x^2^\n- [ ] 未完成任务\n");
    let (_dir, view, vcx) = open_markdown_view_in_window(&source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();

    let strike_bounds = vcx
        .debug_bounds("inline-strikethrough-run")
        .expect("mixed inline visual strikethrough segment must render with line_through");
    assert!(
        strike_bounds.size.width > px(4.0) && strike_bounds.size.height > px(4.0),
        "strikethrough segment must have non-zero rendered bounds: {:?}",
        strike_bounds
    );

    // Verifies the source round-trip still preserves `~~strikethrough~~` and `- [x]`.
    vcx.read(|cx| {
        let serialized = view.read(cx).tree().markdown_text(cx);
        assert!(serialized.contains("~~删除线~~"));
        assert!(serialized.contains("- [x] 已完成任务"));
    });
}

/// Defect #6: Callout shells and footnote-definition shells align strictly with the plain-paragraph left anchor, and `FootnoteRegistry`
/// binds inline `[^gmark]` to the definition ordinal with bidirectional jumping.
#[gpui::test]
async fn defect06_callout_and_footnote_surfaces_align_and_bind_registry(cx: &mut TestAppContext) {
    let source = concat!(
        "普通段落对齐基准\n\n",
        "> [!NOTE]\n",
        "> 这是一个 Note。\n\n",
        "> [!TIP]\n",
        "> 这是一个 Tip。\n\n",
        "> [!IMPORTANT]\n",
        "> 这是一个 Important。\n\n",
        "> [!WARNING]\n",
        "> 这是一个 Warning。\n\n",
        "> [!CAUTION]\n",
        "> 这是一个 Caution。\n\n",
        "脚注适合放置不打断正文的补充说明[^gmark]。重复引用[^gmark]。\n\n",
        "[^gmark]: Gmark 的脚注定义会保留在源文件中，并在渲染时与引用关联。\n",
    );

    let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();

    let callout_bounds = vcx
        .debug_bounds("callout-surface")
        .expect("Callout must wrap inside grouped callout-surface with bg and left border");
    let footnote_bounds = vcx
        .debug_bounds("footnote-surface")
        .expect("Footnote definition must wrap inside grouped footnote-surface");
    assert!(
        vcx.debug_bounds("footnote-backref").is_some(),
        "referenced footnote definition must render backref button"
    );

    let (paragraph_left, ref_entity, def_entity) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.footnote_registry().ordinal("gmark"),
            Some(1),
            "MarkdownView must build non-empty FootnoteRegistry with ordinal 1"
        );

        let visible = view_ref.tree().visible_blocks();
        let paragraph_left = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text() == "普通段落对齐基准")
            .and_then(|v| v.entity.read(cx).last_bounds)
            .expect("baseline paragraph must paint bounds")
            .left();

        let ref_block = visible
            .iter()
            .find(|v| v.entity.read(cx).display_text().contains("脚注适合放置"))
            .expect("footnote reference paragraph must exist");
        let ref_text = ref_block.entity.read(cx).display_text().to_owned();
        assert!(
            ref_text.contains('\u{00B9}'),
            "resolved [^gmark] must display as superscript ¹ instead of raw text, got: {ref_text}"
        );
        assert!(
            !ref_text.contains("[^gmark]"),
            "resolved [^gmark] must not stay raw Markdown when unfocused: {ref_text}"
        );

        let def_block = visible
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::FootnoteDefinition)
            .expect("footnote definition block must exist");
        assert_eq!(
            def_block.entity.read(cx).footnote_definition_ordinal(),
            Some(1)
        );
        assert!(def_block.entity.read(cx).footnote_definition_has_backref());

        (
            paragraph_left,
            ref_block.entity.clone(),
            def_block.entity.clone(),
        )
    });

    // Callout shell and footnote shell left edges must align exactly with the plain-paragraph left anchor (not protruding left).
    assert!(
        (f32::from(callout_bounds.left()) - f32::from(paragraph_left)).abs() < 1.0,
        "callout-surface left ({:?}) must align with paragraph left ({:?})",
        callout_bounds.left(),
        paragraph_left
    );
    assert!(
        (f32::from(footnote_bounds.left()) - f32::from(paragraph_left)).abs() < 1.0,
        "footnote-surface left ({:?}) must align with paragraph left ({:?})",
        footnote_bounds.left(),
        paragraph_left
    );

    // Verifies bidirectional jumping: inline footnote reference -> definition block, and definition block back button -> first reference block.
    ref_entity.update(vcx, |_block, cx| {
        cx.emit(BlockEvent::RequestJumpToFootnoteDefinition {
            id: "gmark".to_owned(),
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(def_entity.entity_id()),
        "jumping to footnote definition must target definition block"
    );

    def_entity.update(vcx, |_block, cx| {
        cx.emit(BlockEvent::RequestJumpToFootnoteBackref {
            id: "gmark".to_owned(),
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(ref_entity.entity_id()),
        "jumping via footnote backref must return to first reference block"
    );
}

/// Defect #8: a 256px transparent PNG icon without explicit width keeps a natural width of <= 256px and keeps the 12px transparent checkerboard backing;
/// an explicit `{width=60%}` SVG displays at the explicit ratio and keeps the transparent checkerboard backing.
#[gpui::test]
async fn defect08_unscaled_image_uses_natural_width_and_preserves_transparency_checkerboard(
    cx: &mut TestAppContext,
) {
    let root = repo_root();
    let icon_path = root.join("assets").join("icon").join("gmark-icon-256.png");
    let svg_path = root
        .join("gmark-docs")
        .join("data")
        .join("svg")
        .join("sample.svg");
    let showcase_path = root
        .join("gmark-docs")
        .join("markdown")
        .join("00-rendering-showcase.md");

    // 1) The syntax layer distinguishes no explicit width from explicit {width=60%}.
    let unscaled = parse_standalone_image(
        "![Gmark 图标](../../assets/icon/gmark-icon-256.png \"Gmark icon\")",
    )
    .expect("unscaled image must parse");
    assert!(!unscaled.has_explicit_width);
    let scaled = parse_standalone_image(
        "![Gmark SVG 渲染样本](../data/svg/sample.svg \"本地 SVG 图片\"){width=60%}",
    )
    .expect("scaled SVG image must parse");
    assert!(scaled.has_explicit_width);
    assert_eq!(scaled.width_percent, 60);

    // 2) The decode layer preserves intrinsic logical size (PNG 256x256; SVG HiDPI rasterization still keeps viewBox logical size) and the transparency flag.
    let decoded_icon = decode_local_image(&icon_path, (1024, 1024)).expect("decode icon png");
    assert_eq!(decoded_icon.intrinsic_logical_size(), Some((256, 256)));
    assert!(decoded_icon.has_transparency());
    assert_eq!(
        natural_image_frame_width_px(false, decoded_icon.intrinsic_logical_size(), 420.0),
        Some(256.0)
    );
    assert_eq!(
        natural_image_frame_width_px(true, decoded_icon.intrinsic_logical_size(), 420.0),
        None
    );

    let decoded_svg = decode_local_svg(&svg_path, (1440, 560)).expect("decode sample svg");
    assert_eq!(decoded_svg.intrinsic_logical_size(), Some((720, 280)));
    assert!(decoded_svg.has_transparency());

    // 3) In the real GPUI view: the widthless 256px icon stays strictly at 256px (not stretched to column width) with the transparent checkerboard backing.
    let icon_abs = icon_path.to_string_lossy().replace('\\', "/");
    let icon_md = format!("![Gmark 图标]({icon_abs} \"Gmark icon\")\n");
    let (_dir, _view, vcx) = open_markdown_view_in_window(&icon_md, MarkdownViewMode::Live, cx);
    vcx.run_until_parked();
    vcx.run_until_parked();

    let frame = vcx
        .debug_bounds("rendered-image-frame")
        .expect("unscaled image frame must render");
    assert!(
        f32::from(frame.size.width) <= 256.5 && f32::from(frame.size.width) >= 255.0,
        "256px unscaled icon must render at natural ~256px width, not stretched; got {:?}",
        frame.size.width
    );
    assert!(
        vcx.debug_bounds("media-transparency-backdrop").is_some(),
        "transparent PNG icon must keep 12px checkerboard backdrop"
    );

    // 3b) An explicit `{width=60%}` SVG must render at the explicit column-width ratio (rather than ignoring width), and keeps the transparent checkerboard backing.
    let svg_abs = svg_path.to_string_lossy().replace('\\', "/");
    let svg_md = format!("![Gmark SVG]({svg_abs} \"本地 SVG 图片\"){{width=60%}}\n");
    let (_svg_dir, _svg_view, svg_vcx) =
        open_markdown_view_in_window(&svg_md, MarkdownViewMode::Live, cx);
    svg_vcx.run_until_parked();
    svg_vcx.run_until_parked();

    let svg_frame = svg_vcx
        .debug_bounds("rendered-image-frame")
        .expect("explicit width SVG frame must render");
    let svg_container = svg_vcx
        .debug_bounds("rendered-image-content")
        .expect("explicit width SVG container must render");
    let expected_svg_w = f32::from(svg_container.size.width) * 0.6;
    assert!(
        (f32::from(svg_frame.size.width) - expected_svg_w).abs() < 2.0,
        "explicit {{width=60%}} SVG frame ({:?}) must match 60% of column ({expected_svg_w})",
        svg_frame.size.width
    );
    assert!(
        svg_vcx
            .debug_bounds("media-transparency-backdrop")
            .is_some(),
        "transparent SVG must keep 12px checkerboard backdrop"
    );

    // 4) Projecting the full text of the real rendering showcase `00-rendering-showcase.md` must not lose any quote, Callout, or footnote.
    let (showcase_view, showcase_vcx) =
        open_markdown_path_in_window(showcase_path, MarkdownViewMode::Live, cx);
    showcase_vcx.run_until_parked();

    showcase_vcx.read(|cx| {
        let view_ref = showcase_view.read(cx);
        let visible = view_ref.tree().visible_blocks();
        assert!(
            visible.iter().any(|v| {
                let b = v.entity.read(cx);
                b.kind() == BlockKind::Quote && b.display_text().contains("好的渲染样板既展示能力")
            }),
            "00-rendering-showcase.md section 4 quote must be present"
        );
        assert_eq!(view_ref.footnote_registry().ordinal("gmark"), Some(1));
        for variant in [
            CalloutVariant::Note,
            CalloutVariant::Tip,
            CalloutVariant::Important,
            CalloutVariant::Warning,
            CalloutVariant::Caution,
        ] {
            assert!(
                visible
                    .iter()
                    .any(|v| v.entity.read(cx).kind() == BlockKind::Callout(variant)),
                "00-rendering-showcase.md must project callout {:?}",
                variant
            );
        }
    });
}
