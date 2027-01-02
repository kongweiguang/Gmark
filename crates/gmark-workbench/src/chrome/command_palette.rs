// @author kongweiguang

//! Command panel view and controller functionality improved (fixed BUG-06).
//!
//! Key invariant:
//! - The filtering input field strictly uses `gmark_ui::text::TextInput` (protected against collapse by `text_input_host`; no dependencies required from __CODE2)).
//! - The command availability of 100% is determined in real time by the current focus `PaneItemHandle::capabilities(cx)`. There is no risk of misinterpretation when the root shell is in an empty state.
//! - When opened, it will be managed using the unique `OverlayStack` identifier at the window level. It cannot be opened during the modal activation period.
//! - After the command is executed or canceled, the focus will accurately return to the state it
//!   was in before entering the panel. Then, it will be distributed uniformly through `Workbench` to
//!   perform `DocumentCommand` or execute actions related to the shell.

use std::collections::BTreeSet;
use std::sync::Arc;

use gmark_document::{DocumentCapabilities, FormatId};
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

pub use kong_gpui_workbench::{highlight_runs, normalize_palette_query};

pub use crate::chrome::command_palette_render::{
    CommandPaletteSurfaceStyle, command_palette_surface_style,
};

/// Type of callback for shell action distribution.
pub type ShellActionCallback = Arc<dyn Fn(ShellChromeAction, &mut Window, &mut App) + Send + Sync>;

/// Provide a callback for the menu bar to update the list of disabled plugin IDs in real time.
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

/// The results of the command panel operations facilitate verification by both the caller and integration testers regarding the precise distribution of tasks and the prevention of interceptions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandPaletteExecution {
    /// The document semantic command has been dispatched to the current focus item via `Workbench::dispatch_document_command`.
    DispatchedDocument(CommandDispatchResult),
    /// Window-level shell actions have been executed.
    DispatchedShell(ShellChromeAction),
    /// The target command was intercepted because the focus item did not meet the required conditions. No side effects were triggered.
    Disabled(SharedString),
    /// There are no matching items currently.
    NoSelection,
}

/// Window-level command panel entity view based on `gmark-ui::text::TextInput`.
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
    /// Created a command panel view that is bound to the specified `Workbench` and uses the localized default command directory.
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

    /// Use the custom command directory to configure the command panel interface.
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

    /// Registering callback functions for shell-level actions, such as opening QuickOpen, switching between sidebars, and checking for updates.
    pub fn set_on_shell_action(&mut self, callback: ShellActionCallback) {
        self.on_shell_action = Some(callback);
    }

    /// The plugin installation command will add the necessary entries to the registry, and immediately refresh the current list of resolved addresses.
    pub fn set_contribution_registry(
        &mut self,
        registry: Arc<PluginContributionRegistry>,
        cx: &mut Context<Self>,
    ) {
        self.contribution_registry = Some(registry);
        self.refresh_from_focused_pane(cx);
    }

    /// Set the static disabled plugin collection (overwriting the previous provider), and refresh the current parsing list immediately.
    pub fn set_disabled_plugins(&mut self, disabled: BTreeSet<String>, cx: &mut Context<Self>) {
        self.disabled_plugins = DisabledPluginsSource::Static(disabled);
        self.refresh_from_focused_pane(cx);
    }

    /// Register for callback notifications in case the plugin needs to be disabled dynamically. Information will be updated in real time before each refresh or execution.
    pub fn set_disabled_plugins_provider(&mut self, provider: DisabledPluginsProvider) {
        self.disabled_plugins = DisabledPluginsSource::Provider(provider);
    }

    /// The plugin settings are configured once, and the registry and static disabled plugins are stored together. This prevents unnecessary refreshes from occurring twice.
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

    /// The command list for user segments can be initiated from the command panel. Immediately after doing so, the current parsing list will be refreshed.
    pub fn set_snippet_commands(
        &mut self,
        commands: Vec<PaletteCommandDescriptor>,
        cx: &mut Context<Self>,
    ) {
        self.snippet_commands = commands;
        self.refresh_from_focused_pane(cx);
    }

    /// Return the underlying `TextInput` filter box entity handle (zero `Block` dependency).
    #[must_use]
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    /// Returns whether the current object is in the open state.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Returns the complete command list parsed from the focus `PaneItemHandle` last time.
    #[must_use]
    pub fn resolved_commands(&self) -> &[ResolvedPaletteCommand] {
        &self.resolved
    }

    /// Returns the list of index for the currently filtered results.
    #[must_use]
    pub fn filtered_indices(&self) -> &[usize] {
        &self.filtered
    }

    /// Returns the index of the highlighted line on the keyboard.
    #[must_use]
    pub const fn selected_row(&self) -> usize {
        self.selected
    }

    /// Check whether the command is available in the current pane under the focus.
    #[must_use]
    pub fn is_command_enabled(&self, command_id: &str) -> Option<bool> {
        self.resolved
            .iter()
            .find(|entry| entry.descriptor.id.as_ref() == command_id)
            .map(|entry| entry.enabled)
    }

    /// Open the command panel: capture the capabilities of the current focus `PaneItemHandle` and its handle, and register them with `OverlayStack`.
    ///
    /// If there is a modal window currently active for `OverlayStack`, the system will refuse to open it due to window-level mutual exclusion invariants and return to `false`.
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

    /// Commands are synchronized only when there are changes in capabilities. Selected items that are still available will be retained, preventing notifications from causing an infinite refresh process.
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

    /// Refresh the built-in command directory and replace placeholders with the current language pack settings. This ensures that no old states remain after switching languages or using shortcuts.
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

    /// The filter criteria are updated programmatically, and the command list is rechecked immediately.
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text_silent(query, cx));
        self.apply_filter(query, cx);
    }

    /// Move the highlighted item upward.
    pub fn select_prev(&mut self, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    /// Move the highlighted item downward.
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

    /// Directly select the specified row index in the filter list.
    pub fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if row < self.filtered.len() {
            self.selected = row;
            self.sync_overlay_snapshot(cx);
            cx.notify();
        }
    }

    /// Close the command panel and accurately restore the keyboard focus to the state before entering `focused_item.focus_handle(cx)`.
    ///
    /// The overlay will only close and restore the focus to `Workbench` when there are no modal
    /// windows active for `OverlayStack` and the top-level transient still belongs to the command
    /// panel itself. It will never accidentally close other overlays or active modal windows.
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

    /// Only writes the overlay back after the ability results change when watching the workbench for changes, to avoid reentrancy and notification loops.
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

    /// Execute the currently selected command: Disabled items are directly rejected; available items are first closed and the focus is restored, then distributed through `Workbench`.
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

    /// Execute the specified command based on the command ID. This can be used to trigger actions when clicking on specific entries, or during automated testing processes.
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
        // P1: Before execution, re-read the real-time plugin disabling policies and the ability to focus on the pane. This ensures that state drift after opening the panel is avoided, preventing unauthorized distribution of resources.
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

        // First, unmount the panel and restore the focus to the original pane handle, to prevent subsequent commands from misfocusing when the panel is not unmounted.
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
