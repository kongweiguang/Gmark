// @author kongweiguang

use futures::channel::oneshot;
use gpui::accesskit::{Node, NodeId, Role, Tree, TreeId, TreeUpdate};
use gpui::{
    A11yCallbacks, Action, ActivityGuard, AnyWindowHandle, App, AppContext as _, Application,
    ApplicationHandle, BackgroundExecutor, Bounds, Capslock, ClipboardItem, CursorStyle,
    DispatchEventResult, DummyKeyboardMapper, EmptyView, Entity, ForegroundExecutor, GpuSpecs,
    HeadlessAtlas, Keymap, Menu, MenuItem, Modifiers, NoopTextSystem, OperatingSystem,
    PathPromptOptions, Pixels, Platform, PlatformAtlas, PlatformDisplay, PlatformInfo,
    PlatformInput, PlatformInputHandler, PlatformKeyboardLayout, PlatformKeyboardMapper,
    PlatformTarget, PlatformTextSystem, PlatformWindow, Point, PromptButton, PromptLevel,
    RequestFrameOptions, Result, Scene, Size, Task, TestDispatcher, ThermalState, Window,
    WindowAccessibility, WindowAppearance, WindowBackgroundAppearance, WindowBounds,
    WindowControlArea, WindowHandle, WindowOptions, WindowParams, WindowVisibility, px, size,
};
use raw_window_handle::{HandleError, HasDisplayHandle, HasWindowHandle};
use std::{
    cell::RefCell,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct AccessibilityRecord {
    initializations: usize,
    bounds_updates: usize,
    activation_updates: Vec<TreeUpdate>,
    tree_updates: Vec<TreeUpdate>,
}

#[derive(Default)]
struct RecordingState {
    bounds: Bounds<Pixels>,
    accessibility: AccessibilityRecord,
    client_insets: Vec<Pixels>,
    input_handler: Option<PlatformInputHandler>,
    resize_callback: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    moved_callback: Option<Box<dyn FnMut()>>,
}

#[derive(Clone)]
struct RecordingWindow {
    state: Rc<RefCell<RecordingState>>,
    atlas: Arc<HeadlessAtlas>,
    activate_on_init: bool,
}

impl RecordingWindow {
    /// Creates a headless window whose accessibility calls remain inspectable after GPUI owns it.
    fn new(bounds: Bounds<Pixels>, activate_on_init: bool) -> Self {
        Self {
            state: Rc::new(RefCell::new(RecordingState {
                bounds,
                ..Default::default()
            })),
            atlas: Arc::new(HeadlessAtlas::default()),
            activate_on_init,
        }
    }

    /// Drives the same resize callback a native backend uses, outside any App borrow.
    fn simulate_resize(&self, size: Size<Pixels>) {
        let callback = {
            let mut state = self.state.borrow_mut();
            state.bounds.size = size;
            state.resize_callback.take()
        };
        if let Some(mut callback) = callback {
            callback(size, 1.0);
            self.state.borrow_mut().resize_callback = Some(callback);
        }
    }

    /// Drives the native move callback, which shares GPUI's bounds-change path with resize.
    fn simulate_move(&self) {
        let callback = self.state.borrow_mut().moved_callback.take();
        if let Some(mut callback) = callback {
            callback();
            self.state.borrow_mut().moved_callback = Some(callback);
        }
    }
}

impl HasWindowHandle for RecordingWindow {
    fn window_handle(
        &self,
    ) -> std::result::Result<raw_window_handle::WindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasDisplayHandle for RecordingWindow {
    fn display_handle(
        &self,
    ) -> std::result::Result<raw_window_handle::DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl PlatformWindow for RecordingWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.state.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        false
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        self.bounds().size
    }

    fn resize(&mut self, size: Size<Pixels>) {
        self.state.borrow_mut().bounds.size = size;
    }

    fn scale_factor(&self) -> f32 {
        1.0
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }

    fn mouse_position(&self) -> Point<Pixels> {
        Point::default()
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }

    fn capslock(&self) -> Capslock {
        Capslock::default()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.state.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.state.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {}

    fn is_active(&self) -> bool {
        false
    }

    fn visibility(&self) -> WindowVisibility {
        WindowVisibility::Visible
    }

    fn is_hovered(&self) -> bool {
        false
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn set_title(&mut self, _title: &str) {}

    fn set_background_appearance(&self, _background: WindowBackgroundAppearance) {}

    fn minimize(&self) {}

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        false
    }

    fn on_request_frame(&self, _callback: Box<dyn FnMut(RequestFrameOptions)>) {}

    fn on_input(&self, _callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {}

    fn on_active_status_change(&self, _callback: Box<dyn FnMut(bool)>) {}

    fn on_visibility_change(&self, _callback: Box<dyn FnMut(WindowVisibility)>) {}

    fn on_hover_status_change(&self, _callback: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.state.borrow_mut().resize_callback = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.state.borrow_mut().moved_callback = Some(callback);
    }

    fn on_display_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn on_should_close(&self, _callback: Box<dyn FnMut() -> bool>) {}

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_close(&self, _callback: Box<dyn FnOnce()>) {}

    fn on_appearance_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn draw(&self, _scene: &Scene) {}

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {}

    fn set_client_inset(&self, inset: Pixels) {
        self.state.borrow_mut().client_insets.push(inset);
    }

    fn a11y_init(&self, callbacks: A11yCallbacks) {
        self.state.borrow_mut().accessibility.initializations += 1;
        if self.activate_on_init {
            let initial_update = (callbacks.activation)();
            if let Some(update) = initial_update {
                self.state
                    .borrow_mut()
                    .accessibility
                    .activation_updates
                    .push(update);
            }
        }
    }

    fn a11y_tree_update(&self, tree_update: TreeUpdate) {
        self.state
            .borrow_mut()
            .accessibility
            .tree_updates
            .push(tree_update);
    }

    fn a11y_update_window_bounds(&self) {
        self.state.borrow_mut().accessibility.bounds_updates += 1;
    }

    #[cfg(target_os = "windows")]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND {
        Default::default()
    }
}

struct RecordingPlatform {
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    dispatcher: TestDispatcher,
    text_system: Arc<dyn PlatformTextSystem>,
    windows: RefCell<Vec<RecordingWindow>>,
    activate_on_init: bool,
}

impl RecordingPlatform {
    /// Builds a deterministic app backend; optional activation exercises adapter-owned initial trees.
    fn new(activate_on_init: bool) -> Rc<Self> {
        let dispatcher = TestDispatcher::new(0);
        let arc_dispatcher = Arc::new(dispatcher.clone());
        Rc::new(Self {
            background_executor: BackgroundExecutor::new(arc_dispatcher.clone()),
            foreground_executor: ForegroundExecutor::new(arc_dispatcher),
            dispatcher,
            text_system: Arc::new(NoopTextSystem::new()),
            windows: RefCell::new(Vec::new()),
            activate_on_init,
        })
    }

    /// Runs pending activation tasks without requiring a native run loop.
    fn run_until_parked(&self) {
        self.dispatcher.run_until_parked();
    }

    /// Returns the single recording window used by each test.
    fn only_window(&self) -> RecordingWindow {
        self.windows.borrow()[0].clone()
    }

    /// Reads recorded calls while keeping RefCell borrows out of GPUI callbacks.
    fn with_state<R>(&self, read: impl FnOnce(&RecordingState) -> R) -> R {
        let windows = self.windows.borrow();
        let state = windows[0].state.borrow();
        read(&state)
    }
}

impl Platform for RecordingPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Unknown,
            target: PlatformTarget::Native,
        }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn FnOnce()>) {
        on_finish_launching();
    }

    fn quit(&self) {}

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<OsString>) {}

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        Vec::new()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        None
    }

    fn on_displays_changed(&self, _callback: Box<dyn FnMut()>) {}

    fn active_window(&self) -> Option<AnyWindowHandle> {
        None
    }

    fn open_window(
        &self,
        _handle: AnyWindowHandle,
        options: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        let window = RecordingWindow::new(options.bounds, self.activate_on_init);
        self.windows.borrow_mut().push(window.clone());
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn open_url(&self, _url: &str) {}

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        _options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        oneshot::channel().1
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        oneshot::channel().1
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &Path) {}

    fn open_with_system(&self, _path: &Path) {}

    fn on_quit(&self, _callback: Box<dyn FnMut() -> bool>) {}

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}

    fn on_system_sleep(&self, _callback: Box<dyn FnMut()>) {}

    fn on_system_wake(&self, _callback: Box<dyn FnMut()>) {}

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::noop()))
    }

    fn app_path(&self) -> Result<PathBuf> {
        Ok(PathBuf::new())
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Ok(PathBuf::new())
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn hide_cursor_until_mouse_moves(&self) {}

    fn is_cursor_visible(&self) -> bool {
        true
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        false
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        None
    }

    fn write_to_clipboard(&self, _item: ClipboardItem) {}

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, _item: ClipboardItem) {}

    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, _item: ClipboardItem) {}

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(RecordingKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}
}

