// @author kongweiguang

//! `PaneItemHandle` host contract implementation for the settings page (`SingletonTool { key: "settings" }`).
//!
//! Key invariants:
//! - `format_id() -> FormatId::SETTINGS`, so document-specific menus in the top bar are hidden automatically;
//! - `persistence_policy() -> SingletonTool { key: "settings" }`, automatically skipping session persistence,
//!   skipping the recently-closed tab stack and forbidding Tab context-menu splitting;
//! - `is_dirty() -> false`: changes apply instantly plus debounced autosave, so the tab has no dirty dot and can close anytime.

use std::borrow::Cow;
use std::path::PathBuf;

use anyhow::{Result, bail};
use gmark_config::{AppPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PaneItemId, PanePersistencePolicy,
    PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::hooks::SettingsHostHooks;
use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

/// Stable dedup key for the workbench singleton settings tab.
pub const SETTINGS_SINGLETON_KEY: &str = "settings";

/// Reentrancy-safe `PaneItemHandle` wrapper for `SettingsView`.
#[derive(Clone)]
pub struct SettingsPaneItemHandle {
    item_id: PaneItemId,
    focus_handle: FocusHandle,
    view: Entity<SettingsView>,
}

impl SettingsPaneItemHandle {
    /// Builds the handle from an existing `Entity<SettingsView>`, caching `focus_handle` to avoid reentrant entity reads during updates.
    #[must_use]
    pub fn new(view: Entity<SettingsView>, cx: &App) -> Self {
        let (item_id, focus_handle) = {
            let v = view.read(cx);
            (v.item_id(), v.focus_handle(cx))
        };
        Self {
            item_id,
            focus_handle,
            view,
        }
    }

    /// Returns the underlying `Entity<SettingsView>` for tests or host synchronization of external changes (e.g. directory hot reload).
    #[must_use]
    pub fn view_entity(&self) -> &Entity<SettingsView> {
        &self.view
    }
}

/// Creates `SettingsView` in one step and wraps it as an `AnyPaneItem` ready for `Workbench::open_or_focus_singleton_item`.
pub fn create_settings_pane_item(
    initial_preferences: AppPreferences,
    hooks: SettingsHostHooks,
    window: &mut Window,
    cx: &mut App,
) -> Result<(Entity<SettingsView>, AnyPaneItem)> {
    let view = cx.new(|cx| SettingsView::new(initial_preferences, hooks, window, cx));
    let handle = SettingsPaneItemHandle::new(view.clone(), cx);
    Ok((view, AnyPaneItem::new(handle)))
}

impl PaneItemHandle for SettingsPaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        FormatId::SETTINGS
    }

    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        None
    }

    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }

    fn title(&self, cx: &App) -> SharedString {
        SharedString::from(SettingsI18n::current(cx).text("tab_title"))
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        DocumentCapabilities {
            searchable: true,
            ..DocumentCapabilities::default()
        }
    }

    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::SingletonTool {
            key: Cow::Borrowed(SETTINGS_SINGLETON_KEY),
        }
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::Find => {
                self.view.update(cx, |view, cx| {
                    view.focus_search_input(window, cx);
                });
                CommandDispatchResult::Handled
            }
            DocumentCommand::Save => {
                self.view.update(cx, |view, cx| {
                    view.flush_pending_save_now(cx);
                });
                CommandDispatchResult::Handled
            }
            DocumentCommand::Custom(ref raw) if raw.starts_with("settings:focus_plugins") => {
                let plugin_id = raw
                    .strip_prefix("settings:focus_plugins:")
                    .filter(|s| !s.is_empty());
                self.view.update(cx, |view, cx| {
                    view.focus_plugin_section(plugin_id, cx);
                });
                CommandDispatchResult::Handled
            }
            _ => CommandDispatchResult::Unsupported(
                "settings tab does not handle document editing commands".to_owned(),
            ),
        }
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        // Synchronously flush before closing the tab/pane/window or moving across panes, avoiding reliance on delayed entity GC for persistence.
        self.view.read(cx).flush_pending_save_on_close();
        DetachGuard::Allowed
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        // Synchronously flush before closing or unloading the settings tab, ensuring the latest edits inside the 250ms debounce window or in-flight writes are never lost.
        self.view.read(cx).flush_pending_save_on_close();
        DetachedPaneState {
            item_id: self.item_id,
            format_id: FormatId::SETTINGS,
            file_path: None,
            shared_document_id: None,
            dirty: false,
            view_state: WorkspaceSessionPaneViewState::default(),
        }
    }

    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> Result<AnyPaneItem> {
        bail!("settings tab is a singleton tool and cannot be split into a duplicate view")
    }

    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::NotDirty)
    }

    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.view.update(cx, |view, cx| {
            view.trigger_reload_all_packs(cx);
        });
        Ok(())
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        StatusBarContribution {
            mode_label: Some(SharedString::from(
                SettingsI18n::current(cx).text("tab_title"),
            )),
            read_only: false,
            ..StatusBarContribution::default()
        }
    }

    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot {
            title: SettingsI18n::current(cx).text("tab_title"),
            dirty: false,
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

    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some(SharedString::from("icon/ui/settings.svg"))
    }
}
