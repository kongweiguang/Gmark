// @author kongweiguang

//! 440px 宽幅双模同屏公式浮动面板：顶栏模式标签 + 完成/关闭、4 分类定高符号栏与常驻 LaTeX 源码框。

use std::collections::HashMap;

use super::math::{MATH_PALETTE_CONTROL_RADIUS, math_palette_radius};
use super::*;
use crate::blocks::runtime::math_edit_source::{MathPaletteDrag, MathPaletteDragPreview};
use gmark_math_edit::{MathDelimiterPair, MathEditCommand};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use uuid::Uuid;

const CLOSE_ICON: &str = "icon/ui/close.svg";

/// 4 分类紧凑符号栏页签（固定 2 行 × 8 列，切换页签面板高度恒定零跳动）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MathToolbarTab {
    #[default]
    Common,
    Greek,
    Relations,
    Matrix,
}

#[derive(Default)]
pub(crate) struct MathToolbarTabStore {
    tabs: HashMap<Uuid, MathToolbarTab>,
}

impl Global for MathToolbarTabStore {}

impl MathToolbarTabStore {
    fn get(block_id: Uuid, cx: &App) -> MathToolbarTab {
        cx.try_global::<Self>()
            .and_then(|store| store.tabs.get(&block_id).copied())
            .unwrap_or_default()
    }

    fn set(block_id: Uuid, tab: MathToolbarTab, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>().tabs.insert(block_id, tab);
    }

    pub(crate) fn remove_block(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().tabs.remove(&block_id);
        }
    }
}

struct PaletteEntry {
    key: &'static str,
    glyph: &'static str,
    command: MathEditCommand,
    latex_template: &'static str,
}

