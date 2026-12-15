// @author kongweiguang

//! 独立可关闭的外部冲突 Diff 标签：GPUI 视图、原生多行结果编辑、宽窄对照渲染与
//! 关闭/保存/过期接线。
//!
//! 标签不是共享文档视图：`shared_document_id` 恒为 `None`，不持有 `DocumentLease`，
//! 使用 `PanePersistencePolicy::Ephemeral` 且不返回文件路径，因此不会进入会话恢复、关闭
//! 历史或按路径打开路由。所有写盘/收敛动作只经 `ConflictDiffPort`，比较与草稿完全由
//! `ConflictDiffModel` 自持；原文档或磁盘再变只标陈旧并保留草稿，可重新比较。

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gmark_config::{ResolvedVisualPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::PaneItemId;
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    controls::{ButtonVariant, button_style, ui_tooltip},
    text::{
        LineOperation, SourceLine, SourceLineEvent, SourceLineHostAction, plan_line_operation,
        source_line_number_digits_width, source_line_number_gap, source_line_number_gutter_width,
        source_monospace_font_family,
    },
    theme::{Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, Hsla,
    IntoElement, KeyDownEvent, Pixels, Render, Role, ScrollHandle, SharedString, Subscription,
    Task, TextRun, WeakEntity, Window, WrappedLine, canvas, div, fill, font, point, px, relative,
    svg,
};
use uuid::Uuid;

use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PanePersistencePolicy, PreparedSave,
    SaveMode, StatusBarContribution,
};
use crate::document_diff::BlockChoice;
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::pane_tree::{PaneId, TabId};
use crate::workbench::Workbench;

use super::tab::{
    ConflictDiffBlockState, ConflictDiffLoadState, ConflictDiffModel, ConflictDiffRequest,
    ConflictDiffSaveState, PreparedRebase, conflict_diff_item_id, conflict_diff_uses_inline_layout,
};
use super::tab_save::{
    ConflictDiffPort, ConflictSaveError, ConflictSaveOutcome, compute_conflict_outcome,
    current_conflict_diff_port,
};

/// 行内块与只读磁盘列单侧渲染的字节上限，防止超长块拖垮单帧排版；完整草稿仍在右侧编辑器中。
const MAX_BLOCK_RENDER_BYTES: usize = 12_000;
/// 宽窗只读磁盘列的展示上限；超过时截断并提示，不阻塞真实编辑与保存。
const MAX_DISK_RENDER_BYTES: usize = 256 * 1024;
/// 宽窗只读磁盘列最多渲染的逻辑行数。
const MAX_DISK_RENDER_LINES: usize = 4_000;
/// 宽窗左右列与窄窗图例共用的水平留白，保证两列首字符与行号槽的起点一致。
const DIFF_COLUMN_PAD_X: f32 = 12.0;
/// 滚动正文顶部留白；左右两列必须一致，否则同一行会整体错开。
const DIFF_CONTENT_PAD_TOP: f32 = 4.0;
/// 滚动正文底部留白，保持两侧尾部空间相同。
const DIFF_CONTENT_PAD_BOTTOM: f32 = 12.0;
/// 窄窗行内差异区最多占正文高度的比例，超出后内部滚动，把更多高度留给结果编辑区。
const INLINE_DIFF_MAX_HEIGHT_RATIO: f32 = 0.38;

/// 线程本地登记表只保存弱引用，用于 B 在不做 downcast 的前提下找到原文档身份与陈旧目标；
/// GPUI 视图自身在主线程创建/销毁，弱引用失效后按需清理。
struct RegisteredTab {
    window_id: Uuid,
    document_id: DocumentId,
    view: WeakEntity<ConflictDiffTabView>,
}

thread_local! {
    static CONFLICT_DIFF_TABS: RefCell<Vec<(PaneItemId, RegisteredTab)>> =
        const { RefCell::new(Vec::new()) };
}

/// 登记或刷新本窗口的 Diff 标签弱引用；重复打开同一目标不会产生第二个任务。
fn register_conflict_diff_tab(
    item_id: PaneItemId,
    window_id: Uuid,
    document_id: DocumentId,
    view: WeakEntity<ConflictDiffTabView>,
) {
    CONFLICT_DIFF_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        tabs.retain(|(_, entry)| entry.view.upgrade().is_some());
        if let Some((_, existing)) = tabs.iter_mut().find(|(id, entry)| {
            *id == item_id && entry.window_id == window_id && entry.document_id == document_id
        }) {
            existing.view = view;
        } else {
            tabs.push((
                item_id,
                RegisteredTab {
                    window_id,
                    document_id,
                    view,
                },
            ));
        }
    });
}

/// 判断条目是否为本模块创建的独立 Diff 标签：以本模块存活弱引用登记为准，
/// 不依赖 downcast 或工具页共用的 `FormatId`，不会误认设置页。
#[must_use]
pub fn is_conflict_diff_item(item: &AnyPaneItem, _cx: &App) -> bool {
    let item_id = item.item_id();
    CONFLICT_DIFF_TABS.with(|tabs| {
        tabs.borrow()
            .iter()
            .any(|(id, entry)| *id == item_id && entry.view.upgrade().is_some())
    })
}

/// 判断 Diff 标签是否存在未保存草稿：保存成功后返回 false，避免自动关闭时被再次确认。
#[must_use]
pub fn has_unsaved_draft(item: &AnyPaneItem, cx: &App) -> bool {
    is_conflict_diff_item(item, cx) && item.is_dirty(cx)
}

/// 返回 Diff 标签冻结的原文档 ID，供 B 在关闭后切回原稿；非 Diff 标签或视图已释放返回 None。
#[must_use]
pub fn conflict_diff_origin_document_id(item: &AnyPaneItem, cx: &App) -> Option<DocumentId> {
    if !is_conflict_diff_item(item, cx) {
        return None;
    }
    let item_id = item.item_id();
    let view = find_registered_view_by_item(item_id)?;
    Some(view.read(cx).model.request().document_id)
}

/// 查找任一同 `PaneItemId` 的存活视图；同一文档跨窗口的 `PaneItemId` 相同，
/// 但目标 `document_id` 与唯一性作用域由各自窗口的 `PaneTree` 决定，不影响这里返回文档身份。
fn find_registered_view_by_item(item_id: PaneItemId) -> Option<Entity<ConflictDiffTabView>> {
    CONFLICT_DIFF_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        let mut found = None;
        tabs.retain(|(id, entry)| {
            let Some(view) = entry.view.upgrade() else {
                return false;
            };
            if *id == item_id && found.is_none() {
                found = Some(view);
            }
            true
        });
        found
    })
}

/// B 在 A 观察到原文档修订或磁盘再变时调用：让本窗口对应文档的 Diff 标签立即进入陈旧态，
/// 保留草稿与显示，禁用保存/块动作；保存端口返回 Stale 时视图也会自行进入同一状态。
pub fn mark_conflict_diff_stale(workbench: &Workbench, document_id: DocumentId, cx: &mut App) {
    let window_id = workbench.window_id();
    let views: Vec<Entity<ConflictDiffTabView>> = CONFLICT_DIFF_TABS.with(|tabs| {
        let mut tabs = tabs.borrow_mut();
        let mut views = Vec::new();
        tabs.retain(|(_, entry)| {
            let Some(view) = entry.view.upgrade() else {
                return false;
            };
            if entry.window_id == window_id && entry.document_id == document_id {
                views.push(view);
            }
            true
        });
        views
    });
    for view in views {
        view.update(cx, |view, cx| {
            if view.model.request().document_id != document_id {
                return;
            }
            view.model.mark_stale(None);
            view.sync_editor_after_model(None, cx);
            cx.notify();
        });
    }
}

