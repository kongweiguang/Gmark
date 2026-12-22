// @author kongweiguang

//! 设置页的 `PaneItemHandle` 宿主契约实现（`SingletonTool { key: "settings" }`）。
//!
//! 关键不变量：
//! - `format_id() -> FormatId::SETTINGS`，使顶栏文档专属菜单自动隐藏；
//! - `persistence_policy() -> SingletonTool { key: "settings" }`，自动跳过会话持久化、
//!   跳过最近关闭标签栈、禁止 Tab 右键拆分；
//! - `is_dirty() -> false`，即改即生效+防抖自动保存，标签无脏点、可随时关闭。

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

/// 工作台单实例设置标签页的稳定去重键。
pub const SETTINGS_SINGLETON_KEY: &str = "settings";

/// `SettingsView` 的防重入 `PaneItemHandle` 封装。
#[derive(Clone)]
pub struct SettingsPaneItemHandle {
    item_id: PaneItemId,
    focus_handle: FocusHandle,
    view: Entity<SettingsView>,
}

impl SettingsPaneItemHandle {
    /// 从已创建的 `Entity<SettingsView>` 构造句柄，并缓存 `focus_handle` 以避免在更新期间重入读取实体。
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

    /// 返回底层 `Entity<SettingsView>`，供测试或宿主同步外部变更（如目录热重载）。
    #[must_use]
    pub fn view_entity(&self) -> &Entity<SettingsView> {
        &self.view
    }
}

/// 一步创建 `SettingsView` 并封装为可直接交给 `Workbench::open_or_focus_singleton_item` 的 `AnyPaneItem`。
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
        // 关闭标签/窗格/窗口或跨窗格搬移前先同步刷盘，避免等待实体延后 GC 才落盘。
        self.view.read(cx).flush_pending_save_on_close();
        DetachGuard::Allowed
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        // 关闭或卸载设置标签页前同步刷盘，确保 250ms 防抖窗口内或写盘在途期间的最新编辑永不丢失。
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
