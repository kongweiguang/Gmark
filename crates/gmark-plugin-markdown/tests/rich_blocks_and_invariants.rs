// @author kongweiguang

//! 富文本块关键不变量测试：标题左侧 gutter 对齐、Live 公式二维+源码双编辑、
//! 选中浮动栏 `gmark-ui::TextInput` 链接编辑与安全 HTML 渲染/降级回退。

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use gmark_document::Revision;
use gmark_math_edit::MathEditCommand;
use gmark_plugin_markdown::{
    Block, BlockEvent, BlockKind, BlockRecord, InlineTextTree, MarkdownEditorSettings,
    MathEditSession, SharedRenderAssetManager, UndoCaptureKind,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gpui::{
    App, AppContext, Context, Entity, EntityInputHandler, IntoElement, ParentElement, Render,
    Styled, TestAppContext, Window, div, px,
};

struct BlockStackHarness {
    blocks: Vec<Entity<Block>>,
}

impl Render for BlockStackHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(760.0))
            .px(px(64.0))
            .py(px(24.0))
            .flex()
            .flex_col()
            .children(self.blocks.iter().cloned())
    }
}

fn init_markdown_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
}

/// 标题折叠控件必须占用内容列左侧 gutter，不参与标题宽度计算、不改变标题/正文对齐锚点、不另占文档行。
#[gpui::test]
async fn heading_fold_control_stays_in_left_gutter_and_preserves_alignment(
    cx: &mut TestAppContext,
) {
    cx.update(init_markdown_test_globals);

    let (heading, paragraph) = cx.update(|cx| {
        let heading = cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Heading { level: 1 },
                    InlineTextTree::plain("架构基线标题"),
                ),
            );
            block.presentation_fold_key = Some("heading:1:架构基线标题:0".into());
            block.presentation_fold_heading = true;
            block
        });
        let paragraph = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("正文对齐锚点")));
        (heading, paragraph)
    });

    let (_harness, vcx) = cx.add_window_view(|_window, _cx| BlockStackHarness {
        blocks: vec![heading.clone(), paragraph.clone()],
    });
    vcx.run_until_parked();

    let slot_with_fold = vcx
        .debug_bounds("heading-fold-slot")
        .expect("heading with fold key must render left-gutter fold slot");
    let title_with_fold = vcx
        .debug_bounds("heading-fold-title")
        .expect("heading title wrapper must render");
    let (heading_text_left, paragraph_text_left) = vcx.read(|cx| {
        let heading_bounds = heading
            .read(cx)
            .last_bounds
            .expect("heading text bounds must be painted");
        let paragraph_bounds = paragraph
            .read(cx)
            .last_bounds
            .expect("paragraph text bounds must be painted");
        (heading_bounds.left(), paragraph_bounds.left())
    });

    // 1) 折叠控件严格落在标题左侧 gutter，不侵占标题宽度。
    assert!(
        slot_with_fold.right() <= title_with_fold.left(),
        "fold slot right ({:?}) must stay left of title ({:?})",
        slot_with_fold.right(),
        title_with_fold.left()
    );
    // 2) 折叠控件与标题处于同一行区间，不另占文档行。
    assert!(
        slot_with_fold.top() >= title_with_fold.top() - px(1.0)
            && slot_with_fold.bottom() <= title_with_fold.bottom() + px(1.0),
        "fold slot ({:?}..{:?}) must stay vertically inside heading line ({:?}..{:?})",
        slot_with_fold.top(),
        slot_with_fold.bottom(),
        title_with_fold.top(),
        title_with_fold.bottom()
    );
    // 3) 标题文本与正文左对齐锚点完全一致。
    assert!(
        (f32::from(heading_text_left) - f32::from(paragraph_text_left)).abs() < 0.5,
        "heading left ({:?}) must align with paragraph left ({:?})",
        heading_text_left,
        paragraph_text_left
    );

    // 移除折叠控件后，标题左锚点与宽度不得发生漂移。
    heading.update(vcx, |block, cx| {
        block.presentation_fold_key = None;
        cx.notify();
    });
    vcx.run_until_parked();

    assert!(vcx.debug_bounds("heading-fold-slot").is_none());
    let title_without_fold = vcx
        .debug_bounds("heading-fold-title")
        .expect("heading title wrapper must still render");

    assert!(
        (f32::from(title_with_fold.left()) - f32::from(title_without_fold.left())).abs() < 0.5,
        "toggling fold control must not shift heading left anchor"
    );
    assert!(
        (f32::from(title_with_fold.size.width) - f32::from(title_without_fold.size.width)).abs()
            < 0.5,
        "toggling fold control must not change heading width"
    );
}

