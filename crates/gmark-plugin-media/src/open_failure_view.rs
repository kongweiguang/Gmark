// @author kongweiguang

//! Read-only `OpenFailureView` occupying a real tab for unreadable, binary, permission-denied,
//! oversized, or corrupted files.
//!
//! All diagnostics and follow-up action errors stay strictly inside this pane's content area
//! so workspace state, other tabs, and global chrome are never polluted.

use std::path::{Path, PathBuf};

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent, PaneItemId};
use gmark_ui::theme::Theme;
use gpui::*;

use crate::actions::MediaHostHooks;
use crate::factory::{PluginDisabledInfo, plugin_disabled_display_name};
use crate::i18n::{MediaStrings, current_locale, current_strings};
use crate::image_view::current_theme;
use crate::view_state::{MediaViewState, OpenFailureKind};

/// GPUI view displaying a file-open failure with four keyboard-accessible recovery actions:
/// `[Retry, Open with System, Reveal in File Manager, Close]`.
pub struct OpenFailureView {
    item_id: PaneItemId,
    path: PathBuf,
    kind: OpenFailureKind,
    plugin_disabled: Option<PluginDisabledInfo>,
    message: String,
    action_error: Option<String>,
    focus_handle: FocusHandle,
    settings_focus_handle: FocusHandle,
    action_focus_handles: [FocusHandle; 4],
    hooks: MediaHostHooks,
}

