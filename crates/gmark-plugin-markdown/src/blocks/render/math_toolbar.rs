// @author kongweiguang

//! Live 公式浮动面板中的二维结构/符号工具栏与源码同步控件。

use super::math::{MATH_PALETTE_CONTROL_RADIUS, math_palette_radius};
use super::*;
use crate::blocks::MathPalettePage;
use crate::blocks::runtime::math_edit_source::{MathPaletteDrag, MathPaletteDragPreview};
use gmark_ui::visual_preferences::VisualPreferencesManager;

impl Block {
    /// Toolbar commands retain the source input's IME owner until its terminal event before focusing the diagram.
    pub(super) fn render_math_structure_toolbar(
        &self,
        theme: &Theme,
        palette_offset: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gmark_math_edit::{MathDelimiterPair, MathEditCommand};

        let palette = &theme.colors.workbench;
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let material = palette.material(
            gmark_ui::theme::workbench::SurfaceKind::GlassStrong,
            visual_preferences,
        );
        let panel_radius = math_palette_radius(theme.dimensions.dialog_radius);
        let strings = cx.global::<I18nManager>().strings_arc();
        let block = cx.entity().downgrade();
        let drag_target = block.clone();
        let page = self.math_palette_page;
        let structured = self.math_edit_session.is_some();
        let items: Vec<(&'static str, &'static str, MathEditCommand)> = match page {
            MathPalettePage::Symbols => vec![
                ("fraction", "x/y", MathEditCommand::InsertFraction),
                ("sqrt", "√", MathEditCommand::InsertSquareRoot),
                ("nth_root", "ⁿ√", MathEditCommand::InsertNthRoot),
                (
                    "matrix",
                    "▦",
                    MathEditCommand::InsertMatrix {
                        rows: 2,
                        columns: 2,
                    },
                ),
                (
                    "paren",
                    "()",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Parentheses),
                ),
                (
                    "bracket",
                    "[]",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Brackets),
                ),
                (
                    "brace",
                    "{}",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Braces),
                ),
                (
                    "abs",
                    "||",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::AbsoluteValue),
                ),
                (
                    "norm",
                    "‖‖",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Norm),
                ),
                (
                    "angle",
                    "⟨⟩",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Angle),
                ),
                (
                    "floor",
                    "⌊⌋",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Floor),
                ),
                (
                    "ceil",
                    "⌈⌉",
                    MathEditCommand::InsertDelimiter(MathDelimiterPair::Ceil),
                ),
                (
                    "integral",
                    "∫",
                    MathEditCommand::InsertOperatorWithLimits("int".into()),
                ),
                (
                    "sum",
                    "∑",
                    MathEditCommand::InsertOperatorWithLimits("sum".into()),
                ),
                (
                    "product",
                    "∏",
                    MathEditCommand::InsertOperatorWithLimits("prod".into()),
                ),
                (
                    "infinity",
                    "∞",
                    MathEditCommand::InsertText(r"\infty".into()),
                ),
                ("pi", "π", MathEditCommand::InsertText(r"\pi".into())),
                ("theta", "θ", MathEditCommand::InsertText(r"\theta".into())),
                ("alpha", "α", MathEditCommand::InsertText(r"\alpha".into())),
                ("beta", "β", MathEditCommand::InsertText(r"\beta".into())),
                ("gamma", "γ", MathEditCommand::InsertText(r"\gamma".into())),
                ("delta", "δ", MathEditCommand::InsertText(r"\delta".into())),
                (
                    "lambda",
                    "λ",
                    MathEditCommand::InsertText(r"\lambda".into()),
                ),
                ("mu", "μ", MathEditCommand::InsertText(r"\mu".into())),
                ("sigma", "σ", MathEditCommand::InsertText(r"\sigma".into())),
                ("phi", "φ", MathEditCommand::InsertText(r"\phi".into())),
                ("omega", "ω", MathEditCommand::InsertText(r"\omega".into())),
                (
                    "uppercase_delta",
                    "Δ",
                    MathEditCommand::InsertText(r"\Delta".into()),
                ),
                (
                    "less_or_equal",
                    "≤",
                    MathEditCommand::InsertText(r"\le".into()),
                ),
                (
                    "greater_or_equal",
                    "≥",
                    MathEditCommand::InsertText(r"\ge".into()),
                ),
                ("not_equal", "≠", MathEditCommand::InsertText(r"\ne".into())),
                (
                    "approximately",
                    "≈",
                    MathEditCommand::InsertText(r"\approx".into()),
                ),
                ("times", "×", MathEditCommand::InsertText(r"\times".into())),
                ("divide", "÷", MathEditCommand::InsertText(r"\div".into())),
                ("dot", "·", MathEditCommand::InsertText(r"\cdot".into())),
                (
                    "plus_minus",
                    "±",
                    MathEditCommand::InsertText(r"\pm".into()),
                ),
                (
                    "right_arrow",
                    "→",
                    MathEditCommand::InsertText(r"\to".into()),
                ),
                (
                    "partial",
                    "∂",
                    MathEditCommand::InsertText(r"\partial".into()),
                ),
                ("nabla", "∇", MathEditCommand::InsertText(r"\nabla".into())),
                ("member", "∈", MathEditCommand::InsertText(r"\in".into())),
            ],
            MathPalettePage::Structures => vec![
                ("fraction", "x/y", MathEditCommand::InsertFraction),
                ("sqrt", "√", MathEditCommand::InsertSquareRoot),
                ("superscript", "x²", MathEditCommand::InsertSuperscript),
                ("subscript", "x₂", MathEditCommand::InsertSubscript),
                (
                    "matrix",
                    "▦",
                    MathEditCommand::InsertMatrix {
                        rows: 2,
                        columns: 2,
                    },
                ),
                ("cases", "{⋮", MathEditCommand::InsertCases { rows: 2 }),
                (
                    "aligned",
                    "=⋮",
                    MathEditCommand::InsertAligned {
                        rows: 2,
                        columns: 2,
                    },
                ),
                ("text_mode", "T", MathEditCommand::InsertTextMode),
                ("alpha", "α", MathEditCommand::InsertText(r"\alpha".into())),
                (
                    "sum",
                    "∑",
                    MathEditCommand::InsertOperatorWithLimits("sum".into()),
                ),
            ],
        };
        if page == MathPalettePage::Symbols {
            debug_assert!(
                items
                    .iter()
                    .map(|(key, _, _)| *key)
                    .eq(gmark_math_edit::MATH_SYMBOL_PALETTE_KEYS)
            );
        }

        let tab = |id: &'static str, label_key: &'static str, target_page: MathPalettePage| {
            let target = block.clone();
            let pointer_target = block.clone();
            let active = page == target_page;
            let tooltip = SharedString::from(strings.math_palette_text(label_key));
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h(px(24.0))
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(MATH_PALETTE_CONTROL_RADIUS))
                .text_size(px(11.0))
                .text_color(if active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .border_1()
                .border_color(if active {
                    palette.accent
                } else {
                    palette.border_subtle
                })
                .when(active, |this| this.bg(palette.control_pressed))
                .hover(|this| this.bg(palette.control_hover))
                .active(|this| this.bg(palette.control_pressed))
                .focus(|this| this.border_color(palette.focus_ring))
                .tab_index(0)
                .cursor_pointer()
                .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
                .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                    let _ = pointer_target.update(cx, |block, cx| {
                        block.math_palette_page = target_page;
                        cx.notify();
                    });
                    cx.stop_propagation();
                })
                .on_click(move |_event, _window, cx| {
                    let _ = target.update(cx, |block, cx| {
                        block.math_palette_page = target_page;
                        cx.notify();
                    });
                    cx.stop_propagation();
                })
                .child(SharedString::from(strings.math_palette_text(label_key)))
        };

        let rows = items.chunks(5).map(|row| {
            let buttons = row.iter().map(|(key, glyph, command)| {
                let target = block.clone();
                let command = command.clone();
                let tooltip = strings.math_palette_text(key);
                // The command key is the stable identity. Row/column are a
                // presentation detail and must not change selectors when
                // the panel density or page layout is tuned.
                let element_id = SharedString::from(format!("math-palette-item-{key}"));
                div()
                    .id(element_id)
                    .debug_selector(move || format!("math-palette-item-{key}"))
                    .size(px(32.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(MATH_PALETTE_CONTROL_RADIUS))
                    .border_1()
                    .border_color(palette.border_subtle)
                    .bg(palette.control_surface)
                    .hover(|this| {
                        this.bg(palette.control_hover)
                            .border_color(palette.focus_ring)
                    })
                    .active(|this| this.bg(palette.control_pressed))
                    .focus(|this| this.border_color(palette.focus_ring))
                    .tab_index(0)
                    .text_color(palette.text_primary)
                    .text_size(px(16.0))
                    .cursor_pointer()
                    .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
                    .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_event, window, cx| {
                        let command = command.clone();
                        let _ = target.update(cx, |block, cx| {
                            block.request_ime_interaction(
                                crate::blocks::BlockImeInteraction::MathPaletteCommand(command),
                                window,
                                cx,
                            );
                        });
                        cx.stop_propagation();
                    })
                    .child(*glyph)
            });
            div().w_full().flex().gap(px(4.0)).children(buttons)
        });

        let panel = div()
            .id("math-palette-panel")
            .w_full()
            .occlude()
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(panel_radius))
            .overflow_hidden()
            .border_1()
            .border_color(material.border)
            .bg(material.background)
            .child(
                div()
                    .id("math-palette-drag-handle")
                    .debug_selector(|| "math-palette-drag-handle".to_owned())
                    .h(px(16.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(palette.text_tertiary)
                    .text_size(px(12.0))
                    .bg(palette.control_surface)
                    .hover(|this| this.bg(palette.control_hover))
                    .active(|this| this.bg(palette.control_pressed))
                    .cursor_pointer()
                    .tooltip({
                        let tooltip = SharedString::from(strings.math_palette_text("drag_handle"));
                        move |_window, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(Self::begin_math_palette_drag),
                    )
                    .on_drag(MathPaletteDrag, |_payload, _offset, _window, cx| {
                        cx.new(|_| MathPaletteDragPreview)
                    })
                    .on_drag_move::<MathPaletteDrag>(move |event, window, cx| {
                        let _ = drag_target.update(cx, |block, cx| {
                            block.update_math_palette_drag(&event.event, window, cx);
                        });
                    })
                    .child("⠿"),
            )
            .child(self.render_math_source_editor(theme, cx));
        let panel = if structured {
            panel
                .child(div().w_full().flex().gap(px(4.0)).children([
                    tab(
                        "math-palette-symbols",
                        "symbols_tab",
                        MathPalettePage::Symbols,
                    ),
                    tab(
                        "math-palette-structures",
                        "structures_tab",
                        MathPalettePage::Structures,
                    ),
                ]))
                .children(rows)
        } else {
            panel
        };

        div()
            .id("math-structure-toolbar")
            .debug_selector(|| "math-structure-toolbar".to_owned())
            .w(px(200.0))
            .relative()
            .left(palette_offset.x)
            .top(palette_offset.y)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .shadow(vec![BoxShadow {
                color: material.shadow,
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(-6.0),
                inset: false,
            }])
            .on_mouse_move(cx.listener(Self::update_math_palette_drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::end_math_palette_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::end_math_palette_drag))
            .child(panel)
            .into_any_element()
    }
}