struct RecordingKeyboardLayout;

impl PlatformKeyboardLayout for RecordingKeyboardLayout {
    fn id(&self) -> &str {
        "gmark.tests.keyboard"
    }

    fn name(&self) -> &str {
        "GMark test keyboard"
    }
}

/// Runs an app synchronously on the recording backend, optionally with global accessibility disabled.
fn run_app(platform: Rc<RecordingPlatform>, inaccessible: bool) -> ApplicationHandle {
    let application = if inaccessible {
        Application::new_inaccessible(platform)
    } else {
        Application::with_platform(platform)
    };
    application.run_embedded(|_| {})
}

/// Builds an empty root so these tests isolate accessibility ownership from view behavior.
fn build_empty_view(_window: &mut Window, cx: &mut App) -> Entity<EmptyView> {
    cx.new(|_| EmptyView)
}

/// Opens a window through the new additive accessibility entry point.
fn open_with_accessibility(
    cx: &mut App,
    accessibility: WindowAccessibility,
) -> WindowHandle<EmptyView> {
    cx.open_window_with_accessibility(WindowOptions::default(), accessibility, build_empty_view)
        .expect("open test window")
}

/// Supplies caller-owned callbacks and an adapter-style initial tree on activation.
fn custom_callbacks(activations: Arc<AtomicUsize>) -> A11yCallbacks {
    A11yCallbacks {
        activation: Box::new(move || {
            activations.fetch_add(1, Ordering::SeqCst);
            Some(tree_update(7))
        }),
        action: Box::new(|_| {}),
        deactivation: Box::new(|| {}),
    }
}