fn palette_items(tab: MathToolbarTab) -> Vec<PaletteEntry> {
    let item = |key, glyph, command, latex_template| PaletteEntry {
        key,
        glyph,
        command,
        latex_template,
    };
    match tab {
        MathToolbarTab::Common => vec![
            item(
                "fraction",
                "x/y",
                MathEditCommand::InsertFraction,
                r"\frac{}{}",
            ),
            item("sqrt", "√", MathEditCommand::InsertSquareRoot, r"\sqrt{}"),
            item(
                "nth_root",
                "ⁿ√",
                MathEditCommand::InsertNthRoot,
                r"\sqrt[]{}",
            ),
            item(
                "superscript",
                "x²",
                MathEditCommand::InsertSuperscript,
                "^{}",
            ),
            item("subscript", "x₂", MathEditCommand::InsertSubscript, "_{}"),
            item(
                "paren",
                "()",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Parentheses),
                r"\left( {} \right)",
            ),
            item(
                "bracket",
                "[]",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Brackets),
                r"\left[ {} \right]",
            ),
            item(
                "brace",
                "{}",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Braces),
                r"\left\{ {} \right\}",
            ),
            item(
                "abs",
                "|x|",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::AbsoluteValue),
                r"\left| {} \right|",
            ),
            item(
                "norm",
                "‖x‖",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Norm),
                r"\left\| {} \right\|",
            ),
            item(
                "integral",
                "∫",
                MathEditCommand::InsertOperatorWithLimits("int".into()),
                r"\int_{}^{} ",
            ),
            item(
                "sum",
                "∑",
                MathEditCommand::InsertOperatorWithLimits("sum".into()),
                r"\sum_{}^{} ",
            ),
            item(
                "product",
                "∏",
                MathEditCommand::InsertOperatorWithLimits("prod".into()),
                r"\prod_{}^{} ",
            ),
            item(
                "limit",
                "lim",
                MathEditCommand::InsertText(r"\lim_{}".into()),
                r"\lim_{}",
            ),
            item(
                "text_mode",
                "T",
                MathEditCommand::InsertTextMode,
                r"\text{}",
            ),
            item(
                "overline",
                "x̄",
                MathEditCommand::InsertText(r"\overline{}".into()),
                r"\overline{}",
            ),
        ],
        MathToolbarTab::Greek => vec![
            item(
                "alpha",
                "α",
                MathEditCommand::InsertText(r"\alpha".into()),
                r"\alpha ",
            ),
            item(
                "beta",
                "β",
                MathEditCommand::InsertText(r"\beta".into()),
                r"\beta ",
            ),
            item(
                "gamma",
                "γ",
                MathEditCommand::InsertText(r"\gamma".into()),
                r"\gamma ",
            ),
            item(
                "delta",
                "δ",
                MathEditCommand::InsertText(r"\delta".into()),
                r"\delta ",
            ),
            item(
                "epsilon",
                "ε",
                MathEditCommand::InsertText(r"\epsilon".into()),
                r"\epsilon ",
            ),
            item(
                "theta",
                "θ",
                MathEditCommand::InsertText(r"\theta".into()),
                r"\theta ",
            ),
            item(
                "lambda",
                "λ",
                MathEditCommand::InsertText(r"\lambda".into()),
                r"\lambda ",
            ),
            item(
                "mu",
                "μ",
                MathEditCommand::InsertText(r"\mu".into()),
                r"\mu ",
            ),
            item(
                "pi",
                "π",
                MathEditCommand::InsertText(r"\pi".into()),
                r"\pi ",
            ),
            item(
                "rho",
                "ρ",
                MathEditCommand::InsertText(r"\rho".into()),
                r"\rho ",
            ),
            item(
                "sigma",
                "σ",
                MathEditCommand::InsertText(r"\sigma".into()),
                r"\sigma ",
            ),
            item(
                "phi",
                "φ",
                MathEditCommand::InsertText(r"\phi".into()),
                r"\phi ",
            ),
            item(
                "omega",
                "ω",
                MathEditCommand::InsertText(r"\omega".into()),
                r"\omega ",
            ),
            item(
                "uppercase_delta",
                "Δ",
                MathEditCommand::InsertText(r"\Delta".into()),
                r"\Delta ",
            ),
            item(
                "uppercase_sigma",
                "Σ",
                MathEditCommand::InsertText(r"\Sigma".into()),
                r"\Sigma ",
            ),
            item(
                "uppercase_omega",
                "Ω",
                MathEditCommand::InsertText(r"\Omega".into()),
                r"\Omega ",
            ),
        ],
        MathToolbarTab::Relations => vec![
            item(
                "less_or_equal",
                "≤",
                MathEditCommand::InsertText(r"\le".into()),
                r"\le ",
            ),
            item(
                "greater_or_equal",
                "≥",
                MathEditCommand::InsertText(r"\ge".into()),
                r"\ge ",
            ),
            item(
                "not_equal",
                "≠",
                MathEditCommand::InsertText(r"\ne".into()),
                r"\ne ",
            ),
            item(
                "approximately",
                "≈",
                MathEditCommand::InsertText(r"\approx".into()),
                r"\approx ",
            ),
            item(
                "equiv",
                "≡",
                MathEditCommand::InsertText(r"\equiv".into()),
                r"\equiv ",
            ),
            item(
                "plus_minus",
                "±",
                MathEditCommand::InsertText(r"\pm".into()),
                r"\pm ",
            ),
            item(
                "times",
                "×",
                MathEditCommand::InsertText(r"\times".into()),
                r"\times ",
            ),
            item(
                "divide",
                "÷",
                MathEditCommand::InsertText(r"\div".into()),
                r"\div ",
            ),
            item(
                "dot",
                "·",
                MathEditCommand::InsertText(r"\cdot".into()),
                r"\cdot ",
            ),
            item(
                "right_arrow",
                "→",
                MathEditCommand::InsertText(r"\to".into()),
                r"\to ",
            ),
            item(
                "implies",
                "⇒",
                MathEditCommand::InsertText(r"\Rightarrow".into()),
                r"\Rightarrow ",
            ),
            item(
                "iff",
                "⇔",
                MathEditCommand::InsertText(r"\Leftrightarrow".into()),
                r"\Leftrightarrow ",
            ),
            item(
                "infinity",
                "∞",
                MathEditCommand::InsertText(r"\infty".into()),
                r"\infty ",
            ),
            item(
                "partial",
                "∂",
                MathEditCommand::InsertText(r"\partial".into()),
                r"\partial ",
            ),
            item(
                "nabla",
                "∇",
                MathEditCommand::InsertText(r"\nabla".into()),
                r"\nabla ",
            ),
            item(
                "member",
                "∈",
                MathEditCommand::InsertText(r"\in".into()),
                r"\in ",
            ),
        ],
        MathToolbarTab::Matrix => vec![
            item(
                "matrix",
                "2×2",
                MathEditCommand::InsertMatrix {
                    rows: 2,
                    columns: 2,
                },
                r"\begin{pmatrix} {} & \\ & \end{pmatrix}",
            ),
            item(
                "matrix_3x3",
                "3×3",
                MathEditCommand::InsertMatrix {
                    rows: 3,
                    columns: 3,
                },
                r"\begin{pmatrix} {} & & \\ & & \\ & & \end{pmatrix}",
            ),
            item(
                "bmatrix",
                "[M]",
                MathEditCommand::InsertText(r"\begin{bmatrix} a & b \\ c & d \end{bmatrix}".into()),
                r"\begin{bmatrix} {} & \\ & \end{bmatrix}",
            ),
            item(
                "vmatrix",
                "|M|",
                MathEditCommand::InsertText(r"\begin{vmatrix} a & b \\ c & d \end{vmatrix}".into()),
                r"\begin{vmatrix} {} & \\ & \end{vmatrix}",
            ),
            item(
                "cases",
                "{⋮",
                MathEditCommand::InsertCases { rows: 2 },
                r"\begin{cases} {} \\ \end{cases}",
            ),
            item(
                "aligned",
                "=⋮",
                MathEditCommand::InsertAligned {
                    rows: 2,
                    columns: 2,
                },
                r"\begin{aligned} {} &= \\ &= \end{aligned}",
            ),
            item(
                "col_vec",
                "⋮",
                MathEditCommand::InsertMatrix {
                    rows: 2,
                    columns: 1,
                },
                r"\begin{pmatrix} {} \\ \end{pmatrix}",
            ),
            item(
                "row_vec",
                "⋯",
                MathEditCommand::InsertMatrix {
                    rows: 1,
                    columns: 2,
                },
                r"\begin{pmatrix} {} & \end{pmatrix}",
            ),
            item(
                "angle",
                "⟨⟩",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Angle),
                r"\langle {} \rangle",
            ),
            item(
                "floor",
                "⌊⌋",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Floor),
                r"\lfloor {} \rfloor",
            ),
            item(
                "ceil",
                "⌈⌉",
                MathEditCommand::InsertDelimiter(MathDelimiterPair::Ceil),
                r"\lceil {} \rceil",
            ),
            item(
                "vec",
                "v⃗",
                MathEditCommand::InsertText(r"\vec{}".into()),
                r"\vec{}",
            ),
            item(
                "hat",
                "x̂",
                MathEditCommand::InsertText(r"\hat{}".into()),
                r"\hat{}",
            ),
            item(
                "mathbb_r",
                "ℝ",
                MathEditCommand::InsertText(r"\mathbb{R}".into()),
                r"\mathbb{R}",
            ),
            item(
                "binom",
                "Cⁿₖ",
                MathEditCommand::InsertText(r"\binom{}{}".into()),
                r"\binom{}{}",
            ),
            item(
                "quad",
                "␣",
                MathEditCommand::InsertText(r"\quad ".into()),
                r"\quad ",
            ),
        ],
    }
}

