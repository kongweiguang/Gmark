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
use kong_gpui_workbench::{
    ResizeDragCoordinator as KongResizeDragCoordinator, ResizeDragToken as KongResizeDragToken,
};

/// A globally unique and monotonous token for each drag-and-drop transaction.
///
/// Directly wraps `kong_gpui_workbench::ResizeDragToken` so the workbench, embedded plugins,
/// and `kong_gpui_workbench::SplitViewHost` share a single window-level drag coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResizeDragToken(KongResizeDragToken);

struct ActiveEscapeSubscription {
    token: ResizeDragToken,
    _escape_subscription: Subscription,
}

/// Thin Escape-keystroke adapter over `kong_gpui_workbench::ResizeDragCoordinator`.
///
/// Ownership and mutual exclusion live exclusively in `kong_gpui_workbench::ResizeDragCoordinator`;
/// this global only tracks the scoped `(WindowId, ResizeDragToken)` Escape interceptor so
/// canceling via Escape or a competing drag never leaves stale keystroke hooks behind.
#[derive(Default)]
pub struct ResizeDragCoordinator {
    escape_hooks: HashMap<WindowId, ActiveEscapeSubscription>,
}

impl Global for ResizeDragCoordinator {}

impl ResizeDragCoordinator {
    fn ensure_global(cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
    }

    /// Obtain exclusive drag ownership via `kong_gpui_workbench::ResizeDragCoordinator` and install an Escape interceptor scoped to `(WindowId, token)`.
    pub fn begin(
        window: &Window,
        cx: &mut App,
        on_cancel: impl FnOnce(&mut App) + 'static,
    ) -> ResizeDragToken {
        Self::ensure_global(cx);
        let window_id = window.window_handle().window_id();
        // Drop any prior Escape hook before acquiring so the previous drag's cancel callback runs cleanly.
        let prev_hook =
            cx.update_global::<Self, _>(|coord, _| coord.escape_hooks.remove(&window_id));
        drop(prev_hook);

        let kong_token = KongResizeDragCoordinator::begin(window, cx, on_cancel);
        let token = ResizeDragToken(kong_token);

        let escape_subscription = cx.intercept_keystrokes(move |event, event_window, app| {
            if event.keystroke.key != "escape"
                || event_window.window_handle().window_id() != window_id
            {
                return;
            }
            if Self::is_active(window_id, token, app) {
                let _ = Self::cancel_window(window_id, app);
                app.stop_propagation();
            }
        });

        cx.update_global::<Self, _>(|coord, _| {
            coord.escape_hooks.insert(
                window_id,
                ActiveEscapeSubscription {
                    token,
                    _escape_subscription: escape_subscription,
                },
            );
        });
        token
    }

    /// End the specified drag operation and release its Escape interceptor only when `token` is still active.
    pub fn end(window_id: WindowId, token: ResizeDragToken, cx: &mut App) -> bool {
        let matched = Self::is_active(window_id, token, cx);
        if !matched {
            return false;
        }
        KongResizeDragCoordinator::end(window_id, token.0, cx);
        if let Some(hook) = Self::take_hook_if_matching(window_id, token, cx) {
            drop(hook);
        }
        true
    }

    /// Cancel the active resize drag on `window_id` via `kong_gpui_workbench::ResizeDragCoordinator` and run its `on_cancel` callback.
    pub fn cancel_window(window_id: WindowId, cx: &mut App) -> bool {
        let hook = cx
            .try_global::<Self>()
            .is_some()
            .then(|| cx.update_global::<Self, _>(|coord, _| coord.escape_hooks.remove(&window_id)))
            .flatten();
        drop(hook);
        KongResizeDragCoordinator::cancel_active(window_id, cx)
    }

    /// Query whether `(window_id, token)` still owns the active Escape-tracked drag.
    #[must_use]
    pub fn is_active(window_id: WindowId, token: ResizeDragToken, cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|coord| coord.escape_hooks.get(&window_id))
            .is_some_and(|entry| entry.token == token)
    }

    fn take_hook_if_matching(
        window_id: WindowId,
        token: ResizeDragToken,
        cx: &mut App,
    ) -> Option<ActiveEscapeSubscription> {
        cx.try_global::<Self>()?;
        cx.update_global::<Self, _>(|coord, _| {
            let matches = coord
                .escape_hooks
                .get(&window_id)
                .is_some_and(|entry| entry.token == token);
            if matches {
                coord.escape_hooks.remove(&window_id)
            } else {
                None
            }
        })
    }
}
