// @author kongweiguang

//! AccessKit bridge for GPUI's custom-rendered workbench surface.
//!
//! DTOs are shared directly with `gmark_ui::accessibility` so `Workbench`
//! snapshots flow straight into the platform adapter with zero conversion.

#[path = "accessibility_tree.rs"]
mod tree;

use std::sync::{Arc, Mutex};

#[cfg(all(unix, not(target_os = "macos")))]
use accesskit::DeactivationHandler;
#[cfg(test)]
use accesskit::{Action, Role, TextPosition};
use accesskit::{ActionHandler, ActionRequest, ActivationHandler, NodeId, TreeUpdate};
use gpui::Window;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(crate) use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMath, AccessibilityMathPage,
    EditorAccessibilitySnapshot, PaneAccessibilityAction,
};
#[cfg(test)]
use gmark_ui::accessibility::{
    AccessibilityMathControl, AccessibilityMathGrid, AccessibilityMathGridCell, AccessibilityMode,
    MAX_EXPOSED_LINE_BYTES, MAX_EXPOSED_LINES, MAX_EXPOSED_TEXT_BYTES,
};

use tree::build_tree;

const ROOT_ID: NodeId = NodeId(0);
const TAB_LIST_ID: NodeId = NodeId(1);
const TAB_ID: NodeId = NodeId(2);
const DOCUMENT_ID: NodeId = NodeId(3);
const MODE_ID: NodeId = NodeId(4);
const STATUS_ID: NodeId = NodeId(5);
pub(crate) const SAVE_ID: NodeId = NodeId(6);
pub(crate) const FIND_ID: NodeId = NodeId(7);
pub(crate) const GO_TO_LINE_ID: NodeId = NodeId(8);
pub(crate) const ERROR_ID: NodeId = NodeId(9);
const SEARCH_INPUT_ID: NodeId = NodeId(10);
const NAVIGATION_INPUT_ID: NodeId = NodeId(11);
pub(crate) const UPDATE_SECONDARY_ID: NodeId = NodeId(19);
pub(crate) const UPDATE_PRIMARY_ID: NodeId = NodeId(20);
pub(crate) const CLOSE_CANCEL_ID: NodeId = NodeId(21);
pub(crate) const CLOSE_DISCARD_ID: NodeId = NodeId(22);
pub(crate) const CLOSE_SAVE_ID: NodeId = NodeId(23);
pub(crate) const MATH_ID: NodeId = NodeId(12);
pub(crate) const MATH_INPUT_ID: NodeId = NodeId(13);
pub(crate) const MATH_TAB_LIST_ID: NodeId = NodeId(14);
pub(crate) const MATH_SYMBOLS_TAB_ID: NodeId = NodeId(15);
pub(crate) const MATH_STRUCTURES_TAB_ID: NodeId = NodeId(16);
pub(crate) const MATH_PAGE_ID: NodeId = NodeId(17);
pub(crate) const MATH_GRID_ID: NodeId = NodeId(18);
const FIRST_LINE_ID: u64 = 1_000;
const FIRST_TEXT_RUN_ID: u64 = 100_000;
const FIRST_FOLD_ID: u64 = 1_000_000;
pub(crate) const FIRST_MATH_ACTION_ID: u64 = 2_000_000;
pub(crate) const FIRST_MATH_GRID_CELL_ID: u64 = 2_100_000;
const MATH_GRID_CELL_STRIDE: u64 = 1_024;

/// 从 AccessKit 折叠节点 ID 还原对应的 0-based 源码行号。
pub(crate) fn source_line_for_fold_node(node: NodeId) -> Option<usize> {
    node.0
        .checked_sub(FIRST_FOLD_ID)
        .and_then(|line| usize::try_from(line).ok())
}

/// 从 AccessKit 公式按钮节点 ID 还原公式面板按钮索引。
pub(crate) fn math_action_index(node: NodeId) -> Option<usize> {
    let index = node.0.checked_sub(FIRST_MATH_ACTION_ID)?;
    (node.0 < FIRST_MATH_GRID_CELL_ID)
        .then(|| usize::try_from(index).ok())
        .flatten()
}

/// 从 AccessKit 公式矩阵单元格节点 ID 还原 `(row, column)` 坐标。
pub(crate) fn math_grid_cell_for_node(node: NodeId) -> Option<(usize, usize)> {
    let encoded = node.0.checked_sub(FIRST_MATH_GRID_CELL_ID)?;
    let row = usize::try_from(encoded / MATH_GRID_CELL_STRIDE).ok()?;
    let column = usize::try_from(encoded % MATH_GRID_CELL_STRIDE).ok()?;
    Some((row, column))
}

#[derive(Clone)]
struct SharedActivationState(Arc<Mutex<EditorAccessibilitySnapshot>>);

impl ActivationHandler for SharedActivationState {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let snapshot = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Some(build_tree(snapshot))
    }
}

