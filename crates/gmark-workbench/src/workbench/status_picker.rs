// @author kongweiguang

//! 可搜索状态栏选择器的运行期状态、输入过滤、IME 安全键盘交互与目标陈旧校验。
//!
//! 选择器可能由带 `&mut Window` 的状态栏点击/快捷键打开，也可能由仅持有 `&mut Context`
//! 的命令入口（如窄窗溢出菜单或旧 `open_language_picker`）打开，因此渲染期通过
//! `sync_status_picker_runtime` 幂等补齐搜索 `TextInput` 订阅并执行一次性聚焦。

use gmark_document_core::FormatId;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions};
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, KeyDownEvent, SharedString, Subscription,
    Window,
};

use crate::chrome::{
    ChromeSnapshot, DOCUMENT_FORMAT_PICKER_CATEGORY, LanguageControl,
    SOURCE_LANGUAGE_PICKER_CATEGORY, build_untitled_format_picker_overlay,
    effective_language_control, filter_language_picker_overlay,
};
use crate::contracts::{NoticeLevel, PaneItemId};
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::overlay::{StatusPickerOverlay, TransientOverlayState};
use crate::pane_tree::{PaneId, TabId};

use super::Workbench;

/// 可搜索状态栏选择器的窗口级运行期状态，关闭或切换浮层时统一清理防订阅泄漏。
#[derive(Default)]
pub(super) struct StatusPickerRuntimeState {
    pub(super) search_input: Option<Entity<TextInput>>,
    pub(super) _search_sub: Option<Subscription>,
    pub(super) base_category: Option<SharedString>,
    pub(super) available_formats: Vec<FormatId>,
    pub(super) bound_target: Option<(PaneId, TabId, PaneItemId)>,
    pub(super) base_snapshot: Option<ChromeSnapshot>,
    pub(super) pending_focus: bool,
}

impl StatusPickerRuntimeState {
    /// 释放搜索框实体、事件订阅与快照引用，避免选择器关闭后保留过期目标。
    pub(super) fn clear(&mut self) {
        self.search_input = None;
        self._search_sub = None;
        self.base_category = None;
        self.available_formats.clear();
        self.bound_target = None;
        self.base_snapshot = None;
        self.pending_focus = false;
    }
}

/// 判断给定选择器类别是否需要挂载顶部搜索框与动态过滤。
fn is_searchable_language_category(category: &str) -> bool {
    matches!(
        category,
        DOCUMENT_FORMAT_PICKER_CATEGORY | SOURCE_LANGUAGE_PICKER_CATEGORY
    )
}

/// 解析选择器打开或重过滤后的默认选中项下标。
fn initial_picker_selection(picker: &StatusPickerOverlay) -> Option<usize> {
    if picker.options.is_empty() {
        return None;
    }
    picker
        .active_option_id
        .as_ref()
        .and_then(|active| picker.options.iter().position(|opt| &opt.id == active))
        .or_else(|| picker.step_enabled_index(None, 1))
}

impl Workbench {
    /// 清理状态栏选择器的高亮索引与可搜索运行期资源。
    pub(crate) fn clear_status_picker_runtime(&mut self) {
        self.modal_aux.status_picker_selected = None;
        self.modal_aux.status_picker_runtime.clear();
    }

    /// 返回当前焦点窗格活动标签的稳定三元组身份，用于拦截跨标签陈旧选择器执行。
    fn current_picker_target(&self) -> Option<(PaneId, TabId, PaneItemId)> {
        let pane_id = self.pane_tree.focused_pane();
        let tab = self.pane_tree.pane(pane_id)?.active_tab()?;
        Some((pane_id, tab.tab_id, tab.item.item_id()))
    }

    /// 按当前焦点文档语义打开对应的统一文档类型选择器或源码语言选择器并聚焦搜索框。
    pub fn open_active_language_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let snapshot = self.chrome_snapshot(cx);
        let control = effective_language_control(&snapshot);
        if control == LanguageControl::Static {
            return false;
        }
        let strings = current_i18n(cx);
        let (picker, available_formats) = match control {
            LanguageControl::UntitledDocument => {
                let available = self.available_untitled_formats(cx);
                let overlay =
                    build_untitled_format_picker_overlay(&snapshot, &available, &strings, "");
                (overlay, available)
            }
            LanguageControl::SourceLanguage => {
                let overlay = filter_language_picker_overlay(&snapshot, &strings, "");
                (overlay, Vec::new())
            }
            LanguageControl::Static => return false,
        };
        let category = picker.category.clone();
        let selection = initial_picker_selection(&picker);
        let target = self.current_picker_target();
        self.clear_status_picker_runtime();
        let opened = self.open_transient(TransientOverlayState::StatusPicker(picker), cx);
        if !opened {
            return false;
        }
        let rt = &mut self.modal_aux.status_picker_runtime;
        rt.base_category = Some(category);
        rt.available_formats = available_formats;
        rt.bound_target = target;
        rt.base_snapshot = Some(snapshot);
        rt.pending_focus = false;
        self.set_status_picker_selected(selection);
        if let Some(input) = self.ensure_status_picker_search_input(window, cx) {
            let handle = input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        true
    }

