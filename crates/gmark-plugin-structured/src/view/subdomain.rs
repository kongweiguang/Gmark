// @author kongweiguang

//! Unified subdomain contract ([`StructuredSubdomain`]) and background projection pipeline.
//!
//! Eliminates repetitive 3-arm `match &self.domain` dispatch across `view/*`, and centralizes
//! debounced background parsing with atomic generation-token cancellation so keystrokes never
//! block the UI thread in `Live`/`Split`/`Preview` or trigger parsing at all in `Source` mode.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::json_graph_model::DEFAULT_JSON_GRAPH_ITEM_LIMIT;
use gmark_document_core::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, DocumentSnapshot,
    ProjectionCancellation,
};
use gmark_paged_document::{DelimitedIndex, SearchCancellation};
use gmark_plugin_sdk::{OutlineContribution, OutlineEntryContribution, StatusBarSegment};
use gmark_plugin_source::SharedSourceDocument;
use gpui::{App, FocusHandle, Focusable as _, SharedString, Window};

use crate::i18n;
use crate::json_graph::JsonGraphState;
use crate::json_graph::editing as json_editing;
use crate::json_graph::state::{JsonGraphBuildOutcome, build_json_graph_outcome};
use crate::json_lines::JsonLinesState;
use crate::projections::{
    DEFAULT_JSON_LINES_ITEM_LIMIT, JsonFocusedRoots, JsonLinesProjectionProvider,
    JsonLinesProjectionSnapshot,
};
use crate::tabular::TabularState;
use crate::tabular::model::build_delimited_index_cancellable;
use crate::tabular::state::read_bounded_bytes_from_snapshot;

const MAX_OUTLINE_ENTRIES: usize = 128;

/// 输入防抖窗口：合并连续按键以减少后台重复全量解析，同时保持交互预览即时响应。
pub(super) const PROJECTION_DEBOUNCE_DELAY: Duration = Duration::from_millis(120);

/// 三个结构化子域（JSON Graph / CSV·TSV 表格 / JSON Lines）共享的统一交互与贡献契约。
pub(crate) trait StructuredSubdomain {
    /// 返回状态栏展示的短格式模式名称。
    fn structure_label(&self) -> &'static str;

    /// 返回当前子域内任意 `TextInput` 是否处于 IME 组合态。
    fn has_active_ime_composition(&self, cx: &App) -> bool;

    /// 返回当前是否存在未提交的行内编辑会话。
    fn has_pending_inline_edit(&self) -> bool;

    /// 返回当前是否存在聚焦的筛选框或行内编辑框。
    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool;

    /// 返回当前子域筛选输入框的焦点句柄。
    fn filter_focus_handle(&self, cx: &App) -> FocusHandle;

    /// 取消当前进行中的行内编辑与子域临时浮层（如右键菜单）。
    fn cancel_active_edit(&mut self);

    /// 清除当前子域的选中项；若实际清除了选中状态则返回 `true`。
    fn clear_selection(&mut self) -> bool;

    /// 跳转到下一个搜索命中项。
    fn find_next(&mut self);

    /// 跳转到上一个搜索命中项。
    fn find_previous(&mut self);

    /// 在全局语言切换时刷新子域输入框的占位文案。
    fn sync_localized_placeholders(&self, cx: &mut App);

    /// 构造底部状态栏的结构化摘要分段。
    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment;

    /// 构造大纲面板条目与当前活动项 ID。
    fn outline_contribution(&self, doc: &SharedSourceDocument, cx: &App) -> OutlineContribution;

    /// 返回当前子域需要向无障碍层暴露的错误信息。
    fn error_message(&self) -> Option<String>;
}