/// 打开或聚焦指定原文档的独立 Diff 标签；需要宿主已安装 `ConflictDiffPortHandle`。
pub fn open_or_focus_conflict_diff(
    workbench: &mut Workbench,
    request: ConflictDiffRequest,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Result<(PaneId, TabId), String> {
    let port =
        current_conflict_diff_port(cx).ok_or_else(|| "冲突 Diff 宿主端口尚未安装".to_owned())?;
    let item_id = conflict_diff_item_id(request.document_id);
    if let Some((pane_id, entry)) = workbench
        .pane_tree()
        .all_tabs()
        .into_iter()
        .find(|(_, entry)| entry.item.item_id() == item_id)
    {
        let tab_id = entry.tab_id;
        workbench
            .set_active_tab(pane_id, tab_id, window, cx)
            .map_err(|error| error.to_string())?;
        return Ok((pane_id, tab_id));
    }
    let pane_id = choose_conflict_diff_pane(workbench, request.document_id, cx);
    let window_id = workbench.window_id();
    let weak_workbench = cx.entity().downgrade();
    let tab_id = TabId::from_uuid(item_id.as_uuid());
    let view_request = request.clone();
    let view = cx.new(|cx| {
        ConflictDiffTabView::new(
            view_request,
            port,
            weak_workbench,
            window_id,
            pane_id,
            tab_id,
            cx,
        )
    });
    let item = AnyPaneItem::new(ConflictDiffPaneItem {
        item_id,
        view: view.clone(),
    });
    let actual_pane = pane_id;
    workbench
        .open_item_in_pane(actual_pane, item, true, cx)
        .map_err(|error| error.to_string())?;
    register_conflict_diff_tab(item_id, window_id, request.document_id, view.downgrade());
    let focus = view.read(cx).focus_handle.clone();
    window.focus(&focus, cx);
    view.update(cx, |view, cx| view.start_capture(window, cx));
    Ok((actual_pane, tab_id))
}

/// 优先在原文档已挂载的窗格打开 Diff 标签，使关闭/保存后更容易回到原稿；找不到时用焦点窗格。
fn choose_conflict_diff_pane(workbench: &Workbench, document_id: DocumentId, cx: &App) -> PaneId {
    let focused = workbench.focused_pane_id();
    let mut fallback = None;
    for (pane_id, entry) in workbench.pane_tree().all_tabs() {
        if entry.item.shared_document_id(cx) == Some(document_id) {
            if pane_id == focused {
                return focused;
            }
            if fallback.is_none() {
                fallback = Some(pane_id);
            }
        }
    }
    fallback.unwrap_or(focused)
}

/// 工具栏动作回调别名；避免多个按钮构造点重复展开 `Rc<dyn Fn(...)>`，
/// 也保持保存/重比较/逐块动作在鼠标与键盘路径上调用同一入口。
type TabAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// 工具栏与对话框动作的持久焦点句柄：跨刷新复用，Tab 循环、焦点环和 Enter/Space 激活
/// 都指向同一批句柄，避免每次重绘后焦点丢失或落到看不见的按钮上。
struct TabFocusHandles {
    prev: FocusHandle,
    next: FocusHandle,
    use_disk: FocusHandle,
    keep_current: FocusHandle,
    keep_both: FocusHandle,
    recompare: FocusHandle,
    discard_draft: FocusHandle,
    cancel_discard: FocusHandle,
    confirm_discard: FocusHandle,
    save: FocusHandle,
    retry_capture: FocusHandle,
}

impl TabFocusHandles {
    /// 在视图创建时一次分配全部句柄，保证后台刷新与模型更新不重建焦点身份。
    fn new(cx: &mut Context<ConflictDiffTabView>) -> Self {
        Self {
            prev: cx.focus_handle(),
            next: cx.focus_handle(),
            use_disk: cx.focus_handle(),
            keep_current: cx.focus_handle(),
            keep_both: cx.focus_handle(),
            recompare: cx.focus_handle(),
            discard_draft: cx.focus_handle(),
            cancel_discard: cx.focus_handle(),
            confirm_discard: cx.focus_handle(),
            save: cx.focus_handle(),
            retry_capture: cx.focus_handle(),
        }
    }
}

/// 右侧差异行背景的排版缓存键；只缓存与文本流形相关的输入，块选择与活动态
/// 由每帧轻量计算，避免切换活动块也重排整份草稿。
#[derive(Clone, PartialEq, Eq)]
struct DiffBackdropCacheKey {
    text: String,
    width_bits: u32,
    font_size_bits: u32,
    line_height_bits: u32,
    gutter_width_bits: u32,
}

#[derive(Default)]
struct DiffBackdropCache {
    key: Option<DiffBackdropCacheKey>,
    lines: Vec<WrappedLine>,
}

/// 独立 Diff 标签视图；每个标签独立持模型/编辑器/异步代次，切换标签不会串文档或丢草稿。
pub struct ConflictDiffTabView {
    model: ConflictDiffModel,
    port: Arc<dyn ConflictDiffPort>,
    workbench: WeakEntity<Workbench>,
    window_id: Uuid,
    pane_id: PaneId,
    tab_id: TabId,
    focus_handle: FocusHandle,
    editor: Option<Entity<SourceLine>>,
    _editor_subscription: Option<Subscription>,
    suppress_editor_events: bool,
    capture_generation: u64,
    confirm_discard: bool,
    save_generation: u64,
    last_reported_dirty: bool,
    last_small_size: f32,
    width_slot: Rc<Cell<f32>>,
    editor_width_slot: Rc<Cell<f32>>,
    inline_scroll: ScrollHandle,
    disk_scroll: ScrollHandle,
    draft_scroll: ScrollHandle,
    action_focus: TabFocusHandles,
    backdrop_cache: Rc<RefCell<DiffBackdropCache>>,
}

impl ConflictDiffTabView {
    /// 构造空白加载态视图；后台捕获与编辑器挂载由打开入口/首帧同步驱动。
    #[allow(clippy::too_many_arguments)]
    fn new(
        request: ConflictDiffRequest,
        port: Arc<dyn ConflictDiffPort>,
        workbench: WeakEntity<Workbench>,
        window_id: Uuid,
        pane_id: PaneId,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            model: ConflictDiffModel::new(request),
            port,
            workbench,
            window_id,
            pane_id,
            tab_id,
            focus_handle: cx.focus_handle(),
            editor: None,
            _editor_subscription: None,
            suppress_editor_events: false,
            capture_generation: 0,
            confirm_discard: false,
            save_generation: 0,
            last_reported_dirty: false,
            last_small_size: 12.0,
            width_slot: Rc::new(Cell::new(0.0)),
            editor_width_slot: Rc::new(Cell::new(0.0)),
            inline_scroll: ScrollHandle::new(),
            disk_scroll: ScrollHandle::new(),
            draft_scroll: ScrollHandle::new(),
            action_focus: TabFocusHandles::new(cx),
            backdrop_cache: Rc::new(RefCell::new(DiffBackdropCache::default())),
        }
    }

    /// 普通重比较总是保留草稿；放弃路径必须经独立的二次确认入口。
    fn start_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_capture_with_mode(false, window, cx);
    }

    /// 后台捕获带上确认模式，但直到新比较完整且未过期时才允许替换草稿。
    fn start_capture_with_mode(
        &mut self,
        discard_draft: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (discard_draft && !self.model.has_rebase_conflict())
            || self.model.capture_pending()
            || matches!(
                self.model.save_state(),
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
        {
            return;
        }
        self.confirm_discard = false;
        self.model.begin_capture();
        self.capture_generation = self.capture_generation.wrapping_add(1);
        let generation = self.capture_generation;
        let request = self.model.request().clone();
        let rebase_input = (!discard_draft)
            .then(|| self.model.rebase_input())
            .flatten();
        let port = Arc::clone(&self.port);
        let task: Task<()> = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let capture = port.capture(&request)?;
                    let outcome = compute_conflict_outcome(&capture)?;
                    let prepared =
                        rebase_input.map(|input| input.prepare(Arc::clone(&capture.old.text)));
                    Ok::<_, String>((capture, outcome, prepared))
                })
                .await;
            let _ = weak.update_in(cx, |view, window, cx| {
                view.finish_capture(generation, discard_draft, result, window, cx);
            });
        });
        task.detach();
        self.sync_editor_after_model(None, cx);
        cx.notify();
    }

    /// 安装后台结果时复核确认模式；任何捕获错误都保留旧草稿和撤销历史。
    fn finish_capture(
        &mut self,
        generation: u64,
        discard_draft: bool,
        result: Result<
            (
                super::DiffCapture,
                super::DiffOutcome,
                Option<PreparedRebase>,
            ),
            String,
        >,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.capture_generation {
            return;
        }
        let was_initial = self.model.comparison().is_none();
        match result {
            Ok((capture, outcome, prepared)) => {
                let installed = if was_initial {
                    self.model.install_initial_comparison(capture, outcome)
                } else if discard_draft {
                    self.model.install_discarded_recompare(capture, outcome)
                } else if prepared.is_some() {
                    self.model
                        .install_prepared_recompare(capture, outcome, prepared)
                } else {
                    self.model.install_recompare(capture, outcome)
                };
                if let Err(error) = installed {
                    self.model.fail_capture(error);
                }
            }
            Err(message) => self.model.fail_capture(message),
        }
        self.report_dirty_if_changed(cx);
        self.sync_editor_after_model(None, cx);
        // 仅在首次加载完成且本视图仍持有键盘焦点时把焦点交给结果编辑器；
        // 后台重比较或用户已切走标签时不抢焦点。
        if was_initial
            && self.model.is_ready()
            && self.model.draft().is_some()
            && self.focus_handle.is_focused(window)
            && let Some(editor) = self.editor.clone()
        {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// 构建或复用原生多行结果编辑器；单个 `SourceLine` 承载整份草稿，直接复用既有
    /// IME/选区/折行/输入能力，通过 host action 把撤销/剪贴板/行操作交回模型以保护手改跟踪。
    fn ensure_editor(&mut self, cx: &mut Context<Self>) -> Entity<SourceLine> {
        if let Some(editor) = &self.editor {
            return editor.clone();
        }
        let weak_view = cx.weak_entity();
        let entity = cx.new(|cx| {
            let mut line = SourceLine::new(String::new(), cx);
            line.set_soft_wrap(true, cx);
            line.set_show_line_numbers(true, cx);
            let handler_view = weak_view.clone();
            line.set_host_action_handler(move |action, window, cx| {
                let _ = handler_view.update(cx, |view, cx| {
                    view.handle_editor_host_action(action, window, cx);
                });
            });
            line
        });
        let subscription = cx.subscribe(&entity, |this, _line, event: &SourceLineEvent, cx| {
            this.on_editor_event(event, cx);
        });
        self.editor = Some(entity.clone());
        self._editor_subscription = Some(subscription);
        entity
    }

    /// 把模型草稿同步到编辑器：文本未变时只更新只读/选区与高亮，避免光标跳动；
    /// 程序化同步不触发 `Edited`，防止把回写当作手改重新计入历史。
    fn sync_editor_after_model(&mut self, selection: Option<Range<usize>>, cx: &mut Context<Self>) {
        let Some(draft_text) = self.model.draft().map(|draft| draft.text().to_owned()) else {
            if let Some(editor) = self.editor.clone() {
                editor.update(cx, |line, cx| {
                    line.set_read_only(true);
                    cx.notify();
                });
            }
            return;
        };
        let editor = self.ensure_editor(cx);
        let editable = self.model.can_edit_draft() && !self.model.is_readonly();
        let current_selection = editor.read(cx).selected_range();
        let has_explicit_selection = selection.is_some();
        let target_selection = clamp_selection(&draft_text, selection.unwrap_or(current_selection));
        let old_len = editor.read(cx).text().len();
        self.suppress_editor_events = true;
        editor.update(cx, |line, cx| {
            line.set_read_only(!editable);
            if line.text() != draft_text {
                line.replace_text_in_visible_range(
                    0..old_len,
                    &draft_text,
                    Some(target_selection),
                    false,
                    cx,
                );
            } else if has_explicit_selection {
                line.set_selection(target_selection, false, cx);
            }
            cx.notify();
        });
        self.suppress_editor_events = false;
        // 不把差异范围写入编辑器搜索高亮：SourceLine 的搜索样式固定使用主题的
        // 黄/橙 find 颜色且带描边，与左侧浅红语义不对应；改由独立低饱和背景层
        // 绘制新增色，确保光标、选区与 IME 组合样式保持原有行为。
        if let Some(editor) = self.editor.clone() {
            editor.update(cx, |line, cx| {
                if !line.search_highlights().0.is_empty() {
                    line.set_search_highlights(Vec::new(), None, cx);
                }
            });
        }
    }

    /// 处理来自结果编辑器的文本变化：只接受模型允许的编辑并把新全文交由统一最小范围管线，
    /// 写盘/重比较中拒绝的编辑立即回滚到权威草稿，避免界面与模型分叉。
    fn on_editor_event(&mut self, event: &SourceLineEvent, cx: &mut Context<Self>) {
        if self.suppress_editor_events {
            return;
        }
        let SourceLineEvent::Edited { text, .. } = event else {
            return;
        };
        if !self.model.can_edit_draft() {
            self.sync_editor_after_model(None, cx);
            cx.notify();
            return;
        }
        let changed = self.model.apply_user_text(text);
        if changed.is_none() && self.model.draft_text() != text.as_str() {
            self.sync_editor_after_model(None, cx);
        } else {
            self.report_dirty_if_changed(cx);
        }
        cx.notify();
    }

    /// 处理编辑器委托给宿主的操作（撤销/重做/Enter/剪贴板/行操作）：统一走模型编辑管线并
    /// 在完成后一次性回写文本与选区，避免 `Entity` 订阅回调重入或手改漏记。
    fn handle_editor_host_action(
        &mut self,
        action: SourceLineHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.can_edit_draft() {
            return;
        }
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let (selection, reversed) = {
            let line = editor.read(cx);
            (line.selected_range(), line.selection_reversed())
        };
        match action {
            SourceLineHostAction::Undo | SourceLineHostAction::Redo => {
                if editor.read(cx).has_ime_composition() {
                    editor.update(cx, |line, cx| {
                        let _ = line.finish_ime_composition(window, cx);
                    });
                    return;
                }
                let result = if matches!(action, SourceLineHostAction::Undo) {
                    self.model.undo()
                } else {
                    self.model.redo()
                };
                if let Some(result) = result {
                    let caret = clamp_caret(self.model.draft_text(), result.range.end);
                    self.sync_editor_after_model(Some(caret..caret), cx);
                    self.report_dirty_if_changed(cx);
                    cx.notify();
                }
            }
            SourceLineHostAction::InsertNewline => {
                self.apply_editor_edit(selection, "\n", None, cx);
            }
            SourceLineHostAction::Copy => {
                self.copy_editor_selection(&editor, &selection, cx);
            }
            SourceLineHostAction::Cut => {
                if self.copy_editor_selection(&editor, &selection, cx) {
                    self.apply_editor_edit(
                        selection.clone(),
                        "",
                        Some(selection.start..selection.start),
                        cx,
                    );
                }
            }
            SourceLineHostAction::Paste => {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    let normalized = normalize_pasted_newlines(&text);
                    self.apply_editor_edit(selection, &normalized, None, cx);
                }
            }
            SourceLineHostAction::SelectAll => {
                editor.update(cx, |line, cx| {
                    let len = line.text().len();
                    line.set_selection(0..len, false, cx);
                });
            }
            SourceLineHostAction::LineOperation(operation) => {
                // 编辑器的 Tab/Shift+Tab 在 BlockEditor 上下文中先绑定为缩进动作；
                // 在 Diff 结果编辑区把它们转为工具条焦点循环，避免用户被困在编辑器或误改缩进。
                match operation {
                    LineOperation::Indent => self.cycle_tab_focus(false, window, cx),
                    LineOperation::Outdent => self.cycle_tab_focus(true, window, cx),
                    _ => {
                        let text = self.model.draft_text().to_owned();
                        if let Some(edit) =
                            plan_line_operation(&text, selection.clone(), reversed, operation)
                        {
                            self.apply_editor_edit(
                                edit.range,
                                &edit.replacement,
                                Some(edit.selection),
                                cx,
                            );
                        }
                    }
                }
            }
            SourceLineHostAction::MoveToDocumentStart { .. } => {
                self.sync_editor_after_model(Some(0..0), cx);
                cx.notify();
            }
            SourceLineHostAction::MoveToDocumentEnd { .. } => {
                let caret = clamp_caret(self.model.draft_text(), self.model.draft_text().len());
                self.sync_editor_after_model(Some(caret..caret), cx);
                cx.notify();
            }
            // 单个 SourceLine 已含全部硬行；剩余边界/翻页动作不改变草稿，保持 no-op。
            SourceLineHostAction::MoveUp { .. }
            | SourceLineHostAction::MoveDown { .. }
            | SourceLineHostAction::MoveLeftBoundary { .. }
            | SourceLineHostAction::MoveRightBoundary { .. }
            | SourceLineHostAction::PageUp { .. }
            | SourceLineHostAction::PageDown { .. }
            | SourceLineHostAction::BackspaceAtStart
            | SourceLineHostAction::DeleteAtEnd => {}
        }
    }

    /// 通过模型执行一次来自编辑器的显式编辑并同步回编辑器与选区，失败时回滚到权威文本。
    fn apply_editor_edit(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        preferred_selection: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.model.apply_user_edit(range, replacement) else {
            self.sync_editor_after_model(None, cx);
            cx.notify();
            return;
        };
        let selection = match preferred_selection {
            Some(selection) => clamp_selection(self.model.draft_text(), selection),
            None => {
                let caret = clamp_caret(self.model.draft_text(), result.range.end);
                caret..caret
            }
        };
        self.sync_editor_after_model(Some(selection), cx);
        self.report_dirty_if_changed(cx);
        cx.notify();
    }

    /// 复制编辑器当前选区到剪贴板；空选区不覆盖剪贴板并返回 false。
    fn copy_editor_selection(
        &self,
        editor: &Entity<SourceLine>,
        selection: &Range<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        if selection.is_empty() {
            return false;
        }
        let Some(selected) = editor
            .read(cx)
            .text()
            .get(selection.clone())
            .map(ToOwned::to_owned)
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(selected));
        true
    }

    /// 触发“合并并保存”：模型通过门禁后冻结绑定与草稿，后台调用端口；结果按保存代次
    /// 安装，成功自动关闭 Diff 标签并回焦原文档，失败/过期保留草稿与错误。
    fn request_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.model.begin_save() else {
            return;
        };
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;
        let port = Arc::clone(&self.port);
        self.sync_editor_after_model(None, cx);
        cx.notify();
        let task: Task<()> = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move { port.save_resolved(request) })
                .await;
            let _ = weak.update_in(cx, |view, window, cx| {
                view.finish_save(generation, result, window, cx);
            });
        });
        task.detach();
    }

    /// 安装保存结果：成功回执刷新为已保存并关闭标签；失败分类记录可重试或过期状态，
    /// 任何失败都只更新状态和提示，绝不丢弃草稿或自动重排比较。
    fn finish_save(
        &mut self,
        generation: u64,
        result: Result<ConflictSaveOutcome, ConflictSaveError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.save_generation {
            return;
        }
        match result {
            Ok(outcome) => {
                self.model.finish_save_ok(outcome);
                self.report_dirty_if_changed(cx);
                self.sync_editor_after_model(None, cx);
                self.close_tab_and_focus_origin(window, cx);
            }
            Err(error) => {
                self.model.finish_save_error(error);
                self.report_dirty_if_changed(cx);
                self.sync_editor_after_model(None, cx);
                cx.notify();
            }
        }
    }

    /// 保存成功后延后一拍关闭自己并切回仍挂载的原文档标签：当前仍处于视图更新回调内，
    /// 若立即走 Workbench 关闭路径会再次读取自身 `can_detach` 造成重入 panic，因此先通过
    /// `window.defer` 退出更新栈，再按正常关闭路径卸载并恢复原稿焦点。
    fn close_tab_and_focus_origin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let weak_workbench = self.workbench.clone();
        let pane_id = self.pane_id;
        let tab_id = self.tab_id;
        let document_id = self.model.request().document_id;
        window.defer(cx, move |window, cx| {
            let Some(workbench_entity) = weak_workbench.upgrade() else {
                return;
            };
            workbench_entity.update(cx, |workbench, workbench_cx| {
                let origin = {
                    let focused = workbench.focused_pane_id();
                    let mut fallback = None;
                    for (pane, entry) in workbench.pane_tree().all_tabs() {
                        if entry.item.shared_document_id(workbench_cx) == Some(document_id) {
                            if pane == focused {
                                fallback = Some((pane, entry.tab_id));
                                break;
                            }
                            if fallback.is_none() {
                                fallback = Some((pane, entry.tab_id));
                            }
                        }
                    }
                    fallback
                };
                let _ = workbench.request_close_tab(pane_id, tab_id, window, workbench_cx);
                if let Some((pane, tab)) = origin {
                    let _ = workbench.set_active_tab(pane, tab, window, workbench_cx);
                }
            });
        });
    }

    /// 对当前活动块应用逐块选择，更新编辑器高亮/光标并同步标签脏点；被拒绝时回滚到权威草稿。
    fn apply_block_choice(&mut self, index: usize, choice: BlockChoice, cx: &mut Context<Self>) {
        match self.model.apply_block_choice(index, choice) {
            Ok(result) => {
                let caret = clamp_caret(self.model.draft_text(), result.range.end);
                self.sync_editor_after_model(Some(caret..caret), cx);
                self.report_dirty_if_changed(cx);
            }
            Err(_) => {
                self.sync_editor_after_model(None, cx);
            }
        }
        cx.notify();
    }

    /// 上下跳转差异块：不循环；窄窗滚动行内差异，宽窗同步把磁盘行与结果编辑器的
    /// 对应位置滚入视口，避免长文档只移动活动块却看不到任一侧目标。
    fn navigate_block(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = if next {
            self.model.next_block()
        } else {
            self.model.previous_block()
        };
        if let Some(index) = target {
            self.inline_scroll.scroll_to_item(index);
            if let Some(block) = self.model.block(index).cloned() {
                let disk_line = block
                    .new_lines
                    .start
                    .min(MAX_DISK_RENDER_LINES.saturating_sub(1));
                self.disk_scroll.scroll_to_item(disk_line);
                let draft_text = self.model.draft_text().to_owned();
                let target_line = match block.draft_range.as_ref() {
                    Some(range) => line_index_at_offset(&draft_text, range.start),
                    None => block
                        .old_lines
                        .start
                        .min(display_source_lines(&draft_text).len().saturating_sub(1)),
                };
                self.scroll_editor_to_line(&draft_text, target_line, window);
            }
            cx.notify();
        }
    }

    /// 把结果编辑器滚动到指定硬行附近；只在目标当前不在视口时移动，避免短文档
    /// 导航时无谓跳动，长文档则以 1/4 视口留白定位，保证软折行后的目标行仍可见。
    fn scroll_editor_to_line(&mut self, text: &str, line_index: usize, window: &mut Window) {
        let small_size = self.last_small_size;
        let row_height = diff_row_height(small_size);
        let row_height_px = px(row_height);
        let editor_width = self.editor_width_slot.get();
        let hard_line_count = display_source_lines(text).len().max(1);
        let font_size_px = px(small_size);
        let gutter_width = source_line_number_gutter_width(hard_line_count, font_size_px);
        let target_y = if editor_width > 1.0 && !text.is_empty() {
            let wrap_width = (editor_width - f32::from(gutter_width)).max(1.0);
            let style_font = font(source_monospace_font_family());
            let run = TextRun {
                len: text.len(),
                font: style_font,
                color: Hsla {
                    h: 0.0,
                    s: 0.0,
                    l: 0.0,
                    a: 1.0,
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_text(
                    SharedString::from(text.to_owned()),
                    font_size_px,
                    &[run],
                    Some(px(wrap_width)),
                    None,
                )
                .ok()
                .and_then(|lines| {
                    let line_count = lines.len();
                    let clamped = line_index.min(line_count.saturating_sub(1));
                    lines.iter().take(clamped).try_fold(0.0_f32, |top, line| {
                        let height = f32::from(line.size(row_height_px).height);
                        (height > 0.0).then_some(top + height)
                    })
                })
                .unwrap_or(line_index as f32 * row_height)
        } else {
            line_index as f32 * row_height
        };
        let offset_top = -f32::from(self.draft_scroll.offset().y);
        let viewport_height =
            f32::from(self.draft_scroll.bounds().size.height).max(row_height * 6.0);
        if target_y >= offset_top && target_y + row_height <= offset_top + viewport_height {
            return;
        }
        let max_scroll = (-f32::from(self.draft_scroll.max_offset().y)).max(0.0);
        let desired = (target_y - viewport_height * 0.25).clamp(0.0, max_scroll);
        self.draft_scroll
            .set_offset(gpui::point(px(0.0), px(-desired)));
    }

    /// 从结果编辑器出发按视觉顺序循环 Tab 焦点：编辑器 → 导航/块动作 → 重新比较 → 合并保存；
    /// 只把当前可用控件放进循环，禁用或不可见的动作自动跳过，避免焦点卡在不存在按钮上。
    fn cycle_tab_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let handles = self.tab_focus_cycle_handles(cx);
        if handles.is_empty() {
            return;
        }
        let current = handles.iter().position(|handle| handle.is_focused(window));
        let next = match (current, backwards) {
            (Some(index), false) => (index + 1) % handles.len(),
            (Some(index), true) => (index + handles.len() - 1) % handles.len(),
            (None, false) => 0,
            (None, true) => handles.len() - 1,
        };
        window.focus(&handles[next], cx);
        cx.notify();
    }

    /// 按当前可见/可用状态构建焦点顺序；编辑器始终在首位，便于从工具栏循环回编辑。
    fn tab_focus_cycle_handles(&self, cx: &App) -> Vec<FocusHandle> {
        let mut handles = Vec::new();
        let editor_handle = self
            .editor
            .as_ref()
            .map(|editor| editor.read(cx).focus_handle(cx));
        handles.push(editor_handle.unwrap_or_else(|| self.focus_handle.clone()));
        let comparison_ready = self
            .model
            .comparison()
            .is_some_and(|comparison| comparison.result().is_some());
        let total = self.model.blocks().len();
        if comparison_ready {
            let active = self.model.active_block_index();
            if active.is_some_and(|index| index > 0) {
                handles.push(self.action_focus.prev.clone());
            }
            if active.is_some_and(|index| index + 1 < total) {
                handles.push(self.action_focus.next.clone());
            }
            if let Some(index) = active
                && self.model.can_apply_block(index)
            {
                handles.push(self.action_focus.use_disk.clone());
                handles.push(self.action_focus.keep_current.clone());
                handles.push(self.action_focus.keep_both.clone());
            }
            if self.can_recompare() {
                handles.push(self.action_focus.recompare.clone());
            }
        } else if matches!(
            self.model.load_state(),
            ConflictDiffLoadState::Failed { .. }
        ) && !self.model.capture_pending()
        {
            handles.push(self.action_focus.retry_capture.clone());
        }
        if self.model.has_rebase_conflict() && !self.model.capture_pending() {
            if self.confirm_discard {
                handles.push(self.action_focus.cancel_discard.clone());
                handles.push(self.action_focus.confirm_discard.clone());
            } else {
                handles.push(self.action_focus.discard_draft.clone());
            }
        }
        if self.model.can_save() {
            handles.push(self.action_focus.save.clone());
        }
        handles
    }

    /// 重新比较按钮与顶部工具条的启用条件；捕获中与保存中/已保存阶段都不可重复发起。
    fn can_recompare(&self) -> bool {
        !self.model.capture_pending()
            && !matches!(
                self.model.save_state(),
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
    }

    /// 判断当前窗格实际宽度是否采用窄窗行内布局；未预绘制前默认宽布局，首帧后按探针修正。
    fn use_inline_layout(&self) -> bool {
        conflict_diff_uses_inline_layout(self.width_slot.get())
    }

    /// 关闭/分离门禁：保存中禁止关闭避免写盘结果迟到丢失；编辑器存在活动 IME 组合时先完成组合。
    fn detach_guard(&self, cx: &App) -> DetachGuard {
        if matches!(self.model.save_state(), ConflictDiffSaveState::Saving) {
            return DetachGuard::Saving;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).has_ime_composition())
        {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// 脏点变化时才通知 Workbench 重绘，既保持标签脏点及时更新，也避免每次键入重绘整窗壳层。
    fn report_dirty_if_changed(&mut self, cx: &mut Context<Self>) {
        let dirty = self.model.has_unsaved_draft();
        if dirty == self.last_reported_dirty {
            return;
        }
        self.last_reported_dirty = dirty;
        if let Some(workbench) = self.workbench.upgrade() {
            workbench.update(cx, |_workbench, cx| cx.notify());
        }
    }
}

impl Focusable for ConflictDiffTabView {
    /// 标签根焦点句柄供 Workbench 切换标签时聚焦；实际文本输入可点击进入结果编辑器。
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for ConflictDiffTabView {
    /// 释放时同步清理本窗口登记项，避免已关闭标签继续接收陈旧标记或占用弱引用槽位。
    fn drop(&mut self) {
        let window_id = self.window_id;
        let document_id = self.model.request().document_id;
        CONFLICT_DIFF_TABS.with(|tabs| {
            let mut tabs = tabs.borrow_mut();
            tabs.retain(|(_, entry)| {
                entry.view.upgrade().is_some()
                    && !(entry.window_id == window_id && entry.document_id == document_id)
            });
        });
    }
}

/// `PaneItemHandle` 包装：只暴露工具标签契约，不参与共享文档租约/会话/路径路由。
struct ConflictDiffPaneItem {
    item_id: PaneItemId,
    view: Entity<ConflictDiffTabView>,
}

impl PaneItemHandle for ConflictDiffPaneItem {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    /// 借用现有非文档工具页格式，让顶栏自动隐藏与 Diff 无关的格式菜单；
    /// 条目识别由 `is_conflict_diff_item` 的登记表负责，不依赖此格式值。
    fn format_id(&self) -> FormatId {
        FormatId::SETTINGS
    }

    /// 不返回目标路径，防止工作区“按路径打开”把原文档请求误路由到 Diff 标签。
    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        None
    }

    /// 独立 Diff 标签不是共享文档视图，不持租约、不参与多视图计数与恢复清理。
    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }

    fn title(&self, cx: &App) -> SharedString {
        let strings = current_i18n(cx);
        SharedString::from(self.view.read(cx).model.title(is_chinese_strings(&strings)))
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.view.read(cx).model.has_unsaved_draft()
    }

    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        DocumentCapabilities {
            selectable_text: true,
            ..DocumentCapabilities::default()
        }
    }

    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::Ephemeral
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::Save => {
                let view = self.view.clone();
                view.update(cx, |view, cx| view.request_save(window, cx));
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo => {
                let changed = self.view.update(cx, |view, cx| {
                    if !view.model.can_edit_draft() {
                        return false;
                    }
                    let Some(result) = view.model.undo() else {
                        return false;
                    };
                    let caret = clamp_caret(view.model.draft_text(), result.range.end);
                    view.sync_editor_after_model(Some(caret..caret), cx);
                    view.report_dirty_if_changed(cx);
                    cx.notify();
                    true
                });
                if changed {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::Redo => {
                let changed = self.view.update(cx, |view, cx| {
                    if !view.model.can_edit_draft() {
                        return false;
                    }
                    let Some(result) = view.model.redo() else {
                        return false;
                    };
                    let caret = clamp_caret(view.model.draft_text(), result.range.end);
                    view.sync_editor_after_model(Some(caret..caret), cx);
                    view.report_dirty_if_changed(cx);
                    cx.notify();
                    true
                });
                if changed {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            _ => CommandDispatchResult::Unsupported(
                "conflict diff tab only handles save/undo/redo directly".to_owned(),
            ),
        }
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.view.read(cx).detach_guard(cx)
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id(),
            file_path: None,
            shared_document_id: None,
            dirty: self.view.read(cx).model.has_unsaved_draft(),
            view_state: WorkspaceSessionPaneViewState::default(),
        }
    }

    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> anyhow::Result<AnyPaneItem> {
        anyhow::bail!("conflict diff tab is window-scoped ephemeral and cannot be forked")
    }

    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> anyhow::Result<PreparedSave> {
        Ok(PreparedSave::Unsupported(
            "conflict diff tab saves through the merge-and-save port".to_owned(),
        ))
    }

    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> anyhow::Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        StatusBarContribution {
            mode_label: Some(SharedString::from(if zh { "差异" } else { "Diff" })),
            read_only: self.view.read(cx).model.is_readonly(),
            ..StatusBarContribution::default()
        }
    }

    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let view = self.view.read(cx);
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let title = view.model.title(zh);
        let blocks = view.model.blocks().len();
        let active = view.model.active_block_index().map_or(0, |index| index + 1);
        let status = if blocks == 0 {
            if zh {
                "无差异".to_owned()
            } else {
                "No differences".to_owned()
            }
        } else if zh {
            format!("差异 {active} / {blocks}")
        } else {
            format!("Change {active} / {blocks}")
        };
        let error = match view.model.save_state() {
            ConflictDiffSaveState::Failed { message, .. } => Some(message.clone()),
            _ => view.model.capture_error().map(str::to_owned),
        };
        PaneAccessibilitySnapshot {
            title,
            dirty: view.model.has_unsaved_draft(),
            status,
            error,
            busy: view.model.capture_pending()
                || matches!(view.model.save_state(), ConflictDiffSaveState::Saving),
            ..PaneAccessibilitySnapshot::default()
        }
    }

    fn dispatch_accessibility_action(
        &self,
        _action: PaneAccessibilityAction,
        _window: &mut Window,
        _cx: &mut App,
    ) -> bool {
        false
    }

    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState::default()
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let (editor, fallback) = {
            let view = self.view.read(cx);
            (view.editor.clone(), view.focus_handle.clone())
        };
        match editor {
            Some(editor) => editor.read(cx).focus_handle(cx),
            None => fallback,
        }
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some(SharedString::from("icon/ui/files.svg"))
    }
}