/// Creates a minimal tree with a recognizable root ID for forwarding assertions.
fn tree_update(root_id: u64) -> TreeUpdate {
    let root_id = NodeId(root_id);
    TreeUpdate {
        nodes: vec![(root_id, Node::new(Role::Window))],
        tree: Some(Tree::new(root_id)),
        tree_id: TreeId::ROOT,
        focus: root_id,
    }
}

/// Forces real GPUI draws and clears each arena before the next draw.
fn draw(cx: &mut App, window: AnyWindowHandle) {
    window
        .update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .expect("draw test window");
}

#[test]
fn custom_initializes_once_and_tracks_geometry_changes() {
    let platform = RecordingPlatform::new(false);
    let app = run_app(platform.clone(), false);
    let window = app.update(|cx| {
        open_with_accessibility(
            cx,
            WindowAccessibility::Custom(custom_callbacks(Arc::new(AtomicUsize::new(0)))),
        )
    });

    platform.with_state(|state| {
        assert_eq!(state.accessibility.initializations, 1);
        assert_eq!(state.accessibility.bounds_updates, 1);
    });

    platform
        .only_window()
        .simulate_resize(size(px(640.0), px(480.0)));
    platform.only_window().simulate_move();
    let any_window = AnyWindowHandle::from(window);
    app.update(|cx| {
        any_window
            .update(cx, |_, window, _| window.set_client_inset(px(12.0)))
            .expect("set client inset");
    });

    platform.with_state(|state| {
        assert_eq!(state.accessibility.initializations, 1);
        assert_eq!(state.accessibility.bounds_updates, 4);
        assert_eq!(state.client_insets, [px(12.0)]);
    });
}

#[test]
fn custom_draws_never_emit_default_element_trees() {
    let platform = RecordingPlatform::new(true);
    let activations = Arc::new(AtomicUsize::new(0));
    let app = run_app(platform.clone(), false);
    let window = app.update(|cx| {
        open_with_accessibility(
            cx,
            WindowAccessibility::Custom(custom_callbacks(activations.clone())),
        )
    });
    platform.run_until_parked();

    app.update(|cx| {
        AnyWindowHandle::from(window)
            .update(cx, |_, window, _| {
                assert!(!window.is_a11y_enabled());
                assert!(!window.is_a11y_active());
            })
            .expect("read custom accessibility state");
        draw(cx, window.into());
        draw(cx, window.into());
    });

    assert_eq!(activations.load(Ordering::SeqCst), 1);
    platform.with_state(|state| {
        assert_eq!(state.accessibility.initializations, 1);
        assert_eq!(state.accessibility.activation_updates.len(), 1);
        assert!(state.accessibility.tree_updates.is_empty());
    });
}