/// Live 公式编辑必须同时保留位于公式浮动面板内的二维图形输入与 LaTeX 源码输入，并保持双向同步。
#[gpui::test]
async fn live_math_editor_keeps_2d_structure_and_latex_source_inputs_together(
    cx: &mut TestAppContext,
) {
    cx.update(init_markdown_test_globals);

    let math_block = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::MathBlock,
                    InlineTextTree::plain("$$\n\\frac{a}{b}\n$$"),
                ),
            )
        })
    });

    let (_harness, vcx) = cx.add_window_view(|window, cx| {
        math_block.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            block.sync_math_edit_focus(true, window, cx);
        });
        BlockStackHarness {
            blocks: vec![math_block.clone()],
        }
    });
    vcx.run_until_parked();

    assert!(
        vcx.debug_bounds("math-visual-editor").is_some(),
        "2D graphical math editor must be rendered in floating palette"
    );
    assert!(
        vcx.debug_bounds("math-structure-toolbar").is_some(),
        "2D structure toolbar must be rendered in floating palette"
    );
    assert!(
        vcx.debug_bounds("math-source-editor").is_some(),
        "LaTeX source input must stay visible alongside 2D editor"
    );
    assert_eq!(
        vcx.read(|cx| math_block.read(cx).math_source_text()),
        "\\frac{a}{b}"
    );

    // 1) 通过 LaTeX 源码输入框编辑，块源码保持 `$$...$$` 边界并同步更新。
    math_block.update(vcx, |block, cx| {
        let len = block.math_source_text().len();
        assert!(block.replace_math_source_text_in_range(
            0..len,
            "\\frac{x+1}{y}",
            None,
            false,
            UndoCaptureKind::NonCoalescible,
            cx,
        ));
        assert_eq!(block.math_source_text(), "\\frac{x+1}{y}");
        assert!(block.display_text().starts_with("$$"));
        assert!(block.display_text().ends_with("$$"));
    });

    // 2) 通过二维结构会话（gmark-math-edit）直接插入结构，生成合法源码替换并保留 `$$...$$` 分隔符。
    let rev = Revision::from_u64(1);
    let raw_before = "$$\n\\frac{x+1}{y}\n$$";
    let mut session =
        MathEditSession::begin(raw_before, rev).expect("supported LaTeX must open 2D session");
    session
        .execute(MathEditCommand::InsertText("+z".to_owned()))
        .expect("2D edit command must succeed");
    let edit = session
        .source_edit(rev, raw_before)
        .expect("source_edit must succeed for current revision");
    let mut updated_raw = raw_before.to_owned();
    updated_raw.replace_range(edit.range, &edit.replacement);
    assert!(updated_raw.contains("+z"));
    assert!(updated_raw.starts_with("$$"));
    assert!(updated_raw.ends_with("$$"));

    // 3) 不支持的 LaTeX 结构不可被二维编辑器破坏性改写，必须返回错误并回退源码输入。
    let unsupported = MathEditSession::begin(
        "$$\n\\begin{tikzcd} A \\arrow[r] & B \\end{tikzcd}\n$$",
        rev,
    );
    assert!(unsupported.is_err());
}

