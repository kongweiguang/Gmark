// @author kongweiguang

//! BUG-06 Regression Testing: The command panel uses `TextInput` completely, tracks the focus in
//! real-time with `PaneItemHandle::capabilities`, precisely distributes `DocumentCommand`, and
//! restores the original focus handle after closing/execution.

use crate::common;

use std::sync::{Arc, Mutex};

use gmark_application::workflows::CloseTargetScope;
use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::theme::ThemeManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, ModalDialogState, PaneSplitDirection,
    TransientOverlayState, UnsavedChangesModal, Workbench,
    chrome::{
        CommandPaletteExecution, CommandPaletteView, QuickOpenCandidate, QuickOpenView,
        ShellChromeAction, command_palette_surface_style,
    },
};
use gpui::{AppContext, Focusable, TestAppContext};

use common::{MockDocData, MockPaneItem, init_test_app};

#[gpui::test]
fn bug06_command_palette_tracks_focused_pane_capabilities_and_restores_focus(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let md_doc = MockDocData::new("spec.md", "# Spec", None, false);
    let img_doc = MockDocData::new("diagram.png", "", None, false);
    let json_doc = MockDocData::new("data.json", "{\"ok\":true}", None, false);

    let (pane_md, pane_img, pane_json, md_item, img_item, json_item, palette) =
        visual_cx.update(|window, cx| {
            let md_item = MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                md_doc,
                "live",
                None,
                cx,
            );
            let img_item = MockPaneItem::create(
                FormatId::IMAGE,
                DocumentCapabilities::read_only_media(),
                img_doc,
                "preview",
                None,
                cx,
            );
            let json_item = MockPaneItem::create(
                FormatId::JSON,
                DocumentCapabilities::structured(),
                json_doc,
                "structure",
                None,
                cx,
            );

            let (pane_md, pane_img, pane_json) = workbench.update(cx, |wb, cx| {
                let pane_md = wb.focused_pane_id();
                wb.open_item_in_pane(pane_md, md_item.clone().into_any(), true, cx)
                    .expect("open markdown");
                let (pane_img, _) = wb
                    .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                    .expect("split right for image");
                wb.open_item_in_pane(pane_img, img_item.clone().into_any(), true, cx)
                    .expect("open image");
                let (pane_json, _) = wb
                    .split_focused(PaneSplitDirection::Down, false, None, window, cx)
                    .expect("split down for json");
                wb.open_item_in_pane(pane_json, json_item.clone().into_any(), true, cx)
                    .expect("open json");
                (pane_md, pane_img, pane_json)
            });

            let palette = cx.new(|cx| CommandPaletteView::new(workbench.downgrade(), window, cx));
            (
                pane_md, pane_img, pane_json, md_item, img_item, json_item, palette,
            )
        });

    let shell_actions = Arc::new(Mutex::new(Vec::<ShellChromeAction>::new()));
    let recorded_shell = Arc::clone(&shell_actions);
    visual_cx.update(|_window, cx| {
        palette.update(cx, |view, _| {
            view.set_on_shell_action(Arc::new(move |action, _window, _cx| {
                if let Ok(mut guard) = recorded_shell.lock() {
                    guard.push(action);
                }
            }));
        });
    });

    // 1. Focus on the Markdown pane: All supported Markdown commands are enabled (formatting is not
    // yet supported, remains disabled). After entering filters and executing ShowDocumentOutline,
    // the focus returns to the Markdown pane.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_md, window, cx).expect("focus markdown");
        });
        let md_focus = md_item.view_entity.focus_handle(cx);
        assert!(md_focus.is_focused(window));

        let opened = palette.update(cx, |view, cx| view.open(window, cx));
        assert!(opened);

        palette.read_with(cx, |view, cx| {
            assert!(view.input().focus_handle(cx).is_focused(window));
            assert_eq!(view.is_command_enabled("doc.format"), Some(false));
            assert_eq!(view.is_command_enabled("doc.export_html"), Some(true));
            assert_eq!(view.is_command_enabled("doc.outline"), Some(true));
            assert_eq!(view.is_command_enabled("doc.find"), Some(true));
            assert_eq!(view.is_command_enabled("doc.save"), Some(true));
        });

        let exec = palette.update(cx, |view, cx| {
            view.set_query("Show Document Outline", cx);
            view.execute_selected(window, cx)
        });
        assert_eq!(
            exec,
            CommandPaletteExecution::DispatchedDocument(CommandDispatchResult::Handled)
        );
        assert!(!palette.read(cx).is_open());
        assert!(
            md_focus.is_focused(window),
            "closing command palette after executing command must restore focus to markdown pane"
        );
    });

    assert_eq!(
        md_item
            .state
            .lock()
            .expect("md state")
            .received_commands
            .as_slice(),
        &[DocumentCommand::ShowDocumentOutline]
    );
    assert!(
        img_item
            .state
            .lock()
            .expect("img state")
            .received_commands
            .is_empty()
    );
    assert!(
        json_item
            .state
            .lock()
            .expect("json state")
            .received_commands
            .is_empty()
    );

    // 2. Switch to the read-only Image pane: All editing, searching, saving, formatting, exporting, and splitting commands become disabled dynamically. Disabled items cannot be executed. After switching back, the focus will return to the Image pane.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_img, window, cx).expect("focus image");
        });
        let img_focus = img_item.view_entity.focus_handle(cx);
        assert!(img_focus.is_focused(window));

        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        palette.read_with(cx, |view, _| {
            assert_eq!(view.is_command_enabled("doc.format"), Some(false));
            assert_eq!(view.is_command_enabled("doc.save"), Some(false));
            assert_eq!(view.is_command_enabled("doc.find"), Some(false));
            assert_eq!(view.is_command_enabled("doc.replace"), Some(false));
            assert_eq!(view.is_command_enabled("doc.outline"), Some(false));
            assert_eq!(view.is_command_enabled("shell.split_right"), Some(false));
            assert_eq!(view.is_command_enabled("shell.balance_panes"), Some(true));
            assert_eq!(view.is_command_enabled("shell.quick_open"), Some(true));
        });

        let blocked = palette.update(cx, |view, cx| view.execute_by_id("doc.format", window, cx));
        assert_eq!(
            blocked,
            CommandPaletteExecution::Disabled("doc.format".into())
        );
        assert!(palette.read(cx).is_open());

        assert!(palette.update(cx, |view, cx| view.close(window, cx)));
        assert!(
            img_focus.is_focused(window),
            "closing command palette must restore focus to read-only image pane"
        );
    });
    assert!(
        img_item
            .state
            .lock()
            .expect("img state")
            .received_commands
            .is_empty()
    );

    // 3. Switch to the JSON pane (structured capabilities enabled): Find/Save/ToggleViewMode are enabled, while Format/Export/Outline are disabled. All Find and shell-related actions work accurately.
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_json, window, cx).expect("focus json");
        });
        let json_focus = json_item.view_entity.focus_handle(cx);

        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        palette.read_with(cx, |view, _| {
            assert_eq!(view.is_command_enabled("doc.find"), Some(true));
            assert_eq!(view.is_command_enabled("doc.save"), Some(true));
            assert_eq!(view.is_command_enabled("doc.toggle_view_mode"), Some(true));
            assert_eq!(view.is_command_enabled("doc.format"), Some(false));
            assert_eq!(view.is_command_enabled("doc.export_html"), Some(false));
            assert_eq!(view.is_command_enabled("doc.outline"), Some(false));
        });

        let exec = palette.update(cx, |view, cx| {
            view.set_query("Find in Document", cx);
            view.execute_selected(window, cx)
        });
        assert_eq!(
            exec,
            CommandPaletteExecution::DispatchedDocument(CommandDispatchResult::Handled)
        );
        assert!(json_focus.is_focused(window));

        // Verify the distribution of shell actions.
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        let shell_exec = palette.update(cx, |view, cx| {
            view.execute_by_id("shell.quick_open", window, cx)
        });
        assert_eq!(
            shell_exec,
            CommandPaletteExecution::DispatchedShell(ShellChromeAction::OpenQuickOpen)
        );
    });

    assert_eq!(
        json_item
            .state
            .lock()
            .expect("json state")
            .received_commands
            .as_slice(),
        &[DocumentCommand::Find]
    );
    assert_eq!(
        shell_actions.lock().expect("shell actions").as_slice(),
        &[ShellChromeAction::OpenQuickOpen]
    );
}