#[derive(Clone)]
struct SharedActionQueue {
    actions: Arc<Mutex<Vec<ActionRequest>>>,
    wake: futures::channel::mpsc::UnboundedSender<()>,
}

impl ActionHandler for SharedActionQueue {
    fn do_action(&mut self, request: ActionRequest) {
        self.actions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request);
        let _ = self.wake.unbounded_send(());
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
struct SharedDeactivationState;

#[cfg(all(unix, not(target_os = "macos")))]
impl DeactivationHandler for SharedDeactivationState {
    fn deactivate_accessibility(&mut self) {}
}

/// 跨平台原生 AccessKit 窗口桥接器，仅在桌面进程内安装（测试窗口自动跳过）。
pub(crate) struct AccessibilityBridge {
    state: Arc<Mutex<EditorAccessibilitySnapshot>>,
    actions: Arc<Mutex<Vec<ActionRequest>>>,
    platform: PlatformAdapter,
}

#[cfg(target_os = "windows")]
type PlatformAdapter = accesskit_windows::SubclassingAdapter;

#[cfg(target_os = "macos")]
type PlatformAdapter = accesskit_macos::SubclassingAdapter;

#[cfg(all(unix, not(target_os = "macos")))]
type PlatformAdapter = accesskit_unix::Adapter;

impl AccessibilityBridge {
    /// 必须在原生窗口第一次显示前安装；调用方应在 `open_window` 构造闭包内执行。
    // reason: AccessKit 适配器必须接收原生句柄并调用平台 API；remove when: 上游提供覆盖三平台的安全构造接口。
    #[allow(unsafe_code)]
    pub(crate) fn new(
        window: &Window,
        initial: EditorAccessibilitySnapshot,
    ) -> Option<(Self, futures::channel::mpsc::UnboundedReceiver<()>)> {
        // GPUI 的测试窗口没有原生平台句柄，调用 `HasWindowHandle` 会直接 panic。
        // 语义树由本模块纯函数测试覆盖；真实 adapter 仅在非测试应用进程安装。
        if cfg!(test) {
            return None;
        }
        let initial = initial.bounded();
        let state = Arc::new(Mutex::new(initial));
        let actions = Arc::new(Mutex::new(Vec::new()));
        let (wake, receiver) = futures::channel::mpsc::unbounded();
        let activation = SharedActivationState(Arc::clone(&state));
        let action_handler = SharedActionQueue {
            actions: Arc::clone(&actions),
            wake,
        };
        #[cfg(target_os = "windows")]
        let platform = {
            let raw = HasWindowHandle::window_handle(window).ok()?.as_raw();
            let RawWindowHandle::Win32(handle) = raw else {
                return None;
            };
            let hwnd = windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _);
            use windows::Win32::UI::WindowsAndMessaging::{
                IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow,
            };
            let was_visible = unsafe { IsWindowVisible(hwnd).as_bool() };
            if was_visible {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            let adapter =
                accesskit_windows::SubclassingAdapter::new(hwnd, activation, action_handler);
            if was_visible {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            adapter
        };

        #[cfg(target_os = "macos")]
        let platform = {
            let raw = HasWindowHandle::window_handle(window).ok()?.as_raw();
            let RawWindowHandle::AppKit(handle) = raw else {
                return None;
            };
            // SAFETY: GPUI owns this NSView for at least as long as the Workbench and its bridge.
            unsafe {
                accesskit_macos::SubclassingAdapter::new(
                    handle.ns_view.as_ptr(),
                    activation,
                    action_handler,
                )
            }
        };

        #[cfg(all(unix, not(target_os = "macos")))]
        let platform = {
            let _ = window;
            accesskit_unix::Adapter::new(activation, action_handler, SharedDeactivationState)
        };

        Some((
            Self {
                state,
                actions,
                platform,
            },
            receiver,
        ))
    }

    /// 推送最新窗口级无障碍快照到已激活的平台辅助技术适配器。
    pub(crate) fn update(&mut self, snapshot: EditorAccessibilitySnapshot) {
        let snapshot = snapshot.bounded();
        *self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot.clone();

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(events) = self.platform.update_if_active(|| build_tree(snapshot)) {
            events.raise();
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        self.platform.update_if_active(|| build_tree(snapshot));
    }

    /// 同步窗口焦点变化到 macOS/Linux AccessKit 适配器（Windows 由子类化窗口过程直接处理）。
    pub(crate) fn update_focus(&mut self, is_focused: bool) {
        #[cfg(target_os = "windows")]
        let _ = is_focused;

        #[cfg(target_os = "macos")]
        if let Some(events) = self.platform.update_view_focus_state(is_focused) {
            events.raise();
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        self.platform.update_window_focus_state(is_focused);
    }

    /// 取出当前排队的全部 AccessKit 动作请求供窗口主线程派发。
    pub(crate) fn take_actions(&self) -> Vec<ActionRequest> {
        std::mem::take(
            &mut *self
                .actions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }
}

#[cfg(test)]
#[path = "../../tests/unit/accessibility.rs"]
mod tests;
