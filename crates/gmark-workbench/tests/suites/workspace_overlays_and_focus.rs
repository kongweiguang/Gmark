// @author kongweiguang

//! Real-window rendering regression tests for sidebar overlays (operation dialogs, right-click context menus) and the keyboard focus loop.
//!
//! Covers all #80 rendering and interaction invariants:
//! - Opening `wb-workspace-op-dialog` inside the 256px `overflow_hidden` sidebar renders window-wide via `deferred` with width >380px;
//! - The `x=200` context menu escapes the 256px sidebar clipping and positions precisely in window coordinates, anti-overflow near edges, and both left/right clicks on the outside backdrop collapse it;
//! - When the `Workbench` opens a transient overlay (command palette), the sidebar context menu auto-collapses, and opening sidebar operation dialogs is refused while a modal is active;
//! - With focus in the editing area, opening the delete-confirmation dialog automatically grabs focus to the sidebar, supporting `Escape` to cancel and `Enter` to confirm deletion.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_workbench::{
    ChromeSnapshot, CommandPaletteOverlay, InfoModal, ModalDialogState, PaneItemHandle,
    TransientOverlayState, Workbench, WorkbenchChromeSlot,
    workspace::{
        WorkspaceOperationKind, WorkspaceSidebarSlot, WorkspaceSidebarView, WorkspaceTrashPort,
    },
};
use gpui::{
    AnyElement, App, AppContext as _, Focusable, IntoElement, Modifiers, MouseButton, Styled,
    TestAppContext, Window, div, point, px, size,
};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

/// Isolated test recycle-bin port: records move-in requests and moves targets into a temp directory, never touching the system recycle bin.
struct IsolatedTrashPort {
    trash_dir: PathBuf,
    trashed: Arc<Mutex<Vec<PathBuf>>>,
}

impl WorkspaceTrashPort for IsolatedTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        fs::create_dir_all(&self.trash_dir)?;
        let name = path
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("missing file name"))?;
        fs::rename(path, self.trash_dir.join(name))?;
        self.trashed
            .lock()
            .expect("trash lock")
            .push(path.to_path_buf());
        Ok(())
    }
}

/// Simulates a window shell slot with a 38px top title bar, verifying sidebar overlays render in window coordinates unaffected by the title bar's vertical offset.
struct TitlebarChromeSlot;

impl WorkbenchChromeSlot for TitlebarChromeSlot {
    fn render_titlebar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        Some(
            div()
                .w_full()
                .h(px(38.0))
                .flex_shrink_0()
                .into_any_element(),
        )
    }
}

/// Builds a real `Workbench` window mounting a 38px title bar and a 256px `WorkspaceSidebarSlot`, scaled to `1024x720`.
fn setup_workbench_with_sidebar<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
) -> (
    gpui::Entity<Workbench>,
    gpui::Entity<WorkspaceSidebarView>,
    &'a mut gpui::VisualTestContext,
) {
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.simulate_resize(size(px(1024.0), px(720.0)));
    let sidebar = visual_cx.update(|_window, cx| {
        let sidebar = cx.new(WorkspaceSidebarView::new);
        sidebar.update(cx, |view, cx| {
            view.set_workbench(workbench.downgrade(), cx);
            view.scan_root_sync(root.to_path_buf(), cx).expect("scan");
        });
        let slot = Box::new(WorkspaceSidebarSlot::new(sidebar.clone(), cx));
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(Box::new(TitlebarChromeSlot), cx);
            wb.set_workspace_slot(slot, cx);
        });
        sidebar
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    (workbench, sidebar, visual_cx)
}