impl Render for ConflictDiffTabView {
    /// 渲染完整 Diff 标签：顶部只保留一组轻量工具（宽窗单行左右分组、窄窗合理换行），
    /// 主体按实测窗格宽切换左右对照或行内增删，全部颜色/字号来自现有主题令牌。
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let body_size = theme.typography.dialog_body_size.clamp(12.0, 14.0);
        let small_size = (body_size * 0.86).max(11.0);
        self.last_small_size = small_size;
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let width_slot = Rc::clone(&self.width_slot);
        let weak_view = cx.weak_entity();
        let bounds_probe = canvas(
            move |bounds, window, cx| {
                let width = f32::from(bounds.size.width);
                let previous = width_slot.get();
                width_slot.set(width);
                if conflict_diff_uses_inline_layout(previous)
                    != conflict_diff_uses_inline_layout(width)
                {
                    let weak = weak_view.clone();
                    window.defer(cx, move |_window, cx| {
                        let _ = weak.update(cx, |_view, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let inline = self.use_inline_layout();
        let toolbar = self.render_toolbar(&theme, visual_preferences, zh, inline, small_size, cx);
        let status_line = self.render_status_line(&theme, visual_preferences, zh, small_size, cx);
        let body = self.render_body(&theme, &strings, zh, body_size, small_size, cx);

        div()
            .id("conflict-diff-tab-root")
            .debug_selector(|| "conflict-diff-tab-root".to_owned())
            .key_context("ConflictDiffTab")
            .track_focus(&self.focus_handle)
            .when(self.confirm_discard, |root| {
                root.on_action(cx.listener(
                    |this, _: &gmark_ui::actions::DismissTransientUi, window, cx| {
                        this.confirm_discard = false;
                        if let Some(editor) = &this.editor {
                            window.focus(&editor.read(cx).focus_handle(cx), cx);
                        }
                        cx.notify();
                    },
                ))
            })
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.confirm_discard {
                    this.confirm_discard = false;
                    if let Some(editor) = &this.editor {
                        window.focus(&editor.read(cx).focus_handle(cx), cx);
                    }
                    cx.notify();
                    window.prevent_default();
                    cx.stop_propagation();
                } else if event.keystroke.key == "tab" {
                    this.cycle_tab_focus(event.keystroke.modifiers.shift, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .text_size(px(body_size))
            .child(bounds_probe)
            .child(toolbar)
            .when_some(status_line, |this, line| this.child(line))
            .child(body)
    }
}

impl ConflictDiffTabView {
    /// 顶部工具条：去掉重复文件名，宽窗单行左右分组（导航/块动作归左、重比较/唯一主保存归右），
    /// 窄窗拆成两行并按可用宽度换行；状态徽标保持小字克制，主操作始终只有一个。
    #[allow(clippy::too_many_arguments)]
    fn render_toolbar(
        &self,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
        zh: bool,
        inline: bool,
        small_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let entity = cx.entity();
        let comparison_ready = self
            .model
            .comparison()
            .is_some_and(|comparison| comparison.result().is_some());
        let total = self.model.blocks().len();
        let active = self.model.active_block_index();
        let mut left = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w(px(0.0))
            .flex_wrap();
        if comparison_ready {
            let prev_disabled = active.is_none_or(|index| index == 0);
            let next_disabled = active.is_none_or(|index| index + 1 >= total);
            let prev_entity = entity.clone();
            let prev_activate: TabAction = Rc::new(move |window, cx| {
                prev_entity.update(cx, |this, cx| {
                    this.navigate_block(false, window, cx);
                });
            });
            let next_entity = entity.clone();
            let next_activate: TabAction = Rc::new(move |window, cx| {
                next_entity.update(cx, |this, cx| {
                    this.navigate_block(true, window, cx);
                });
            });
            left = left
                .child(tab_button(
                    theme,
                    visual_preferences,
                    "conflict-diff-prev",
                    None,
                    Some("icon/ui/chevron-up.svg"),
                    ButtonVariant::Ghost,
                    prev_disabled,
                    &self.action_focus.prev,
                    Some(pick(zh, "上一处", "Previous")),
                    false,
                    prev_activate,
                ))
                .child(tab_button(
                    theme,
                    visual_preferences,
                    "conflict-diff-next",
                    None,
                    Some("icon/ui/chevron-down.svg"),
                    ButtonVariant::Ghost,
                    next_disabled,
                    &self.action_focus.next,
                    Some(pick(zh, "下一处", "Next")),
                    false,
                    next_activate,
                ));
            let active_position = active.map_or(0, |index| index + 1);
            let count_label = if total == 0 {
                pick(zh, "无差异", "No differences")
            } else {
                SharedString::from(crate::i18n::document_diff_nav_label(
                    active_position,
                    total,
                    &current_i18n(cx),
                ))
            };
            left = left.child(
                div()
                    .debug_selector(|| "conflict-diff-count".to_owned())
                    .px(px(4.0))
                    .flex_shrink_0()
                    .text_size(px(small_size))
                    .text_color(wb.text_secondary)
                    .child(count_label),
            );
        }
        // 草稿脏状态由 Tab 蓝点与结果编辑器直接呈现，工具条不再插入“草稿已改”文本，
        // 避免首次选择/键入时徽标撑开左组导致按钮和鼠标命中位置横向位移。
        if self.model.is_stale() {
            left = left.child(
                div()
                    .debug_selector(|| "conflict-diff-stale-badge".to_owned())
                    .flex_shrink_0()
                    .text_size(px(small_size))
                    .text_color(wb.warning)
                    .child(pick(zh, "已过期", "Stale")),
            );
        }
        let inline_choices = if inline {
            active.map(|index| self.render_choice_buttons(theme, visual_preferences, zh, index, cx))
        } else {
            None
        };
        if !inline
            && comparison_ready
            && let Some(index) = active
        {
            left = left
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(16.0))
                        .mx(px(4.0))
                        .flex_shrink_0()
                        .bg(wb.border_subtle),
                )
                .child(self.render_choice_buttons(theme, visual_preferences, zh, index, cx));
        }
        let saving = matches!(self.model.save_state(), ConflictDiffSaveState::Saving);
        let save_label = pick(
            zh,
            if saving {
                "正在保存…"
            } else {
                "合并并保存"
            },
            if saving { "Saving…" } else { "Merge & Save" },
        );
        let recompare_entity = entity.clone();
        let recompare_activate: TabAction = Rc::new(move |window, cx| {
            recompare_entity.update(cx, |this, cx| {
                this.start_capture(window, cx);
            });
        });
        let save_entity = entity.clone();
        let save_activate: TabAction = Rc::new(move |window, cx| {
            save_entity.update(cx, |this, cx| {
                this.request_save(window, cx);
            });
        });
        let right = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(tab_button(
                theme,
                visual_preferences,
                "conflict-diff-recompare",
                Some(pick(zh, "重新比较", "Recompare")),
                Some("icon/ui/refresh.svg"),
                ButtonVariant::Ghost,
                !self.can_recompare(),
                &self.action_focus.recompare,
                None,
                false,
                recompare_activate,
            ))
            .child(tab_button(
                theme,
                visual_preferences,
                "conflict-diff-save",
                Some(save_label),
                None,
                ButtonVariant::Primary,
                !self.model.can_save(),
                &self.action_focus.save,
                None,
                false,
                save_activate,
            ));
        if inline {
            let top_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .flex_wrap()
                .min_w(px(0.0))
                .child(left)
                .child(right);
            let mut column = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .min_w(px(0.0))
                .px(px(DIFF_COLUMN_PAD_X))
                .pt(px(8.0))
                .pb(px(6.0))
                .child(top_row);
            if let Some(choices) = inline_choices {
                column = column.child(choices);
            }
            return column.into_any_element();
        }
        div()
            .debug_selector(|| "conflict-diff-toolbar".to_owned())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .min_w(px(0.0))
            .px(px(DIFF_COLUMN_PAD_X))
            .pt(px(8.0))
            .pb(px(6.0))
            .child(left)
            .child(right)
            .into_any_element()
    }

    /// 逐块选择按钮组：选中项用次级描边与勾选图标，未选项保持幽灵样式，
    /// 禁用时只显灰且不进入 Tab 循环；所有动作只更新草稿，不直接写盘。
    fn render_choice_buttons(
        &self,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
        zh: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_choice = self.model.block(index).and_then(|block| block.choice);
        let action_enabled = self.model.can_apply_block(index);
        let entity = cx.entity();
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_wrap()
            .min_w(px(0.0));
        let choices = [
            (
                "conflict-diff-use-disk",
                BlockChoice::KeepIncoming,
                "采用磁盘",
                "Use Disk",
                &self.action_focus.use_disk,
            ),
            (
                "conflict-diff-keep-current",
                BlockChoice::KeepLocal,
                "保留当前",
                "Keep Current",
                &self.action_focus.keep_current,
            ),
            (
                "conflict-diff-keep-both",
                BlockChoice::KeepBoth,
                "两者保留",
                "Keep Both",
                &self.action_focus.keep_both,
            ),
        ];
        for (id, choice, zh_label, en_label, focus) in choices {
            let selected = active_choice == Some(choice);
            let choice_entity = entity.clone();
            let activate: TabAction = Rc::new(move |_window, cx| {
                choice_entity.update(cx, |this, cx| {
                    this.apply_block_choice(index, choice, cx);
                });
            });
            row = row.child(tab_button(
                theme,
                visual_preferences,
                id,
                Some(pick(zh, zh_label, en_label)),
                selected.then_some("icon/ui/check.svg"),
                if selected {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                },
                !action_enabled,
                focus,
                None,
                true,
                activate,
            ));
        }
        row.into_any_element()
    }

    /// 将无法安全合并的恢复操作放在状态行；默认焦点是取消，失败不丢草稿。
    fn render_status_line(
        &self,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
        zh: bool,
        small_size: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let wb = &theme.colors.workbench;
        let (color, message) = if self.model.has_rebase_conflict() && self.confirm_discard {
            (
                wb.warning,
                pick(
                    zh,
                    "放弃比较草稿并从最新原稿重新比较？此操作不可撤销。",
                    "Discard the comparison draft and recompare from the latest original? This cannot be undone.",
                ),
            )
        } else if let Some(error) = self
            .model
            .capture_error()
            .filter(|_| self.model.has_rebase_conflict())
        {
            let message = if zh {
                SharedString::from(format!(
                    "原稿与草稿无法安全合并；草稿已保留。重比详情：{error}"
                ))
            } else {
                SharedString::from(format!(
                    "The original and draft cannot be safely merged; draft kept. Recompare details: {error}"
                ))
            };
            (wb.warning, message)
        } else if let Some(error) = self.model.capture_error() {
            (wb.warning, SharedString::from(error.to_owned()))
        } else if self.model.capture_pending() && self.model.comparison().is_some() {
            (wb.text_secondary, pick(zh, "正在重新比较…", "Recomparing…"))
        } else if self.model.is_stale() {
            let message = self.model.stale_notice().map_or_else(
                || {
                    pick(
                        zh,
                        "文件或磁盘已变化，草稿已保留；请重新比较。",
                        "File or disk changed; draft kept. Recompare to continue.",
                    )
                },
                SharedString::from,
            );
            (wb.warning, message)
        } else if let ConflictDiffSaveState::Failed { message, .. } = self.model.save_state() {
            let text = if zh {
                format!("保存失败，草稿已保留：{message}")
            } else {
                format!("Save failed; draft kept: {message}")
            };
            (wb.danger, SharedString::from(text))
        } else if self
            .model
            .blocks()
            .iter()
            .any(|block| block.draft_range.is_none())
        {
            (
                wb.warning,
                pick(
                    zh,
                    "已保留手改草稿，逐块操作已暂停；可继续编辑或重新比较。",
                    "Edited draft kept; block actions paused. Continue editing or recompare.",
                ),
            )
        } else if self
            .model
            .blocks()
            .iter()
            .any(|block| block.manually_edited)
        {
            (
                wb.warning,
                pick(
                    zh,
                    "已保留手改；已改动部分的逐块操作已暂停，可继续编辑或重新比较。",
                    "Hand edit kept; block actions paused for edited parts. Continue editing or recompare.",
                ),
            )
        } else {
            return None;
        };
        let mut row = div()
            .debug_selector(|| "conflict-diff-status-line".to_owned())
            .px(px(14.0))
            .pb(px(4.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .text_size(px(small_size))
            .text_color(color)
            .child(message);
        if self.model.has_rebase_conflict() && !self.model.capture_pending() {
            if self.confirm_discard {
                let cancel_entity = cx.entity();
                let cancel: TabAction = Rc::new(move |window, cx| {
                    cancel_entity.update(cx, |this, cx| {
                        this.confirm_discard = false;
                        if let Some(editor) = &this.editor {
                            window.focus(&editor.read(cx).focus_handle(cx), cx);
                        }
                        cx.notify();
                    });
                });
                let confirm_entity = cx.entity();
                let confirm: TabAction = Rc::new(move |window, cx| {
                    confirm_entity.update(cx, |this, cx| {
                        if this.confirm_discard {
                            this.start_capture_with_mode(true, window, cx);
                        }
                    });
                });
                row = row
                    .child(tab_button(
                        theme,
                        visual_preferences,
                        "conflict-diff-cancel-discard",
                        Some(pick(zh, "取消", "Cancel")),
                        None,
                        ButtonVariant::Ghost,
                        false,
                        &self.action_focus.cancel_discard,
                        None,
                        false,
                        cancel,
                    ))
                    .child(tab_button(
                        theme,
                        visual_preferences,
                        "conflict-diff-confirm-discard",
                        Some(pick(zh, "确认放弃并重比", "Discard and recompare")),
                        None,
                        ButtonVariant::Secondary,
                        false,
                        &self.action_focus.confirm_discard,
                        None,
                        false,
                        confirm,
                    ));
            } else {
                let entity = cx.entity();
                let ask: TabAction = Rc::new(move |window, cx| {
                    entity.update(cx, |this, cx| {
                        this.confirm_discard = true;
                        window.focus(&this.action_focus.cancel_discard, cx);
                        cx.notify();
                    });
                });
                row = row.child(tab_button(
                    theme,
                    visual_preferences,
                    "conflict-diff-discard-draft",
                    Some(pick(zh, "放弃草稿并重比…", "Discard draft and recompare…")),
                    None,
                    ButtonVariant::Ghost,
                    false,
                    &self.action_focus.discard_draft,
                    None,
                    false,
                    ask,
                ));
            }
        }
        Some(row.into_any_element())
    }

    /// 主体渲染分支：加载/失败/只读降级/宽窄对照；主体始终填满剩余高度并保持内容优先。
    #[allow(clippy::too_many_arguments)]
    fn render_body(
        &mut self,
        theme: &Theme,
        strings: &gmark_ui::i18n::I18nStrings,
        zh: bool,
        body_size: f32,
        small_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        match self.model.load_state() {
            ConflictDiffLoadState::Loading => {
                return div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(20.0))
                    .text_size(px(body_size))
                    .text_color(wb.text_secondary)
                    .child(pick(zh, "正在读取差异…", "Loading comparison…"))
                    .into_any_element();
            }
            ConflictDiffLoadState::Failed { message } => {
                let message = message.clone();
                let retry_disabled = self.model.capture_pending();
                let entity = cx.entity();
                let retry_activate: TabAction = Rc::new(move |window, cx| {
                    entity.update(cx, |this, cx| {
                        this.start_capture(window, cx);
                    });
                });
                let preferences = VisualPreferencesManager::resolved_in(cx);
                return div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .px(px(24.0))
                    .text_size(px(body_size))
                    .text_color(wb.text_secondary)
                    .child(div().text_center().child(message))
                    .child(tab_button(
                        theme,
                        preferences,
                        "conflict-diff-retry-capture",
                        Some(pick(zh, "重试", "Retry")),
                        None,
                        ButtonVariant::Secondary,
                        retry_disabled,
                        &self.action_focus.retry_capture,
                        None,
                        false,
                        retry_activate,
                    ))
                    .into_any_element();
            }
            ConflictDiffLoadState::Ready => {}
        }
        let Some(comparison) = self.model.comparison().cloned() else {
            return div().flex_1().min_h(px(0.0)).into_any_element();
        };
        if comparison.is_readonly() {
            let detail = comparison
                .outcome()
                .degraded()
                .map(|degraded| crate::i18n::document_diff_degraded_text(degraded, strings))
                .unwrap_or_default();
            return div()
                .id("conflict-diff-degraded-scroll")
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .px(px(14.0))
                .py(px(10.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.warning)
                        .child(crate::i18n::document_diff_readonly_label(strings)),
                )
                .child(
                    div()
                        .text_size(px(small_size))
                        .text_color(wb.text_secondary)
                        .child(detail),
                )
                .into_any_element();
        }
        if self.model.draft().is_none() {
            return div().flex_1().min_h(px(0.0)).into_any_element();
        }
        // 保证编辑器实体已挂载；差异背景由渲染层直接读取模型绘制，
        // 不在渲染帧内反向通知子实体，避免重绘环。
        let editor = self.ensure_editor(cx);
        if self.use_inline_layout() {
            self.render_inline_layout(theme, zh, small_size, editor, cx)
        } else {
            self.render_wide_layout(theme, zh, small_size, editor, cx)
        }
    }

    /// 窄窗布局：上方差异区随内容自然收缩并设最大高度，超过后内部滚动，
    /// 下方结果编辑区占据剩余高度；明确 `- 磁盘` / `+ 当前` 语义，不堆卡片。
    fn render_inline_layout(
        &mut self,
        theme: &Theme,
        zh: bool,
        small_size: f32,
        editor: Entity<SourceLine>,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let active = self.model.active_block_index();
        let blocks = self.model.blocks();
        let inline_scroll = self.inline_scroll.clone();
        let inline_children: Vec<AnyElement> = blocks
            .iter()
            .map(|block| render_inline_block(wb, block, active == Some(block.index), small_size))
            .collect();
        let legend = div()
            .px(px(DIFF_COLUMN_PAD_X))
            .pt(px(6.0))
            .pb(px(2.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .text_size(px(small_size))
            .text_color(wb.text_tertiary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_family(source_monospace_font_family())
                            .text_color(wb.danger)
                            .child("-"),
                    )
                    .child(
                        div()
                            .text_color(wb.text_secondary)
                            .child(pick(zh, "磁盘", "Disk")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_family(source_monospace_font_family())
                            .text_color(wb.success)
                            .child("+"),
                    )
                    .child(
                        div()
                            .text_color(wb.text_secondary)
                            .child(pick(zh, "当前", "Current")),
                    ),
            );
        let inline_scroll_pane = div()
            .id("conflict-diff-inline-scroll")
            .debug_selector(|| "conflict-diff-inline-scroll".to_owned())
            .track_scroll(&inline_scroll)
            .flex()
            .flex_col()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_shrink(1.0)
            .overflow_y_scroll()
            .px(px(8.0))
            .py(px(4.0))
            .children(inline_children);
        let inline_section = div()
            .debug_selector(|| "conflict-diff-inline-layout".to_owned())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .min_w(px(0.0))
            .max_h(relative(INLINE_DIFF_MAX_HEIGHT_RATIO))
            .overflow_hidden()
            .child(legend)
            .child(inline_scroll_pane);
        let editor_scroll = self.draft_scroll.clone();
        let editor_host = render_editor_host(
            theme,
            small_size,
            editor,
            Rc::clone(&self.editor_width_slot),
            None,
        );
        let editor_pane = div()
            .debug_selector(|| "conflict-diff-editor-pane".to_owned())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .border_t_1()
            .border_color(wb.border_subtle)
            .child(
                div()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(6.0))
                    .pb(px(4.0))
                    .text_size(px(small_size))
                    .text_color(wb.text_tertiary)
                    .child(pick(
                        zh,
                        "合并结果 · 可直接编辑",
                        "Merged result · editable",
                    )),
            )
            .child(
                div()
                    .id("conflict-diff-editor-scroll-inline")
                    .debug_selector(|| "conflict-diff-editor-scroll-inline".to_owned())
                    .track_scroll(&editor_scroll)
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex_col()
                    .overflow_y_scroll()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(DIFF_CONTENT_PAD_TOP))
                    .pb(px(DIFF_CONTENT_PAD_BOTTOM))
                    .child(editor_host),
            );
        div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .overflow_hidden()
            .child(inline_section)
            .child(editor_pane)
            .into_any_element()
    }

    /// 宽窗左右保留真实磁盘与可编辑结果；对应差异行只在左侧补视觉高度，
    /// 避免改变编辑器的文本、选区或命中坐标。
    fn render_wide_layout(
        &mut self,
        theme: &Theme,
        zh: bool,
        small_size: f32,
        editor: Entity<SourceLine>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let disk_scroll = self.disk_scroll.clone();
        let editor_scroll = self.draft_scroll.clone();
        let min_heights = disk_row_min_heights(
            &self.model,
            &self.backdrop_cache.borrow(),
            self.editor_width_slot.get(),
            small_size,
        );
        let disk_pane =
            render_disk_column(wb, zh, &self.model, small_size, disk_scroll, &min_heights);
        let backdrop = render_editor_backdrop(
            theme,
            &self.model,
            small_size,
            Rc::clone(&self.backdrop_cache),
            cx.weak_entity(),
        );
        let editor_host = render_editor_host(
            theme,
            small_size,
            editor,
            Rc::clone(&self.editor_width_slot),
            Some(backdrop),
        );
        let editor_pane = div()
            .debug_selector(|| "conflict-diff-editor-pane".to_owned())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(6.0))
                    .pb(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(small_size))
                    .text_color(wb.text_tertiary)
                    .child(
                        div()
                            .font_family(source_monospace_font_family())
                            .text_color(wb.success)
                            .child("+"),
                    )
                    .child(pick(
                        zh,
                        "当前编辑 · 可直接修改结果",
                        "Current edit · editable result",
                    )),
            )
            .child(
                div()
                    .id("conflict-diff-editor-scroll")
                    .debug_selector(|| "conflict-diff-editor-scroll".to_owned())
                    .track_scroll(&editor_scroll)
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex_col()
                    .overflow_y_scroll()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(DIFF_CONTENT_PAD_TOP))
                    .pb(px(DIFF_CONTENT_PAD_BOTTOM))
                    .child(editor_host),
            );
        div()
            .debug_selector(|| "conflict-diff-wide-layout".to_owned())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_row()
            .overflow_hidden()
            .child(disk_pane)
            .child(
                div()
                    .w(px(1.0))
                    .flex_shrink_0()
                    .h_full()
                    .bg(wb.border_subtle),
            )
            .child(editor_pane)
            .into_any_element()
    }
}

/// 渲染窄窗行内差异块：`-` 磁盘行 Danger 语义色、`+` 当前结果行 Success 语义色，
/// 行首带行号与符号；活动块只用轻背景和左侧细条，不使用卡片或整块重边框。
fn render_inline_block(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    block: &ConflictDiffBlockState,
    active: bool,
    small_size: f32,
) -> AnyElement {
    let mut children: Vec<AnyElement> = Vec::new();
    let max_line = block.new_lines.end.max(block.old_lines.end).max(99);
    let number_width = source_line_number_digits_width(max_line, px(small_size));
    let (disk_text, disk_truncated) = truncate_preview(&block.disk_text, MAX_BLOCK_RENDER_BYTES);
    if !block.disk_text.is_empty() {
        for (offset, line) in split_render_lines(disk_text).into_iter().enumerate() {
            children.push(render_diff_line(
                wb,
                Some('-'),
                Some(block.new_lines.start + 1 + offset),
                number_width,
                line,
                Some(DiffLineTone::Danger),
                active,
                small_size,
            ));
        }
        if disk_truncated {
            children.push(render_truncated_note(wb, small_size));
        }
    }
    let (local_text, local_truncated) = truncate_preview(&block.old_text, MAX_BLOCK_RENDER_BYTES);
    if !block.old_text.is_empty() {
        for (offset, line) in split_render_lines(local_text).into_iter().enumerate() {
            children.push(render_diff_line(
                wb,
                Some('+'),
                Some(block.old_lines.start + 1 + offset),
                number_width,
                line,
                Some(DiffLineTone::Success),
                active,
                small_size,
            ));
        }
        if local_truncated {
            children.push(render_truncated_note(wb, small_size));
        }
    }
    if children.is_empty() {
        children.push(render_diff_line(
            wb,
            None,
            None,
            number_width,
            " ",
            None,
            active,
            small_size,
        ));
    }
    div()
        .id(("conflict-diff-block", block.index))
        .debug_selector({
            let index = block.index;
            move || format!("conflict-diff-block-{index}")
        })
        .relative()
        .flex_shrink_0()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .py(px(4.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .when(active, |this| this.bg(wb.accent_soft.opacity(0.35)))
        .when(active, |this| {
            this.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(4.0))
                    .bottom(px(4.0))
                    .w(px(2.0))
                    .rounded(px(1.0))
                    .bg(wb.accent),
            )
        })
        .children(children)
        .into_any_element()
}

/// 宽窄对照共用的固定行高：与主题正文字号解耦的最小 20px 保证左右两列
/// `SourceLine` 与只读行使用同一基线，避免各行默认行高不同累积成整行错位。
fn diff_row_height(small_size: f32) -> f32 {
    (small_size.max(11.0) * 1.5).max(20.0)
}

/// 行内单行渲染：行号槽 + `+/-` 符号 + 文本；行号、符号与正文统一等宽字体、
/// 字号与行高，软折行由文本列自然增高且不截断内容。
#[allow(clippy::too_many_arguments)]
fn render_diff_line(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    marker: Option<char>,
    line_number: Option<usize>,
    number_width: Pixels,
    text: &str,
    tone: Option<DiffLineTone>,
    active: bool,
    small_size: f32,
) -> AnyElement {
    let (tone_color, row_background) = match tone {
        Some(DiffLineTone::Danger) => (
            wb.danger,
            wb.danger.opacity(if active { 0.14 } else { 0.08 }),
        ),
        Some(DiffLineTone::Success) => (
            wb.success,
            wb.success.opacity(if active { 0.14 } else { 0.08 }),
        ),
        None => (wb.text_tertiary, wb.editor_surface.opacity(0.0)),
    };
    let display_text = if text.is_empty() { " " } else { text };
    let row_height = diff_row_height(small_size);
    let font_size = small_size.max(11.0);
    let marker_width = source_line_number_gap(px(font_size));
    div()
        .flex()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(row_height))
        .items_start()
        .rounded(px(3.0))
        .when(tone.is_some(), |this| this.bg(row_background))
        .child(
            div()
                .w(number_width)
                .flex_shrink_0()
                .text_right()
                .font_family(source_monospace_font_family())
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(wb.text_tertiary)
                .child(line_number.map_or_else(String::new, |number| number.to_string())),
        )
        .child(
            div()
                .w(marker_width)
                .flex_shrink_0()
                .text_center()
                .font_family(source_monospace_font_family())
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(tone_color)
                .child(marker.map_or_else(String::new, |marker| marker.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .pr(px(8.0))
                .font_family(source_monospace_font_family())
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(wb.text_primary)
                .child(display_text.to_owned()),
        )
        .into_any_element()
}

/// 仅为行数可一一对应且仍绑定草稿的差异块复用右侧折行高度；缓存与当前文字、
/// 宽度或字号不一致时不填充，避免错误的旧测量影响左侧布局。
fn disk_row_min_heights(
    model: &ConflictDiffModel,
    cache: &DiffBackdropCache,
    editor_width: f32,
    small_size: f32,
) -> std::collections::HashMap<usize, f32> {
    let mut heights = std::collections::HashMap::new();
    let draft = model.draft_text();
    let Some(key) = cache.key.as_ref() else {
        return heights;
    };
    let row_height = diff_row_height(small_size);
    if key.text != draft
        || key.width_bits != editor_width.to_bits()
        || key.font_size_bits != small_size.max(11.0).to_bits()
        || key.line_height_bits != row_height.to_bits()
    {
        return heights;
    }
    let starts = display_line_starts(draft);
    for block in model.blocks() {
        let Some(range) = block.draft_range.as_ref() else {
            continue;
        };
        let Ok(start) = starts.binary_search(&range.start) else {
            continue;
        };
        if range.end <= range.start
            || range.end > draft.len()
            || (range.end != draft.len() && starts.binary_search(&range.end).is_err())
        {
            continue;
        }
        let end = starts.partition_point(|&offset| offset < range.end);
        let count = end.saturating_sub(start);
        if count != block.new_lines.len() {
            continue;
        }
        for (offset, disk_line) in block.new_lines.clone().enumerate() {
            if disk_line >= MAX_DISK_RENDER_LINES {
                break;
            }
            if let Some(line) = cache.lines.get(start + offset) {
                heights.insert(disk_line, f32::from(line.size(px(row_height)).height));
            }
        }
    }
    heights
}

/// 宽窗左列：只读磁盘版本全文；差异行的最小高度取对应右侧软折行高度，
/// 原有磁盘行更高时自然撑开，展示截断范围不变。
fn render_disk_column(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    zh: bool,
    model: &ConflictDiffModel,
    small_size: f32,
    scroll: ScrollHandle,
    min_heights: &std::collections::HashMap<usize, f32>,
) -> AnyElement {
    let disk_text = model
        .comparison()
        .map(|comparison| comparison.disk_text())
        .unwrap_or("");
    let active = model.active_block_index();
    let blocks = model.blocks();
    let line_blocks = disk_line_block_map(blocks);
    let (bounded, truncated_bytes) = truncate_preview(disk_text, MAX_DISK_RENDER_BYTES);
    let all_lines = display_source_lines(bounded);
    let line_count = all_lines.len().max(1);
    let mut lines = all_lines.into_iter();
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut truncated_lines = false;
    for line_index in 0..MAX_DISK_RENDER_LINES {
        let Some(line) = lines.next() else {
            break;
        };
        let block_index = line_blocks.get(&line_index).copied();
        let is_active = block_index == active;
        let changed = block_index.is_some();
        rows.push(render_disk_line(
            wb,
            Some(line_index + 1),
            line_count,
            line,
            changed.then_some(DiffLineTone::Danger),
            is_active,
            small_size,
            min_heights.get(&line_index).copied(),
        ));
        if line_index + 1 == MAX_DISK_RENDER_LINES && lines.next().is_some() {
            truncated_lines = true;
            break;
        }
    }
    if rows.is_empty() {
        rows.push(render_disk_line(
            wb,
            Some(1),
            1,
            " ",
            None,
            false,
            small_size,
            None,
        ));
    }
    if truncated_bytes || truncated_lines {
        rows.push(render_truncated_note(wb, small_size));
    }
    div()
        .debug_selector(|| "conflict-diff-disk-pane".to_owned())
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .px(px(DIFF_COLUMN_PAD_X))
                .pt(px(6.0))
                .pb(px(4.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(small_size))
                .text_color(wb.text_tertiary)
                .child(
                    div()
                        .font_family(source_monospace_font_family())
                        .text_color(wb.danger)
                        .child("-"),
                )
                .child(pick(zh, "磁盘版本", "Disk version")),
        )
        .child(
            div()
                .id("conflict-diff-disk-scroll")
                .debug_selector(|| "conflict-diff-disk-scroll".to_owned())
                .track_scroll(&scroll)
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex_col()
                .overflow_y_scroll()
                .px(px(DIFF_COLUMN_PAD_X))
                .pt(px(DIFF_CONTENT_PAD_TOP))
                .pb(px(DIFF_CONTENT_PAD_BOTTOM))
                .children(rows),
        )
        .into_any_element()
}

/// 宽窗磁盘行只通过最小高度补齐右侧折行，真实磁盘文字与行号保持原样；
/// 行号槽沿用 SourceLine 的宽度和间距，保证内容起点稳定。
fn render_disk_line(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    line_number: Option<usize>,
    line_count: usize,
    text: &str,
    tone: Option<DiffLineTone>,
    active: bool,
    small_size: f32,
    min_height: Option<f32>,
) -> AnyElement {
    let row_height = diff_row_height(small_size);
    let font_size = small_size.max(11.0);
    let font_px = px(font_size);
    let gap_width = source_line_number_gap(font_px);
    let gutter_width = source_line_number_gutter_width(line_count.max(1), font_px);
    let (row_background, text_color) = match tone {
        Some(DiffLineTone::Danger) => (
            Some(wb.danger.opacity(if active { 0.14 } else { 0.08 })),
            wb.text_primary,
        ),
        Some(DiffLineTone::Success) => (
            Some(wb.success.opacity(if active { 0.14 } else { 0.08 })),
            wb.text_primary,
        ),
        None => (None, wb.text_primary),
    };
    let display_text = if text.is_empty() { " " } else { text };
    div()
        .when_some(line_number, |this, number| {
            this.debug_selector(move || format!("conflict-diff-disk-line-{number}"))
        })
        .flex()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(row_height.max(min_height.unwrap_or(0.0))))
        .items_start()
        .rounded(px(3.0))
        .when_some(row_background, |this, background| this.bg(background))
        .child(
            div()
                .w(gutter_width)
                .flex_shrink_0()
                .pr(gap_width)
                .text_right()
                .font_family(source_monospace_font_family())
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(wb.text_tertiary)
                .child(line_number.map_or_else(String::new, |number| number.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .font_family(source_monospace_font_family())
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(text_color)
                .child(display_text.to_owned()),
        )
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffLineTone {
    Danger,
    Success,
}

/// 由块行号范围建立“磁盘行号 -> 块下标”映射；只保留块行，避免对全部行反复遍历块列表。
fn disk_line_block_map(
    blocks: &[ConflictDiffBlockState],
) -> std::collections::HashMap<usize, usize> {
    let mut map = std::collections::HashMap::new();
    for block in blocks {
        for line in block.new_lines.clone() {
            map.insert(line, block.index);
        }
    }
    map
}

/// 渲染被截断提示行，保持克制的小字说明而不是大卡片。
fn render_truncated_note(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    small_size: f32,
) -> AnyElement {
    div()
        .px(px(14.0))
        .py(px(2.0))
        .text_size(px(small_size))
        .text_color(wb.text_tertiary)
        .child("…")
        .into_any_element()
}

/// 结果编辑器宿主：绑定宽度探针、可选差异背景层与 `SourceLine`，三者同处一个
/// 相对定位栈，背景只负责低饱和着色，文本、选择、光标与 IME 仍完全由原生编辑器绘制。
fn render_editor_host(
    _theme: &Theme,
    small_size: f32,
    editor: Entity<SourceLine>,
    editor_width_slot: Rc<Cell<f32>>,
    backdrop: Option<AnyElement>,
) -> AnyElement {
    let probe = canvas(
        move |bounds, _window, _cx| {
            editor_width_slot.set(f32::from(bounds.size.width));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let mut host = div()
        .debug_selector(|| "conflict-diff-editor-host".to_owned())
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .text_size(px(small_size.max(11.0)))
        .line_height(px(diff_row_height(small_size)))
        .child(probe);
    if let Some(backdrop) = backdrop {
        host = host.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(backdrop),
        );
    }
    host.child(editor).into_any_element()
}

/// 草稿背景与左列留白共用同一份软折行缓存；排版输入变化时请求下一帧，
/// 不对原生编辑器注入占位行或改变其输入几何。
fn render_editor_backdrop(
    theme: &Theme,
    model: &ConflictDiffModel,
    small_size: f32,
    cache: Rc<RefCell<DiffBackdropCache>>,
    view: WeakEntity<ConflictDiffTabView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let text = model.draft_text().to_owned();
    let active_index = model.active_block_index();
    let block_ranges: Vec<(Range<usize>, bool)> = model
        .blocks()
        .iter()
        .filter_map(|block| {
            let range = block
                .draft_range
                .as_ref()
                .filter(|range| !range.is_empty())?;
            Some((range.clone(), active_index == Some(block.index)))
        })
        .collect();
    let active_color = wb.success.opacity(0.14);
    let normal_color = wb.success.opacity(0.08);
    let base_color = wb.text_primary;
    let row_height_px = px(diff_row_height(small_size));
    let font_size_px = px(small_size.max(11.0));
    let line_starts = display_line_starts(&text);
    canvas(
        move |bounds, window, cx| -> Vec<(Bounds<Pixels>, Hsla)> {
            let width = f32::from(bounds.size.width);
            if width <= 0.0 || text.is_empty() || block_ranges.is_empty() {
                return Vec::new();
            }
            let gutter_width =
                source_line_number_gutter_width(line_starts.len().max(1), font_size_px);
            let wrap_width = (width - f32::from(gutter_width)).max(1.0);
            let key = DiffBackdropCacheKey {
                text: text.clone(),
                width_bits: width.to_bits(),
                font_size_bits: f32::from(font_size_px).to_bits(),
                line_height_bits: f32::from(row_height_px).to_bits(),
                gutter_width_bits: f32::from(gutter_width).to_bits(),
            };
            let mut reshaped = false;
            {
                let mut guard = cache.borrow_mut();
                if guard.key.as_ref() != Some(&key) {
                    let run = TextRun {
                        len: text.len(),
                        font: font(source_monospace_font_family()),
                        color: base_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let lines = window
                        .text_system()
                        .shape_text(
                            SharedString::from(text.clone()),
                            font_size_px,
                            &[run],
                            Some(px(wrap_width)),
                            None,
                        )
                        .map(|lines| lines.into_vec())
                        .unwrap_or_default();
                    guard.lines = lines;
                    guard.key = Some(key);
                    reshaped = true;
                }
            }
            if reshaped {
                let view = view.clone();
                window.defer(cx, move |_window, cx| {
                    let _ = view.update(cx, |_view, cx| cx.notify());
                });
            }
            let guard = cache.borrow();
            let lines = &guard.lines;
            if lines.is_empty() {
                return Vec::new();
            }
            let mut tops = Vec::with_capacity(lines.len());
            let mut y = 0.0_f32;
            for line in lines {
                tops.push(y);
                y += f32::from(line.size(row_height_px).height);
            }
            let mut quads = Vec::new();
            let last_line = lines.len().saturating_sub(1);
            for (range, is_active) in &block_ranges {
                let start = range.start.min(text.len());
                let end = range.end.min(text.len());
                if start >= end {
                    continue;
                }
                let start_line = line_starts
                    .partition_point(|&line_start| line_start <= start)
                    .saturating_sub(1)
                    .min(last_line);
                let end_line = line_starts
                    .partition_point(|&line_start| line_start < end)
                    .saturating_sub(1)
                    .min(last_line)
                    .max(start_line);
                for (line_index, line) in
                    lines.iter().enumerate().take(end_line + 1).skip(start_line)
                {
                    let Some(&top) = tops.get(line_index) else {
                        continue;
                    };
                    let height =
                        f32::from(line.size(row_height_px).height).max(f32::from(row_height_px));
                    let quad = Bounds::new(
                        point(bounds.left(), bounds.top() + px(top)),
                        gpui::size(px(width), px(height)),
                    );
                    quads.push((
                        quad,
                        if *is_active {
                            active_color
                        } else {
                            normal_color
                        },
                    ));
                }
            }
            quads
        },
        |_bounds, quads, window, _cx| {
            for (quad, color) in quads {
                window.paint_quad(fill(quad, color));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// 构造带稳定焦点环和 Enter/Space 激活的紧凑按钮；统一使用主题 ButtonStyle，
/// 但保留 1px 透明边框以便 Ghost/Primary 在键盘聚焦时也能显示清晰但不刺眼的焦点环。
#[allow(clippy::too_many_arguments)]
fn tab_button(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
    id: &'static str,
    label: Option<SharedString>,
    icon: Option<&'static str>,
    variant: ButtonVariant,
    disabled: bool,
    focus_handle: &FocusHandle,
    tooltip: Option<SharedString>,
    reserve_icon_slot: bool,
    activate: TabAction,
) -> AnyElement {
    let style = button_style(theme, variant, disabled, visual_preferences);
    let height = 28.0;
    let radius = theme.dimensions.menu_item_radius;
    let text_size = (theme.typography.dialog_button_size - 1.0).max(11.0);
    let icon_size = 14.0;
    let border_base = if style.bordered {
        style.border
    } else {
        Hsla {
            h: 0.0,
            s: 0.0,
            l: 0.0,
            a: 0.0,
        }
    };
    let accessible_label = label
        .clone()
        .or_else(|| tooltip.clone())
        .unwrap_or_else(|| SharedString::from(id));
    // 只有显式提供 tooltip 的图标按钮才挂悬浮提示；有可见文字的控件不重复弹同文
    // tooltip，避免悬停提示遮挡选中态或残留到关闭确认弹窗的遮罩上方。
    let tooltip_label = tooltip;
    let has_label = label.is_some();
    let hover_background = style.hover_background;
    let pressed_background = style.pressed_background;
    let focus_ring = style.focus_ring;
    let mut button = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(accessible_label)
        .h(px(height))
        .when(has_label, |this| this.min_w(px(64.0)).px(px(10.0)))
        .when(!has_label, |this| this.w(px(height)))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .whitespace_nowrap()
        .line_height(relative(1.0))
        .rounded(px(radius))
        .border(px(1.0))
        .border_color(border_base)
        .bg(style.background)
        .text_size(px(text_size))
        .font_weight(theme.typography.dialog_button_weight.to_font_weight())
        .text_color(style.text)
        // 即使按钮当前被禁用也保留焦点绑定，用户焦点落在按钮上时 Tab 仍能从其
        // 所在节点继续循环；禁用态不注册点击、按键激活或可见焦点环。
        .track_focus(focus_handle)
        .when(!disabled, |this| {
            this.cursor_pointer()
                .hover(move |style| style.bg(hover_background))
                .active(move |style| style.bg(pressed_background))
                .tab_index(0)
                .focus(move |style| style.border_color(focus_ring))
        })
        .when(reserve_icon_slot, |this| {
            let mut slot = div()
                .size(px(icon_size))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center();
            if let Some(path) = icon {
                slot = slot.child(svg().path(path).size(px(icon_size)).text_color(style.icon));
            }
            this.child(slot)
        })
        .when(!reserve_icon_slot, |this| {
            this.when_some(icon, |this, path| {
                this.child(svg().path(path).size(px(icon_size)).text_color(style.icon))
            })
        })
        .when_some(label, |this, label| this.child(label))
        .when_some(tooltip_label, |this, label| {
            this.tooltip(move |_window, cx| ui_tooltip(label.clone(), cx))
        });
    if !disabled {
        let click_activate = Rc::clone(&activate);
        let key_activate = activate;
        button = button
            .on_click(move |event: &gpui::ClickEvent, window, cx| {
                if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                    return;
                }
                click_activate(window, cx);
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    key_activate(window, cx);
                }
            });
    }
    button.into_any_element()
}

/// 按 `SourceLine` 的硬行语义切分展示文本：保留末尾换行产生的空行，
/// 使左右两侧行号与行数一致，不再让左侧少一行导致后续行整体错位。
fn display_source_lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// 计算按字节偏移所在的硬行下标；只扫描 UTF-8 字节中的 ASCII 换行，
/// 与 `SourceLine` 的硬行切分一致，兼容中文与 Emoji 前缀。
fn line_index_at_offset(text: &str, offset: usize) -> usize {
    let limit = offset.min(text.len());
    text.as_bytes()[..limit]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
}

/// 记录每个硬行起始字节偏移，供差异背景把块范围映射到真实折行矩形。
fn display_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// 按当前语言选择短标签，避免为每个 Diff 控件都往共享 i18n 结构里加键。
fn pick(zh: bool, chinese: &str, english: &str) -> SharedString {
    SharedString::from(if zh { chinese } else { english })
}

/// 将粘贴文本统一为规范 LF，保持与差异快照/草稿坐标系一致；不破坏用户可见内容。
fn normalize_pasted_newlines(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            output.push('\n');
        } else {
            output.push(character);
        }
    }
    output
}

/// 按 UTF-8 字符边界截断预览文本并返回是否截断，避免多字节中文/Emoji 被切坏。
fn truncate_preview(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text.get(..end).unwrap_or(""), true)
}

/// 渲染时切行：去掉末尾因换行产生的空哨兵行，但保留中间空行；空文本仍给出一行空行。
fn split_render_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push("");
    }
    lines
}

/// 把任意偏移夹到合法字符边界，供程序化选区和撤销/重做后光标定位使用。
fn clamp_caret(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 把选区两端夹到合法 UTF-8 边界并保持顺序，避免把无效范围写入 `SourceLine`。
fn clamp_selection(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_caret(text, range.start);
    let end = clamp_caret(text, range.end).max(start);
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_diff::{BlockChoice, DiffBlockKind};
    use std::ops::Range;

    /// 粘贴行尾归一必须把 CRLF/孤立 CR 都折成 LF，且不改变普通文本。
    #[test]
    fn normalize_pasted_newlines_folds_crlf_and_cr() {
        assert_eq!(normalize_pasted_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(normalize_pasted_newlines("plain"), "plain");
    }

    /// 选区夹取必须落在合法 UTF-8 边界且保持起点不大于终点。
    #[test]
    fn clamp_selection_respects_utf8_boundaries() {
        let text = "你a";
        assert_eq!(clamp_selection(text, 1..2), 0..0);
        assert_eq!(clamp_selection(text, 0..4), 0..4);
        assert_eq!(clamp_caret(text, 2), 0);
    }

    /// 行切分保留中间空行、去掉末尾换行哨兵；截断始终落在字符边界。
    #[test]
    fn render_line_and_truncate_helpers_are_utf8_safe() {
        assert_eq!(split_render_lines("a\n\nb\n"), vec!["a", "", "b"]);
        assert_eq!(split_render_lines(""), vec![""]);
        let (cut, truncated) = truncate_preview("你好世界", 4);
        assert!(truncated);
        assert_eq!(cut, "你");
    }

    /// 宽窗源行切分必须保留末尾换行空行并与 `SourceLine` 行号一致；
    /// 偏移到硬行映射需正确处理中文和末尾空行。
    #[test]
    fn display_lines_match_source_line_ranges_and_offsets() {
        assert_eq!(display_source_lines("a\n\nb\n"), vec!["a", "", "b", ""]);
        assert_eq!(display_source_lines(""), vec![""]);
        assert_eq!(display_line_starts("a\nb\n"), vec![0, 2, 4]);
        assert_eq!(line_index_at_offset("a\nb\n", 0), 0);
        assert_eq!(line_index_at_offset("a\nb\n", 2), 1);
        assert_eq!(line_index_at_offset("你\n好", 4), 1);
        assert_eq!(line_index_at_offset("short", 99), 0);
        assert!(diff_row_height(12.0) >= 20.0);
    }

    /// 磁盘行号映射按块行范围覆盖对应行，供宽窗左列显示 `-` 与语义色。
    #[test]
    fn disk_line_map_covers_block_line_ranges() {
        let block = |index: usize, lines: Range<usize>| ConflictDiffBlockState {
            index,
            kind: DiffBlockKind::Modified,
            old_range: 0..0,
            new_range: 0..0,
            old_lines: lines.clone(),
            new_lines: lines,
            old_text: String::new(),
            disk_text: String::new(),
            draft_range: Some(0..0),
            choice: Some(BlockChoice::KeepLocal),
            manually_edited: false,
        };
        let blocks = vec![block(0, 1..2), block(1, 4..6)];
        let map = disk_line_block_map(&blocks);
        assert_eq!(map.get(&1), Some(&0));
        assert!(!map.contains_key(&2));
        assert_eq!(map.get(&4), Some(&1));
        assert_eq!(map.get(&5), Some(&1));
    }
}