/// 选中浮动栏链接 URL 输入复用 `gmark-ui::TextInput`，支持提交、清除与只读保护。
#[gpui::test]
async fn selection_toolbar_link_input_uses_gmark_ui_text_input_and_respects_read_only(
    cx: &mut TestAppContext,
) {
    cx.update(init_markdown_test_globals);
    let cx = cx.add_empty_window();

    let block = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("alpha beta")));
    let input = cx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.selected_range = 0..5;
            block.open_selection_link_editor(window, cx);
        });
        block
            .read(cx)
            .selection_toolbar_link_input()
            .cloned()
            .expect("opening link editor must create gmark_ui::TextInput")
    });

    cx.update(|window, cx| {
        input.update(cx, |input, input_cx| {
            <gmark_ui::TextInput as EntityInputHandler>::replace_text_in_range(
                input,
                None,
                "https://example.org",
                window,
                input_cx,
            );
        });
        assert_eq!(input.read(cx).text(), "https://example.org");

        block.update(cx, |block, cx| {
            block.commit_selection_link_editor(false, window, cx);
        });

        let block_ref = block.read(cx);
        assert_eq!(
            block_ref.record.title.serialize_markdown(),
            "[alpha](https://example.org) beta"
        );
        assert!(block_ref.selection_toolbar_link_input().is_none());
    });

    // 清除链接。
    cx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.selected_range = 0..5;
            block.open_selection_link_editor(window, cx);
            block.commit_selection_link_editor(true, window, cx);
        });
        assert_eq!(
            block.read(cx).record.title.serialize_markdown(),
            "alpha beta"
        );
    });

    // 只读态禁止创建链接输入框，也不得触发任何修改事件。
    let changes = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&changes);
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&block, move |_, event: &BlockEvent, _| {
            if matches!(event, BlockEvent::Changed | BlockEvent::PrepareUndo { .. }) {
                observed.fetch_add(1, Ordering::Relaxed);
            }
        })
    });
    cx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.set_read_only(true);
            block.selected_range = 0..5;
            block.open_selection_link_editor(window, cx);
            assert!(block.selection_toolbar_link_input().is_none());
        });
    });
    assert_eq!(changes.load(Ordering::Relaxed), 0);
}

/// 安全 HTML 块在启用 `native-html-render` 时走原生语义树投影，关闭特性（`--no-default-features`）时干净回退源码显示。
#[gpui::test]
async fn safe_html_block_renders_native_surface_or_falls_back_to_source(cx: &mut TestAppContext) {
    cx.update(init_markdown_test_globals);

    let html_source = "<details open><summary>概要</summary><p>安全内容</p></details>";
    let html_block = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(BlockKind::HtmlBlock, InlineTextTree::plain(html_source)),
            )
        })
    });

    let (_harness, vcx) = cx.add_window_view(|_window, _cx| BlockStackHarness {
        blocks: vec![html_block.clone()],
    });
    vcx.run_until_parked();

    #[cfg(feature = "native-html-render")]
    {
        assert!(
            vcx.debug_bounds("rendered-html-surface").is_some(),
            "native-html-render feature must render native HTML surface"
        );
    }
    #[cfg(not(feature = "native-html-render"))]
    {
        assert!(
            vcx.debug_bounds("html-raw-text").is_some(),
            "without native-html-render feature, HTML block must fall back to raw source"
        );
        assert!(vcx.debug_bounds("rendered-html-surface").is_none());
    }
}