#[gpui::test]
fn command_palette_respects_modal_exclusivity_and_high_contrast_material(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let palette = visual_cx.update(|window, cx| {
        let doc = MockDocData::new("notes.md", "body", None, true);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save?".into(),
                }),
                cx,
            );
        });
        cx.new(|cx| CommandPaletteView::new(workbench.downgrade(), window, cx))
    });

    visual_cx.update(|window, cx| {
        // When the modal window is open, the command panel must refuse to overwrite it.
        assert!(!palette.update(cx, |view, cx| view.open(window, cx)));
        assert!(!palette.read(cx).is_open());

        // After closing the modal, reopen it and mount it to a separate test window to execute a complete render of the frames. Verify that there is no panic when processing TextInput and style rendering.
        workbench.update(cx, |wb, cx| {
            let _ = wb.dismiss_escape(window, cx);
        });
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        // Validate the material analysis under high contrast and transparency reduction conditions.
        let theme = cx.global::<ThemeManager>().current_arc();
        let high_contrast = command_palette_surface_style(
            &theme,
            ResolvedVisualPreferences {
                reduced_motion: false,
                reduced_transparency: false,
                high_contrast: true,
            },
        );
        assert!(!high_contrast.overlay_material.is_translucent);
        assert_eq!(
            high_contrast.overlay_material.background,
            theme.colors.workbench.elevated_surface
        );
        assert_eq!(
            high_contrast.overlay_material.border,
            theme.colors.workbench.border_strong
        );
        assert!(!high_contrast.show_shadow);
    });

    let (rendered_palette, palette_visual_cx) =
        cx.add_window_view(|window, cx| CommandPaletteView::new(workbench.downgrade(), window, cx));
    palette_visual_cx.update(|window, cx| {
        assert!(rendered_palette.update(cx, |view, cx| view.open(window, cx)));
    });
    palette_visual_cx.run_until_parked();
}