impl Block {
    /// 渲染 440px 宽幅双模同屏公式面板：始终同时保留 2D 图形与 LaTeX 源码输入。
    pub(super) fn render_math_structure_toolbar(
        &self,
        theme: &Theme,
        panel_width: f32,
        palette_offset: Point<Pixels>,
        inline_stage: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        let zh = crate::i18n::is_chinese(cx);
        let block = cx.entity().downgrade();
        let block_id = self.record.id;
        let active_tab = MathToolbarTabStore::get(block_id, cx);
        let structured = self.math_edit_session.is_some();

        let mode_label = if structured {
            if zh {
                "2D 图形 · LaTeX"
            } else {
                "2D Visual · LaTeX"
            }
        } else if zh {
            "LaTeX 源码模式"
        } else {
            "LaTeX Source"
        };
        let done_label = if zh { "完成" } else { "Done" };
        let done_block = block.clone();
        let close_block = block.clone();
        let drag_target = block.clone();

        let header = div()
            .id("math-palette-drag-handle")
            .debug_selector(|| "math-palette-drag-handle".to_owned())
            .w_full()
            .h(px(26.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .rounded(px(MATH_PALETTE_CONTROL_RADIUS))
            .bg(palette.control_surface.opacity(0.65))
            .cursor_pointer()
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_tertiary)
                            .child("⠿"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "math-palette-mode-badge".to_owned())
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(if structured {
                                palette.accent_soft
                            } else {
                                palette.control_surface
                            })
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if structured {
                                palette.accent
                            } else {
                                palette.text_secondary
                            })
                            .child(mode_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("math-palette-done")
                            .debug_selector(|| "math-palette-done".to_owned())
                            .h(px(20.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(999.0))
                            .bg(palette.accent)
                            .hover(|this| this.opacity(0.9))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_inverse)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_event, window, cx| {
                                cx.stop_propagation();
                                let _ = done_block.update(cx, |block, cx| {
                                    block.exit_math_edit(window, cx);
                                });
                            })
                            .child(done_label),
                    )
                    .child(
                        div()
                            .id("math-palette-close")
                            .debug_selector(|| "math-palette-close".to_owned())
                            .size(px(20.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .hover(|this| this.bg(palette.control_hover))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_event, window, cx| {
                                cx.stop_propagation();
                                let _ = close_block.update(cx, |block, cx| {
                                    block.exit_math_edit(window, cx);
                                });
                            })
                            .child(
                                svg()
                                    .path(CLOSE_ICON)
                                    .size(px(11.0))
                                    .text_color(palette.text_secondary),
                            ),
                    ),
            );

