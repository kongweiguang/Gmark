// @author kongweiguang

//! 命令面板视图与控制器（根治 BUG-06）。
//!
//! 关键不变量：
//! - 过滤输入框彻底采用 `gmark_ui::text::TextInput`（经 `text_input_host` 防塌陷，零 `Block` 依赖）；
//! - 命令可用性 100% 由当前焦点 `PaneItemHandle::capabilities(cx)` 实时决定，绝不误读根壳空状态；
//! - 打开时经 `Workbench::open_transient` 纳入窗口级唯一 `OverlayStack` 互斥管理，模态激活期间拒绝打开；
//! - 关闭或执行命令后，焦点准确恢复到进入面板前的 `focused_item.focus_handle(cx)`，再经 `Workbench`
//!   统一派发 `DocumentCommand` 或壳层动作。

use std::collections::BTreeSet;
use std::sync::Arc;

use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_plugin_sdk::PluginContributionRegistry;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, WeakEntity, Window,
    prelude::*,
};

use crate::chrome::command_palette_catalog::{
    PaletteAction, PaletteCommandDescriptor, ResolvedPaletteCommand, ShellChromeAction,
    default_command_palette_catalog_localized, filter_resolved_commands, is_descriptor_allowed,
    merge_and_resolve_palette_commands, resolve_palette_commands,
};
use crate::contracts::CommandDispatchResult;
use crate::i18n::current_i18n;
use crate::overlay::{CommandPaletteOverlay, TransientOverlayState};
use crate::pane_tree::PaneSplitDirection;
use crate::workbench::Workbench;

pub use crate::chrome::command_palette_render::{
    CommandPaletteSurfaceStyle, command_palette_surface_style,
};

/// 壳层动作分发回调类型。
pub type ShellActionCallback = Arc<dyn Fn(ShellChromeAction, &mut Window, &mut App) + Send + Sync>;

/// 为命令面板与菜单栏提供实时禁用插件 ID 集合的回调。
pub type DisabledPluginsProvider = Arc<dyn Fn(&App) -> BTreeSet<String> + Send + Sync>;

enum DisabledPluginsSource {
    Static(BTreeSet<String>),
    Provider(DisabledPluginsProvider),
}

impl DisabledPluginsSource {
    fn resolve(&self, cx: &App) -> BTreeSet<String> {
        match self {
            Self::Static(set) => set.clone(),
            Self::Provider(provider) => provider(cx),
        }
    }
}

/// 命令面板执行结果，便于调用方与集成测试验证精准派发与禁用拦截。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandPaletteExecution {
    /// 文档语义命令已通过 `Workbench::dispatch_document_command` 派发至当前焦点项。
    DispatchedDocument(CommandDispatchResult),
    /// 窗口级壳层动作已执行。
    DispatchedShell(ShellChromeAction),
    /// 目标命令因焦点项能力不满足被拦截，不触发任何副作用。
    Disabled(SharedString),
    /// 当前无匹配选中项。
    NoSelection,
}

