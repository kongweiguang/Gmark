// @author kongweiguang

//! `MarkdownView` 向 `Workbench` 唯一 `OverlayStack` 投递浮层与异步事件的唯一出口。
//!
//! 严格遵循防重入契约：所有 `PaneItemEvent` 均经 `window.defer` 投递给 `event_sink`，
//! `MarkdownView` 自身严禁渲染任何全屏模态遮罩或独立上下文菜单（根治 BUG-08）。

use std::path::Path;

use gmark_plugin_sdk::{
    DocumentCommand, NoticeLevel, OverlayMenuEntry, OverlayRequest, PaneItemEvent,
};
use gpui::{App, Context, SharedString, Window};

use crate::i18n::{MarkdownUiStrings, markdown_strings};
use crate::markdown::table::{TableAxisKind, TableColumnAlignment};

use super::MarkdownView;
use super::mode::overlay_kind;

impl MarkdownView {
    /// 将待投递的浮层请求排入视图队列，在下一渲染帧经 `window.defer` 安全转发至 `Workbench` `OverlayStack`。
    /// 收起瞬态浮层时同步清理本次右键目标，防止取消后的旧目标被后续命令误用。
    pub(super) fn queue_overlay_request(&mut self, request: OverlayRequest) {
        if matches!(request, OverlayRequest::DismissTransient) {
            self.pending_context_paste_target = None;
        }
        self.pending_overlay_requests.push(request);
    }

    /// 将无 `Window` 回调中产生的可见通知排入队列，在下一渲染帧经 `window.defer` 投递。
    pub(super) fn queue_notice(
        &mut self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.pending_notices.push((level, message.into()));
        cx.notify();
    }