    /// 在无 `Window` 引用上下文中打开未命名文档统一类型+语言选择器；搜索框于首帧渲染时自动补齐并聚焦。
    pub fn open_untitled_format_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let snapshot = self.chrome_snapshot(cx);
        if effective_language_control(&snapshot) != LanguageControl::UntitledDocument {
            return false;
        }
        let available = self.available_untitled_formats(cx);
        let picker =
            build_untitled_format_picker_overlay(&snapshot, &available, &current_i18n(cx), "");
        let category = picker.category.clone();
        let selection = initial_picker_selection(&picker);
        let target = self.current_picker_target();
        self.clear_status_picker_runtime();
        let opened = self.open_transient(TransientOverlayState::StatusPicker(picker), cx);
        if !opened {
            return false;
        }
        let rt = &mut self.modal_aux.status_picker_runtime;
        rt.base_category = Some(category);
        rt.available_formats = available;
        rt.bound_target = target;
        rt.base_snapshot = Some(snapshot);
        rt.pending_focus = true;
        self.set_status_picker_selected(selection);
        true
    }

    /// 供命令/溢出菜单共用的语言选择器打开入口：未命名可编辑文档打开双段格式选择器，其余回落源码语言选择器。
    pub(super) fn open_untitled_or_language_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let snapshot = self.chrome_snapshot(cx);
        if effective_language_control(&snapshot) == LanguageControl::UntitledDocument {
            self.open_untitled_format_picker(cx)
        } else {
            crate::chrome::open_language_picker(self, cx)
        }
    }

    /// 在渲染期同步可搜索选择器的 `TextInput` 实例与一次性焦点，兼容未传 `Window` 的打开路径。
    pub(super) fn sync_status_picker_runtime(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_category = match self.overlays.transient() {
            Some(TransientOverlayState::StatusPicker(picker))
                if picker.searchable
                    && is_searchable_language_category(picker.category.as_ref()) =>
            {
                Some(picker.category.clone())
            }
            _ => None,
        };
        let Some(category) = active_category else {
            let rt = &self.modal_aux.status_picker_runtime;
            if rt.search_input.is_some() || rt.base_category.is_some() {
                self.modal_aux.status_picker_runtime.clear();
            }
            return;
        };
        if self.modal_aux.status_picker_runtime.base_category.as_ref() != Some(&category) {
            let snapshot = self.chrome_snapshot(cx);
            let available_formats = if category.as_ref() == DOCUMENT_FORMAT_PICKER_CATEGORY {
                self.available_untitled_formats(cx)
            } else {
                Vec::new()
            };
            let bound_target = self.current_picker_target();
            let rt = &mut self.modal_aux.status_picker_runtime;
            rt.search_input = None;
            rt._search_sub = None;
            rt.base_category = Some(category);
            rt.available_formats = available_formats;
            rt.bound_target = bound_target;
            rt.base_snapshot = Some(snapshot);
            rt.pending_focus = true;
        }
        let input = self.ensure_status_picker_search_input(window, cx);
        if self.modal_aux.status_picker_runtime.pending_focus {
            self.modal_aux.status_picker_runtime.pending_focus = false;
            if let Some(input) = input {
                let handle = input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
        }
    }

    /// 惰性创建单行搜索 `TextInput` 并挂载 `subscribe_in` 事件监听。
    pub(super) fn ensure_status_picker_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextInput>> {
        if let Some(existing) = self.modal_aux.status_picker_runtime.search_input.clone() {
            return Some(existing);
        }
        let placeholder = match self.overlays.transient() {
            Some(TransientOverlayState::StatusPicker(picker)) if picker.searchable => {
                picker.search_placeholder.clone().unwrap_or_default()
            }
            _ => return None,
        };
        let input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        let sub = cx.subscribe_in(&input, window, Self::on_status_picker_search_event);
        let rt = &mut self.modal_aux.status_picker_runtime;
        rt.search_input = Some(input.clone());
        rt._search_sub = Some(sub);
        Some(input)
    }

    /// 处理搜索输入框文本变更、提交、取消及上下方向键转发事件。
    fn on_status_picker_search_event(
        &mut self,
        _input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed(query) => {
                self.apply_status_picker_query(query.as_ref(), cx);
            }
            TextInputEvent::Submitted(_) => {
                self.confirm_selected_status_picker_option(window, cx);
            }
            TextInputEvent::Cancelled => {
                let _ = self.complete_transient_overlay_command(None, window, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusPrev) => {
                self.step_status_picker_selection(-1, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusNext) => {
                self.step_status_picker_selection(1, cx);
            }
            _ => {}
        }
    }

    /// 根据当前查询词原地刷新选择器选项与高亮，不关闭浮层以保留搜索框焦点与 IME 状态。
    pub(super) fn apply_status_picker_query(&mut self, query: &str, cx: &mut Context<Self>) {
        let Some(category) = self.modal_aux.status_picker_runtime.base_category.clone() else {
            return;
        };
        let snapshot = self
            .modal_aux
            .status_picker_runtime
            .base_snapshot
            .clone()
            .unwrap_or_else(|| self.chrome_snapshot(cx));
        let strings = current_i18n(cx);
        let next = match category.as_ref() {
            DOCUMENT_FORMAT_PICKER_CATEGORY => build_untitled_format_picker_overlay(
                &snapshot,
                &self.modal_aux.status_picker_runtime.available_formats,
                &strings,
                query,
            ),
            SOURCE_LANGUAGE_PICKER_CATEGORY => {
                filter_language_picker_overlay(&snapshot, &strings, query)
            }
            _ => return,
        };
        let selection = initial_picker_selection(&next);
        if let Some(TransientOverlayState::StatusPicker(existing)) = self.overlays.transient_mut() {
            *existing = next;
        } else {
            return;
        }
        self.set_status_picker_selected(selection);
        cx.notify();
    }

    /// 按方向步进当前选择器的可选高亮行并滚入视口。
    fn step_status_picker_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(TransientOverlayState::StatusPicker(picker)) = self.overlays.transient() else {
            return;
        };
        if picker.options.is_empty() {
            return;
        }
        let next = picker.step_enabled_index(self.modal_aux.status_picker_selected, delta);
        self.set_status_picker_selected(next);
        cx.notify();
    }

    /// 确认当前高亮且启用的选择器选项；空列表或禁用项保持无副作用不关闭浮层。
    fn confirm_selected_status_picker_option(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(TransientOverlayState::StatusPicker(picker)) = self.overlays.transient() else {
            return;
        };
        if picker.options.is_empty() {
            return;
        }
        let command = self
            .modal_aux
            .status_picker_selected
            .and_then(|idx| picker.options.get(idx))
            .filter(|entry| !entry.disabled)
            .and_then(|entry| entry.command.clone());
        if let Some(cmd) = command {
            let _ = self.complete_transient_overlay_command(Some(cmd), window, cx);
        }
    }

    /// 在派发类型/语言切换命令前核对绑定目标仍为当前焦点文档，防止跨标签误改。
    pub(super) fn validate_status_picker_target(&mut self, cx: &mut Context<Self>) -> bool {
        let is_language_or_format = matches!(
            self.overlays.transient(),
            Some(TransientOverlayState::StatusPicker(picker))
                if is_searchable_language_category(picker.category.as_ref())
        );
        if !is_language_or_format {
            return true;
        }
        let Some(expected) = self.modal_aux.status_picker_runtime.bound_target else {
            return true;
        };
        if self.current_picker_target() == Some(expected) {
            return true;
        }
        let message = if is_chinese_strings(&current_i18n(cx)) {
            "目标文档已切换或关闭，已取消本次类型/语言切换"
        } else {
            "The target document changed or closed; cancelled the format/language switch."
        };
        self.push_notice(NoticeLevel::Warning, SharedString::from(message), cx);
        false
    }

    /// 响应状态栏选择器激活期间的键盘事件，对可搜索选择器保护 IME 组合与空格输入。
    pub(super) fn handle_status_picker_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(TransientOverlayState::StatusPicker(picker)) = self.overlays.transient().cloned()
        else {
            return false;
        };
        if picker.searchable {
            // 组合输入期间绝不截获 Enter/Space/Up/Down/Escape，交由 TextInput 完成选词或取消。
            if self
                .modal_aux
                .status_picker_runtime
                .search_input
                .as_ref()
                .is_some_and(|input| input.read(cx).has_ime_composition())
            {
                return false;
            }
            return match event.keystroke.key.as_str() {
                "up" | "down" => {
                    let delta = if event.keystroke.key == "up" { -1 } else { 1 };
                    if !picker.options.is_empty() {
                        let next =
                            picker.step_enabled_index(self.modal_aux.status_picker_selected, delta);
                        self.set_status_picker_selected(next);
                        cx.notify();
                    }
                    true
                }
                "enter" => {
                    if !picker.options.is_empty() {
                        self.confirm_selected_status_picker_option(window, cx);
                    }
                    true
                }
                "escape" => {
                    let _ = self.complete_transient_overlay_command(None, window, cx);
                    true
                }
                "space" => false,
                _ => false,
            };
        }
        if picker.options.is_empty() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "up" | "down" => {
                let delta = if event.keystroke.key == "up" { -1 } else { 1 };
                let next = picker.step_enabled_index(self.modal_aux.status_picker_selected, delta);
                self.set_status_picker_selected(next);
                cx.notify();
                true
            }
            "enter" | "space" => {
                let command = self
                    .modal_aux
                    .status_picker_selected
                    .and_then(|idx| picker.options.get(idx))
                    .filter(|entry| !entry.disabled)
                    .and_then(|entry| entry.command.clone());
                let _ = self.complete_transient_overlay_command(command, window, cx);
                true
            }
            "escape" => {
                let _ = self.complete_transient_overlay_command(None, window, cx);
                true
            }
            _ => false,
        }
    }
}
