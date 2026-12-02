// @author kongweiguang

//! QuickOpen 快速打开浮层：基于 `gmark-ui::text::TextInput` 并经统一回调走 `OpenRouter`。
//!
//! 关键约束：
//! - 过滤输入框彻底采用 `gmark_ui::text::TextInput`（经 `text_input_host` 防塌陷，零 `Block` 依赖）；
//! - 选中文件经统一打开回调携带 `OpenEntryPoint::WorkspaceTree` 走 `OpenRouter`，杜绝打开入口分叉；
//! - 经 `Workbench::open_transient` 纳入窗口级唯一 `OverlayStack` 互斥与焦点恢复闭环；
//! - 表面材质经 `WorkbenchThemeTokens::material` 解析，高对比度下自动切换实色与 `border_strong`。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, WeakEntity, Window,
    prelude::*,
};

use crate::chrome::command_palette_catalog::fuzzy_match_score;
use crate::i18n::current_i18n;
use crate::overlay::{QuickOpenOverlay, TransientOverlayState};
use crate::workbench::Workbench;

pub use crate::chrome::quick_open_render::{QuickOpenSurfaceStyle, quick_open_surface_style};

const MAX_QUICK_OPEN_RESULTS: usize = 80;

/// 统一打开回调：宿主应将 `(path, entry_point)` 转发给唯一 `OpenRouter`。
pub type QuickOpenCallback =
    Arc<dyn Fn(PathBuf, OpenEntryPoint, &mut Window, &mut App) + Send + Sync>;

/// QuickOpen 候选文件描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickOpenCandidate {
    pub path: PathBuf,
    pub relative_path: SharedString,
    pub display_name: SharedString,
    pub format_id: Option<FormatId>,
}

impl QuickOpenCandidate {
    /// 从文件路径与可选工作区根目录构造候选条目。
    #[must_use]
    pub fn from_path(path: PathBuf, workspace_root: Option<&Path>) -> Self {
        let display_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let relative = workspace_root
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path.as_path());
        let relative_path = relative.to_string_lossy().replace('\\', "/");
        Self {
            path,
            relative_path: relative_path.into(),
            display_name: display_name.into(),
            format_id: None,
        }
    }
}

/// 通过唯一 `OpenRouter` 路由 QuickOpen 选中的文件，走统一工作区打开入口。
#[must_use]
pub fn route_quick_open_file(
    router: &OpenRouter,
    path: &Path,
    policy: LoadingPolicy,
) -> OpenRouteOutcome {
    router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, policy)
}

/// 对候选文件执行不区分大小写模糊过滤：文件名匹配权重高于路径子串匹配。
#[must_use]
pub fn filter_quick_open_candidates(candidates: &[QuickOpenCandidate], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    let mut scored = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            if trimmed.is_empty() {
                return Some((index, 0_i64));
            }
            let name_score =
                fuzzy_match_score(item.display_name.as_ref(), trimmed).map(|s| s + 2_000);
            let path_score = fuzzy_match_score(item.relative_path.as_ref(), trimmed);
            let best = match (name_score, path_score) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }?;
            Some((index, best))
        })
        .collect::<Vec<_>>();
    scored.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    scored.truncate(MAX_QUICK_OPEN_RESULTS);
    scored.into_iter().map(|(index, _)| index).collect()
}