    /// 在渲染入口刷新待投递浮层、通知、延迟聚焦与 IME 交互队列。
    pub(super) fn flush_pending_overlay_requests(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pending_overlay_requests.is_empty() {
            let queued = std::mem::take(&mut self.pending_overlay_requests);
            for request in queued {
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request,
                    },
                    window,
                    cx,
                );
            }
        }
        if !self.pending_notices.is_empty() {
            let notices = std::mem::take(&mut self.pending_notices);
            for (level, message) in notices {
                self.emit_notice_deferred(level, message, window, cx);
            }
        }
        if self.pending_focus_block.is_some() {
            // 显式导航/命令已登记新焦点目标时，旧的延迟重载恢复不得反盖它。
            self.pending_reload_focus = None;
        } else {
            self.flush_pending_reload_focus(window, cx);
        }
        if let Some(target_id) = self.pending_focus_block.take() {
            let target_block = self.tree.block_entity_by_id(target_id).or_else(|| {
                self.table_cells
                    .get(&target_id)
                    .map(|binding| binding.cell.clone())
            });
            if let Some(blk) = target_block {
                let handle = blk.read(cx).focus_handle.clone();
                let open_slash = self.pending_open_slash_menu_block == Some(target_id);
                if open_slash {
                    self.pending_open_slash_menu_block = None;
                }
                window.focus(&handle, cx);
                if open_slash {
                    blk.update(cx, |block, cx| {
                        block.open_insert_command_menu(cx);
                        cx.notify();
                    });
                }
                window.defer(cx, move |window, cx| {
                    if !handle.is_focused(window) {
                        window.focus(&handle, cx);
                    }
                    window.refresh();
                });
            }
        }
        if !self.pending_ime_interactions.is_empty() {
            let interactions = std::mem::take(&mut self.pending_ime_interactions);
            for (block, interaction) in interactions {
                block.update(cx, |blk, cx| {
                    blk.apply_ime_interaction(interaction, window, cx);
                });
            }
        }
        if std::mem::take(&mut self.pending_insert_resource_prompt) {
            self.prompt_insert_resource(window, cx);
        }
    }

    /// 在投影安装完成后校验重载焦点意图并恢复 Live 编辑块：
    /// 仅当文档身份未变、仍为 Live 且窗口焦点仍停在旧块/视图根（或尚未聚焦）时执行，
    /// 防止切换窗格、打开新模态或视图模式变化后的陈旧恢复抢走用户焦点。
    fn flush_pending_reload_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(intent) = self.pending_reload_focus.as_ref() else {
            return;
        };
        if self.view_mode != super::MarkdownViewMode::Live
            || self.document.document_id() != intent.document_id
        {
            self.pending_reload_focus = None;
            return;
        }
        if self.projection_runtime.pending_install.is_some() {
            return;
        }
        let Some(intent) = self.pending_reload_focus.take() else {
            return;
        };
        let focused = window.focused(cx);
        let focus_still_owned = focused.is_none()
            || focused.as_ref() == Some(&self.focus_handle)
            || focused == intent.previous_focus;
        if !focus_still_owned {
            return;
        }
        let target = self
            .active_block_id
            .and_then(|entity_id| self.editable_block_by_id(entity_id, cx))
            .or_else(|| {
                self.tree
                    .visible_blocks()
                    .first()
                    .map(|visible| visible.entity.clone())
            });
        let Some(block) = target else {
            return;
        };
        let handle = block.read(cx).focus_handle.clone();
        let view_root = self.focus_handle.clone();
        let previous_focus = intent.previous_focus;
        window.focus(&handle, cx);
        window.defer(cx, move |window, cx| {
            if !handle.is_focused(window) {
                let focused = window.focused(cx);
                let still_stale = focused.is_none()
                    || focused.as_ref() == Some(&view_root)
                    || focused == previous_focus;
                if still_stale {
                    window.focus(&handle, cx);
                }
            }
            window.refresh();
        });
    }

    /// 经 `window.defer` 安全投递一条 `PaneItemEvent` 给宿主 `Workbench`。
    pub(super) fn emit_pane_event(
        &self,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sink) = self.event_sink.clone() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            sink(event, window, cx);
        });
    }

    /// 经 `window.defer` 向 `Workbench` 投递状态通知。
    pub(super) fn emit_notice_deferred(
        &self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message: message.into(),
            },
            window,
            cx,
        );
    }

    /// 经 `window.defer` 通知 `Workbench` 当前窗格无障碍快照已修订。
    pub(super) fn emit_accessibility_changed_deferred(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::AccessibilityChanged {
                item_id: self.item_id,
            },
            window,
            cx,
        );
    }

    /// 请求 `Workbench` 的 `OverlayStack` 打开“插入表格”模态弹窗。
    pub fn request_table_insert_overlay(
        &self,
        rows: usize,
        columns: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = rows.max(1);
        let columns = columns.max(1);
        let ui = markdown_strings(cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(overlay_kind::TABLE_INSERT),
                    title: SharedString::from(ui.table_insert_title),
                    detail: SharedString::from(format!("{rows}x{columns}")),
                },
            },
            window,
            cx,
        );
    }

    /// 请求 `Workbench` 的 `OverlayStack` 打开“表格碎片合并确认”模态弹窗。
    pub fn request_table_fragment_merge_overlay(
        &self,
        fragment_count: usize,
        summary: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let summary_text = summary.into();
        let ui = markdown_strings(cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(overlay_kind::TABLE_FRAGMENT_MERGE),
                    title: ui.format_table_merge_title(fragment_count),
                    detail: summary_text,
                },
            },
            window,
            cx,
        );
    }

    /// 请求 `Workbench` 的 `OverlayStack` 打开“Mermaid / 图表大图查看”模态弹窗。
    pub fn request_diagram_overlay(
        &self,
        title: impl Into<SharedString>,
        diagram_kind: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: build_diagram_overlay_request(title, diagram_kind),
            },
            window,
            cx,
        );
    }

    /// 请求 `Workbench` 的 `OverlayStack` 打开“资源标题编辑”模态弹窗。
    pub fn request_resource_title_overlay(
        &mut self,
        source_path: &Path,
        default_title: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_resource_path = Some(source_path.to_path_buf());
        let title_text = default_title.into();
        let ui = markdown_strings(cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(overlay_kind::RESOURCE_TITLE),
                    title: SharedString::from(ui.resource_title_modal),
                    detail: SharedString::from(format!(
                        "{} ({})",
                        title_text,
                        source_path.display()
                    )),
                },
            },
            window,
            cx,
        );
    }

    /// 请求 `Workbench` 的 `OverlayStack` 打开上下文菜单瞬态浮层。
    pub fn request_context_menu_overlay(
        &self,
        title: Option<SharedString>,
        anchor_x: f32,
        anchor_y: f32,
        items: Vec<OverlayMenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenContextMenu {
                    title,
                    anchor_x,
                    anchor_y,
                    items,
                },
            },
            window,
            cx,
        );
    }

    /// 将当前活动的 `[[` 工作区链接补全候选提交给 `Workbench` 的 `OverlayStack` 展示。
    pub fn request_workspace_link_completion_overlay(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.link_completion.as_ref() else {
            return false;
        };
        if state.candidates.is_empty() {
            return false;
        }
        let chinese = crate::i18n::is_chinese(cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: state.to_localized_overlay_request(anchor_x, anchor_y, chinese),
            },
            window,
            cx,
        );
        true
    }

    /// 通知 `Workbench` 收起当前瞬态浮层，并清理右键目标避免取消后误开旧链接或旧粘贴目标。
    pub fn dismiss_transient_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_context_paste_target = None;
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::DismissTransient,
            },
            window,
            cx,
        );
    }
}

