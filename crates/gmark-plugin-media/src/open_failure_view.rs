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
use crate::i18n::{MediaStrings, current_strings};
use crate::image_view::current_theme;
use crate::view_state::{MediaViewState, OpenFailureKind};

/// GPUI view displaying a file-open failure with four keyboard-accessible recovery actions:
/// `[Retry, Open with System, Reveal in File Manager, Close]`.
pub struct OpenFailureView {
    item_id: PaneItemId,
    path: PathBuf,
    kind: OpenFailureKind,
    message: String,
    action_error: Option<String>,
    focus_handle: FocusHandle,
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
            message,
            action_error: None,
            focus_handle: cx.focus_handle(),
            action_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            hooks,
        }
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
        let wb = &theme.colors.workbench;
        let typography = &theme.typography;
        let file_name = self.title();

        let retry_button = action_button(
            FailureButtonSpec {
                id: "file-open-failure-retry",
                icon: "icon/ui/refresh.svg",
                label: strings.export_retry.clone().into(),
                primary: true,
                focus: self.action_focus_handles[0].clone(),
            },
            &theme,
            cx.entity().downgrade(),
            |view, window, cx| view.trigger_retry(window, cx),
        );
        let open_button = action_button(
            FailureButtonSpec {
                id: "file-open-failure-open-system",
                icon: "icon/ui/file.svg",
                label: strings.file_open_with_system.clone().into(),
                primary: false,
                focus: self.action_focus_handles[1].clone(),
            },
            &theme,
            cx.entity().downgrade(),
            |view, _window, cx| view.trigger_open_with_system(cx),
        );
        let reveal_button = action_button(
            FailureButtonSpec {
                id: "file-open-failure-reveal",
                icon: "icon/workspace/folder.svg",
                label: strings.file_reveal_in_manager.clone().into(),
                primary: false,
                focus: self.action_focus_handles[2].clone(),
            },
            &theme,
            cx.entity().downgrade(),
            |view, _window, cx| view.trigger_reveal_in_file_manager(cx),
        );
        let close_button = action_button(
            FailureButtonSpec {
                id: "file-open-failure-close",
                icon: "icon/ui/close.svg",
                label: strings.ui_close.clone().into(),
                primary: false,
                focus: self.action_focus_handles[3].clone(),
            },
            &theme,
            cx.entity().downgrade(),
            |view, window, cx| view.trigger_close(window, cx),
        );

        let subtitle = if self.message.trim().is_empty() {
            strings.file_open_failed_message.clone()
        } else {
            self.message.clone()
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
                            .child(strings.file_open_failed_title.clone()),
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
                    .child(
                        div()
                            .mt(px(4.0))
                            .max_w(relative(1.0))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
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

struct FailureButtonSpec {
    id: &'static str,
    icon: &'static str,
    label: SharedString,
    primary: bool,
    focus: FocusHandle,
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

    let (bg, border, fg) = if spec.primary {
        (wb.control_surface, wb.border_subtle, wb.text_primary)
    } else {
        (
            wb.control_surface.opacity(0.0),
            wb.control_surface.opacity(0.0),
            wb.text_secondary,
        )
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
        .hover(|this| this.bg(wb.control_hover))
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