/// 回归验证 `gpui-pre 0.3.14` / Taffy 0.15.1 与 1.0x/1.5x/2.0x HiDPI 下，行内数学公式
/// 按 `max_height` 等比计算逻辑宽高后布局框紧贴绘制图元，不再在公式右侧出现多余空白。
#[gpui::test]
async fn inline_math_logical_width_matches_painted_bounds_across_hidpi_scales(
    cx: &mut TestAppContext,
) {
    cx.update(init_markdown_test_globals);
    let base_font = cx.update(|cx| {
        cx.global::<ThemeManager>()
            .current_arc()
            .typography
            .text_size
    });
    let math_size = gmark_plugin_markdown::inline_math_font_size(base_font);
    let max_h = math_size * 1.65;

    for formula in [
        r"E = mc^2",
        r"S = \pi r^2",
        r"y = \beta_0 + \beta_1 x + \varepsilon",
    ] {
        let rendered =
            gmark_plugin_markdown::render_inline_math_svg(formula, gpui::black(), math_size)
                .expect("render inline math svg");
        let (nat_w, nat_h) =
            gmark_plugin_markdown::parse_svg_logical_size(&rendered.svg).expect("svg logical size");
        let (fit_w, fit_h) =
            gmark_plugin_markdown::fit_inline_math_display_size(&rendered.svg, max_h)
                .expect("fitted inline math size");
        assert!(
            fit_h <= max_h + 0.01,
            "height must clamp to max_h: {fit_h} > {max_h}"
        );
        assert!(
            ((fit_w / fit_h) - (nat_w / nat_h)).abs() < 0.01,
            "aspect ratio must stay exact for {formula}: fit=({fit_w},{fit_h}) nat=({nat_w},{nat_h})"
        );
        // 在 1.0x / 1.5x / 2.0x 缩放系数下，ObjectFit::Contain 绘入 fit 逻辑框不得留下任何水平死区。
        let layout_box = gpui::Bounds::new(
            gpui::point(gpui::px(0.0), gpui::px(0.0)),
            gpui::size(gpui::px(fit_w), gpui::px(fit_h)),
        );
        for scale in [1.0_f32, 1.5, 2.0] {
            let device_size = gpui::size(
                gpui::DevicePixels((nat_w * scale * 2.0).round() as i32),
                gpui::DevicePixels((nat_h * scale * 2.0).round() as i32),
            );
            let painted = gpui::ObjectFit::Contain.get_bounds(layout_box, device_size);
            let right_gap = f32::from(layout_box.right() - painted.right());
            let left_gap = f32::from(painted.left() - layout_box.left());
            assert!(
                right_gap.abs() < 1.0 && left_gap.abs() < 1.0,
                "scale={scale} {formula} left dead gap: left={left_gap}, right={right_gap}"
            );
        }
    }

    // 真实 GPUI 渲染：长行内公式布局宽必须等于等比限幅宽（绝不退化为未缩放的 ~190px 自然宽）。
    let long_formula = r"y = \beta_0 + \beta_1 x + \varepsilon";
    let rendered =
        gmark_plugin_markdown::render_inline_math_svg(long_formula, gpui::black(), math_size)
            .expect("render long inline math");
    let (nat_w, nat_h) =
        gmark_plugin_markdown::parse_svg_logical_size(&rendered.svg).expect("natural size");
    let (expected_w, expected_h) =
        gmark_plugin_markdown::fit_inline_math_display_size(&rendered.svg, max_h)
            .expect("fitted size");
    assert!(
        nat_h > max_h && nat_w - expected_w > 20.0,
        "regression fixture must exercise max_height clamp (nat=({nat_w},{nat_h}), fit=({expected_w},{expected_h}))"
    );

    let paragraph = cx.update(|cx| {
        cx.new(|cx| {
            Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown(&format!("和 ${long_formula}$。")),
                ),
            )
        })
    });
    let (_harness, vcx) = cx.add_window_view(|_, _| BlockStackHarness {
        blocks: vec![paragraph.clone()],
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let target = vcx
        .debug_bounds("inline-math-editor-target")
        .expect("inline math target bounds");
    assert!(
        (f32::from(target.size.width) - expected_w).abs() <= 1.5,
        "inline math target width ({:?}) must match fitted width ({expected_w}), not unscaled ({nat_w})",
        target.size.width
    );
}