/// 构造通用图表模态载荷（兼容既有调用点）。
#[must_use]
pub(super) fn build_diagram_overlay_request(
    title: impl Into<SharedString>,
    diagram_kind: impl Into<SharedString>,
) -> OverlayRequest {
    OverlayRequest::OpenCustomModal {
        kind: SharedString::from(overlay_kind::DIAGRAM_OVERLAY),
        title: title.into(),
        detail: diagram_kind.into(),
    }
}

/// 构造携带真实 SVG 文件路径或 `<svg>` 源码的 Mermaid 大图模态载荷。
#[must_use]
pub(super) fn build_mermaid_svg_overlay_request(
    title: impl Into<SharedString>,
    svg_payload_or_path: impl Into<SharedString>,
) -> OverlayRequest {
    OverlayRequest::OpenCustomModal {
        kind: SharedString::from(overlay_kind::MERMAID_SVG),
        title: title.into(),
        detail: svg_payload_or_path.into(),
    }
}

/// 构造外部磁盘冲突确认模态载荷。
#[must_use]
pub(super) fn build_external_conflict_overlay_request(
    path: Option<&Path>,
    cx: &App,
) -> OverlayRequest {
    let ui = markdown_strings(cx);
    let detail = match path {
        Some(path) => format!("{}\n{}", path.display(), ui.external_conflict_detail),
        None => ui.external_conflict_detail.to_owned(),
    };
    OverlayRequest::OpenCustomModal {
        kind: SharedString::from(overlay_kind::EXTERNAL_CONFLICT),
        title: SharedString::from(ui.external_conflict_title),
        detail: SharedString::from(detail),
    }
}

/// 构造非 UTF-8 编码转换确认模态载荷（对齐 `Workbench` 编码转换模态协议）。
#[must_use]
pub(super) fn build_encoding_conversion_overlay_request(
    path: Option<&Path>,
    encoding_label: &str,
    cx: &App,
) -> OverlayRequest {
    let ui = markdown_strings(cx);
    let summary = format!("{encoding_label}: {}", ui.save_confirm_encoding);
    let detail = match path {
        Some(path) => format!("{}\n{summary}", path.display()),
        None => summary,
    };
    OverlayRequest::OpenCustomModal {
        kind: SharedString::from(overlay_kind::ENCODING_CONVERSION),
        title: SharedString::from(ui.encoding_conversion_title),
        detail: SharedString::from(detail),
    }
}

/// 构造完整的本地化表格行/列轴上下文菜单载荷（含插入、对齐勾选态、复制、清空、移动、删除行/列与删除整表）。
#[must_use]
pub fn build_table_axis_context_menu_request_with_strings(
    kind: TableAxisKind,
    index: usize,
    anchor_x: f32,
    anchor_y: f32,
    editing_blocked: bool,
    ui: &MarkdownUiStrings,
) -> OverlayRequest {
    build_table_axis_context_menu_request_with_alignment(
        kind,
        index,
        None,
        anchor_x,
        anchor_y,
        editing_blocked,
        ui,
    )
}