impl StructuredSubdomain for JsonGraphState {
    fn structure_label(&self) -> &'static str {
        "JSON Graph"
    }

    fn has_active_ime_composition(&self, cx: &App) -> bool {
        Self::has_active_ime_composition(self, cx)
    }

    fn has_pending_inline_edit(&self) -> bool {
        self.edit_target.is_some()
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.edit_target.is_some()
            || self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.edit_input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.read(cx).focus_handle(cx)
    }

    fn cancel_active_edit(&mut self) {
        json_editing::cancel_edit(self);
        self.context_menu = None;
    }

    fn clear_selection(&mut self) -> bool {
        self.selected_item.take().is_some()
    }

    fn find_next(&mut self) {
        Self::find_next(self);
    }

    fn find_previous(&mut self) {
        Self::find_previous(self);
    }

    fn sync_localized_placeholders(&self, cx: &mut App) {
        Self::sync_localized_placeholders(self, cx);
    }

    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment {
        StatusBarSegment {
            id: "structured-summary".into(),
            label: i18n::json_graph_nodes_count(cx, self.nodes().len()),
            tooltip: Some(i18n::json_graph_nodes_tooltip(cx)),
        }
    }

    fn outline_contribution(&self, doc: &SharedSourceDocument, _cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        for node in self.nodes().iter().take(MAX_OUTLINE_ENTRIES) {
            let source_line = doc
                .line_for_offset(node.source.range.start)
                .unwrap_or(0)
                .min(usize::MAX as u64) as usize;
            let level = (node.json_path.matches('/').count() as u8).clamp(1, 6);
            let id = SharedString::from(node.id.as_str().to_owned());
            if self.selected_item.as_ref() == Some(&node.id) {
                active_entry_id = Some(id.clone());
            }
            entries.push(OutlineEntryContribution {
                id,
                title: SharedString::from(node.label.as_ref().to_owned()),
                level,
                source_line,
            });
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    fn error_message(&self) -> Option<String> {
        self.parse_error.as_ref().map(|e| e.to_string())
    }
}

impl StructuredSubdomain for TabularState {
    fn structure_label(&self) -> &'static str {
        "Table"
    }

    fn has_active_ime_composition(&self, cx: &App) -> bool {
        Self::has_active_ime_composition(self, cx)
    }

    fn has_pending_inline_edit(&self) -> bool {
        self.editing_cell.is_some()
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.editing_cell.is_some()
            || self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.cell_input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.read(cx).focus_handle(cx)
    }

    fn cancel_active_edit(&mut self) {
        self.cancel_cell_edit();
    }

    fn clear_selection(&mut self) -> bool {
        self.selected_cell.take().is_some()
    }

    fn find_next(&mut self) {
        Self::find_next(self);
    }

    fn find_previous(&mut self) {
        Self::find_previous(self);
    }

    fn sync_localized_placeholders(&self, cx: &mut App) {
        Self::sync_localized_placeholders(self, cx);
    }

    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment {
        StatusBarSegment {
            id: "structured-summary".into(),
            label: SharedString::from(format!(
                "{}×{}",
                self.model.total_record_count(),
                self.model.column_count()
            )),
            tooltip: Some(i18n::tabular_rows_cols_tooltip(cx)),
        }
    }

    fn outline_contribution(&self, _doc: &SharedSourceDocument, cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        let has_headers = self.model.has_headers;
        for (col, header) in self
            .model
            .headers()
            .into_iter()
            .take(MAX_OUTLINE_ENTRIES)
            .enumerate()
        {
            let id = SharedString::from(format!("col-{col}"));
            if self.selected_cell.is_some_and(|c| c.column == col) {
                active_entry_id = Some(id.clone());
            }
            let title = if !has_headers || header.trim().is_empty() {
                i18n::tabular_column_fallback(cx, col + 1)
            } else {
                header
            };
            entries.push(OutlineEntryContribution {
                id,
                title: SharedString::from(title),
                level: 1,
                source_line: 0,
            });
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    fn error_message(&self) -> Option<String> {
        self.error.as_ref().map(|e| e.to_string())
    }
}

impl StructuredSubdomain for JsonLinesState {
    fn structure_label(&self) -> &'static str {
        "JSONL"
    }

    fn has_active_ime_composition(&self, cx: &App) -> bool {
        Self::has_active_ime_composition(self, cx)
    }

    fn has_pending_inline_edit(&self) -> bool {
        self.editing_record.is_some() || self.edit_session.is_some()
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.editing_record.is_some()
            || self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.edit_input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.read(cx).focus_handle(cx)
    }

    fn cancel_active_edit(&mut self) {
        self.cancel_record_edit();
    }

    fn clear_selection(&mut self) -> bool {
        self.selected_record.take().is_some()
    }

    fn find_next(&mut self) {
        Self::find_next(self);
    }

    fn find_previous(&mut self) {
        Self::find_previous(self);
    }

    fn sync_localized_placeholders(&self, cx: &mut App) {
        Self::sync_localized_placeholders(self, cx);
    }

    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment {
        let (valid, invalid, total) = self.validation_counts();
        StatusBarSegment {
            id: "structured-summary".into(),
            label: i18n::jsonl_status_summary(cx, valid, total, invalid),
            tooltip: Some(i18n::jsonl_status_tooltip(cx)),
        }
    }

    fn outline_contribution(&self, _doc: &SharedSourceDocument, _cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        for (idx, rec) in self.records().iter().take(MAX_OUTLINE_ENTRIES).enumerate() {
            let id = SharedString::from(format!("jsonl-{idx}"));
            if self.selected_record == Some(idx) {
                active_entry_id = Some(id.clone());
            }
            entries.push(OutlineEntryContribution {
                id,
                title: SharedString::from(format!(
                    "#{} ({}) {}",
                    rec.line_number,
                    rec.kind.badge(),
                    rec.summary
                )),
                level: 1,
                source_line: rec.line_number.saturating_sub(1),
            });
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    fn error_message(&self) -> Option<String> {
        self.error.as_ref().map(|e| e.to_string())
    }
}

/// 基于原子代次令牌的协作取消信号；任意新编辑或切回 Source 模式都会立即让旧任务失效。
pub(super) struct GenerationCancellation {
    active_generation: Arc<AtomicU64>,
    my_generation: u64,
}

impl GenerationCancellation {
    pub(super) fn new(active_generation: Arc<AtomicU64>, my_generation: u64) -> Self {
        Self {
            active_generation,
            my_generation,
        }
    }

    pub(super) fn is_stale(&self) -> bool {
        self.active_generation.load(Ordering::Acquire) != self.my_generation
    }
}

impl ProjectionCancellation for GenerationCancellation {
    fn is_cancelled(&self) -> bool {
        self.is_stale()
    }
}

/// 提交至 `cx.background_executor()` 的不可变投影解析任务参数。
pub(super) enum BackgroundProjectionJob {
    JsonGraph {
        snapshot: Arc<dyn DocumentSnapshot>,
        focused_roots: JsonFocusedRoots,
        document_epoch: u64,
        subdomain_generation: u64,
    },
    Tabular {
        snapshot: Arc<dyn DocumentSnapshot>,
        delimiter: u8,
        has_headers: bool,
        cancel: SearchCancellation,
    },
    JsonLines {
        snapshot: Arc<dyn DocumentSnapshot>,
        document_epoch: u64,
        subdomain_generation: u64,
    },
}

/// 后台解析完成后回传主线程应用的强类型结果。
pub(super) enum BackgroundProjectionResult {
    JsonGraph {
        subdomain_generation: u64,
        outcome: JsonGraphBuildOutcome,
    },
    Tabular(Result<(DelimitedIndex, u64, bool), String>),
    JsonLines {
        subdomain_generation: u64,
        result: Result<Arc<JsonLinesProjectionSnapshot>, String>,
    },
}

/// 在后台工作线程执行投影解析，零主线程阻塞。
pub(super) fn run_background_projection_job(
    job: BackgroundProjectionJob,
    active_generation: Arc<AtomicU64>,
    my_generation: u64,
) -> Option<BackgroundProjectionResult> {
    let cancel = GenerationCancellation::new(active_generation, my_generation);
    if cancel.is_stale() {
        return None;
    }
    match job {
        BackgroundProjectionJob::JsonGraph {
            snapshot,
            focused_roots,
            document_epoch,
            subdomain_generation,
        } => {
            let outcome = build_json_graph_outcome(
                snapshot.as_ref(),
                &focused_roots,
                document_epoch,
                subdomain_generation,
                DEFAULT_JSON_GRAPH_ITEM_LIMIT,
                &cancel,
            );
            (!cancel.is_stale()).then_some(BackgroundProjectionResult::JsonGraph {
                subdomain_generation,
                outcome,
            })
        }
        BackgroundProjectionJob::Tabular {
            snapshot,
            delimiter,
            has_headers,
            cancel: tabular_cancel,
        } => {
            let result = read_bounded_bytes_from_snapshot(snapshot.as_ref(), &tabular_cancel)
                .and_then(|(bytes, truncated)| {
                    if cancel.is_stale() {
                        return Err("cancelled".to_owned());
                    }
                    let (index, bom_offset) = build_delimited_index_cancellable(
                        delimiter,
                        has_headers,
                        bytes,
                        &tabular_cancel,
                    )?;
                    Ok((index, bom_offset, truncated))
                });
            (!cancel.is_stale()).then_some(BackgroundProjectionResult::Tabular(result))
        }
        BackgroundProjectionJob::JsonLines {
            snapshot,
            document_epoch,
            subdomain_generation,
        } => {
            let provider = JsonLinesProjectionProvider::new();
            let request = DerivedProjectionRequest {
                document_epoch,
                revision: snapshot.revision().0,
                generation: subdomain_generation,
                root: None,
                item_limit: DEFAULT_JSON_LINES_ITEM_LIMIT,
            };
            let result = provider
                .build(snapshot.as_ref(), &request, &cancel)
                .map_err(|err| err.to_string())
                .and_then(|raw| {
                    raw.as_any()
                        .downcast_ref::<JsonLinesProjectionSnapshot>()
                        .map(|typed| Arc::new(typed.clone()))
                        .ok_or_else(|| "unexpected JSONL projection snapshot type".to_owned())
                });
            (!cancel.is_stale()).then_some(BackgroundProjectionResult::JsonLines {
                subdomain_generation,
                result,
            })
        }
    }
}