#[test]
fn custom_tree_updates_are_forwarded_to_the_platform() {
    let platform = RecordingPlatform::new(false);
    let app = run_app(platform.clone(), false);
    let window = app.update(|cx| {
        open_with_accessibility(
            cx,
            WindowAccessibility::Custom(custom_callbacks(Arc::new(AtomicUsize::new(0)))),
        )
    });

    app.update(|cx| {
        AnyWindowHandle::from(window)
            .update(cx, |_, window, _| {
                window.update_custom_a11y_tree(tree_update(42));
            })
            .expect("publish custom tree");
    });

    platform.with_state(|state| {
        assert_eq!(state.accessibility.tree_updates.len(), 1);
        assert_eq!(state.accessibility.tree_updates[0].nodes[0].0, NodeId(42));
    });
}

#[test]
fn disabled_window_never_initializes_or_forwards_accessibility() {
    let platform = RecordingPlatform::new(true);
    let app = run_app(platform.clone(), false);
    let window = app.update(|cx| open_with_accessibility(cx, WindowAccessibility::Disabled));

    platform
        .only_window()
        .simulate_resize(size(px(640.0), px(480.0)));
    platform.only_window().simulate_move();
    app.update(|cx| {
        AnyWindowHandle::from(window)
            .update(cx, |_, window, _| {
                assert!(!window.is_a11y_enabled());
                window.update_custom_a11y_tree(tree_update(42));
                window.set_client_inset(px(12.0));
            })
            .expect("exercise disabled window");
        draw(cx, window.into());
    });

    platform.with_state(|state| {
        assert_eq!(state.accessibility.initializations, 0);
        assert_eq!(state.accessibility.bounds_updates, 0);
        assert_eq!(state.bounds.size, size(px(640.0), px(480.0)));
        assert_eq!(state.client_insets, [px(12.0)]);
        assert!(state.accessibility.activation_updates.is_empty());
        assert!(state.accessibility.tree_updates.is_empty());
    });
}

#[test]
fn global_force_disable_overrides_custom_accessibility() {
    let platform = RecordingPlatform::new(true);
    let activations = Arc::new(AtomicUsize::new(0));
    let app = run_app(platform.clone(), true);
    let window = app.update(|cx| {
        open_with_accessibility(
            cx,
            WindowAccessibility::Custom(custom_callbacks(activations.clone())),
        )
    });

    platform
        .only_window()
        .simulate_resize(size(px(640.0), px(480.0)));
    platform.only_window().simulate_move();
    app.update(|cx| {
        AnyWindowHandle::from(window)
            .update(cx, |_, window, _| {
                assert!(!window.is_a11y_enabled());
                window.update_custom_a11y_tree(tree_update(42));
                window.set_client_inset(px(12.0));
            })
            .expect("exercise globally disabled window");
        draw(cx, window.into());
    });

    assert_eq!(activations.load(Ordering::SeqCst), 0);
    platform.with_state(|state| {
        assert_eq!(state.accessibility.initializations, 0);
        assert_eq!(state.accessibility.bounds_updates, 0);
        assert_eq!(state.bounds.size, size(px(640.0), px(480.0)));
        assert_eq!(state.client_insets, [px(12.0)]);
        assert!(state.accessibility.activation_updates.is_empty());
        assert!(state.accessibility.tree_updates.is_empty());
    });
}

#[test]
fn default_window_preserves_activation_and_element_tree_behavior() {
    let platform = RecordingPlatform::new(true);
    let app = run_app(platform.clone(), false);
    let open_task = app.update(|cx| cx.open_window(WindowOptions::default(), build_empty_view));
    platform.run_until_parked();
    let window = futures::executor::block_on(open_task).expect("open default window");

    let updates_before_draw = platform.with_state(|state| state.accessibility.tree_updates.len());
    app.update(|cx| {
        AnyWindowHandle::from(window)
            .update(cx, |_, window, _| {
                assert!(window.is_a11y_enabled());
            })
            .expect("read default accessibility state");
        draw(cx, window.into());
    });

    platform.with_state(|state| {
        assert_eq!(state.accessibility.initializations, 1);
        assert_eq!(state.accessibility.bounds_updates, 1);
        assert_eq!(state.accessibility.activation_updates.len(), 1);
        assert!(state.accessibility.tree_updates.len() > updates_before_draw);
        assert!(!state.accessibility.tree_updates.is_empty());
    });
}
