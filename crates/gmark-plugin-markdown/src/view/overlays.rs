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
use crate::markdown::table::TableAxisKind;

use super::MarkdownView;
use super::mode::overlay_kind;

impl MarkdownView {
    /// 将待投递的浮层请求排入视图队列，在下一渲染帧经 `window.defer` 安全转发至 `Workbench` `OverlayStack`。
    pub(super) fn queue_overlay_request(&mut self, request: OverlayRequest) {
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
        if let Some(target_id) = self.pending_focus_block.take() {
            let target_block = self.tree.block_entity_by_id(target_id).or_else(|| {
                self.table_cells
                    .get(&target_id)
                    .map(|binding| binding.cell.clone())
            });
            if let Some(blk) = target_block {
                let handle = blk.read(cx).focus_handle.clone();
                window.focus(&handle, cx);
                if self.pending_open_slash_menu_block == Some(target_id) {
                    self.pending_open_slash_menu_block = None;
                    blk.update(cx, |block, cx| {
                        block.open_insert_command_menu(cx);
                        cx.notify();
                    });
                }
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

    /// 通知 `Workbench` 收起当前瞬态浮层。
    pub fn dismiss_transient_overlay(&self, window: &mut Window, cx: &mut Context<Self>) {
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

/// 构造完整的本地化表格行/列轴上下文菜单载荷（含行列增删、对齐、插入表格与合并碎片）。
#[must_use]
pub fn build_table_axis_context_menu_request_with_strings(
    kind: TableAxisKind,
    index: usize,
    anchor_x: f32,
    anchor_y: f32,
    editing_blocked: bool,
    ui: &MarkdownUiStrings,
) -> OverlayRequest {
    let label = ui.format_table_axis_title(kind == TableAxisKind::Row, index + 1);
    let entry = |id: &'static str, label: String, danger: bool, command: String| OverlayMenuEntry {
        id: SharedString::from(id),
        label: SharedString::from(label),
        shortcut: None,
        disabled: editing_blocked,
        danger,
        command: Some(DocumentCommand::Custom(command)),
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
                "table-row-delete",
                ui.table_delete_row.clone(),
                true,
                format!("markdown:table_row:delete:{index}"),
            ),
        ],
        TableAxisKind::Column => vec![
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
                "table-col-delete",
                ui.table_delete_col.clone(),
                true,
                format!("markdown:table_col:delete:{index}"),
            ),
            entry(
                "table-col-align-left",
                ui.table_align_left.clone(),
                false,
                format!("markdown:table_col:align_left:{index}"),
            ),
            entry(
                "table-col-align-center",
                ui.table_align_center.clone(),
                false,
                format!("markdown:table_col:align_center:{index}"),
            ),
            entry(
                "table-col-align-right",
                ui.table_align_right.clone(),
                false,
                format!("markdown:table_col:align_right:{index}"),
            ),
        ],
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
    anchor_x: f32,
    anchor_y: f32,
    editing_blocked: bool,
    cx: &App,
) -> OverlayRequest {
    let ui = markdown_strings(cx);
    build_table_axis_context_menu_request_with_strings(
        kind,
        index,
        anchor_x,
        anchor_y,
        editing_blocked,
        &ui,
    )
}
