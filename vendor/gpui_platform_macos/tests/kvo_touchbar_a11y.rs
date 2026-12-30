//! Regression tests for the Touch Bar KVO crash (issue #23) and detached-view
//! accessibility safety.
//!
//! The crash was caused by the old dynamic-subclassing approach mutating the
//! view's Objective-C class at runtime, which fires KVO notifications for
//! `nextResponder` and friends. Touch Bar's accessibility client observes
//! those key paths and crashes when the class changes underneath it.
//!
//! The fix registers `accessibilityChildren` / `accessibilityFocusedUIElement`
//! / `accessibilityHitTest:` directly on `GPUIView` and backs them with a plain
//! `accesskit_macos::Adapter`, which holds only a `WeakId<NSView>` and never
//! mutates the view's Objective-C class at runtime.
//!
//! # Main-thread execution
//!
//! `accesskit_macos::Adapter::new` internally calls `MainThreadMarker::new()`,
//! which panics off the main thread. libtest spawns worker threads even with
//! `--test-threads=1`, so this test uses `harness = false` and a custom
//! `main()` that runs directly on the process main thread.
//!
//! Run with:
//! ```sh
//! cargo test -p gpui_platform_macos --test kvo_touchbar_a11y
//! ```

#[cfg(target_os = "macos")]
fn main() {
    objc2::rc::autoreleasepool(|_| {
        macos_tests::adapter_create_drop_does_not_fire_kvo_on_next_responder();
        macos_tests::adapter_with_detached_view_methods_do_not_panic();
        macos_tests::adapter_drop_after_view_release_does_not_panic();
    });
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos_tests {
    use accesskit_macos::Adapter;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_app_kit::NSView;
    use objc2_foundation::{NSObject, NSRect, NSString};
    use std::ffi::c_void;
    use std::ptr;

    /// A no-op action handler for tests that never dispatch actions.
    struct NoopActionHandler;

    impl accesskit::ActionHandler for NoopActionHandler {
        fn do_action(&mut self, _request: accesskit::ActionRequest) {}
    }

    /// A no-op activation handler that provides an empty tree.
    struct EmptyActivationHandler;

    impl accesskit::ActivationHandler for EmptyActivationHandler {
        fn request_initial_tree(&mut self) -> Option<accesskit::TreeUpdate> {
            None
        }
    }

    /// Creates a plain `NSView` not attached to any window.
    ///
    /// Follows the same `msg_send!` alloc/init idiom as `MacWindow::open` in
    /// `src/window.rs`. `alloc` + `initWithFrame:` returns a +1 retained object,
    /// so `Retained::from_raw` takes ownership without an extra retain (using
    /// `Retained::retain` here would leak to +2).
    fn create_detached_view() -> Retained<NSView> {
        unsafe {
            let obj: *mut AnyObject = msg_send![class!(NSView), alloc];
            let obj: *mut AnyObject = msg_send![obj, initWithFrame: NSRect::ZERO];
            Retained::from_raw(obj.cast::<NSView>()).expect("NSView allocation failed")
        }
    }

    /// Registers a KVO observer for `nextResponder` on the view, then creates and
    /// drops an `Adapter`. With the old dynamic-subclassing approach, changing the
    /// view's class at runtime would fire KVO and the observer's callback would
    /// run (and potentially crash). With the plain `Adapter`, no class mutation
    /// occurs, so removing the observer afterwards is safe and nothing throws.
    pub fn adapter_create_drop_does_not_fire_kvo_on_next_responder() {
        let view = create_detached_view();
        // Use a dedicated observer object rather than self-observing the view;
        // this mirrors how Touch Bar's accessibility client registers separately.
        let observer: Retained<NSObject> = unsafe { msg_send![class!(NSObject), new] };

        unsafe {
            let key_path = NSString::from_str("nextResponder");
            let _: () = msg_send![
                &*view,
                addObserver: &*observer,
                forKeyPath: &*key_path,
                options: 0usize,
                context: ptr::null_mut::<c_void>()
            ];

            // Create and drop a plain Adapter backed by this view. The old code
            // path mutated the view's Objective-C class at runtime here, firing KVO.
            {
                let view_ptr = Retained::as_ptr(&view) as *mut c_void;
                let adapter = Adapter::new(view_ptr, false, NoopActionHandler);
                drop(adapter);
            }

            // Removing the observer must not throw. If the class had been swapped,
            // KVO would have fired and this removal could crash or throw.
            let _: () = msg_send![
                &*view,
                removeObserver: &*observer,
                forKeyPath: &*key_path
            ];
        }
        println!("ok: adapter_create_drop_does_not_fire_kvo_on_next_responder");
    }

    /// Creating and dropping an `Adapter` with a detached view (no window) must
    /// not panic, and `hit_test` / `view_children` / `focus` must return safely
    /// (null or empty) rather than crashing.
    pub fn adapter_with_detached_view_methods_do_not_panic() {
        let view = create_detached_view();

        unsafe {
            let view_ptr = Retained::as_ptr(&view) as *mut c_void;
            let mut adapter = Adapter::new(view_ptr, false, NoopActionHandler);
            let mut activation = EmptyActivationHandler;

            // The view has no window, so hit_test should return null (the weak
            // view reference cannot resolve a window context).
            let point = accesskit_macos::NSPoint::new(0.0, 0.0);
            let hit = adapter.hit_test(point, &mut activation);
            assert!(
                hit.is_null(),
                "hit_test on a detached view should return null"
            );

            // view_children and focus may initialize a placeholder context; they
            // must not panic regardless of the return value.
            let _children = adapter.view_children(&mut activation);
            let _focus = adapter.focus(&mut activation);

            drop(adapter);
        }
        println!("ok: adapter_with_detached_view_methods_do_not_panic");
    }

    /// Dropping an `Adapter` whose view has already been released must not panic.
    /// The adapter holds a `WeakId`, so a dead view resolves to `None` internally.
    pub fn adapter_drop_after_view_release_does_not_panic() {
        unsafe {
            let view = create_detached_view();
            let view_ptr = Retained::as_ptr(&view) as *mut c_void;
            let adapter = Adapter::new(view_ptr, false, NoopActionHandler);
            // Release our strong reference; the adapter only holds a WeakId.
            drop(view);
            // Dropping the adapter must not touch the deallocated view.
            drop(adapter);
        }
        println!("ok: adapter_drop_after_view_release_does_not_panic");
    }
}