impl OpenFailureView {
    /// Creates an `OpenFailureView` bound to `item_id`, `path`, classified `kind`, and `message`.
    pub fn new(
        item_id: PaneItemId,
        path: PathBuf,
        kind: OpenFailureKind,
        message: String,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            item_id,
            path,
            kind,
            plugin_disabled: None,
            message,
            action_error: None,
            focus_handle: cx.focus_handle(),
            settings_focus_handle: cx.focus_handle(),
            action_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            hooks,
        }
    }

    /// Creates an `OpenFailureView` tailored for a disabled optional plugin recovery state.
    pub fn with_plugin_disabled(
        item_id: PaneItemId,
        path: PathBuf,
        disabled: PluginDisabledInfo,
        message: String,
        hooks: MediaHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(
            item_id,
            path,
            OpenFailureKind::IoOrGeneric,
            message,
            hooks,
            cx,
        );
        view.plugin_disabled = Some(disabled);
        view
    }

    /// Returns the `PaneItemId` forwarded to retry and close callbacks.
    #[must_use]
    pub const fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    /// Returns the disabled plugin metadata when this failure was caused by a disabled plugin.
    #[must_use]
    pub fn plugin_disabled(&self) -> Option<&PluginDisabledInfo> {
        self.plugin_disabled.as_ref()
    }

    /// Returns the path that failed to open.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the classified failure category.
    #[must_use]
    pub fn kind(&self) -> &OpenFailureKind {
        &self.kind
    }

    /// Returns the diagnostic failure message displayed inside the content area.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns any local error returned by a follow-up action (retry/open/reveal).
    #[must_use]
    pub fn action_error(&self) -> Option<&str> {
        self.action_error.as_deref()
    }

    /// Returns the four action focus handles in exact keyboard focus order:
    /// `[Retry, OpenWithSystem, RevealInFileManager, Close]`.
    #[must_use]
    pub fn action_focus_handles(&self) -> &[FocusHandle; 4] {
        &self.action_focus_handles
    }

    /// Returns a cloned copy of the host hooks for `fork_view`.
    #[must_use]
    pub fn hooks(&self) -> MediaHostHooks {
        self.hooks.clone()
    }

    /// Returns the tab title derived from the failed file name.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned())
            .into()
    }

    /// Serializes the classified failure metadata so session restoration preserves the tab.
    #[must_use]
    pub fn serialize_view_state(&self) -> WorkspaceSessionPaneViewState {
        if let Some(info) = &self.plugin_disabled {
            let mut pd = serde_json::Map::new();
            pd.insert("plugin_id".to_owned(), serde_json::json!(info.plugin_id));
            if let Some(name) = &info.plugin_name {
                pd.insert("plugin_name".to_owned(), serde_json::json!(name));
            }
            let payload = serde_json::json!({
                "plugin": gmark_config::OPEN_FAILURE_PLUGIN_ID,
                "version": 1,
                "kind": "open_failure",
                "failure_kind": { "plugin_disabled": pd },
                "failure_message": self.message,
            });
            return WorkspaceSessionPaneViewState {
                view_mode: Some("preview".to_owned()),
                table_layout: Some(payload),
                ..WorkspaceSessionPaneViewState::default()
            };
        }
        MediaViewState::open_failure(self.kind.clone(), self.message.clone())
            .to_session_view_state()
    }

    /// Clears local action error state on explicit reload.
    pub fn clear_action_error(&mut self, cx: &mut Context<Self>) {
        self.action_error = None;
        cx.notify();
    }

    /// Focuses the primary recovery action (`Retry`) when triggered from accessibility bridges.
    pub fn focus_primary_action(&self, window: &mut Window, cx: &mut App) {
        self.action_focus_handles[0].focus(window, cx);
    }

    /// Opens Plugin Settings focused on the disabled plugin through the injected host callback.
    pub fn trigger_open_plugin_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(info), Some(callback)) = (
            self.plugin_disabled.as_ref(),
            self.hooks.on_open_plugin_settings.clone(),
        ) else {
            return;
        };
        let plugin_id = info.plugin_id.clone();
        window.defer(cx, move |window, cx| {
            callback(&plugin_id, window, cx);
        });
    }

    /// Triggers the Retry action through the injected callback, keeping errors local.
    pub fn trigger_retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(callback) = self.hooks.on_open_failure_retry.clone() else {
            self.action_error = Some(MediaStrings::for_app(cx).retry_handler_missing_error());
            cx.notify();
            return;
        };
        let item_id = self.item_id;
        let path = self.path.clone();
        let weak = cx.entity().downgrade();
        // Defer so host retry handlers that replace the pane item never re-enter while borrowed.
        window.defer(cx, move |window, cx| {
            let result = callback(item_id, path, window, cx);
            let _ = weak.update(cx, |view, cx| {
                view.action_error = result.err().map(|error| error.to_string());
                cx.notify();
            });
        });
    }

    /// Opens the failed path using the injected `MediaSystemActionPort`.
    pub fn trigger_open_with_system(&mut self, cx: &mut Context<Self>) {
        let result = self.hooks.system_actions.open_with_system(&self.path);
        self.action_error = result.err().map(|error| error.to_string());
        cx.notify();
    }

    /// Reveals the failed path in the file manager using the injected `MediaSystemActionPort`.
    pub fn trigger_reveal_in_file_manager(&mut self, cx: &mut Context<Self>) {
        let result = self.hooks.system_actions.reveal_in_file_manager(&self.path);
        self.action_error = result.err().map(|error| error.to_string());
        cx.notify();
    }

    /// Requests closing this failure tab via `PaneItemEvent::RequestClose` on `window.defer`.
    pub fn trigger_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sink) = self.hooks.event_sink.clone() else {
            return;
        };
        let item_id = self.item_id;
        window.defer(cx, move |window, cx| {
            sink(PaneItemEvent::RequestClose { item_id }, window, cx);
        });
    }

    /// Synchronizes the bound file path and tab title after a workspace rename or move.
    pub fn handle_path_renamed(
        &mut self,
        new_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.path = new_path;
        let title = self.title();
        if let Some(sink) = self.hooks.event_sink.clone() {
            let item_id = self.item_id;
            window.defer(cx, move |window, cx| {
                sink(PaneItemEvent::TitleChanged { item_id, title }, window, cx);
            });
        }
        cx.notify();
    }

    /// Surfaces a localized deletion warning when the workspace deletes the target file.
    pub fn handle_path_deleted(
        &mut self,
        deleted_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = MediaStrings::for_app(cx).file_deleted_notice(deleted_path);
        self.action_error = Some(message.to_string());
        if let Some(sink) = self.hooks.event_sink.clone() {
            let item_id = self.item_id;
            window.defer(cx, move |window, cx| {
                sink(
                    PaneItemEvent::Notice {
                        item_id,
                        level: NoticeLevel::Warning,
                        message,
                    },
                    window,
                    cx,
                );
            });
        }
        cx.notify();
    }
}

