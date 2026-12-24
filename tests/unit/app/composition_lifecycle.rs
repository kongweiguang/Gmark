// @author kongweiguang

use std::{cell::Cell, rc::Rc, sync::atomic::Ordering};

use gmark_config::{AppDirs, WorkspaceSessionStore};
use gmark_workbench::Workbench;
use gpui::{AppContext as _, TestAppContext, WindowId};

use super::{
    SESSION_PERSISTENCE_STATES, SessionPersistenceState, WindowClosedCleanupGlobal,
    ensure_window_closed_hook, persist_session_on_window_close_with, register_window_cleanup,
    register_window_subscription, run_window_cleanup,
};

/// Inserts an isolated persistence generation and returns its shared fence for assertions.
fn insert_persistence_state(window_id: WindowId) -> SessionPersistenceState {
    let state = SessionPersistenceState::default();
    SESSION_PERSISTENCE_STATES.with(|states| {
        states.borrow_mut().insert(window_id, state.clone());
    });
    state
}

/// Returns whether the thread-local persistence registry still contains `window_id`.
fn has_persistence_state(window_id: WindowId) -> bool {
    SESSION_PERSISTENCE_STATES.with(|states| states.borrow().contains_key(&window_id))
}

#[gpui::test]
fn composition_lifecycle_window_cleanup_is_idempotent(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let window_id = WindowId::from(0xc0de_u64);
        let state = insert_persistence_state(window_id);
        let calls = Rc::new(Cell::new(0_usize));
        let callback_calls = Rc::clone(&calls);
        register_window_cleanup(
            window_id,
            Box::new(move |_| {
                callback_calls.set(callback_calls.get() + 1);
            }),
            cx,
        );

        let subscription = cx.on_window_closed(|_, _| {});
        register_window_subscription(window_id, subscription, cx);

        // Re-entering installation must preserve the existing global and its callbacks.
        ensure_window_closed_hook(cx);
        assert_eq!(cx.global::<WindowClosedCleanupGlobal>().callbacks.len(), 1);
        assert_eq!(
            cx.global::<WindowClosedCleanupGlobal>().subscriptions.len(),
            1
        );

        run_window_cleanup(window_id, cx);
        assert_eq!(calls.get(), 1);
        assert!(state.closed.load(Ordering::Acquire));
        assert_eq!(state.persist_revision.load(Ordering::Acquire), 1);
        assert!(!has_persistence_state(window_id));
        assert!(
            !cx.global::<WindowClosedCleanupGlobal>()
                .callbacks
                .contains_key(&window_id)
        );
        assert!(
            !cx.global::<WindowClosedCleanupGlobal>()
                .subscriptions
                .contains_key(&window_id)
        );

        run_window_cleanup(window_id, cx);
        assert_eq!(calls.get(), 1, "callback must be FnOnce in practice");
        assert_eq!(
            state.persist_revision.load(Ordering::Acquire),
            1,
            "a repeated notification must not fence the same generation twice"
        );
    });
}

#[gpui::test]
fn composition_lifecycle_programmatic_window_remove_runs_cleanup_once(cx: &mut TestAppContext) {
    let handle = cx.add_window(|_, _| gpui::Empty);
    let window_id = handle.window_id();
    let state = insert_persistence_state(window_id);
    let calls = Rc::new(Cell::new(0_usize));
    let callback_calls = Rc::clone(&calls);

    cx.update(|cx| {
        register_window_cleanup(
            window_id,
            Box::new(move |_| {
                callback_calls.set(callback_calls.get() + 1);
            }),
            cx,
        );
        handle
            .update(cx, |_, window, _| window.remove_window())
            .expect("programmatic window removal");
    });
    cx.run_until_parked();

    assert_eq!(calls.get(), 1);
    assert!(state.closed.load(Ordering::Acquire));
    assert_eq!(state.persist_revision.load(Ordering::Acquire), 1);
    assert!(!has_persistence_state(window_id));

    cx.update(|cx| run_window_cleanup(window_id, cx));
    assert_eq!(calls.get(), 1, "duplicate close notification is a no-op");
}

#[gpui::test]
fn composition_lifecycle_persist_close_increments_revision_once(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::i18n::I18nManager::init_with_language_id(cx, "en-US");
        crate::theme::ThemeManager::init(cx);
        gmark_ui::visual_preferences::VisualPreferencesManager::init(cx, Default::default());
        crate::preferences::EditorSettings::init_from_preferences(cx, &Default::default());
        crate::composition::DesktopComposition::init(cx);
    });
    let handle = cx.add_window(|_, cx| Workbench::new(cx));
    let window_id = handle.window_id();
    let state = insert_persistence_state(window_id);
    let root =
        std::env::temp_dir().join(format!("gmark-lifecycle-revision-{}", uuid::Uuid::new_v4()));
    let dirs = AppDirs::from_root(root.clone());

    cx.update(|cx| {
        let workbench = handle.entity(cx).expect("root workbench entity");
        register_window_cleanup(window_id, Box::new(|_| {}), cx);
        cx.update_window(handle.into(), |_, window, cx| {
            persist_session_on_window_close_with(&workbench, window, cx, &state, || {
                Ok(WorkspaceSessionStore::new(dirs.clone()))
            });
            run_window_cleanup(window_id, cx);
            window.remove_window();
        })
        .expect("persist and clean up workbench");
    });

    assert!(state.closed.load(Ordering::Acquire));
    assert_eq!(state.persist_revision.load(Ordering::Acquire), 1);
    std::fs::remove_dir_all(root).expect("remove temporary session store");
}