#[gpui::test]
fn command_palette_and_quick_open_sync_with_overlay_stack_and_never_dismiss_modal(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let (palette, quick_open) = visual_cx.update(|window, cx| {
        let doc = MockDocData::new("sync.md", "# Sync", None, true);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open item");
        });
        let palette = cx.new(|cx| CommandPaletteView::new(workbench.downgrade(), window, cx));
        let quick_open = cx.new(|cx| QuickOpenView::new(workbench.downgrade(), window, cx));
        (palette, quick_open)
    });

    // (a) The command panel is replaced by QuickOpen during its opening process. As a result, the mutual exclusion mechanism is automatically disabled. Additionally, attempting to close the panel using close() will no longer close QuickOpen instead.
    visual_cx.update(|window, cx| {
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        assert!(palette.read(cx).is_open());

        let opened_qo = quick_open.update(cx, |view, cx| {
            view.open_with_candidates(
                vec![QuickOpenCandidate::from_path("sync.md".into(), None)],
                window,
                cx,
            )
        });
        assert!(opened_qo);
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(
            !palette.read(cx).is_open(),
            "opening QuickOpen must automatically clear CommandPaletteView::is_open()"
        );
        assert!(quick_open.read(cx).is_open());
        assert!(!palette.update(cx, |view, cx| view.close(window, cx)));
        assert!(
            matches!(
                workbench.read(cx).overlays().transient(),
                Some(TransientOverlayState::QuickOpen(_))
            ),
            "closing stale CommandPaletteView must not dismiss active QuickOpen overlay"
        );
        assert!(quick_open.read(cx).is_open());

        // (b) After opening the command panel, it is dismissed by the external function dismiss_on_blur. As a result, the is_open() method immediately becomes false.
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        assert!(palette.read(cx).is_open());
        workbench.update(cx, |wb, cx| {
            assert!(wb.dismiss_on_blur(cx));
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(
            !palette.read(cx).is_open(),
            "dismiss_on_blur must immediately synchronize CommandPaletteView::is_open() to false"
        );
        assert!(!quick_open.read(cx).is_open());

        // (c) When the command panel is open, it may be interrupted by wb.open_modal. As a result, the is_open() method becomes false, and calling close() will not close the active modal window properly.
        assert!(palette.update(cx, |view, cx| view.open(window, cx)));
        assert!(palette.read(cx).is_open());
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save changes?".into(),
                }),
                cx,
            );
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(
            !palette.read(cx).is_open(),
            "open_modal must synchronize CommandPaletteView::is_open() to false"
        );
        assert!(!palette.update(cx, |view, cx| view.close(window, cx)));
        assert!(!quick_open.update(cx, |view, cx| view.close(window, cx)));
        assert!(
            workbench.read(cx).overlays().has_modal(),
            "closing CommandPaletteView/QuickOpenView after open_modal must never dismiss active modal"
        );

        // After the modal is closed, the functionality for QuickOpen is still verified to ensure that it doesn't accidentally close the modal when used outside of the modal context.
        workbench.update(cx, |wb, cx| {
            let _ = wb.dismiss_escape(window, cx);
        });
        assert!(quick_open.update(cx, |view, cx| {
            view.open_with_candidates(
                vec![QuickOpenCandidate::from_path("sync.md".into(), None)],
                window,
                cx,
            )
        }));
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Save changes?".into(),
                }),
                cx,
            );
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        assert!(!quick_open.read(cx).is_open());
        assert!(!quick_open.update(cx, |view, cx| view.close(window, cx)));
        assert!(workbench.read(cx).overlays().has_modal());
    });
}