#[gpui::test]
fn operation_dialog_escapes_256px_sidebar_and_respects_workbench_modal_guard(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let note = temp.path().join("note.md");
    fs::write(&note, "# Note").expect("write note");

    let (workbench, sidebar, visual_cx) = setup_workbench_with_sidebar(cx, temp.path());

    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    assert!(
        (f32::from(sidebar_bounds.size.width) - 256.0).abs() <= 1.0,
        "expected 256px sidebar, got {:?}",
        sidebar_bounds
    );
    assert!(
        (f32::from(sidebar_bounds.origin.y) - 38.0).abs() <= 1.0,
        "expected sidebar below 38px titlebar, got {:?}",
        sidebar_bounds
    );

    // Open the 420px new-file dialog; verify it escapes the 256px sidebar clipping via deferred rendering and centers window-wide.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::NewFile,
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                "untitled.md".to_owned(),
                window,
                cx,
            );
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let dialog_bounds = visual_cx
        .debug_bounds("wb-workspace-op-dialog")
        .expect("operation dialog bounds");
    assert!(
        dialog_bounds.size.width > px(380.0),
        "dialog width must not be squeezed by 256px sidebar, got {:?}",
        dialog_bounds
    );
    assert!(
        dialog_bounds.right() > px(256.0) && dialog_bounds.right() <= px(1024.0),
        "dialog must extend across full 1024px window, got {:?}",
        dialog_bounds
    );

    let overlay_bounds = visual_cx
        .debug_bounds("ui-dialog-overlay")
        .expect("dialog modal overlay bounds");
    assert_eq!(overlay_bounds.origin, point(px(0.0), px(0.0)));
    assert_eq!(overlay_bounds.size, size(px(1024.0), px(720.0)));

    // After canceling the sidebar dialog, when the Workbench opens a window-level modal, opening sidebar text/delete operation dialogs is refused.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.cancel_operation_dialog(window, cx));
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::Info(InfoModal {
                    title: "Notice".into(),
                    body: "Modal active".into(),
                    warning: false,
                }),
                cx,
            );
        });
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::Rename,
                note.clone(),
                temp.path().to_path_buf(),
                "renamed.md".to_owned(),
                window,
                cx,
            );
            assert!(view.operation_dialog().is_none());
            view.open_delete_dialog(note.clone(), window, cx);
            assert!(view.operation_dialog().is_none());
        });
    });
}

