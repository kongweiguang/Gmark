// @author kongweiguang

//! `MarkdownView` 向 `Workbench` 唯一 `OverlayStack` 投递浮层与异步事件的唯一出口。
//!
//! 严格遵循防重入契约：所有 `PaneItemEvent` 均经 `window.defer` 投递给 `event_sink`，
//! `MarkdownView` 自身严禁渲染任何全屏模态遮罩或独立上下文菜单（根治 BUG-08）。

use std::path::Path;

use gmark_workbench::{
    DocumentCommand, NoticeLevel, OverlayMenuEntry, OverlayRequest, PaneItemEvent,
};
use gpui::{Context, SharedString, Window};

use crate::markdown::table::TableAxisKind;

use super::MarkdownView;
use super::mode::overlay_kind;

impl MarkdownView {
    /// 将待投递的浮层请求排入视图队列，在下一渲染帧经 `window.defer` 安全转发至 `Workbench` `OverlayStack`。
    pub(super) fn queue_overlay_request(&mut self, request: OverlayRequest) {
        self.pending_overlay_requests.push(request);
    }

    /// 在渲染入口刷新待投递浮层队列，保证即使由无 `Window` 的 `BlockEvent` 回调触发也能闭环进入 `OverlayStack`。
    pub(super) fn flush_pending_overlay_requests(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_overlay_requests.is_empty() {
            return;
        }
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
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(overlay_kind::TABLE_INSERT),
                    title: SharedString::from("Insert Table"),
                    detail: SharedString::from(format!("{rows} rows x {columns} columns")),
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
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(overlay_kind::TABLE_FRAGMENT_MERGE),
                    title: SharedString::from(format!(
                        "Merge {} Table Fragments",
                        fragment_count.max(1)
                    )),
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
        &self,
        source_path: &Path,
        default_title: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title_text = default_title.into();
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(overlay_kind::RESOURCE_TITLE),
                    title: SharedString::from("Edit Resource Title"),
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
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: state.to_overlay_request(anchor_x, anchor_y),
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

/// 构造 Mermaid / 图表全屏检视模态载荷，供直接请求与 `BlockEvent` 队列共用。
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

/// 构造表格行/列轴上下文菜单载荷，供直接请求与 `BlockEvent::RequestOpenTableAxisMenu` 共用。
#[must_use]
pub(super) fn build_table_axis_context_menu_request(
    kind: TableAxisKind,
    index: usize,
    anchor_x: f32,
    anchor_y: f32,
    editing_blocked: bool,
) -> OverlayRequest {
    let label = match kind {
        TableAxisKind::Row => format!("Row {}", index + 1),
        TableAxisKind::Column => format!("Column {}", index + 1),
    };
    let items = vec![
        OverlayMenuEntry {
            id: SharedString::from("table-insert-dialog"),
            label: SharedString::from("Insert Table…"),
            shortcut: None,
            disabled: editing_blocked,
            danger: false,
            command: Some(DocumentCommand::Custom("markdown:table_insert:3x3".into())),
        },
        OverlayMenuEntry {
            id: SharedString::from("table-merge-fragments"),
            label: SharedString::from("Merge Table Fragments…"),
            shortcut: None,
            disabled: editing_blocked,
            danger: false,
            command: Some(DocumentCommand::Custom("markdown:table_merge".into())),
        },
    ];
    OverlayRequest::OpenContextMenu {
        title: Some(label.into()),
        anchor_x,
        anchor_y,
        items,
    }
}