        let tabs_spec = [
            (
                "math-palette-symbols",
                if zh { "常用结构" } else { "Common" },
                MathToolbarTab::Common,
            ),
            (
                "math-palette-greek",
                if zh { "希腊字母" } else { "Greek" },
                MathToolbarTab::Greek,
            ),
            (
                "math-palette-relations",
                if zh { "关系运算" } else { "Relations" },
                MathToolbarTab::Relations,
            ),
            (
                "math-palette-structures",
                if zh { "矩阵对齐" } else { "Matrix" },
                MathToolbarTab::Matrix,
            ),
        ];
        let tab_bar = div()
            .w_full()
            .flex()
            .gap(px(4.0))
            .children(tabs_spec.into_iter().map(|(id, label, target_tab)| {
                let click_block = block.clone();
                let active = active_tab == target_tab;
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
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.accent
                    } else {
                        palette.text_secondary
                    })
                    .bg(if active {
                        palette.accent_soft
                    } else {
                        palette.control_surface.opacity(0.45)
                    })
                    .hover(|this| this.bg(palette.control_hover))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                        cx.stop_propagation();
                        MathToolbarTabStore::set(block_id, target_tab, cx);
                        let _ = click_block.update(cx, |_block, cx| cx.notify());
                    })
                    .child(label)
            }));

        let items = palette_items(active_tab);
        let rows = items.chunks(8).map(|row| {
            let buttons = row.iter().map(|entry| {
                let target = block.clone();
                let command = entry.command.clone();
                let template = entry.latex_template;
                let key = entry.key;
                let tooltip = strings.math_palette_text(key);
                let element_id = SharedString::from(format!("math-palette-item-{key}"));
                div()
                    .id(element_id)
                    .debug_selector(move || format!("math-palette-item-{key}"))
                    .h(px(30.0))
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(MATH_PALETTE_CONTROL_RADIUS))
                    .border_1()
                    .border_color(palette.border_subtle.opacity(0.75))
                    .bg(palette.control_surface)
                    .hover(|this| {
                        this.bg(palette.control_hover)
                            .border_color(palette.focus_ring)
                    })
                    .active(|this| this.bg(palette.control_pressed))
                    .text_color(palette.text_primary)
                    .text_size(px(13.5))
                    .cursor_pointer()
                    .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_event, window, cx| {
                        let command = command.clone();
                        let _ = target.update(cx, |block, cx| {
                            let use_source_template = block.math_edit_session.is_none()
                                || block.math_source_focus_handle.is_focused(window);
                            if use_source_template {
                                block.insert_math_source_template(template, cx);
                            } else {
                                block.request_ime_interaction(
                                    crate::blocks::BlockImeInteraction::MathPaletteCommand(command),
                                    window,
                                    cx,
                                );
                            }
                        });
                        cx.stop_propagation();
                    })
                    .child(entry.glyph)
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
            .gap(px(6.0))
            .rounded(px(panel_radius))
            .overflow_hidden()
            .border_1()
            .border_color(material.border)
            .bg(material.background)
            .child(header)
            .children(inline_stage)
            .child(tab_bar)
            .child(div().w_full().flex().flex_col().gap(px(4.0)).children(rows))
            .child(self.render_math_source_editor(theme, cx));

        div()
            .id("math-structure-toolbar")
            .debug_selector(|| "math-structure-toolbar".to_owned())
            .w(px(panel_width))
            .relative()
            .left(palette_offset.x)
            .top(palette_offset.y)
            .flex()
            .flex_col()
            .items_center()
            .shadow(vec![BoxShadow {
                color: material.shadow,
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(24.0),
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
