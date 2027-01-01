// @author kongweiguang

//! Window-level unique scaling, drag-and-drop ownership coordinator (`ResizeDragCoordinator`).
//!
//! Designing invariantes:
//! - For each `WindowId`, there can be at most one active scaling transaction at any given time (overwriting the workbench sidebar, pane splitting, and plugin-inlaid split pane).
//! - When initiating a new drag, **first remove the old slot and then call its cancel callback** to prevent panics due to `Global`/reentrancy issues.
//! - The Escape interceptor is precisely limited by the `(WindowId, ResizeDragToken)` scope. It will never mistakenly cancel a new drag across windows or after the callback period has expired.
//! - There is no need for the host to register Global in advance. The initialization is done automatically on the first call, making it easy to use in plugin views and headless unit tests.

use std::collections::HashMap;

use gpui::{App, BorrowAppContext as _, Global, Subscription, Window, WindowId};

/// A globally unique and monotonous token for each drag-and-drop transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResizeDragToken(u64);

struct ActiveWindowResize {
    token: ResizeDragToken,
    on_cancel: Box<dyn FnOnce(&mut App)>,
    _escape_subscription: Subscription,
}

/// The window-level zoom drag ownership table exists uniquely within the process as GPUI `Global`.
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

    /// Obtain a unique drag-and-drop ownership for `window` and install an Escape interceptor that is only effective for `(WindowId, token)`.
    ///
    /// If the same window already has an active drag (whether it belongs to the workbench or any plugin split pane), the old ownership will be released first, and then its `on_cancel` will be called.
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

    /// End the specified drag operation (submit or actively cancel); release the Escape interceptor only when `token` is still the current owner of the window.
    pub fn end(window_id: WindowId, token: ResizeDragToken, cx: &mut App) -> bool {
        let entry = Self::take_if_matching(window_id, token, cx);
        entry.is_some()
    }

    /// Cancel the current activity scaling drag on `window_id`, and execute its `on_cancel` callback.
    ///
    /// Used in scenarios such as window switching (Alt+Tab), modal opening, and switching between tabs on.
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

    /// Query whether the current owner of the drag operation still holds the ownership for `(window_id, token)`.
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