#[gpui::test]
fn context_menu_escapes_sidebar_clips_to_viewport_and_auto_dismisses(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let note = temp.path().join("note.md");
    fs::write(&note, "# Note").expect("write note");

    let (workbench, sidebar, visual_cx) = setup_workbench_with_sidebar(cx, temp.path());

    // 1. Open the context menu at sidebar x=200; verify it is not clipped by the 256px sidebar and lands fully inside the 1024x720 window.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_node_context_menu(note.clone(), false, point(px(200.0), px(120.0)), cx);
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let menu_bounds = visual_cx
        .debug_bounds("wb-workspace-context-menu")
        .expect("context menu bounds");
    assert_eq!(menu_bounds.origin, point(px(200.0), px(120.0)));
    assert!(
        menu_bounds.right() > px(256.0),
        "menu at x=200 must cross 256px sidebar boundary unclipped, got {:?}",
        menu_bounds
    );
    assert!(
        menu_bounds.right() <= px(1024.0) && menu_bounds.bottom() <= px(720.0),
        "menu must stay inside 1024x720 viewport, got {:?}",
        menu_bounds
    );

    let backdrop_bounds = visual_cx
        .debug_bounds("wb-workspace-context-backdrop")
        .expect("context backdrop bounds");
    assert_eq!(backdrop_bounds.origin, point(px(0.0), px(0.0)));
    assert_eq!(backdrop_bounds.size, size(px(1024.0), px(720.0)));

    // 2. Right-click the outside backdrop in the right editing area -> menu collapses.
    visual_cx.simulate_mouse_down(
        point(px(640.0), px(360.0)),
        MouseButton::Right,
        Modifiers::none(),
    );
    visual_cx.update(|_window, cx| {
        assert!(sidebar.read(cx).context_menu().is_none());
    });

    // 3. Left-click the outside backdrop in the right editing area -> menu collapses.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_node_context_menu(note.clone(), false, point(px(200.0), px(120.0)), cx);
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    visual_cx.simulate_mouse_down(
        point(px(640.0), px(360.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    visual_cx.update(|_window, cx| {
        assert!(sidebar.read(cx).context_menu().is_none());
    });

    // 4. Open the menu near the window's bottom-right edge -> anchored auto anti-overflow hugs the edge.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_node_context_menu(note.clone(), false, point(px(980.0), px(690.0)), cx);
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    let edge_bounds = visual_cx
        .debug_bounds("wb-workspace-context-menu")
        .expect("edge context menu bounds");
    assert!(
        edge_bounds.left() >= px(0.0)
            && edge_bounds.top() >= px(0.0)
            && edge_bounds.right() <= px(1024.0)
            && edge_bounds.bottom() <= px(720.0),
        "edge menu must snap inside viewport, got {:?}",
        edge_bounds
    );

    // 5. When the Workbench opens a transient overlay (command palette), the sidebar context menu auto-collapses.
    visual_cx.update(|_window, cx| {
        workbench.update(cx, |wb, cx| {
            assert!(wb.open_transient(
                TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                    query: "open".into(),
                    selected_index: 0,
                    commands: Vec::new(),
                }),
                cx,
            ));
        });
    });
    visual_cx.update(|_window, cx| {
        assert!(sidebar.read(cx).context_menu().is_none());
    });
}

#[gpui::test]
fn delete_dialog_focuses_sidebar_and_closes_on_escape_or_confirms_on_enter(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let trash_dir = TempDir::new().expect("trash dir");
    let target = temp.path().join("obsolete.md");
    fs::write(&target, "# Obsolete").expect("write target");

    let (workbench, sidebar, visual_cx) = setup_workbench_with_sidebar(cx, temp.path());
    let trashed = Arc::new(Mutex::new(Vec::new()));
    let trash_port = Arc::new(IsolatedTrashPort {
        trash_dir: trash_dir.path().to_path_buf(),
        trashed: Arc::clone(&trashed),
    });

    // Open a document in the editing area with focus there, simulating the user triggering the delete-confirmation dialog while focused in the editor.
    let editor_focus = visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, _cx| view.set_trash_port(trash_port));
        let doc = MockDocData::new("other.md", "# Other", None, false);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let focus = item.focus_handle(cx);
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open editor item");
        });
        window.focus(&focus, cx);
        focus
    });
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(editor_focus.is_focused(window));
    });

    // 1. Open the delete dialog -> sidebar auto-focuses and the dialog renders full-size; pressing Escape closes it without deleting the file.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(target.clone(), window, cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            sidebar.read(cx).focus_handle(cx).is_focused(window),
            "delete dialog must move focus to sidebar"
        );
    });
    let delete_bounds = visual_cx
        .debug_bounds("wb-workspace-op-dialog")
        .expect("delete dialog bounds");
    assert!(delete_bounds.size.width > px(380.0));

    visual_cx.simulate_keystrokes("escape");
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(sidebar.read(cx).operation_dialog().is_none());
    });
    assert!(
        target.is_file(),
        "Escape must cancel delete without trashing"
    );

    // 2. After switching focus back to the editing area, open the delete dialog again -> pressing Enter triggers the isolated recycle-bin deletion and closes the dialog.
    visual_cx.update(|window, cx| {
        window.focus(&editor_focus, cx);
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(target.clone(), window, cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(sidebar.read(cx).focus_handle(cx).is_focused(window));
    });
    visual_cx.simulate_keystrokes("enter");
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        assert!(sidebar.read(cx).operation_dialog().is_none());
    });
    assert!(
        !target.exists(),
        "Enter must confirm delete to isolated trash"
    );
    assert_eq!(trashed.lock().expect("trash lock").len(), 1);
}