impl Focusable for OpenFailureView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for OpenFailureView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = current_theme(cx);
        let strings = current_strings(cx);
        let locale = current_locale(cx);
        let wb = &theme.colors.workbench;
        let typography = &theme.typography;
        let file_name = self.title();
        let entity = cx.entity().downgrade();
        let h = &self.action_focus_handles;
        let has_settings_action =
            self.plugin_disabled.is_some() && self.hooks.on_open_plugin_settings.is_some();
        let settings_button = has_settings_action.then(|| {
            let label: SharedString = if locale.is_zh() {
                "打开插件设置".into()
            } else {
                "Open Plugin Settings".into()
            };
            action_button(
                FailureButtonSpec::accent(
                    "file-open-failure-open-settings",
                    "icon/ui/settings.svg",
                    label,
                    self.settings_focus_handle.clone(),
                ),
                &theme,
                entity.clone(),
                |view, window, cx| view.trigger_open_plugin_settings(window, cx),
            )
        });
        let retry_button = action_button(
            FailureButtonSpec::new(
                "file-open-failure-retry",
                "icon/ui/refresh.svg",
                strings.export_retry.clone().into(),
                !has_settings_action,
                h[0].clone(),
            ),
            &theme,
            entity.clone(),
            |view, window, cx| view.trigger_retry(window, cx),
        );
        let open_button = action_button(
            FailureButtonSpec::new(
                "file-open-failure-open-system",
                "icon/ui/file.svg",
                strings.file_open_with_system.clone().into(),
                false,
                h[1].clone(),
            ),
            &theme,
            entity.clone(),
            |view, _window, cx| view.trigger_open_with_system(cx),
        );
        let reveal_button = action_button(
            FailureButtonSpec::new(
                "file-open-failure-reveal",
                "icon/workspace/folder.svg",
                strings.file_reveal_in_manager.clone().into(),
                false,
                h[2].clone(),
            ),
            &theme,
            entity.clone(),
            |view, _window, cx| view.trigger_reveal_in_file_manager(cx),
        );
        let close_button = action_button(
            FailureButtonSpec::new(
                "file-open-failure-close",
                "icon/ui/close.svg",
                strings.ui_close.clone().into(),
                false,
                h[3].clone(),
            ),
            &theme,
            entity,
            |view, window, cx| view.trigger_close(window, cx),
        );

        let (title, subtitle, hint) = if let Some(info) = &self.plugin_disabled {
            let plugin_label = plugin_disabled_display_name(info, locale);
            let title = if locale.is_zh() {
                format!("“{plugin_label}”插件已禁用")
            } else {
                format!("The '{plugin_label}' plugin is disabled")
            };
            // The disabled-plugin scenario always shows localized guidance so a raw English routing error cannot override the user-facing hint.
            let subtitle = if locale.is_zh() {
                format!("需要启用“{plugin_label}”插件才能打开此文件。")
            } else {
                format!("Enable the '{plugin_label}' plugin to open this file.")
            };
            let hint = if locale.is_zh() {
                "请在“设置 › 插件与扩展”中重新启用该插件，然后点击“重试”。".to_owned()
            } else {
                "Re-enable it in Settings › Plugins & Extensions, then click Retry.".to_owned()
            };
            (title, subtitle, Some(hint))
        } else {
            let subtitle = if self.message.trim().is_empty() {
                strings.file_open_failed_message.clone()
            } else {
                self.message.clone()
            };
            (strings.file_open_failed_title.clone(), subtitle, None)
        };

        let title_size = typography.text_size.clamp(14.0, 20.0);
        let subtitle_size = (typography.text_size * 0.9).clamp(12.0, 16.0);
        let detail_size = (typography.text_size * 0.85).clamp(12.0, 15.0);

        div()
            .id("file-open-failure")
            .debug_selector(|| "file-open-failure".to_owned())
            .size_full()
            .min_w(px(0.0))
            .overflow_y_scroll()
            .bg(theme.colors.editor_background)
            .tab_index(0)
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .w_full()
                    .min_h_full()
                    .px(px(28.0))
                    .py(px(24.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .text_align(TextAlign::Center)
                    .child(
                        svg()
                            .path("icon/ui/triangle-alert.svg")
                            .size(px(36.0))
                            .text_color(wb.warning),
                    )
                    .child(
                        div()
                            .id("file-open-failure-title")
                            .debug_selector(|| "file-open-failure-title".to_owned())
                            .w(px(560.0))
                            .max_w(relative(1.0))
                            .text_size(px(title_size))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(wb.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .id("file-open-failure-name")
                            .debug_selector(|| "file-open-failure-name".to_owned())
                            .w(px(560.0))
                            .max_w(relative(1.0))
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(subtitle_size))
                            .text_color(wb.text_secondary)
                            .child(file_name),
                    )
                    .child(
                        div()
                            .id("file-open-failure-reason")
                            .debug_selector(|| "file-open-failure-reason".to_owned())
                            .w(px(560.0))
                            .max_w(relative(1.0))
                            .text_size(px(detail_size))
                            .text_color(wb.text_tertiary)
                            .child(subtitle),
                    )
                    .children(hint.map(|text| {
                        div()
                            .id("file-open-failure-plugin-disabled-hint")
                            .debug_selector(|| "file-open-failure-plugin-disabled-hint".to_owned())
                            .w(px(560.0))
                            .max_w(relative(1.0))
                            .text_size(px(detail_size))
                            .text_color(wb.text_secondary)
                            .child(text)
                    }))
                    .child(
                        div()
                            .mt(px(4.0))
                            .max_w(relative(1.0))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .children(settings_button)
                            .child(retry_button)
                            .child(open_button)
                            .child(reveal_button)
                            .child(close_button),
                    )
                    .children(self.action_error.as_ref().map(|error| {
                        div()
                            .id("file-open-failure-action-error")
                            .debug_selector(|| "file-open-failure-action-error".to_owned())
                            .max_w(px(560.0))
                            .text_size(px(detail_size))
                            .text_color(wb.danger)
                            .child(error.clone())
                    })),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailureButtonStyle {
    Accent,
    Primary,
    Ghost,
}

struct FailureButtonSpec {
    id: &'static str,
    icon: &'static str,
    label: SharedString,
    style: FailureButtonStyle,
    focus: FocusHandle,
}

impl FailureButtonSpec {
    fn new(
        id: &'static str,
        icon: &'static str,
        label: SharedString,
        primary: bool,
        focus: FocusHandle,
    ) -> Self {
        Self {
            id,
            icon,
            label,
            style: if primary {
                FailureButtonStyle::Primary
            } else {
                FailureButtonStyle::Ghost
            },
            focus,
        }
    }

    fn accent(
        id: &'static str,
        icon: &'static str,
        label: SharedString,
        focus: FocusHandle,
    ) -> Self {
        Self {
            id,
            icon,
            label,
            style: FailureButtonStyle::Accent,
            focus,
        }
    }
}

fn action_button<F>(
    spec: FailureButtonSpec,
    theme: &Theme,
    entity: WeakEntity<OpenFailureView>,
    invoke: F,
) -> AnyElement
where
    F: Fn(&mut OpenFailureView, &mut Window, &mut Context<OpenFailureView>) + Clone + 'static,
{
    let wb = &theme.colors.workbench;
    let pointer_focus = spec.focus.clone();
    let click_entity = entity.clone();
    let key_entity = entity;
    let click_invoke = invoke.clone();
    let key_invoke = invoke;
    let id = spec.id;

    let (bg, border, fg, hover_bg) = match spec.style {
        FailureButtonStyle::Accent => (wb.accent, wb.accent, wb.text_inverse, wb.accent_hover),
        FailureButtonStyle::Primary => (
            wb.control_surface,
            wb.border_subtle,
            wb.text_primary,
            wb.control_hover,
        ),
        FailureButtonStyle::Ghost => (
            wb.control_surface.opacity(0.0),
            wb.control_surface.opacity(0.0),
            wb.text_secondary,
            wb.control_hover,
        ),
    };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(32.0))
        .tab_index(0)
        .track_focus(&spec.focus)
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .rounded(px(6.0))
        .border(px(1.0))
        .border_color(border)
        .bg(bg)
        .hover(move |this| this.bg(hover_bg))
        .focus(|this| this.border_color(wb.focus_ring))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(fg)
        .child(svg().path(spec.icon).size(px(15.0)).text_color(fg))
        .child(spec.label)
        .on_click(move |_event, window, cx| {
            pointer_focus.focus(window, cx);
            let _ = click_entity.update(cx, |view, cx| click_invoke(view, window, cx));
            cx.stop_propagation();
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                let _ = key_entity.update(cx, |view, cx| key_invoke(view, window, cx));
                cx.stop_propagation();
            }
        })
        .into_any_element()
}
