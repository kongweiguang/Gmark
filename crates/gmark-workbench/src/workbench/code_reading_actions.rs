// @author kongweiguang

//! Code-reading GPUI action listeners kept separate from the core pane renderer.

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