/// 基于 `gmark-ui::text::TextInput` 的窗口级 QuickOpen 视图。
pub struct QuickOpenView {
    workbench: WeakEntity<Workbench>,
    pub(super) input: Entity<TextInput>,
    pub(super) focus_handle: FocusHandle,
    pub(super) candidates: Vec<QuickOpenCandidate>,
    pub(super) filtered: Vec<usize>,
    pub(super) selected: usize,
    pub(super) open: bool,
    restore_focus: Option<FocusHandle>,
    on_open_file: Option<QuickOpenCallback>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for QuickOpenView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl QuickOpenView {
    /// 创建 QuickOpen 视图并订阅 `TextInput` 键盘/输入事件。
    pub fn new(
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt: SharedString = current_i18n(cx).quick_open_prompt.clone().into();
        let input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: prompt,
                    ..TextInputOptions::default()
                },
            )
        });
        let input_sub = cx.subscribe_in(&input, window, Self::on_input_event);
        let mut subscriptions = vec![input_sub];
        if let Some(wb) = workbench.upgrade() {
            subscriptions.push(cx.observe(&wb, Self::sync_open_state_from_workbench));
        }
        Self {
            workbench,
            input,
            focus_handle: cx.focus_handle(),
            candidates: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            open: false,
            restore_focus: None,
            on_open_file: None,
            _subscriptions: subscriptions,
        }
    }

    /// 注册选中文件的统一打开回调（宿主应转发至 `OpenRouter`）。
    pub fn set_on_open_file(&mut self, callback: QuickOpenCallback) {
        self.on_open_file = Some(callback);
    }

    /// 返回底层 `TextInput` 过滤框实体句柄。
    #[must_use]
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    /// 返回当前是否处于打开状态。
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// 返回当前过滤后的候选条目列表。
    #[must_use]
    pub fn filtered_candidates(&self) -> Vec<&QuickOpenCandidate> {
        self.filtered
            .iter()
            .filter_map(|idx| self.candidates.get(*idx))
            .collect()
    }

    /// 返回当前高亮选中行索引。
    #[must_use]
    pub const fn selected_row(&self) -> usize {
        self.selected
    }

    /// 装载候选文件集合并打开 QuickOpen 浮层；受 `OverlayStack` 模态互斥门禁约束。
    pub fn open_with_candidates(
        &mut self,
        candidates: Vec<QuickOpenCandidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let restore_focus = self.workbench.upgrade().and_then(|wb| {
            let wb_ref = wb.read(cx);
            wb_ref
                .focused_item()
                .map(|item| item.focus_handle(cx))
                .or_else(|| Some(wb_ref.focus_handle(cx)))
        });

        self.candidates = candidates;
        let prompt: SharedString = current_i18n(cx).quick_open_prompt.clone().into();
        self.input.update(cx, |input, cx| {
            input.set_placeholder(prompt, cx);
            input.set_text_silent("", cx);
        });
        self.filtered = filter_quick_open_candidates(&self.candidates, "");
        self.selected = 0;

        let overlay = self.build_overlay_snapshot(cx);
        let accepted = self
            .workbench
            .update(cx, |wb, cx| {
                wb.open_transient(TransientOverlayState::QuickOpen(overlay), cx)
            })
            .unwrap_or(false);
        if !accepted {
            return false;
        }

        self.open = true;
        self.restore_focus = restore_focus;
        let input_focus = self.input.focus_handle(cx);
        window.focus(&input_focus, cx);
        cx.notify();
        true
    }

    /// 更新过滤查询词并实时刷新候选结果。
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text_silent(query, cx));
        self.apply_filter(query, cx);
    }

    /// 向上移动选中行。
    pub fn select_prev(&mut self, cx: &mut Context<Self>) {
        self.selected = self.selected.saturating_sub(1);
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    /// 向下移动选中行。
    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.selected = (self.selected + 1).min(self.filtered.len().saturating_sub(1));
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    /// 关闭 QuickOpen 并恢复进入前的焦点句柄。
    ///
    /// 仅当 `OverlayStack` 当前无模态弹窗且顶层瞬态仍属于 QuickOpen 自身时才向 `Workbench`
    /// 发起关闭并恢复焦点，绝不误关其他同行浮层或活跃模态弹窗。
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let owns_overlay = self.owns_active_overlay(cx);
        if !self.open && !owns_overlay {
            return false;
        }
        self.open = false;
        let fallback_focus = self.restore_focus.take();
        if owns_overlay {
            let _ = self.workbench.update(cx, |wb, cx| {
                let _ = wb.dismiss_escape(window, cx);
            });
            if let Some(handle) = fallback_focus
                && !handle.is_focused(window)
            {
                window.focus(&handle, cx);
            }
        }
        cx.notify();
        owns_overlay
    }

    pub(super) fn owns_active_overlay(&self, cx: &App) -> bool {
        self.workbench.upgrade().is_some_and(|wb| {
            let overlays = wb.read(cx).overlays();
            overlays.modal().is_none()
                && matches!(
                    overlays.transient(),
                    Some(TransientOverlayState::QuickOpen(_))
                )
        })
    }

    fn sync_open_state_from_workbench(&mut self, wb: Entity<Workbench>, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlays = wb.read(cx).overlays();
        let still_owner = overlays.modal().is_none()
            && matches!(
                overlays.transient(),
                Some(TransientOverlayState::QuickOpen(_))
            );
        if !still_owner {
            self.open = false;
            self.restore_focus = None;
            cx.notify();
        }
    }

    /// 提交当前选中候选文件：关闭浮层并通过统一打开回调触发 `OpenRouter` 路径。
    pub fn confirm_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let candidate_index = *self.filtered.get(self.selected)?;
        self.confirm_candidate_index(candidate_index, window, cx)
    }

    pub(super) fn confirm_candidate_index(
        &mut self,
        candidate_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let path = self.candidates.get(candidate_index)?.path.clone();
        let _ = self.close(window, cx);
        if let Some(callback) = self.on_open_file.as_ref() {
            callback(path.clone(), OpenEntryPoint::WorkspaceTree, window, cx);
        }
        Some(path)
    }

    fn apply_filter(&mut self, query: &str, cx: &mut Context<Self>) {
        self.filtered = filter_quick_open_candidates(&self.candidates, query);
        self.selected = 0;
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    fn build_overlay_snapshot(&self, cx: &App) -> QuickOpenOverlay {
        QuickOpenOverlay {
            query: self.input.read(cx).text().to_owned().into(),
            selected_index: self.selected,
            candidates: self
                .filtered
                .iter()
                .filter_map(|idx| self.candidates.get(*idx).map(|item| item.path.clone()))
                .collect(),
        }
    }

    fn sync_overlay_snapshot(&self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlay = self.build_overlay_snapshot(cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            let _ = wb.open_transient(TransientOverlayState::QuickOpen(overlay), cx);
        });
    }

    fn on_input_event(
        &mut self,
        _input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open {
            return;
        }
        match event {
            TextInputEvent::Changed(text) => self.apply_filter(text.as_ref(), cx),
            TextInputEvent::Submitted(_) => {
                let _ = self.confirm_selected(window, cx);
            }
            TextInputEvent::Cancelled => {
                let _ = self.close(window, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusPrev) => self.select_prev(cx),
            TextInputEvent::HostAction(TextInputHostAction::FocusNext) => self.select_next(cx),
            TextInputEvent::HostAction(TextInputHostAction::Tab | TextInputHostAction::BackTab)
            | TextInputEvent::FocusLost
            | TextInputEvent::ImeCompositionEnded { .. }
            | TextInputEvent::ImeCompositionFinishFailed => {}
        }
    }
}
