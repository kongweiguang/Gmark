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
    AnyElement, AnyView, App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, Font,
    Hsla, IntoElement, KeyDownEvent, Pixels, Render, Role, ScrollHandle, SharedString,
    Subscription, Task, TextRun, WeakEntity, Window, WrappedLine, canvas, div, fill, point, px,
    relative, svg,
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

/// 解析冲突 Diff 视图使用的编辑器字体与有序回退链；配置留空时回落平台默认等宽字体。
pub(super) fn diff_editor_font_spec(cx: &App) -> gmark_ui::text::ResolvedGpuiFont {
    let raw = crate::settings::GlobalEditorSettings::current(cx).editor_font_family;
    let mut spec = gmark_ui::text::resolve_gpui_font_stack(&raw);
    if spec.family.is_none() {
        spec.family = Some(SharedString::from(source_monospace_font_family()));
    }
    spec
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
    font_spec: gmark_ui::text::ResolvedGpuiFont,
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
    _subscriptions: Vec<Subscription>,
}

impl ConflictDiffTabView {
    /// 构造空白加载态视图；后台捕获与编辑器挂载由打开入口/首帧同步驱动。
    // 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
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
        let subscriptions = vec![
            cx.observe_global::<crate::settings::GlobalEditorSettings>(|_this, cx| cx.notify()),
        ];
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
            _subscriptions: subscriptions,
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
            line.set_inherit_host_font(true);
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
}

mod editor_actions;
use editor_actions::*;
mod layout;
mod pane;
use layout::*;
mod disk;
use disk::*;
#[cfg(test)]
#[path = "../../tests/unit/document_diff_tab_view.rs"]
mod tests;

mod controls;
use controls::*;
