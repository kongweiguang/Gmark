// @author kongweiguang

//! 侧栏浮层（操作弹窗、右键上下文菜单）与键盘焦点闭环的真实窗口渲染回归测试。
//!
//! 覆盖 #80 全部渲染与交互不变量：
//! - 256px `overflow_hidden` 侧栏内打开 `wb-workspace-op-dialog` 通过 `deferred` 全窗渲染，宽度 >380px；
//! - `x=200` 右键菜单脱离 256px 侧栏裁剪并按窗口坐标精确定位，近边防溢出、左右键点外部遮罩均收起；
//! - `Workbench` 打开瞬态浮层（命令面板）时侧栏右键菜单自动收起，模态激活时拒绝打开侧栏操作弹窗；
//! - 焦点在编辑区时打开删除确认弹窗自动抢占焦点至侧栏，支持 `Escape` 取消与 `Enter` 确认删除。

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

/// 测试用隔离回收站端口：记录移入请求并把目标移动到临时目录，绝不触碰系统回收站。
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

/// 模拟带 38px 顶部标题栏的窗口壳层插槽，用于验证侧栏浮层按窗口坐标系渲染不受标题栏纵向偏移影响。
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

/// 构造挂载 38px 标题栏与 256px `WorkspaceSidebarSlot` 的 `Workbench` 真实窗口并缩放至 `1024x720`。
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

    // 打开 420px 新建文件弹窗，验证其通过 deferred 脱离 256px 侧栏裁剪并全窗居中。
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

    // 取消侧栏弹窗后，当 Workbench 打开窗口级模态弹窗时，拒绝打开侧栏文本/删除操作弹窗。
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

    // 1. 在侧栏 x=200 处打开右键菜单，验证不被 256px 侧栏裁剪且完整落在 1024x720 窗口内。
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

    // 2. 右键点击右侧编辑区外部遮罩 -> 收起菜单。
    visual_cx.simulate_mouse_down(
        point(px(640.0), px(360.0)),
        MouseButton::Right,
        Modifiers::none(),
    );
    visual_cx.update(|_window, cx| {
        assert!(sidebar.read(cx).context_menu().is_none());
    });

    // 3. 左键点击右侧编辑区外部遮罩 -> 收起菜单。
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

    // 4. 在窗口右下边缘附近打开菜单 -> anchored 自动防溢出贴边。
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

    // 5. Workbench 打开瞬态浮层（命令面板）时，侧栏右键菜单自动收起。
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

    // 在编辑区打开一个文档并把焦点放在编辑区，模拟用户焦点在编辑器时触发删除确认弹窗。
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

    // 1. 打开删除弹窗 -> 自动聚焦侧栏，弹窗全尺寸渲染；按 Escape 关闭且不删除文件。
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

    // 2. 切回编辑区焦点后再次打开删除弹窗 -> 按 Enter 触发隔离回收站删除并关闭弹窗。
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
