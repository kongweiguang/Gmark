// @author kongweiguang

//! 窗口级唯一缩放拖拽所有权协调器（`ResizeDragCoordinator`）。
//!
//! 设计不变量：
//! - 每个 `WindowId` 同一时刻最多只有一个活动缩放事务（覆盖工作台侧栏、窗格拆分与插件内嵌分屏）；
//! - 发起新拖拽时**先移除旧槽位再调用其取消回调**，杜绝 `Global`/实体重入借用 panic；
//! - Escape 拦截器按 `(WindowId, ResizeDragToken)` 精确作用域限定，跨窗口或过期回调绝不误取消新拖拽；
//! - 无须宿主预先注册 Global，首次调用自动懒初始化，便于插件视图与无头单测直接使用。

use std::collections::HashMap;

use gpui::{App, BorrowAppContext as _, Global, Subscription, Window, WindowId};

/// 单次缩放拖拽事务的全局唯一单调令牌。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResizeDragToken(u64);

struct ActiveWindowResize {
    token: ResizeDragToken,
    on_cancel: Box<dyn FnOnce(&mut App)>,
    _escape_subscription: Subscription,
}

/// 窗口级缩放拖拽所有权表，作为 GPUI `Global` 在进程内唯一存在。
#[derive(Default)]
pub struct ResizeDragCoordinator {
    next_token: u64,
    active: HashMap<WindowId, ActiveWindowResize>,
}

impl Global for ResizeDragCoordinator {}

impl ResizeDragCoordinator {
    fn ensure_global(cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
    }

    /// 为 `window` 获取唯一的缩放拖拽所有权并安装仅对该 `(WindowId, token)` 生效的 Escape 拦截器。
    ///
    /// 若同一窗口已有活动拖拽（无论属于工作台还是任意插件分屏），会先释放旧所有权再调用其 `on_cancel`。
    pub fn begin(
        window: &Window,
        cx: &mut App,
        on_cancel: impl FnOnce(&mut App) + 'static,
    ) -> ResizeDragToken {
        Self::ensure_global(cx);
        let window_id = window.window_handle().window_id();
        let (previous, token) = cx.update_global::<Self, _>(|coord, _| {
            coord.next_token = coord.next_token.wrapping_add(1).max(1);
            let token = ResizeDragToken(coord.next_token);
            let previous = coord.active.remove(&window_id);
            (previous, token)
        });
        if let Some(prev) = previous {
            drop(prev._escape_subscription);
            (prev.on_cancel)(cx);
        }

        let escape_subscription = cx.intercept_keystrokes(move |event, event_window, app| {
            if event.keystroke.key != "escape" {
                return;
            }
            if event_window.window_handle().window_id() != window_id {
                return;
            }
            let cancelled = Self::take_if_matching(window_id, token, app);
            if let Some(entry) = cancelled {
                drop(entry._escape_subscription);
                (entry.on_cancel)(app);
                app.stop_propagation();
            }
        });

        cx.update_global::<Self, _>(|coord, _| {
            coord.active.insert(
                window_id,
                ActiveWindowResize {
                    token,
                    on_cancel: Box::new(on_cancel),
                    _escape_subscription: escape_subscription,
                },
            );
        });
        token
    }

    /// 结束指定的拖拽事务（提交或主动取消）；仅当 `token` 仍是该窗口当前所有者时释放 Escape 拦截器。
    pub fn end(window_id: WindowId, token: ResizeDragToken, cx: &mut App) -> bool {
        let entry = Self::take_if_matching(window_id, token, cx);
        entry.is_some()
    }

    /// 取消 `window_id` 上当前的活动缩放拖拽并执行其 `on_cancel` 回调。
    ///
    /// 用于窗口失活（Alt+Tab）、模态打开、切换/关闭标签等场景。
    pub fn cancel_window(window_id: WindowId, cx: &mut App) -> bool {
        let entry = cx
            .try_global::<Self>()
            .is_some()
            .then(|| cx.update_global::<Self, _>(|coord, _| coord.active.remove(&window_id)))
            .flatten();
        if let Some(entry) = entry {
            drop(entry._escape_subscription);
            (entry.on_cancel)(cx);
            true
        } else {
            false
        }
    }

    /// 查询指定 `(window_id, token)` 当前是否仍持有拖拽所有权。
    #[must_use]
    pub fn is_active(window_id: WindowId, token: ResizeDragToken, cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|coord| coord.active.get(&window_id))
            .is_some_and(|entry| entry.token == token)
    }

    fn take_if_matching(
        window_id: WindowId,
        token: ResizeDragToken,
        cx: &mut App,
    ) -> Option<ActiveWindowResize> {
        cx.try_global::<Self>()?;
        cx.update_global::<Self, _>(|coord, _| {
            let matches = coord
                .active
                .get(&window_id)
                .is_some_and(|entry| entry.token == token);
            if matches {
                coord.active.remove(&window_id)
            } else {
                None
            }
        })
    }
}