/// 基于 `gmark-ui::text::TextInput` 的窗口级命令面板实体视图。
pub struct CommandPaletteView {
    workbench: WeakEntity<Workbench>,
    pub(super) input: Entity<TextInput>,
    pub(super) focus_handle: FocusHandle,
    catalog: Vec<PaletteCommandDescriptor>,
    uses_default_catalog: bool,
    contribution_registry: Option<Arc<PluginContributionRegistry>>,
    disabled_plugins: DisabledPluginsSource,
    snippet_commands: Vec<PaletteCommandDescriptor>,
    pub(super) resolved: Vec<ResolvedPaletteCommand>,
    pub(super) filtered: Vec<usize>,
    pub(super) selected: usize,
    pub(super) open: bool,
    restore_focus: Option<FocusHandle>,
    on_shell_action: Option<ShellActionCallback>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for CommandPaletteView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CommandPaletteView {
    /// 创建绑定到指定 `Workbench` 与本地化默认命令目录的命令面板视图。
    pub fn new(
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let catalog = default_command_palette_catalog_localized(&current_i18n(cx));
        let mut view = Self::with_catalog(workbench, catalog, window, cx);
        view.uses_default_catalog = true;
        view
    }

    /// 使用自定义命令目录构造命令面板视图。
    pub fn with_catalog(
        workbench: WeakEntity<Workbench>,
        catalog: Vec<PaletteCommandDescriptor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt: SharedString = current_i18n(cx).command_palette_prompt.clone().into();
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
        let focus_handle = cx.focus_handle();
        let resolved = resolve_palette_commands(&catalog, DocumentCapabilities::default());
        let filtered = filter_resolved_commands(&resolved, "");
        let selected = first_enabled_index(&resolved, &filtered);
        Self {
            workbench,
            input,
            focus_handle,
            catalog,
            uses_default_catalog: false,
            contribution_registry: None,
            disabled_plugins: DisabledPluginsSource::Static(BTreeSet::new()),
            snippet_commands: Vec::new(),
            resolved,
            filtered,
            selected,
            open: false,
            restore_focus: None,
            on_shell_action: None,
            _subscriptions: subscriptions,
        }
    }

    /// 注册窗口级壳层动作回调（如打开 QuickOpen、切换侧栏、检查更新等）。
    pub fn set_on_shell_action(&mut self, callback: ShellActionCallback) {
        self.on_shell_action = Some(callback);
    }

    /// 注入插件命令贡献注册表，并立即刷新当前解析列表。
    pub fn set_contribution_registry(
        &mut self,
        registry: Arc<PluginContributionRegistry>,
        cx: &mut Context<Self>,
    ) {
        self.contribution_registry = Some(registry);
        self.refresh_from_focused_pane(cx);
    }

    /// 设置静态禁用插件集合（覆盖此前的 provider），并立即刷新当前解析列表。
    pub fn set_disabled_plugins(&mut self, disabled: BTreeSet<String>, cx: &mut Context<Self>) {
        self.disabled_plugins = DisabledPluginsSource::Static(disabled);
        self.refresh_from_focused_pane(cx);
    }

    /// 注册动态禁用插件查询回调（每次刷新与执行前实时读取）。
    pub fn set_disabled_plugins_provider(&mut self, provider: DisabledPluginsProvider) {
        self.disabled_plugins = DisabledPluginsSource::Provider(provider);
    }

    /// 一次性设置插件贡献注册表与静态禁用插件集合，避免两次重复刷新。
    pub fn set_plugin_policy(
        &mut self,
        registry: Arc<PluginContributionRegistry>,
        disabled: BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        self.contribution_registry = Some(registry);
        self.disabled_plugins = DisabledPluginsSource::Static(disabled);
        self.refresh_from_focused_pane(cx);
    }

    /// 注入可从命令面板启动的用户片段命令列表，并立即刷新当前解析列表。
    pub fn set_snippet_commands(
        &mut self,
        commands: Vec<PaletteCommandDescriptor>,
        cx: &mut Context<Self>,
    ) {
        self.snippet_commands = commands;
        self.refresh_from_focused_pane(cx);
    }

    /// 返回底层 `TextInput` 过滤框实体句柄（零 `Block` 依赖）。
    #[must_use]
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    /// 返回当前是否处于打开状态。
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// 返回最近一次从焦点 `PaneItemHandle` 解析出的完整命令列表。
    #[must_use]
    pub fn resolved_commands(&self) -> &[ResolvedPaletteCommand] {
        &self.resolved
    }

    /// 返回当前过滤结果索引列表。
    #[must_use]
    pub fn filtered_indices(&self) -> &[usize] {
        &self.filtered
    }

    /// 返回当前键盘高亮行索引。
    #[must_use]
    pub const fn selected_row(&self) -> usize {
        self.selected
    }

    /// 按命令 ID 查询该命令在当前焦点窗格下是否可用。
    #[must_use]
    pub fn is_command_enabled(&self, command_id: &str) -> Option<bool> {
        self.resolved
            .iter()
            .find(|entry| entry.descriptor.id.as_ref() == command_id)
            .map(|entry| entry.enabled)
    }

    /// 打开命令面板：实时采集当前焦点 `PaneItemHandle` 的能力与焦点句柄，并注册到 `OverlayStack`。
    ///
    /// 若 `OverlayStack` 当前存在模态弹窗，遵循窗口级互斥不变量拒绝打开并返回 `false`。
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((capabilities, format_id, restore_focus)) = self.read_focused_pane_context(cx)
        else {
            return false;
        };
        let disabled = self.disabled_plugins.resolve(cx);
        self.sync_localized_copy(cx);
        self.resolved = self.resolve_current(capabilities, format_id.as_ref(), &disabled);
        self.input
            .update(cx, |input, cx| input.set_text_silent("", cx));
        self.filtered = filter_resolved_commands(&self.resolved, "");
        self.selected = first_enabled_index(&self.resolved, &self.filtered);

        let overlay = self.build_overlay_snapshot(cx);
        let accepted = self
            .workbench
            .update(cx, |wb, cx| {
                wb.open_transient(TransientOverlayState::CommandPalette(overlay), cx)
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

    /// 仅在能力变化时同步命令；保留仍可用的选中项，避免通知形成无限刷新。
    pub fn refresh_from_focused_pane(&mut self, cx: &mut Context<Self>) {
        let Some((capabilities, format_id, restore_focus)) = self.read_focused_pane_context(cx)
        else {
            return;
        };
        let disabled = self.disabled_plugins.resolve(cx);
        let previous = self
            .filtered
            .get(self.selected)
            .and_then(|index| self.resolved.get(*index))
            .map(|entry| entry.descriptor.id.clone());
        self.sync_localized_copy(cx);
        let query = self.input.read(cx).text().to_owned();
        self.resolved = self.resolve_current(capabilities, format_id.as_ref(), &disabled);
        self.filtered = filter_resolved_commands(&self.resolved, &query);
        self.selected = previous
            .and_then(|id| {
                self.filtered.iter().position(|index| {
                    self.resolved
                        .get(*index)
                        .is_some_and(|entry| entry.enabled && entry.descriptor.id == id)
                })
            })
            .unwrap_or_else(|| first_enabled_index(&self.resolved, &self.filtered));
        if self.open {
            self.restore_focus = restore_focus;
            self.sync_overlay_snapshot(cx);
        }
        cx.notify();
    }

    /// 按当前语言包刷新内置命令目录与搜索占位符，确保切换语言或快捷键后不残留旧状态。
    fn sync_localized_copy(&mut self, cx: &mut Context<Self>) {
        let strings = current_i18n(cx);
        if self.uses_default_catalog {
            let overrides = gmark_ui::actions::active_shortcut_overrides(cx);
            self.catalog = crate::chrome::command_palette_defaults::default_command_palette_catalog_with_shortcuts(&strings, &overrides);
        }
        let prompt: SharedString = strings.command_palette_prompt.clone().into();
        self.input
            .update(cx, |input, cx| input.set_placeholder(prompt, cx));
    }

    /// 编程式更新过滤词并立即重新过滤命令列表。
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text_silent(query, cx));
        self.apply_filter(query, cx);
    }

    /// 向上移动高亮项。
    pub fn select_prev(&mut self, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    /// 向下移动高亮项。
    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }
        let max_idx = self.filtered.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(max_idx);
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    /// 直接选中过滤列表中的指定行索引。
    pub fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if row < self.filtered.len() {
            self.selected = row;
            self.sync_overlay_snapshot(cx);
            cx.notify();
        }
    }

