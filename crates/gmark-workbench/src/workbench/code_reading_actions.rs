// @author kongweiguang

//! Code-reading GPUI action listeners kept separate from the core pane renderer.

use gpui::{App, Window};

impl super::Workbench {
    /// Returns whether focus is on a document/root/file-tree surface rather than an input or menu.
    ///
    /// Comparing stable focus handles is render-safe and avoids inheriting `CodeReader` into search
    /// fields, operation dialogs, palettes, or menu bars merely because they share an ancestor.
    pub(crate) fn has_approved_code_reading_focus(&self, window: &Window, cx: &App) -> bool {
        let Some(focused) = window.focused(cx) else {
            return false;
        };
        if focused == self.focus_handle {
            return true;
        }
        if self
            .pane_tree
            .focused_item()
            .is_some_and(|item| item.focus_handle(cx) == focused)
        {
            return true;
        }
        self.workspace_slot
            .code_reading_focus_handle(cx)
            .is_some_and(|handle| handle == focused)
    }
}

/// Decides whether the workbench ancestor may supply the code-reading key context.
///
/// The caller approves only document/root/file-tree focus handles, never a text input or menu.
/// This matters because GPUI contextual bindings can bubble from an ancestor even when no global
/// binding competes for the key (F12, for example). Empty workspaces and overlays keep their
/// existing bindings; source editors already carry `CodeReader` themselves.
pub(crate) fn should_attach_code_reading_context(
    has_focused_document: bool,
    has_active_overlay: bool,
    has_approved_focus: bool,
) -> bool {
    has_focused_document && !has_active_overlay && has_approved_focus
}

/// Appends Wave 2B handlers to an existing Workbench root element chain.
macro_rules! with_code_reading_actions {
    ($root:expr, $cx:expr) => {{
        let root = $root;
        root.on_action(
            $cx.listener(|this, _: &gmark_ui::actions::ToggleReadOnly, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(
                    crate::contracts::DocumentCommand::ToggleReadOnly,
                    window,
                    cx,
                );
            }),
        )
        .on_action(
            $cx.listener(|this, _: &gmark_ui::actions::ToggleSoftWrap, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(
                    crate::contracts::DocumentCommand::ToggleSoftWrap,
                    window,
                    cx,
                );
            }),
        )
        .on_action(
            $cx.listener(|this, _: &gmark_ui::actions::ChangeLanguage, _window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = crate::chrome::open_language_picker(this, cx);
            }),
        )
        .on_action(
            $cx.listener(|this, _: &gmark_ui::actions::GoToSymbol, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.trigger_shell_action(
                    crate::chrome::ShellChromeAction::OpenSymbolPicker,
                    window,
                    cx,
                );
            }),
        )
        .on_action(
            $cx.listener(|this, _: &gmark_ui::actions::GoToDefinition, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(
                    crate::contracts::DocumentCommand::GoToDefinition,
                    window,
                    cx,
                );
            }),
        )
        .on_action(
            $cx.listener(|this, _: &gmark_ui::actions::FindUsages, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(
                    crate::contracts::DocumentCommand::FindUsages,
                    window,
                    cx,
                );
            }),
        )
        .on_action(
            $cx.listener(|this, _: &gmark_ui::actions::NavigateBack, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.navigate_back(window, cx);
            }),
        )
        .on_action($cx.listener(
            |this, _: &gmark_ui::actions::NavigateForward, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.navigate_forward(window, cx);
            },
        ))
    }};
}

pub(crate) use with_code_reading_actions;
