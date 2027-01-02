// @author kongweiguang

//! Execution, shell dispatch, filtering, and input-event routing for `CommandPaletteView`.

use std::collections::BTreeSet;

use gmark_document::{DocumentCapabilities, FormatId};
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction};
use gpui::{App, Context, Entity, SharedString, Window};

use crate::chrome::command_palette::{CommandPaletteExecution, CommandPaletteView};
use crate::chrome::command_palette_catalog::{
    PaletteAction, ResolvedPaletteCommand, ShellChromeAction, filter_resolved_commands,
    is_descriptor_allowed, merge_and_resolve_palette_commands,
};
use crate::contracts::CommandDispatchResult;
use crate::overlay::{CommandPaletteOverlay, TransientOverlayState};
use crate::pane_tree::PaneSplitDirection;

impl CommandPaletteView {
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
        // Re-read live plugin disabling policies and focused pane capabilities before execution
        // so state drift after opening the panel cannot bypass command gating.
        let Some((live_caps, live_format)) = self.read_focused_pane_context(cx) else {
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

        // Unmount the panel and restore focus before dispatch so commands never target the overlay.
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

    pub(super) fn dispatch_shell_action(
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

    pub(super) fn resolve_current(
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

    pub(super) fn read_focused_pane_context(
        &self,
        cx: &App,
    ) -> Option<(DocumentCapabilities, Option<FormatId>)> {
        let wb = self.workbench.upgrade()?;
        let wb_ref = wb.read(cx);
        let focused_item = wb_ref.focused_item();
        let capabilities = focused_item
            .as_ref()
            .map(|item| item.capabilities(cx))
            .unwrap_or_default();
        let format_id = focused_item.as_ref().map(|item| item.format_id());
        Some((capabilities, format_id))
    }

    pub(super) fn build_overlay_snapshot(&self, cx: &App) -> CommandPaletteOverlay {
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

    pub(super) fn sync_overlay_snapshot(&self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlay = self.build_overlay_snapshot(cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            let _ = wb.open_transient(TransientOverlayState::CommandPalette(overlay), cx);
        });
    }

    pub(super) fn apply_filter(&mut self, query: &str, cx: &mut Context<Self>) {
        self.filtered = filter_resolved_commands(&self.resolved, query);
        self.selected = first_enabled_index(&self.resolved, &self.filtered);
        self.scroll_handle.scroll_to_item(self.selected);
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    pub(super) fn on_input_event(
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

pub(super) fn first_enabled_index(
    resolved: &[ResolvedPaletteCommand],
    filtered: &[usize],
) -> usize {
    filtered
        .iter()
        .position(|idx| resolved.get(*idx).is_some_and(|entry| entry.enabled))
        .unwrap_or(0)
}