    /// 关闭命令面板并把键盘焦点准确恢复到进入前的 `focused_item.focus_handle(cx)`。
    ///
    /// 仅当 `OverlayStack` 当前无模态弹窗且顶层瞬态仍属于命令面板自身时才向 `Workbench`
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
                    Some(TransientOverlayState::CommandPalette(_))
                )
        })
    }

    /// 监听工作台变化时仅在能力结果改变后回写浮层，避免重入和通知回环。
    fn sync_open_state_from_workbench(&mut self, wb: Entity<Workbench>, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlays = wb.read(cx).overlays();
        let still_owner = overlays.modal().is_none()
            && matches!(
                overlays.transient(),
                Some(TransientOverlayState::CommandPalette(_))
            );
        if !still_owner {
            self.open = false;
            self.restore_focus = None;
            cx.notify();
        } else if let Some((capabilities, format_id, restore_focus)) =
            self.read_focused_pane_context(cx)
        {
            let disabled = self.disabled_plugins.resolve(cx);
            if self.resolve_current(capabilities, format_id.as_ref(), &disabled) != self.resolved {
                self.refresh_from_focused_pane(cx);
            } else {
                self.restore_focus = restore_focus;
            }
        }
    }

    /// 执行当前选中命令：禁用项直接拒绝；可用项先关闭并恢复焦点，再经 `Workbench` 派发。
    pub fn execute_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandPaletteExecution {
        let Some(&resolved_index) = self.filtered.get(self.selected) else {
            return CommandPaletteExecution::NoSelection;
        };
        self.execute_resolved_index(resolved_index, window, cx)
    }

    /// 按命令 ID 执行指定命令，供点击条目与自动化测试调用。
    pub fn execute_by_id(
        &mut self,
        command_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandPaletteExecution {
        let Some(index) = self
            .resolved
            .iter()
            .position(|entry| entry.descriptor.id.as_ref() == command_id)
        else {
            return CommandPaletteExecution::NoSelection;
        };
        self.execute_resolved_index(index, window, cx)
    }

    pub(super) fn execute_resolved_index(
        &mut self,
        resolved_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandPaletteExecution {
        let Some(entry) = self.resolved.get(resolved_index).cloned() else {
            return CommandPaletteExecution::NoSelection;
        };
        if !entry.enabled {
            return CommandPaletteExecution::Disabled(entry.descriptor.id);
        }
        // P1: 执行前重新读取实时插件禁用策略与焦点窗格能力，杜绝打开面板后状态漂移导致的越权派发。
        let Some((live_caps, live_format, _)) = self.read_focused_pane_context(cx) else {
            return CommandPaletteExecution::NoSelection;
        };
        let disabled = self.disabled_plugins.resolve(cx);
        if !is_descriptor_allowed(
            &entry.descriptor,
            live_caps,
            live_format.as_ref(),
            self.contribution_registry.as_deref(),
            &disabled,
        ) {
            self.refresh_from_focused_pane(cx);
            return CommandPaletteExecution::Disabled(entry.descriptor.id);
        }

        // 先关闭面板并恢复原焦点窗格句柄，避免后续命令在面板未卸载时错投焦点。
        let _ = self.close(window, cx);

        match entry.descriptor.action {
            PaletteAction::Document(command) => {
                let result = self
                    .workbench
                    .update(cx, |wb, cx| {
                        wb.dispatch_document_command(command, window, cx)
                    })
                    .unwrap_or(CommandDispatchResult::Ignored);
                CommandPaletteExecution::DispatchedDocument(result)
            }
            PaletteAction::Shell(shell_action) => {
                self.dispatch_shell_action(shell_action.clone(), window, cx);
                CommandPaletteExecution::DispatchedShell(shell_action)
            }
        }
    }

    fn dispatch_shell_action(
        &self,
        action: ShellChromeAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(&action, ShellChromeAction::Custom(raw) if raw.as_ref() == "shell:compare_files")
        {
            let _ = self.workbench.update(cx, |wb, cx| {
                wb.prompt_file_comparison(window, cx);
            });
            return;
        }
        match &action {
            ShellChromeAction::SplitRight => {
                let _ = self.workbench.update(cx, |wb, cx| {
                    let _ = wb.split_focused(PaneSplitDirection::Right, true, None, window, cx);
                });
            }
            ShellChromeAction::SplitDown => {
                let _ = self.workbench.update(cx, |wb, cx| {
                    let _ = wb.split_focused(PaneSplitDirection::Down, true, None, window, cx);
                });
            }
            ShellChromeAction::BalancePanes => {
                let _ = self.workbench.update(cx, |wb, cx| wb.balance_panes(cx));
            }
            ShellChromeAction::ToggleWorkspaceSidebar
            | ShellChromeAction::ToggleDocumentSidebar
            | ShellChromeAction::OpenQuickOpen
            | ShellChromeAction::OpenSymbolPicker
            | ShellChromeAction::OpenLanguagePicker
            | ShellChromeAction::OpenPreferences
            | ShellChromeAction::CheckUpdates
            | ShellChromeAction::Custom(_) => {}
        }
        if let Some(callback) = self.on_shell_action.as_ref() {
            callback(action, window, cx);
        }
    }

    fn resolve_current(
        &self,
        capabilities: DocumentCapabilities,
        format_id: Option<&FormatId>,
        disabled_plugins: &BTreeSet<String>,
    ) -> Vec<ResolvedPaletteCommand> {
        merge_and_resolve_palette_commands(
            &self.catalog,
            self.contribution_registry.as_deref(),
            &self.snippet_commands,
            capabilities,
            format_id,
            disabled_plugins,
        )
    }

    fn read_focused_pane_context(
        &self,
        cx: &App,
    ) -> Option<(DocumentCapabilities, Option<FormatId>, Option<FocusHandle>)> {
        let wb = self.workbench.upgrade()?;
        let wb_ref = wb.read(cx);
        let focused_item = wb_ref.focused_item();
        let capabilities = focused_item
            .as_ref()
            .map(|item| item.capabilities(cx))
            .unwrap_or_default();
        let format_id = focused_item.as_ref().map(|item| item.format_id());
        let restore_focus = focused_item
            .map(|item| item.focus_handle(cx))
            .or_else(|| Some(wb_ref.focus_handle(cx)));
        Some((capabilities, format_id, restore_focus))
    }

    fn build_overlay_snapshot(&self, cx: &App) -> CommandPaletteOverlay {
        let query: SharedString = self.input.read(cx).text().to_owned().into();
        let commands = self
            .filtered
            .iter()
            .filter_map(|idx| self.resolved.get(*idx))
            .map(ResolvedPaletteCommand::to_overlay_entry)
            .collect();
        CommandPaletteOverlay {
            query,
            selected_index: self.selected,
            commands,
        }
    }

    fn sync_overlay_snapshot(&self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlay = self.build_overlay_snapshot(cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            let _ = wb.open_transient(TransientOverlayState::CommandPalette(overlay), cx);
        });
    }

    fn apply_filter(&mut self, query: &str, cx: &mut Context<Self>) {
        self.filtered = filter_resolved_commands(&self.resolved, query);
        self.selected = first_enabled_index(&self.resolved, &self.filtered);
        self.sync_overlay_snapshot(cx);
        cx.notify();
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
                let _ = self.execute_selected(window, cx);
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

fn first_enabled_index(resolved: &[ResolvedPaletteCommand], filtered: &[usize]) -> usize {
    filtered
        .iter()
        .position(|idx| resolved.get(*idx).is_some_and(|entry| entry.enabled))
        .unwrap_or(0)
}