/// 构造带当前列对齐勾选态的表格行/列轴上下文菜单载荷。
#[must_use]
pub(super) fn build_table_axis_context_menu_request_with_alignment(
    kind: TableAxisKind,
    index: usize,
    current_alignment: Option<TableColumnAlignment>,
    anchor_x: f32,
    anchor_y: f32,
    editing_blocked: bool,
    ui: &MarkdownUiStrings,
) -> OverlayRequest {
    let label = ui.format_table_axis_title(kind == TableAxisKind::Row, index + 1);
    let zh = ui.table_insert_row_above.contains('行');
    let entry = |id: &'static str, text: String, danger: bool, command: String| OverlayMenuEntry {
        id: SharedString::from(id),
        label: SharedString::from(text),
        shortcut: None,
        disabled: editing_blocked,
        danger,
        command: Some(DocumentCommand::Custom(command)),
    };
    let align_label = |base: &str, active: bool| -> String {
        if active {
            format!("✓ {base}")
        } else {
            base.to_owned()
        }
    };
    let mut items = match kind {
        TableAxisKind::Row => vec![
            entry(
                "table-row-insert-above",
                ui.table_insert_row_above.to_owned(),
                false,
                format!("markdown:table_row:insert_above:{index}"),
            ),
            entry(
                "table-row-insert-below",
                ui.table_insert_row_below.to_owned(),
                false,
                format!("markdown:table_row:insert_below:{index}"),
            ),
            entry(
                "table-row-duplicate",
                (if zh {
                    "复制当前行"
                } else {
                    "Duplicate Row"
                })
                .to_owned(),
                false,
                format!("markdown:set_block:table_row_duplicate:{index}"),
            ),
            entry(
                "table-row-clear",
                (if zh { "清空当前行" } else { "Clear Row" }).to_owned(),
                false,
                format!("markdown:set_block:table_row_clear:{index}"),
            ),
            entry(
                "table-row-move-up",
                (if zh { "上移行" } else { "Move Row Up" }).to_owned(),
                false,
                format!("markdown:set_block:table_row_move_up:{index}"),
            ),
            entry(
                "table-row-move-down",
                (if zh { "下移行" } else { "Move Row Down" }).to_owned(),
                false,
                format!("markdown:set_block:table_row_move_down:{index}"),
            ),
            entry(
                "table-row-delete",
                ui.table_delete_row.clone(),
                true,
                format!("markdown:table_row:delete:{index}"),
            ),
            entry(
                "table-delete-whole",
                (if zh {
                    "删除整张表格"
                } else {
                    "Delete Table"
                })
                .to_owned(),
                true,
                "markdown:set_block:table_delete_whole".to_owned(),
            ),
        ],
        TableAxisKind::Column => {
            let align = current_alignment.unwrap_or(TableColumnAlignment::Default);
            vec![
                entry(
                    "table-col-insert-left",
                    ui.table_insert_col_left.to_owned(),
                    false,
                    format!("markdown:table_col:insert_left:{index}"),
                ),
                entry(
                    "table-col-insert-right",
                    ui.table_insert_col_right.to_owned(),
                    false,
                    format!("markdown:table_col:insert_right:{index}"),
                ),
                entry(
                    "table-col-align-left",
                    align_label(
                        &ui.table_align_left,
                        matches!(
                            align,
                            TableColumnAlignment::Left | TableColumnAlignment::Default
                        ),
                    ),
                    false,
                    format!("markdown:table_col:align_left:{index}"),
                ),
                entry(
                    "table-col-align-center",
                    align_label(
                        &ui.table_align_center,
                        align == TableColumnAlignment::Center,
                    ),
                    false,
                    format!("markdown:table_col:align_center:{index}"),
                ),
                entry(
                    "table-col-align-right",
                    align_label(&ui.table_align_right, align == TableColumnAlignment::Right),
                    false,
                    format!("markdown:table_col:align_right:{index}"),
                ),
                entry(
                    "table-col-duplicate",
                    (if zh {
                        "复制当前列"
                    } else {
                        "Duplicate Column"
                    })
                    .to_owned(),
                    false,
                    format!("markdown:set_block:table_col_duplicate:{index}"),
                ),
                entry(
                    "table-col-clear",
                    (if zh {
                        "清空当前列"
                    } else {
                        "Clear Column"
                    })
                    .to_owned(),
                    false,
                    format!("markdown:set_block:table_col_clear:{index}"),
                ),
                entry(
                    "table-col-move-left",
                    (if zh { "左移列" } else { "Move Column Left" }).to_owned(),
                    false,
                    format!("markdown:set_block:table_col_move_left:{index}"),
                ),
                entry(
                    "table-col-move-right",
                    (if zh { "右移列" } else { "Move Column Right" }).to_owned(),
                    false,
                    format!("markdown:set_block:table_col_move_right:{index}"),
                ),
                entry(
                    "table-col-delete",
                    ui.table_delete_col.clone(),
                    true,
                    format!("markdown:table_col:delete:{index}"),
                ),
                entry(
                    "table-delete-whole",
                    (if zh {
                        "删除整张表格"
                    } else {
                        "Delete Table"
                    })
                    .to_owned(),
                    true,
                    "markdown:set_block:table_delete_whole".to_owned(),
                ),
            ]
        }
    };
    items.push(entry(
        "table-insert-dialog",
        ui.table_insert_menu.to_owned(),
        false,
        "markdown:table_insert:3x3".to_owned(),
    ));
    items.push(entry(
        "table-merge-fragments",
        ui.table_merge_menu.to_owned(),
        false,
        "markdown:table_merge".to_owned(),
    ));
    OverlayRequest::OpenContextMenu {
        title: Some(label),
        anchor_x,
        anchor_y,
        items,
    }
}

/// 构造表格行/列轴上下文菜单载荷，自动读取当前 GPUI 激活语种。
#[must_use]
pub(super) fn build_table_axis_context_menu_request(
    kind: TableAxisKind,
    index: usize,
    current_alignment: Option<TableColumnAlignment>,
    anchor_x: f32,
    anchor_y: f32,
    editing_blocked: bool,
    cx: &App,
) -> OverlayRequest {
    let ui = markdown_strings(cx);
    build_table_axis_context_menu_request_with_alignment(
        kind,
        index,
        current_alignment,
        anchor_x,
        anchor_y,
        editing_blocked,
        &ui,
    )
}
