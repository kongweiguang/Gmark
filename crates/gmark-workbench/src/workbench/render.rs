// @author kongweiguang

//! `Workbench` 的单轨 `PaneTree` 递归渲染与窗口级单点浮层挂载。
//!
//! 关键不变量：
//! - 单叶子与多叶子共用同一 `render_pane_node` 与 `render_pane_tab_strip`，不在 Tab 栏与正文之间增加常驻条；
//! - 渲染循环绝不向任何子 `PaneItem` 广播或改写 `view_mode`（根治 BUG-07）；
//! - `render_overlay_stack` 仅在 `Workbench` 根容器挂载一次，子窗格绝不重复渲染弹窗（根治 BUG-08）；
//! - 全部表面背景与分隔线经 `ThemeManager` + `WorkbenchThemeTokens::material(...)` 解析，零裸色。

use std::rc::Rc;

use gmark_document_core::FormatId;
use gmark_ui::{
    actions::{
        BalancePanes, CancelFormatting, CloseTab, CloseWindow, CollapseAllFolds, CollapseFold,
        DismissTransientUi, ExpandAllFolds, ExpandFold, FindInDocument, FindNext, FindPrevious,
        FocusPaneDown, FocusPaneLeft, FocusPaneRight, FocusPaneUp, FormatDocument, FormatSelection,
        GoToLine, Redo, ReplaceInDocument, SaveDocument, SaveDocumentAs, SplitDown, SplitRight,
        ToggleViewMode, Undo,
    },
    theme::{SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::ChromeSnapshot;
use crate::contracts::{DocumentCommand, DocumentOpenRequest, NoticeLevel};
use crate::overlay::{OverlayRenderCallbacks, render_overlay_stack};
use crate::pane_tree::{FocusDirection, PaneId, PaneNode, PaneSplitDirection, SplitAxis};
use crate::tabs::{PaneTabStripCallbacks, render_pane_tab_strip};

use super::Workbench;

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_tab_scroll_handles();
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let wb = &theme.colors.workbench;
        let divider_color = wb.material(SurfaceKind::Solid, visual_prefs).border;

        let chrome_snapshot = self.chrome_snapshot(cx);
        let workspace_snapshot = self.workspace_slot_snapshot(cx);
        let titlebar = self
            .chrome_slot
            .render_titlebar(&chrome_snapshot, window, cx);
        let workspace_sidebar = self
            .workspace_slot
            .render_sidebar(&workspace_snapshot, window, cx);
        let document_sidebar =
            self.chrome_slot
                .render_document_sidebar(&chrome_snapshot, window, cx);
        let status_bar = self
            .chrome_slot
            .render_status_bar(&chrome_snapshot, window, cx);

        let pane_tree_element =
            self.render_pane_node(self.pane_tree.root(), &theme, divider_color, cx);

        // 窗口级浮层单一真值：模态弹窗由 OverlayStack 统一呈现；瞬态浮层优先交由已挂载的
        // 专用视图（CommandPaletteView / QuickOpenView）单点呈现，未接管时再回退至 OverlayStack，
        // 彻底杜绝同一瞬态被绘制两套重影面板。
        let overlay_layer = if self.overlays.has_modal() {
            let overlay_callbacks = self.build_overlay_callbacks(&chrome_snapshot, cx);
            render_overlay_stack(&self.overlays, overlay_callbacks, cx)
        } else if let Some(transient) = self.overlays.transient() {
            self.chrome_slot
                .render_transient_overlay(transient, window, cx)
                .or_else(|| {
                    let overlay_callbacks = self.build_overlay_callbacks(&chrome_snapshot, cx);
                    render_overlay_stack(&self.overlays, overlay_callbacks, cx)
                })
        } else {
            None
        };

        let root = div()
            .id("gmark-workbench-root")
            .debug_selector(|| "gmark-workbench-root".to_owned())
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                let _ = this.dismiss_escape(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindInDocument, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::Find, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReplaceInDocument, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::Replace, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindNext, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::FindNext, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::FindPrevious, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::GoToLine, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveDocument, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::Save, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveDocumentAs, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::Undo, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::Redo, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::FormatDocument, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatSelection, window, cx| {
                let _ =
                    this.dispatch_document_command(DocumentCommand::FormatSelection, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CancelFormatting, window, cx| {
                let _ =
                    this.dispatch_document_command(DocumentCommand::CancelFormatting, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CollapseFold, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::CollapseFold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExpandFold, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::ExpandFold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CollapseAllFolds, window, cx| {
                let _ =
                    this.dispatch_document_command(DocumentCommand::CollapseAllFolds, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExpandAllFolds, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::ExpandAllFolds, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleViewMode, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::ToggleViewMode, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                let _ = this.split_focused(PaneSplitDirection::Right, true, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                let _ = this.split_focused(PaneSplitDirection::Down, true, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let pane_id = this.focused_pane_id();
                if let Some(tab_id) = this
                    .pane_tree
                    .pane(pane_id)
                    .and_then(|leaf| leaf.active_tab_id())
                {
                    let _ = this.request_close_tab(pane_id, tab_id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                let _ = this.request_close_window(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneLeft, window, cx| {
                let _ = this.focus_adjacent(FocusDirection::Left, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneRight, window, cx| {
                let _ = this.focus_adjacent(FocusDirection::Right, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneUp, window, cx| {
                let _ = this.focus_adjacent(FocusDirection::Up, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneDown, window, cx| {
                let _ = this.focus_adjacent(FocusDirection::Down, window, cx);
            }))
            .on_action(cx.listener(|this, _: &BalancePanes, _window, cx| {
                this.balance_panes(cx);
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_status_picker_key_down(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_drop(paths.paths().to_vec(), window, cx);
            }));

        root.when_some(titlebar, |this, element| this.child(element))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when_some(workspace_sidebar, |this, element| this.child(element))
                    .child(
                        // 必须保持 Flex 容器而非默认的 Display::Block：Taffy 0.9.0 在 Block 容器
                        // 测宽阶段会对子节点执行 `RunMode::PerformLayout`（且 `known_dimensions.width = None`），
                        // 当正文自然宽度等于视口宽度时会命中 `final_layout_entry` 缓存并跳过终轮重排，
                        // 导致带 `w_full()` 的同级 Tab 栏被冻结在首轮固有宽度（~257px）。
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(pane_tree_element),
                    )
                    .when_some(document_sidebar, |this, element| this.child(element)),
            )
            .when_some(status_bar, |this, element| this.child(element))
            .when_some(overlay_layer, |this, element| this.child(element))
    }
}

impl Workbench {
    fn render_pane_node(
        &self,
        node: &PaneNode,
        theme: &Theme,
        divider_color: Hsla,
        cx: &Context<Self>,
    ) -> AnyElement {
        match node {
            PaneNode::Leaf(pane_id) => self.render_pane_leaf(*pane_id, theme, cx),
            PaneNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_el = self.render_pane_node(first, theme, divider_color, cx);
                let second_el = self.render_pane_node(second, theme, divider_color, cx);
                match axis {
                    SplitAxis::Horizontal => div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .overflow_hidden()
                        .child(
                            div()
                                .w(relative(*ratio))
                                .h_full()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(first_el),
                        )
                        .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(divider_color))
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(second_el),
                        )
                        .into_any_element(),
                    SplitAxis::Vertical => div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .h(relative(*ratio))
                                .w_full()
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(first_el),
                        )
                        .child(div().h(px(1.0)).w_full().flex_shrink_0().bg(divider_color))
                        .child(
                            div()
                                .flex_1()
                                .w_full()
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(second_el),
                        )
                        .into_any_element(),
                }
            }
        }
    }

    fn render_pane_leaf(&self, pane_id: PaneId, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let Some(leaf) = self.pane_tree.pane(pane_id) else {
            return div().size_full().into_any_element();
        };
        let is_focused = self.pane_tree.focused_pane() == pane_id;
        let wb = &theme.colors.workbench;
        let weak_select = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let weak_new_tab = cx.entity().downgrade();
        let weak_split = cx.entity().downgrade();

        let show_tab_bar_actions = self.chrome_slot.show_tab_bar_actions(cx);
        let tab_scroll_handle = self.modal_aux.tab_scroll_handles.get(&pane_id).cloned();
        let weak_quick_open = cx.entity().downgrade();
        let weak_find = cx.entity().downgrade();
        let weak_palette = cx.entity().downgrade();

        let callbacks = PaneTabStripCallbacks {
            on_select_tab: Rc::new(move |pid, tid, window, cx| {
                let _ = weak_select.update(cx, |this, cx| {
                    let _ = this.set_active_tab(pid, tid, window, cx);
                });
            }),
            on_close_tab: Rc::new(move |pid, tid, window, cx| {
                let _ = weak_close.update(cx, |this, cx| {
                    let _ = this.request_close_tab(pid, tid, window, cx);
                });
            }),
            on_new_tab: Some(Rc::new(move |pid, window, cx| {
                let _ = weak_new_tab.update(cx, |this, cx| {
                    if let Err(error) = this.open_document(
                        DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                        Some(pid),
                        window,
                        cx,
                    ) {
                        this.push_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                });
            })),
            on_split_right: Some(Rc::new(move |pid, window, cx| {
                let _ = weak_split.update(cx, |this, cx| {
                    let _ = this.focus_pane(pid, window, cx);
                    let _ = this.split_focused(PaneSplitDirection::Right, true, None, window, cx);
                });
            })),
            on_quick_open: show_tab_bar_actions.then(|| {
                Rc::new(move |pid, window: &mut Window, cx: &mut App| {
                    let _ = weak_quick_open.update(cx, |this, cx| {
                        let _ = this.focus_pane(pid, window, cx);
                    });
                    window.dispatch_action(Box::new(gmark_ui::actions::QuickOpen), cx);
                }) as crate::tabs::PaneAction
            }),
            on_find: show_tab_bar_actions.then(|| {
                Rc::new(move |pid, window: &mut Window, cx: &mut App| {
                    let _ = weak_find.update(cx, |this, cx| {
                        let _ = this.focus_pane(pid, window, cx);
                        let _ = this.dispatch_document_command(DocumentCommand::Find, window, cx);
                    });
                }) as crate::tabs::PaneAction
            }),
            on_command_palette: show_tab_bar_actions.then(|| {
                Rc::new(move |pid, window: &mut Window, cx: &mut App| {
                    let _ = weak_palette.update(cx, |this, cx| {
                        let _ = this.focus_pane(pid, window, cx);
                    });
                    window.dispatch_action(Box::new(gmark_ui::actions::CommandPalette), cx);
                }) as crate::tabs::PaneAction
            }),
            scroll_handle: tab_scroll_handle,
        };

        let active_view = leaf.active_tab().map(|entry| entry.item.view());
        let weak_focus = cx.entity().downgrade();
        let leaf_selector = format!("wb-pane-leaf-{}", pane_id.as_uuid());

        // 严格遵守 AGENTS.md：
        // 1. Tab 栏下方直接衔接正文表面，绝不插入任何常驻状态/提示条；
        // 2. 聚焦态不通过改变盒尺寸的整窗格描边表达；
        // 3. 正文背景与活动 Tab 表面一致（workbench.editor_surface），无缝连接且不下探。
        div()
            .id(SharedString::from(leaf_selector.clone()))
            .debug_selector(move || leaf_selector.clone())
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = weak_focus.update(cx, |this, cx| {
                    if this.focused_pane_id() != pane_id {
                        let _ = this.focus_pane(pane_id, window, cx);
                    }
                });
            })
            .child(render_pane_tab_strip(
                pane_id, leaf, is_focused, callbacks, cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(wb.editor_surface)
                    .when_some(active_view, |this, view| this.child(view)),
            )
            .into_any_element()
    }

    fn build_overlay_callbacks(
        &self,
        snapshot: &ChromeSnapshot,
        cx: &Context<Self>,
    ) -> OverlayRenderCallbacks {
        let weak = cx.entity().downgrade();
        let make = |f: fn(&mut Workbench, &mut Window, &mut Context<Workbench>)| {
            let entity = weak.clone();
            Some(Box::new(move |window: &mut Window, cx: &mut App| {
                let _ = entity.update(cx, |this, cx| f(this, window, cx));
            }) as Box<dyn Fn(&mut Window, &mut App) + 'static>)
        };

        let weak_dismiss_transient = weak.clone();
        let weak_command = weak.clone();
        let weak_table_adj = weak.clone();
        let weak_drop_replace = weak.clone();
        let weak_drop_new = weak.clone();
        let weak_zoom = weak.clone();

        OverlayRenderCallbacks {
            on_unsaved_save: make(|this, window, cx| {
                let _ = this.confirm_close_save(window, cx);
            }),
            on_unsaved_discard: make(|this, window, cx| {
                let _ = this.confirm_close_discard(window, cx);
            }),
            on_dismiss_modal: make(Workbench::cancel_close_workflow),
            on_dismiss_transient: Some(Box::new(move |window, cx| {
                let _ = weak_dismiss_transient.update(cx, |this, cx| {
                    let _ = this.overlays.close_transient(window, cx);
                    cx.notify();
                });
            })),
            on_execute_command: Some(Box::new(move |command, window, cx| {
                let _ = weak_command.update(cx, |this, cx| {
                    let _ = this.overlays.close_transient(window, cx);
                    let _ = this.dispatch_document_command(command, window, cx);
                });
            })),
            on_external_conflict_reload: make(Workbench::handle_external_conflict_reload),
            on_external_conflict_overwrite: make(Workbench::handle_external_conflict_overwrite),
            on_external_conflict_save_as: make(Workbench::handle_external_conflict_save_as),
            on_encoding_convert_utf8: make(Workbench::handle_encoding_convert_utf8),
            on_encoding_keep_original: make(Workbench::handle_encoding_keep_original),
            on_drop_replace_tab: Some(Box::new(move |window, cx| {
                let _ = weak_drop_replace.update(cx, |this, cx| {
                    this.handle_drop_replace_choice(true, window, cx);
                });
            })),
            on_drop_open_new_tab: Some(Box::new(move |window, cx| {
                let _ = weak_drop_new.update(cx, |this, cx| {
                    this.handle_drop_replace_choice(false, window, cx);
                });
            })),
            on_table_insert_adjust: Some(Box::new(move |dr, dc, _window, cx| {
                let _ = weak_table_adj.update(cx, |this, cx| {
                    this.adjust_table_insert_dimensions(dr, dc, cx);
                });
            })),
            on_table_insert_confirm: make(Workbench::confirm_table_insert),
            on_table_fragment_merge_confirm: make(Workbench::confirm_table_fragment_merge),
            on_resource_title_confirm: make(Workbench::confirm_resource_title),
            resource_title_input: self.modal_aux.resource_title_input.clone(),
            diagram_zoom: self.modal_aux.diagram_zoom,
            diagram_svg_path: self.modal_aux.diagram_svg_path.clone(),
            on_diagram_zoom: Some(Box::new(move |action, _window, cx| {
                let _ = weak_zoom.update(cx, |this, cx| {
                    this.adjust_diagram_zoom(action, cx);
                });
            })),
            on_diagram_save_svg: make(Workbench::save_diagram_svg),
            on_export_cancel: make(Workbench::cancel_active_export),
            active_status_mode: snapshot.status_bar.mode_label.clone(),
            active_status_line_ending: snapshot.status_bar.line_ending_label.clone(),
            status_picker_selected: self.modal_aux.status_picker_selected,
        }
    }
}
