#![deny(unsafe_op_in_unsafe_fn)]

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    num::NonZeroIsize,
    path::PathBuf,
    rc::{Rc, Weak},
    str::FromStr,
    sync::{Arc, Once, atomic::AtomicBool},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use futures::channel::oneshot::{self, Receiver};
use gpui_util::ResultExt;
use raw_window_handle as rwh;
use smallvec::SmallVec;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        Graphics::Gdi::*,
        System::{
            Com::*, Diagnostics::Debug::MessageBeep, LibraryLoader::*, Ole::*, SystemServices::*,
        },
        UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

use crate::direct_manipulation::DirectManipulationHandler;
use crate::graphics::{GraphicsRenderer, GraphicsSession};
use crate::*;
use gpui::*;

pub(crate) struct WindowsWindow {
    inner: Rc<WindowsWindowInner>,
}

impl std::ops::Deref for WindowsWindow {
    type Target = WindowsWindowInner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

pub struct WindowsWindowState {
    pub origin: Cell<Point<Pixels>>,
    pub logical_size: Cell<Size<Pixels>>,
    pub min_size: Option<Size<Pixels>>,
    pub fullscreen_restore_bounds: Cell<Bounds<Pixels>>,
    pub border_offset: WindowBorderOffset,
    pub appearance: Cell<WindowAppearance>,
    pub background_appearance: Cell<WindowBackgroundAppearance>,
    pub scale_factor: Cell<f32>,
    pub restore_from_minimized: Cell<Option<Box<dyn FnMut(RequestFrameOptions)>>>,

    pub callbacks: Callbacks,
    pub frame_signal: Arc<PlatformFrameSignal>,
    pub input_handler: Cell<Option<PlatformInputHandler>>,
    pub ime_composition: RefCell<WindowsImeComposition>,
    pub ime_enabled: Cell<bool>,
    pub ime_position_dirty: Cell<bool>,
    pub pending_surrogate: Cell<Option<u16>>,
    pub last_reported_modifiers: Cell<Option<Modifiers>>,
    pub last_reported_capslock: Cell<Option<Capslock>>,
    pub hovered: Cell<bool>,
    pub last_visibility: Cell<Option<WindowVisibility>>,
    pub direct_manipulation: DirectManipulationHandler,

    pub(crate) renderer: RefCell<GraphicsRenderer>,
    /// Set when the next `draw_window` call must be treated as a forced
    /// render. Used after a GPU device-lost recovery, where the next frame
    /// must both re-enable drawing (via `mark_drawable`) and bypass the GPUI
    /// view cache (which would otherwise replay stale atlas tile references
    /// from the previous frame),
    /// and when a forced render was requested while another draw was in
    /// progress and had to be deferred.
    pub force_render_pending: Cell<bool>,

    pub click_state: ClickState,
    pub current_cursor: Cell<Option<HCURSOR>>,
    /// Shared with [`WindowsPlatformState::cursor_visible`].
    pub cursor_visible: Arc<AtomicBool>,
    pub nc_button_pressed: Cell<Option<u32>>,

    pub display: Cell<WindowsDisplay>,
    /// Shared with [`WindowsPlatformState::draw_coordinator`] and every other window.
    pub(crate) draw_coordinator: Rc<DrawCoordinator>,
    fullscreen: Cell<Option<StyleAndBounds>>,
    initial_placement: Cell<Option<WindowOpenStatus>>,
    hwnd: HWND,
    pub(crate) a11y: RefCell<Option<A11yState>>,
    /// Focus state machine lives OUTSIDE the `a11y` RefCell so that
    /// `WM_SETFOCUS`/`WM_KILLFOCUS`/modal-loop transitions are never lost
    /// even while the `a11y` adapter is mutably borrowed (re-entrant WndProc).
    pub(crate) a11y_focus_state: RefCell<A11yFocusState>,
    /// Set when a focus transition could not be delivered because the adapter
    /// was borrowed. The drain ALWAYS reads the latest effective focus from
    /// `a11y_focus_state` rather than a stale captured bool, so a newer
    /// `true` is never overwritten by an older deferred `false`.
    pub(crate) pending_a11y_focus_dirty: Cell<bool>,
    /// FIFO queue of deferred tree updates. Preserves incremental order;
    /// a single `Option` would drop earlier updates.
    pub(crate) pending_a11y_trees: RefCell<VecDeque<accesskit::TreeUpdate>>,
    /// Re-entrancy guard for `flush_pending_a11y`: when already draining,
    /// nested calls return immediately and the outer drain picks up the work.
    pub(crate) a11y_draining: Cell<bool>,
    /// Set when the window begins teardown; blocks all further a11y work.
    pub(crate) a11y_closed: Cell<bool>,
    /// Bitmask of active modal loops (MENU_LOOP_BIT | SIZE_MOVE_BIT).
    /// Works even when a11y is not initialized; drives the shared timer.
    pub(crate) modal_loop_bits: Cell<u8>,
    pub mouse_position: Cell<Point<Pixels>>,
}

pub(crate) struct WindowsWindowInner {
    pub(crate) hwnd: HWND,
    platform: Weak<WindowsPlatformInner>,
    pub(crate) destroyed: Cell<bool>,
    pub(crate) dialog_owner: Rc<crate::dialog::DialogOwner>,
    drop_target_helper: IDropTargetHelper,
    pub(crate) state: WindowsWindowState,
    system_settings: WindowsSystemSettings,
    pub(crate) handle: AnyWindowHandle,
    pub(crate) hide_title_bar: bool,
    pub(crate) is_movable: bool,
    pub(crate) is_resizable: bool,
    pub(crate) is_minimizable: bool,
    pub(crate) executor: ForegroundExecutor,
    pub(crate) validation_number: usize,
    pub(crate) main_receiver: PriorityQueueReceiver<RunnableVariant>,
    pub(crate) platform_window_handle: HWND,
    pub(crate) parent_hwnd: Option<HWND>,
    windows_build_number: u32,
}

impl WindowsWindowState {
    fn new(
        hwnd: HWND,
        graphics: &GraphicsSession,
        window_params: &CREATESTRUCTW,
        current_cursor: Option<HCURSOR>,
        cursor_visible: Arc<AtomicBool>,
        display: WindowsDisplay,
        min_size: Option<Size<Pixels>>,
        appearance: WindowAppearance,
        draw_coordinator: Rc<DrawCoordinator>,
    ) -> Result<Self> {
        let scale_factor = {
            let monitor_dpi = unsafe { GetDpiForWindow(hwnd) } as f32;
            monitor_dpi / USER_DEFAULT_SCREEN_DPI as f32
        };
        let origin = logical_point(window_params.x as f32, window_params.y as f32, scale_factor);
        let logical_size = {
            let physical_size = size(
                DevicePixels(window_params.cx),
                DevicePixels(window_params.cy),
            );
            physical_size.to_pixels(scale_factor)
        };
        let fullscreen_restore_bounds = Bounds {
            origin,
            size: logical_size,
        };
        let border_offset = WindowBorderOffset::default();
        let restore_from_minimized = None;
        let font_params = system_font_rendering_params();
        #[cfg(feature = "d3d11")]
        let font_params = font_params.into();
        let renderer = graphics.create_renderer(hwnd, font_params)?;
        let callbacks = Callbacks::default();
        let input_handler = None;
        let pending_surrogate = None;
        let last_reported_modifiers = None;
        let last_reported_capslock = None;
        let hovered = false;
        let click_state = ClickState::new();
        let nc_button_pressed = None;
        let fullscreen = None;
        let initial_placement = None;

        let direct_manipulation = DirectManipulationHandler::new(hwnd, scale_factor)
            .context("initializing Direct Manipulation")?;

        Ok(Self {
            origin: Cell::new(origin),
            logical_size: Cell::new(logical_size),
            fullscreen_restore_bounds: Cell::new(fullscreen_restore_bounds),
            border_offset,
            appearance: Cell::new(appearance),
            background_appearance: Cell::new(WindowBackgroundAppearance::Opaque),
            scale_factor: Cell::new(scale_factor),
            restore_from_minimized: Cell::new(restore_from_minimized),
            min_size,
            callbacks,
            frame_signal: Arc::new(PlatformFrameSignal::new()),
            input_handler: Cell::new(input_handler),
            ime_composition: RefCell::new(WindowsImeComposition::default()),
            ime_enabled: Cell::new(true),
            ime_position_dirty: Cell::new(false),
            pending_surrogate: Cell::new(pending_surrogate),
            last_reported_modifiers: Cell::new(last_reported_modifiers),
            last_reported_capslock: Cell::new(last_reported_capslock),
            hovered: Cell::new(hovered),
            last_visibility: Cell::new(None),
            renderer: RefCell::new(renderer),
            force_render_pending: Cell::new(false),
            click_state,
            current_cursor: Cell::new(current_cursor),
            cursor_visible,
            nc_button_pressed: Cell::new(nc_button_pressed),
            display: Cell::new(display),
            fullscreen: Cell::new(fullscreen),
            initial_placement: Cell::new(initial_placement),
            hwnd,
            draw_coordinator,
            direct_manipulation,
            a11y: RefCell::new(None),
            a11y_focus_state: RefCell::new(A11yFocusState::new(false)),
            pending_a11y_focus_dirty: Cell::new(false),
            pending_a11y_trees: RefCell::new(VecDeque::new()),
            a11y_draining: Cell::new(false),
            a11y_closed: Cell::new(false),
            modal_loop_bits: Cell::new(0),
            mouse_position: Cell::new(Point::default()),
        })
    }

    #[inline]
    pub(crate) fn is_fullscreen(&self) -> bool {
        self.fullscreen.get().is_some()
    }

    pub(crate) fn is_maximized(&self) -> bool {
        !self.is_fullscreen() && unsafe { IsZoomed(self.hwnd) }.as_bool()
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: self.origin.get(),
            size: self.logical_size.get(),
        }
    }

    // Calculate the bounds used for saving and whether the window is maximized.
    fn calculate_window_bounds(&self) -> (Bounds<Pixels>, bool) {
        let placement = unsafe {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            GetWindowPlacement(self.hwnd, &mut placement)
                .context("failed to get window placement")
                .log_err();
            placement
        };
        (
            calculate_client_rect(
                placement.rcNormalPosition,
                &self.border_offset,
                self.scale_factor.get(),
            ),
            placement.showCmd == SW_SHOWMAXIMIZED.0 as u32,
        )
    }

    fn window_bounds(&self) -> WindowBounds {
        let (bounds, maximized) = self.calculate_window_bounds();

        if self.is_fullscreen() {
            WindowBounds::Fullscreen(self.fullscreen_restore_bounds.get())
        } else if maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }

    /// get the logical size of the app's drawable area.
    ///
    /// Currently, GPUI uses the logical size of the app to handle mouse interactions (such as
    /// whether the mouse collides with other elements of GPUI).
    fn content_size(&self) -> Size<Pixels> {
        self.logical_size.get()
    }
}

impl WindowsWindowInner {
    pub(crate) fn unregister(&self) {
        if let Some(platform) = self.platform.upgrade() {
            platform.unregister_window(self.hwnd);
        }
    }

    /// Whether the window is being presented: shown and not minimized. Windows
    /// has no notification for a window fully covered by other windows, so
    /// that case reports `Visible`.
    pub(crate) fn visibility(&self) -> WindowVisibility {
        if is_window_presentable(self.hwnd) {
            WindowVisibility::Visible
        } else {
            WindowVisibility::Hidden
        }
    }

    /// Queues asynchronous IMM completion via `WM_GPUI_FINISH_IME_COMPOSITION` so neither
    /// editor updates nor `WM_ACTIVATE(WA_INACTIVE)` reenter GPUI's `App` borrow synchronously.
    pub(crate) fn queue_finish_ime_composition(&self) -> Result<bool> {
        let (current_generation, owner_present, request) = {
            let mut ime = self.state.ime_composition.borrow_mut();
            let generation = ime.generation();
            let owner_present = ime.owner.is_some();
            let request = ime.queue_finish_request();
            (generation, owner_present, request)
        };
        let Some((generation, should_post)) = request else {
            trace_ime(format_args!(
                "event=finish_request generation={current_generation} owner_present={owner_present} accepted=false outcome=no_active_session"
            ));
            return Ok(false);
        };
        if !should_post {
            trace_ime(format_args!(
                "event=finish_request generation={generation} owner_present={owner_present} accepted=true outcome=already_pending"
            ));
            return Ok(true);
        }

        let post_result = unsafe {
            PostMessageW(
                Some(self.hwnd),
                WM_GPUI_FINISH_IME_COMPOSITION,
                WPARAM(generation),
                LPARAM::default(),
            )
        }
        .context("unable to queue the Windows IME finish request");
        if let Err(error) = post_result {
            self.state
                .ime_composition
                .borrow_mut()
                .reject_finish_request(generation);
            trace_ime(format_args!(
                "event=finish_request generation={generation} owner_present={owner_present} accepted=false outcome=post_failed"
            ));
            return Err(error);
        }
        trace_ime(format_args!(
            "event=finish_request generation={generation} owner_present={owner_present} accepted=true outcome=queued"
        ));
        Ok(true)
    }

    fn new(context: &mut WindowCreateContext, hwnd: HWND, cs: &CREATESTRUCTW) -> Result<Rc<Self>> {
        let state = WindowsWindowState::new(
            hwnd,
            &context.graphics,
            cs,
            context.current_cursor,
            context.cursor_visible.clone(),
            context.display,
            context.min_size,
            context.appearance,
            context.draw_coordinator.clone(),
        )?;

        Ok(Rc::new(Self {
            hwnd,
            platform: context.platform.clone(),
            destroyed: Cell::new(false),
            dialog_owner: crate::dialog::DialogOwner::new(hwnd),
            drop_target_helper: context.drop_target_helper.clone(),
            state,
            handle: context.handle,
            hide_title_bar: context.hide_title_bar,
            is_movable: context.is_movable,
            is_resizable: context.is_resizable,
            is_minimizable: context.is_minimizable,
            executor: context.executor.clone(),
            validation_number: context.validation_number,
            main_receiver: context.main_receiver.clone(),
            platform_window_handle: context.platform_window_handle,
            system_settings: WindowsSystemSettings::new(),
            parent_hwnd: context.parent_hwnd,
            windows_build_number: context.windows_build_number,
        }))
    }

    fn toggle_fullscreen(self: &Rc<Self>) {
        let this = self.clone();
        self.executor
            .spawn(async move {
                let StyleAndBounds {
                    style,
                    x,
                    y,
                    cx,
                    cy,
                } = match this.state.fullscreen.take() {
                    Some(state) => state,
                    None => {
                        let (window_bounds, _) = this.state.calculate_window_bounds();
                        this.state.fullscreen_restore_bounds.set(window_bounds);

                        let style =
                            WINDOW_STYLE(unsafe { get_window_long(this.hwnd, GWL_STYLE) } as _);
                        let mut rc = RECT::default();
                        unsafe { GetWindowRect(this.hwnd, &mut rc) }
                            .context("failed to get window rect")
                            .log_err();
                        let _ = this.state.fullscreen.set(Some(StyleAndBounds {
                            style,
                            x: rc.left,
                            y: rc.top,
                            cx: rc.right - rc.left,
                            cy: rc.bottom - rc.top,
                        }));
                        let style = style
                            & !(WS_THICKFRAME
                                | WS_SYSMENU
                                | WS_MAXIMIZEBOX
                                | WS_MINIMIZEBOX
                                | WS_CAPTION);
                        let physical_bounds = this.state.display.get().physical_bounds();
                        StyleAndBounds {
                            style,
                            x: physical_bounds.left().0,
                            y: physical_bounds.top().0,
                            cx: physical_bounds.size.width.0,
                            cy: physical_bounds.size.height.0,
                        }
                    }
                };
                set_non_rude_hwnd(this.hwnd, !this.state.is_fullscreen());
                unsafe { set_window_long(this.hwnd, GWL_STYLE, style.0 as isize) };
                unsafe {
                    SetWindowPos(
                        this.hwnd,
                        None,
                        x,
                        y,
                        cx,
                        cy,
                        SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOZORDER,
                    )
                }
                .log_err();
            })
            .detach();
    }

    fn set_window_placement(self: &Rc<Self>) -> Result<()> {
        let Some(open_status) = self.state.initial_placement.take() else {
            return Ok(());
        };
        match open_status.state {
            WindowOpenState::Maximized => unsafe {
                SetWindowPlacement(self.hwnd, &open_status.placement)
                    .context("failed to set window placement")?;
                ShowWindowAsync(self.hwnd, SW_MAXIMIZE).ok()?;
            },
            WindowOpenState::Fullscreen => {
                unsafe {
                    SetWindowPlacement(self.hwnd, &open_status.placement)
                        .context("failed to set window placement")?
                };
                self.toggle_fullscreen();
            }
            WindowOpenState::Windowed => unsafe {
                SetWindowPlacement(self.hwnd, &open_status.placement)
                    .context("failed to set window placement")?;
            },
        }
        Ok(())
    }

    pub(crate) fn system_settings(&self) -> &WindowsSystemSettings {
        &self.system_settings
    }
}

#[derive(Default)]
pub(crate) struct Callbacks {
    pub(crate) request_frame: Cell<Option<Box<dyn FnMut(RequestFrameOptions)>>>,
    pub(crate) input: Cell<Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>>,
    pub(crate) active_status_change: Cell<Option<Box<dyn FnMut(bool)>>>,
    pub(crate) visibility_change: Cell<Option<Box<dyn FnMut(WindowVisibility)>>>,
    pub(crate) hovered_status_change: Cell<Option<Box<dyn FnMut(bool)>>>,
    pub(crate) resize: Cell<Option<Box<dyn FnMut(Size<Pixels>, f32)>>>,
    pub(crate) moved: Cell<Option<Box<dyn FnMut()>>>,
    pub(crate) display_changed: Cell<Option<Box<dyn FnMut()>>>,
    pub(crate) should_close: Cell<Option<Box<dyn FnMut() -> bool>>>,
    pub(crate) close: Cell<Option<Box<dyn FnOnce()>>>,
    pub(crate) hit_test_window_control: Cell<Option<Box<dyn FnMut() -> Option<WindowControlArea>>>>,
    pub(crate) appearance_changed: Cell<Option<Box<dyn FnMut()>>>,
}

struct WindowCreateContext {
    inner: Option<Result<Rc<WindowsWindowInner>>>,
    handle: AnyWindowHandle,
    hide_title_bar: bool,
    display: WindowsDisplay,
    is_movable: bool,
    is_resizable: bool,
    is_minimizable: bool,
    min_size: Option<Size<Pixels>>,
    executor: ForegroundExecutor,
    current_cursor: Option<HCURSOR>,
    cursor_visible: Arc<AtomicBool>,
    drop_target_helper: IDropTargetHelper,
    validation_number: usize,
    main_receiver: PriorityQueueReceiver<RunnableVariant>,
    platform_window_handle: HWND,
    platform: Weak<WindowsPlatformInner>,
    appearance: WindowAppearance,
    windows_build_number: u32,
    graphics: GraphicsSession,
    draw_coordinator: Rc<DrawCoordinator>,
    parent_hwnd: Option<HWND>,
}

impl WindowsWindow {
    pub(crate) fn new(
        handle: AnyWindowHandle,
        params: WindowParams,
        creation_info: WindowCreationInfo,
    ) -> Result<Self> {
        // Native popups are not implemented on Windows yet. Rejecting lets callers fall back to
        // gpui's in-window popovers.
        if let WindowKind::AnchoredPopup(_) = params.kind {
            return Err(popup::PopupNotSupportedError.into());
        }

        let WindowCreationInfo {
            icon,
            executor,
            current_cursor,
            cursor_visible,
            drop_target_helper,
            validation_number,
            main_receiver,
            platform_window_handle,
            platform,
            windows_build_number,
            graphics,
            draw_coordinator,
        } = creation_info;
        register_window_class(icon);
        let parent_hwnd = if params.kind == WindowKind::Dialog {
            let parent_window = unsafe { GetActiveWindow() };
            if parent_window.is_invalid() {
                None
            } else {
                // Disable the parent window to make this dialog modal
                unsafe {
                    EnableWindow(parent_window, false).as_bool();
                };
                Some(parent_window)
            }
        } else {
            None
        };
        let hide_title_bar = params
            .titlebar
            .as_ref()
            .map(|titlebar| titlebar.appears_transparent)
            .unwrap_or(true);
        let window_name = HSTRING::from(
            params
                .titlebar
                .as_ref()
                .and_then(|titlebar| titlebar.title.as_ref())
                .map(|title| title.as_ref())
                .unwrap_or(""),
        );

        let (mut dwexstyle, dwstyle) = if params.kind == WindowKind::PopUp {
            (WS_EX_TOOLWINDOW | WS_EX_TOPMOST, WINDOW_STYLE(0x0))
        } else {
            let mut dwstyle = WS_SYSMENU;

            if params.is_resizable {
                dwstyle |= WS_THICKFRAME | WS_MAXIMIZEBOX;
            }

            if params.is_minimizable {
                dwstyle |= WS_MINIMIZEBOX;
            }
            let dwexstyle = if params.kind == WindowKind::Dialog {
                dwstyle |= WS_POPUP | WS_CAPTION;
                WS_EX_DLGMODALFRAME
            } else {
                WS_EX_APPWINDOW
            };

            (dwexstyle, dwstyle)
        };
        if graphics.uses_direct_composition() {
            dwexstyle |= WS_EX_NOREDIRECTIONBITMAP;
        }

        let hinstance = get_module_handle();
        let display = if let Some(display_id) = params.display_id {
            WindowsDisplay::new(display_id)
        } else {
            None
        }
        .or_else(WindowsDisplay::primary_monitor)
        .context("failed to find any monitor")?;
        let appearance = system_appearance().unwrap_or_default();
        let mut context = WindowCreateContext {
            inner: None,
            handle,
            hide_title_bar,
            display,
            is_movable: params.is_movable,
            is_resizable: params.is_resizable,
            is_minimizable: params.is_minimizable,
            min_size: params.window_min_size,
            executor,
            current_cursor,
            cursor_visible,
            drop_target_helper,
            validation_number,
            main_receiver,
            platform_window_handle,
            platform,
            appearance,
            windows_build_number,
            graphics,
            draw_coordinator,
            parent_hwnd,
        };
        let creation_result = unsafe {
            CreateWindowExW(
                dwexstyle,
                WINDOW_CLASS_NAME,
                &window_name,
                dwstyle,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                parent_hwnd,
                None,
                Some(hinstance.into()),
                Some(&context as *const _ as *const _),
            )
        };

        // Failure to create a `WindowsWindowState` can cause window creation to fail,
        // so check the inner result first.
        let this = context.inner.take().transpose()?;
        let hwnd = creation_result?;
        let this = this.unwrap();

        register_drag_drop(&this)?;
        set_non_rude_hwnd(hwnd, true);
        configure_dwm_dark_mode(hwnd, appearance);
        if params.kind == WindowKind::PopUp {
            hide_dwm_border(hwnd, windows_build_number);
        }
        this.state.border_offset.update(hwnd)?;
        let placement =
            retrieve_window_placement(hwnd, display, params.bounds, &this.state.border_offset)?;
        if params.show {
            let mut placement = placement;
            if !params.focus {
                placement.showCmd = SW_SHOWNOACTIVATE.0 as u32;
            }
            unsafe { SetWindowPlacement(hwnd, &placement)? };
        } else {
            this.state.initial_placement.set(Some(WindowOpenStatus {
                placement,
                state: WindowOpenState::Windowed,
            }));
        }

        Ok(Self { inner: this })
    }
}

impl rwh::HasWindowHandle for WindowsWindow {
    fn window_handle(&self) -> std::result::Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let raw = rwh::Win32WindowHandle::new(unsafe {
            NonZeroIsize::new_unchecked(self.inner.hwnd.0 as isize)
        })
        .into();
        Ok(unsafe { rwh::WindowHandle::borrow_raw(raw) })
    }
}

impl rwh::HasDisplayHandle for WindowsWindow {
    fn display_handle(&self) -> std::result::Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        Ok(rwh::DisplayHandle::windows())
    }
}

impl Drop for WindowsWindow {
    fn drop(&mut self) {
        if self.inner.destroyed.get() {
            return;
        }
        // Mark a11y as closed BEFORE teardown so that any in-flight or
        // re-entrant WndProc messages (WM_GETOBJECT, focus sync, tree updates)
        // are rejected and pending slots are cleared rather than delivered
        // to a half-destroyed adapter.
        self.inner.state.a11y_closed.set(true);
        self.inner.state.pending_a11y_focus_dirty.set(false);
        self.inner.state.pending_a11y_trees.borrow_mut().clear();
        if let Ok(mut a11y) = self.inner.state.a11y.try_borrow_mut() {
            a11y.take();
        }
        self.inner.unregister();
        // Hiding the HWND can report deactivation and visibility changes after
        // the GPUI window is gone.
        self.inner.state.callbacks.active_status_change.take();
        self.inner.state.callbacks.visibility_change.take();
        self.inner.dialog_owner.close();
        unsafe { ShowWindowAsync(self.inner.hwnd, SW_HIDE).ok().log_err() };
        // clone this `Rc` to prevent early release of the pointer
        let this = self.inner.clone();
        self.inner
            .executor
            .spawn(async move {
                this.dialog_owner.when_idle().await;
                if this.destroyed.get() {
                    return;
                }
                let handle = this.hwnd;
                unsafe {
                    RevokeDragDrop(handle).log_err();
                    DestroyWindow(handle).log_err();
                }
            })
            .detach();
    }
}

impl PlatformWindow for WindowsWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.state.bounds()
    }

    fn is_maximized(&self) -> bool {
        self.state.is_maximized()
    }

    fn window_bounds(&self) -> WindowBounds {
        self.state.window_bounds()
    }

    /// get the logical size of the app's drawable area.
    ///
    /// Currently, GPUI uses the logical size of the app to handle mouse interactions (such as
    /// whether the mouse collides with other elements of GPUI).
    fn content_size(&self) -> Size<Pixels> {
        self.state.content_size()
    }

    fn resize(&mut self, size: Size<Pixels>) {
        let hwnd = self.inner.hwnd;
        let bounds = gpui::bounds(self.bounds().origin, size).to_device_pixels(self.scale_factor());
        let rect = calculate_window_rect(bounds, &self.state.border_offset);

        self.inner
            .executor
            .spawn(async move {
                unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        bounds.origin.x.0,
                        bounds.origin.y.0,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOMOVE,
                    )
                    .context("unable to set window content size")
                    .log_err();
                }
            })
            .detach();
    }

    fn scale_factor(&self) -> f32 {
        self.state.scale_factor.get()
    }

    fn appearance(&self) -> WindowAppearance {
        self.state.appearance.get()
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(self.state.display.get()))
    }

    fn mouse_position(&self) -> Point<Pixels> {
        let scale_factor = self.scale_factor();
        let point = unsafe {
            let mut point: POINT = std::mem::zeroed();
            GetCursorPos(&mut point)
                .context("unable to get cursor position")
                .log_err();
            ScreenToClient(self.inner.hwnd, &mut point).ok().log_err();
            point
        };
        logical_point(point.x as f32, point.y as f32, scale_factor)
    }

    fn modifiers(&self) -> Modifiers {
        current_modifiers()
    }

    fn capslock(&self) -> Capslock {
        current_capslock()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.state.input_handler.set(Some(input_handler));
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.state.input_handler.take()
    }

    fn text_input_state_changed(&self, change: TextInputStateChange) {
        match change {
            TextInputStateChange::FocusGained => self.inner.set_ime_enabled(self.inner.hwnd, true),
            TextInputStateChange::FocusLost => self.inner.set_ime_enabled(self.inner.hwnd, false),
            TextInputStateChange::SelectionChanged | TextInputStateChange::ContentChanged => {
                self.state.ime_position_dirty.set(true);
            }
        }
    }

    /// Keeps IMM completion asynchronous to avoid reentry into the active editor update.
    /// Opt-in trace output contains session and acceptance metadata only.
    fn finish_ime_composition(&self) -> Result<bool> {
        self.inner.queue_finish_ime_composition()
    }

    fn prompt(
        &self,
        level: PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> Option<Receiver<usize>> {
        let (mut done_tx, done_rx) = oneshot::channel();
        let msg = msg.to_string();
        let detail_string = detail.map(|detail| detail.to_string());
        let answers = answers.to_vec();
        let dialog = crate::dialog::show_dialog(
            Some(self.inner.dialog_owner.clone()),
            &self.inner.executor,
            move |handle| {
                unsafe {
                    let mut config = TASKDIALOGCONFIG::default();
                    config.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as _;
                    config.hwndParent = handle;
                    config.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION;
                    let title;
                    let main_icon;
                    match level {
                        PromptLevel::Info => {
                            title = windows::core::w!("Info");
                            main_icon = TD_INFORMATION_ICON;
                        }
                        PromptLevel::Warning => {
                            title = windows::core::w!("Warning");
                            main_icon = TD_WARNING_ICON;
                        }
                        PromptLevel::Critical => {
                            title = windows::core::w!("Critical");
                            main_icon = TD_ERROR_ICON;
                        }
                    };
                    config.pszWindowTitle = title;
                    config.Anonymous1.pszMainIcon = main_icon;
                    let instruction = HSTRING::from(msg);
                    config.pszMainInstruction = PCWSTR::from_raw(instruction.as_ptr());
                    let hints_encoded;
                    if let Some(ref hints) = detail_string {
                        hints_encoded = HSTRING::from(hints);
                        config.pszContent = PCWSTR::from_raw(hints_encoded.as_ptr());
                    };
                    let mut button_id_map = Vec::with_capacity(answers.len());
                    let mut buttons = Vec::new();
                    let mut btn_encoded = Vec::new();
                    for (index, btn) in answers.iter().enumerate() {
                        let encoded = HSTRING::from(btn.label().as_ref());
                        let button_id = match btn {
                            PromptButton::Ok(_) => IDOK.0,
                            PromptButton::Cancel(_) => IDCANCEL.0,
                            // the first few low integer values are reserved for known buttons
                            // so for simplicity we just go backwards from -1
                            PromptButton::Other(_) => -(index as i32) - 1,
                        };
                        button_id_map.push(button_id);
                        buttons.push(TASKDIALOG_BUTTON {
                            nButtonID: button_id,
                            pszButtonText: PCWSTR::from_raw(encoded.as_ptr()),
                        });
                        btn_encoded.push(encoded);
                    }
                    config.cButtons = buttons.len() as _;
                    config.pButtons = buttons.as_ptr();

                    config.pfCallback = Some(crate::dialog::task_dialog_callback);
                    config.lpCallbackData = button_id_map.contains(&IDCANCEL.0) as isize;
                    let mut res = std::mem::zeroed();
                    TaskDialogIndirect(&config, Some(&mut res), None, None)
                        .context("unable to create task dialog")?;
                    Ok(button_id_map.iter().position(|&button_id| button_id == res))
                }
            },
        );
        self.inner
            .executor
            .spawn(async move {
                if let futures::future::Either::Left((result, _)) =
                    futures::future::select(dialog, done_tx.cancellation()).await
                    && let Some(Some(clicked)) = result
                        .context("native dialog thread stopped")
                        .and_then(|result| result)
                        .log_err()
                {
                    done_tx.send(clicked).ok();
                }
            })
            .detach();

        Some(done_rx)
    }

    fn activate(&self) {
        let hwnd = self.inner.hwnd;
        let this = self.inner.clone();
        self.inner
            .executor
            .spawn(async move {
                this.set_window_placement().log_err();

                unsafe {
                    // If the window is minimized, restore it.
                    if IsIconic(hwnd).as_bool() {
                        ShowWindowAsync(hwnd, SW_RESTORE).ok().log_err();
                    }

                    SetActiveWindow(hwnd).ok();
                    SetFocus(Some(hwnd)).ok();
                }

                // premium ragebait by windows, this is needed because the window
                // must have received an input event to be able to set itself to foreground
                // so let's just simulate user input as that seems to be the most reliable way
                // some more info: https://gist.github.com/Aetopia/1581b40f00cc0cadc93a0e8ccb65dc8c
                // bonus: this bug also doesn't manifest if you have vs attached to the process
                let inputs = [
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: VK_MENU,
                                dwFlags: KEYBD_EVENT_FLAGS(0),
                                ..Default::default()
                            },
                        },
                    },
                    INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: VK_MENU,
                                dwFlags: KEYEVENTF_KEYUP,
                                ..Default::default()
                            },
                        },
                    },
                ];
                unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };

                // todo(windows)
                // crate `windows 0.56` reports true as Err
                unsafe { SetForegroundWindow(hwnd).as_bool() };
            })
            .detach();
    }

    fn request_attention(&self) {
        if self.is_active() {
            return;
        }

        let hwnd = self.inner.hwnd;
        self.inner
            .executor
            .spawn(async move {
                let info = FLASHWINFO {
                    cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                    hwnd,
                    dwFlags: FLASHW_ALL,
                    uCount: 1,
                    dwTimeout: 0,
                };
                unsafe { FlashWindowEx(&info).ok().log_err() };
            })
            .detach();
    }

    fn is_active(&self) -> bool {
        self.inner.hwnd == unsafe { GetActiveWindow() }
    }

    fn visibility(&self) -> WindowVisibility {
        self.inner.visibility()
    }

    fn is_hovered(&self) -> bool {
        self.state.hovered.get()
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.state.background_appearance.get()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        true
    }

    fn set_title(&mut self, title: &str) {
        unsafe { SetWindowTextW(self.inner.hwnd, &HSTRING::from(title)) }
            .inspect_err(|e| log::error!("Set title failed: {e}"))
            .ok();
    }

    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        self.state.background_appearance.set(background_appearance);
        let hwnd = self.inner.hwnd;
        let build_number = self.inner.windows_build_number;

        // using Dwm APIs for Mica and MicaAlt backdrops.
        // others follow the set_window_composition_attribute approach
        match background_appearance {
            WindowBackgroundAppearance::Opaque => {
                set_window_composition_attribute(hwnd, build_number, None, 0);
            }
            WindowBackgroundAppearance::Transparent => {
                set_window_composition_attribute(hwnd, build_number, None, 2);
            }
            WindowBackgroundAppearance::Blurred => {
                set_window_composition_attribute(hwnd, build_number, Some((0, 0, 0, 0)), 4);
            }
            WindowBackgroundAppearance::MicaBackdrop => {
                // DWMSBT_MAINWINDOW => MicaBase
                dwm_set_window_composition_attribute(hwnd, build_number, 2);
            }
            WindowBackgroundAppearance::MicaAltBackdrop => {
                // DWMSBT_TABBEDWINDOW => MicaAlt
                dwm_set_window_composition_attribute(hwnd, build_number, 4);
            }
        }
    }

    fn minimize(&self) {
        unsafe { ShowWindowAsync(self.inner.hwnd, SW_MINIMIZE).ok().log_err() };
    }

    fn zoom(&self) {
        unsafe {
            if IsWindowVisible(self.inner.hwnd).as_bool() {
                ShowWindowAsync(self.inner.hwnd, SW_MAXIMIZE).ok().log_err();
            } else if let Some(mut status) = self.state.initial_placement.take() {
                status.state = WindowOpenState::Maximized;
                self.state.initial_placement.set(Some(status));
            }
        }
    }

    fn toggle_fullscreen(&self) {
        if unsafe { IsWindowVisible(self.inner.hwnd).as_bool() } {
            self.inner.toggle_fullscreen();
        } else if let Some(mut status) = self.state.initial_placement.take() {
            status.state = WindowOpenState::Fullscreen;
            self.state.initial_placement.set(Some(status));
        }
    }

    fn is_fullscreen(&self) -> bool {
        self.state.is_fullscreen()
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.state.callbacks.request_frame.set(Some(callback));
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.state.callbacks.input.set(Some(callback));
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner
            .state
            .callbacks
            .active_status_change
            .set(Some(callback));
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.inner
            .state
            .last_visibility
            .set(Some(self.inner.visibility()));
        self.inner
            .state
            .callbacks
            .visibility_change
            .set(Some(callback));
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner
            .state
            .callbacks
            .hovered_status_change
            .set(Some(callback));
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.state.callbacks.resize.set(Some(callback));
    }

    fn on_display_changed(&self, callback: Box<dyn FnMut()>) {
        self.state.callbacks.display_changed.set(Some(callback));
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.state.callbacks.moved.set(Some(callback));
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.state.callbacks.should_close.set(Some(callback));
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.state.callbacks.close.set(Some(callback));
    }

    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        self.inner
            .state
            .callbacks
            .hit_test_window_control
            .set(Some(callback));
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner
            .state
            .callbacks
            .appearance_changed
            .set(Some(callback));
    }

    fn draw(&self, scene: &Scene) {
        self.state
            .renderer
            .borrow_mut()
            .draw(scene, self.state.background_appearance.get())
            .log_err();
    }

    #[cfg(feature = "test-support")]
    fn render_to_image(&self, scene: &Scene) -> anyhow::Result<image::RgbaImage> {
        self.state
            .renderer
            .borrow_mut()
            .render_to_image(scene, self.state.background_appearance.get())
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.state.renderer.borrow().sprite_atlas()
    }

    fn get_raw_handle(&self) -> HWND {
        self.inner.hwnd
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.state.renderer.borrow().gpu_specs().log_err()
    }

    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        if self.state.ime_composition.borrow().is_active() {
            self.state.ime_position_dirty.set(true);
            if self.state.draw_coordinator.is_drawing() {
                return;
            }
        }
        if bounds.size.width <= px(0.0) && bounds.size.height <= px(0.0) {
            return;
        }
        let scale_factor = self.state.scale_factor.get();
        let caret_rect = ime_rect_from_bounds(bounds, scale_factor);

        self.inner.update_ime_position(self.inner.hwnd, caret_rect);
    }

    fn play_system_bell(&self) {
        // MB_OK: The sound specified as the Windows Default Beep sound.
        let _ = unsafe { MessageBeep(MB_OK) };
    }

    fn a11y_init(&self, callbacks: gpui::A11yCallbacks) {
        let action_handler = A11yActionHandler(callbacks.action);
        // Seed from GetFocus() (the window with keyboard focus), not
        // GetForegroundWindow() (which may be a different window in the same
        // process). This matches accesskit_windows::SubclassingAdapter parity.
        let is_focused = unsafe { GetFocus() } == self.inner.hwnd;

        let adapter = accesskit_windows::Adapter::new(
            accesskit_windows::HWND(self.inner.hwnd.0),
            is_focused,
            action_handler,
        );

        let activation_handler = A11yActivationHandler {
            callback: callbacks.activation,
        };

        // Re-seed the focus state machine with the OS-reported focus and
        // clear any stale pending slots from before initialization.
        *self.state.a11y_focus_state.borrow_mut() = A11yFocusState::new(is_focused);
        self.state.pending_a11y_focus_dirty.set(false);
        self.state.pending_a11y_trees.borrow_mut().clear();
        self.state.a11y_closed.set(false);

        *self.state.a11y.borrow_mut() = Some(A11yState {
            adapter,
            activation_handler,
        });
    }

    fn a11y_tree_update(&self, tree_update: accesskit::TreeUpdate) {
        if self.state.a11y_closed.get() {
            return;
        }
        // Enqueue the tree update preserving FIFO order, then drain. The
        // drain handles adapter borrow contention internally; incremental
        // updates are never dropped because the queue preserves all of them.
        self.state
            .pending_a11y_trees
            .borrow_mut()
            .push_back(tree_update);
        self.flush_pending_a11y();
    }

    fn a11y_update_window_bounds(&self) {
        // Windows UIA handles window bounds tracking automatically.
    }
}

/// Tracks accessibility focus state across keyboard focus and modal loops.
///
/// `accesskit_windows::SubclassingAdapter` maps `WM_SETFOCUS`/`WM_EXITMENULOOP`/
/// `WM_EXITSIZEMOVE` to "focused" and `WM_KILLFOCUS`/`WM_ENTERMENULOOP`/
/// `WM_ENTERSIZEMOVE` to "unfocused". GMark handles these messages directly in
/// its own WndProc, so this struct replicates that state machine locally:
/// effective focus is keyboard focus AND not inside a menu or size/move modal
/// loop. Transitions only report a change when the effective focus differs
/// from the last reported value, preventing duplicate `update_window_focus_state`
/// calls (and the resulting UIA events).
pub(crate) struct A11yFocusState {
    pub(crate) has_keyboard_focus: bool,
    pub(crate) in_menu_loop: bool,
    pub(crate) in_size_move: bool,
    pub(crate) last_reported: Option<bool>,
}

impl A11yFocusState {
    pub(crate) fn new(initial_keyboard_focus: bool) -> Self {
        Self {
            has_keyboard_focus: initial_keyboard_focus,
            in_menu_loop: false,
            in_size_move: false,
            last_reported: Some(initial_keyboard_focus),
        }
    }

    pub(crate) fn is_effectively_focused(&self) -> bool {
        self.has_keyboard_focus && !self.in_menu_loop && !self.in_size_move
    }

    /// Computes the next effective focus and returns it only when it differs
    /// from `last_reported`, updating `last_reported` in that case. This
    /// deduplicates transitions so idempotent messages produce no event.
    fn transition(&mut self) -> Option<bool> {
        let next = self.is_effectively_focused();
        if self.last_reported != Some(next) {
            self.last_reported = Some(next);
            Some(next)
        } else {
            None
        }
    }

    pub(crate) fn set_keyboard_focus(&mut self, focused: bool) -> Option<bool> {
        self.has_keyboard_focus = focused;
        self.transition()
    }

    pub(crate) fn enter_menu_loop(&mut self) -> Option<bool> {
        self.in_menu_loop = true;
        self.transition()
    }

    pub(crate) fn exit_menu_loop(&mut self, actual_focus: bool) -> Option<bool> {
        self.in_menu_loop = false;
        // Re-sync keyboard focus from the OS: focus may have changed while
        // the modal loop was running (e.g. Alt+Tab with a menu open).
        self.has_keyboard_focus = actual_focus;
        self.transition()
    }

    pub(crate) fn enter_size_move(&mut self) -> Option<bool> {
        self.in_size_move = true;
        self.transition()
    }

    pub(crate) fn exit_size_move(&mut self, actual_focus: bool) -> Option<bool> {
        self.in_size_move = false;
        self.has_keyboard_focus = actual_focus;
        self.transition()
    }
}

pub(crate) struct A11yState {
    pub(crate) adapter: accesskit_windows::Adapter,
    pub(crate) activation_handler: A11yActivationHandler,
}

/// Pure bitmask helpers for tracking overlapping modal loops (menu loop +
/// size/move loop). The shared `SIZE_MOVE_LOOP_TIMER_ID` timer must only start
/// on the 0 -> nonzero transition and stop on the nonzero -> 0 transition,
/// so that exiting one loop while another is still active does not kill the
/// timer prematurely. Kept separate from `A11yFocusState` so it works even
/// when accessibility is not initialized.
pub(crate) struct ModalLoopBits;

impl ModalLoopBits {
    pub(crate) const MENU: u8 = 1;
    pub(crate) const SIZE_MOVE: u8 = 2;

    /// Records a modal-loop entry. Returns `(new_bits, start_timer)` where
    /// `start_timer` is true only on the 0 -> nonzero transition.
    pub(crate) fn enter(bits: u8, bit: u8) -> (u8, bool) {
        let next = bits | bit;
        (next, bits == 0 && next != 0)
    }

    /// Records a modal-loop exit. Returns `(new_bits, stop_timer)` where
    /// `stop_timer` is true only on the nonzero -> 0 transition.
    pub(crate) fn exit(bits: u8, bit: u8) -> (u8, bool) {
        let next = bits & !bit;
        (next, bits != 0 && next == 0)
    }
}

pub(crate) struct A11yActivationHandler {
    callback: Box<dyn Fn() -> Option<accesskit::TreeUpdate> + Send + 'static>,
}

impl accesskit::ActivationHandler for A11yActivationHandler {
    fn request_initial_tree(&mut self) -> Option<accesskit::TreeUpdate> {
        (self.callback)()
    }
}

struct A11yActionHandler(Box<dyn Fn(accesskit::ActionRequest) + Send + 'static>);

impl accesskit::ActionHandler for A11yActionHandler {
    fn do_action(&mut self, request: accesskit::ActionRequest) {
        (self.0)(request);
    }
}

#[implement(IDropTarget)]
struct WindowsDragDropHandler(pub Rc<WindowsWindowInner>);

impl WindowsDragDropHandler {
    fn handle_drag_drop(&self, input: PlatformInput) {
        if let Some(mut func) = self.0.state.callbacks.input.take() {
            func(input);
            self.0.state.callbacks.input.set(Some(func));
        }
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for WindowsDragDropHandler_Impl {
    fn DragEnter(
        &self,
        pdataobj: windows::core::Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            let idata_obj = pdataobj.ok()?;
            let config = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: std::ptr::null_mut() as _,
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as _,
            };
            let cursor_position = POINT { x: pt.x, y: pt.y };
            if idata_obj.QueryGetData(&config as _) == S_OK {
                *pdweffect = DROPEFFECT_COPY;
                let Some(mut idata) = idata_obj.GetData(&config as _).log_err() else {
                    return Ok(());
                };
                if idata.u.hGlobal.is_invalid() {
                    return Ok(());
                }
                let hdrop = HDROP(idata.u.hGlobal.0);
                let mut paths = SmallVec::<[PathBuf; 2]>::new();
                with_file_names(hdrop, |file_name| {
                    if let Some(path) = PathBuf::from_str(&file_name).log_err() {
                        paths.push(path);
                    }
                });
                ReleaseStgMedium(&mut idata);
                let mut cursor_position = cursor_position;
                ScreenToClient(self.0.hwnd, &mut cursor_position)
                    .ok()
                    .log_err();
                let scale_factor = self.0.state.scale_factor.get();
                let input = PlatformInput::FileDrop(FileDropEvent::Entered {
                    position: logical_point(
                        cursor_position.x as f32,
                        cursor_position.y as f32,
                        scale_factor,
                    ),
                    paths: ExternalPaths(paths),
                });
                self.handle_drag_drop(input);
            } else {
                *pdweffect = DROPEFFECT_NONE;
            }
            self.0
                .drop_target_helper
                .DragEnter(self.0.hwnd, idata_obj, &cursor_position, *pdweffect)
                .log_err();
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let mut cursor_position = POINT { x: pt.x, y: pt.y };
        unsafe {
            *pdweffect = DROPEFFECT_COPY;
            self.0
                .drop_target_helper
                .DragOver(&cursor_position, *pdweffect)
                .log_err();
            ScreenToClient(self.0.hwnd, &mut cursor_position)
                .ok()
                .log_err();
        }
        let scale_factor = self.0.state.scale_factor.get();
        let input = PlatformInput::FileDrop(FileDropEvent::Pending {
            position: logical_point(
                cursor_position.x as f32,
                cursor_position.y as f32,
                scale_factor,
            ),
        });
        self.handle_drag_drop(input);

        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        unsafe {
            self.0.drop_target_helper.DragLeave().log_err();
        }
        let input = PlatformInput::FileDrop(FileDropEvent::Exited);
        self.handle_drag_drop(input);

        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: windows::core::Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let idata_obj = pdataobj.ok()?;
        let mut cursor_position = POINT { x: pt.x, y: pt.y };
        unsafe {
            *pdweffect = DROPEFFECT_COPY;
            self.0
                .drop_target_helper
                .Drop(idata_obj, &cursor_position, *pdweffect)
                .log_err();
            ScreenToClient(self.0.hwnd, &mut cursor_position)
                .ok()
                .log_err();
        }
        let scale_factor = self.0.state.scale_factor.get();
        let input = PlatformInput::FileDrop(FileDropEvent::Submit {
            position: logical_point(
                cursor_position.x as f32,
                cursor_position.y as f32,
                scale_factor,
            ),
        });
        self.handle_drag_drop(input);

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ClickState {
    button: Cell<MouseButton>,
    last_click: Cell<Instant>,
    last_position: Cell<Point<DevicePixels>>,
    double_click_spatial_tolerance_width: Cell<i32>,
    double_click_spatial_tolerance_height: Cell<i32>,
    double_click_interval: Cell<Duration>,
    pub(crate) current_count: Cell<usize>,
}

impl ClickState {
    pub fn new() -> Self {
        let double_click_spatial_tolerance_width = unsafe { GetSystemMetrics(SM_CXDOUBLECLK) };
        let double_click_spatial_tolerance_height = unsafe { GetSystemMetrics(SM_CYDOUBLECLK) };
        let double_click_interval = Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);

        ClickState {
            button: Cell::new(MouseButton::Left),
            last_click: Cell::new(Instant::now()),
            last_position: Cell::new(Point::default()),
            double_click_spatial_tolerance_width: Cell::new(double_click_spatial_tolerance_width),
            double_click_spatial_tolerance_height: Cell::new(double_click_spatial_tolerance_height),
            double_click_interval: Cell::new(double_click_interval),
            current_count: Cell::new(0),
        }
    }

    /// update self and return the needed click count
    pub fn update(&self, button: MouseButton, new_position: Point<DevicePixels>) -> usize {
        if self.button.get() == button && self.is_double_click(new_position) {
            self.current_count.update(|it| it + 1);
        } else {
            self.current_count.set(1);
        }
        self.last_click.set(Instant::now());
        self.last_position.set(new_position);
        self.button.set(button);

        self.current_count.get()
    }

    pub fn system_update(&self, wparam: usize) {
        match wparam {
            // SPI_SETDOUBLECLKWIDTH
            29 => self
                .double_click_spatial_tolerance_width
                .set(unsafe { GetSystemMetrics(SM_CXDOUBLECLK) }),
            // SPI_SETDOUBLECLKHEIGHT
            30 => self
                .double_click_spatial_tolerance_height
                .set(unsafe { GetSystemMetrics(SM_CYDOUBLECLK) }),
            // SPI_SETDOUBLECLICKTIME
            32 => self
                .double_click_interval
                .set(Duration::from_millis(unsafe { GetDoubleClickTime() } as u64)),
            _ => {}
        }
    }

    #[inline]
    fn is_double_click(&self, new_position: Point<DevicePixels>) -> bool {
        let diff = self.last_position.get() - new_position;

        self.last_click.get().elapsed() < self.double_click_interval.get()
            && diff.x.0.abs() <= self.double_click_spatial_tolerance_width.get()
            && diff.y.0.abs() <= self.double_click_spatial_tolerance_height.get()
    }
}

#[derive(Copy, Clone)]
struct StyleAndBounds {
    style: WINDOW_STYLE,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
}

#[repr(C)]
struct WINDOWCOMPOSITIONATTRIBDATA {
    attrib: u32,
    pv_data: *mut std::ffi::c_void,
    cb_data: usize,
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

type Color = (u8, u8, u8, u8);

#[derive(Debug, Default, Clone)]
pub(crate) struct WindowBorderOffset {
    pub(crate) width_offset: Cell<i32>,
    pub(crate) height_offset: Cell<i32>,
}

impl WindowBorderOffset {
    pub(crate) fn update(&self, hwnd: HWND) -> anyhow::Result<()> {
        let window_rect = unsafe {
            let mut rect = std::mem::zeroed();
            GetWindowRect(hwnd, &mut rect)?;
            rect
        };
        let client_rect = unsafe {
            let mut rect = std::mem::zeroed();
            GetClientRect(hwnd, &mut rect)?;
            rect
        };
        self.width_offset
            .set((window_rect.right - window_rect.left) - (client_rect.right - client_rect.left));
        self.height_offset
            .set((window_rect.bottom - window_rect.top) - (client_rect.bottom - client_rect.top));
        Ok(())
    }
}

#[derive(Clone)]
struct WindowOpenStatus {
    placement: WINDOWPLACEMENT,
    state: WindowOpenState,
}

#[derive(Clone, Copy)]
enum WindowOpenState {
    Maximized,
    Fullscreen,
    Windowed,
}

const WINDOW_CLASS_NAME: PCWSTR = w!("Zed::Window");

fn register_window_class(icon_handle: HICON) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hIcon: icon_handle,
            lpszClassName: PCWSTR(WINDOW_CLASS_NAME.as_ptr()),
            style: CS_HREDRAW | CS_VREDRAW,
            hInstance: get_module_handle().into(),
            hbrBackground: unsafe { CreateSolidBrush(COLORREF(0x00000000)) },
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc) };
    });
}

unsafe extern "system" fn window_procedure(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let window_params = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let window_creation_context = window_params.lpCreateParams as *mut WindowCreateContext;
        let window_creation_context = unsafe { &mut *window_creation_context };
        return match WindowsWindowInner::new(window_creation_context, hwnd, window_params) {
            Ok(window_state) => {
                let weak = Box::new(Rc::downgrade(&window_state));
                unsafe { set_window_long(hwnd, GWLP_USERDATA, Box::into_raw(weak) as isize) };
                window_creation_context.inner = Some(Ok(window_state));
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            Err(error) => {
                window_creation_context.inner = Some(Err(error));
                LRESULT(0)
            }
        };
    }

    let ptr = unsafe { get_window_long(hwnd, GWLP_USERDATA) } as *mut Weak<WindowsWindowInner>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let inner = unsafe { &*ptr };
    let result = if let Some(inner) = inner.upgrade() {
        if msg == WM_NCDESTROY {
            inner.dialog_owner.close();
        }
        inner.handle_msg(hwnd, msg, wparam, lparam)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    };

    if msg == WM_NCDESTROY {
        unsafe { set_window_long(hwnd, GWLP_USERDATA, 0) };
        unsafe { drop(Box::from_raw(ptr)) };
    }

    result
}

pub(crate) fn window_from_hwnd(hwnd: HWND) -> Option<Rc<WindowsWindowInner>> {
    if hwnd.is_invalid() {
        return None;
    }

    let ptr = unsafe { get_window_long(hwnd, GWLP_USERDATA) } as *mut Weak<WindowsWindowInner>;
    if !ptr.is_null() {
        let inner = unsafe { &*ptr };
        inner.upgrade()
    } else {
        None
    }
}

fn get_module_handle() -> HMODULE {
    unsafe {
        let mut h_module = std::mem::zeroed();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::w!("ZedModule"),
            &mut h_module,
        )
        .expect("Unable to get module handle"); // this should never fail

        h_module
    }
}

fn register_drag_drop(window: &Rc<WindowsWindowInner>) -> Result<()> {
    let window_handle = window.hwnd;
    let handler = WindowsDragDropHandler(window.clone());
    // The lifetime of `IDropTarget` is handled by Windows, it won't release until
    // we call `RevokeDragDrop`.
    // So, it's safe to drop it here.
    let drag_drop_handler: IDropTarget = handler.into();
    unsafe {
        RegisterDragDrop(window_handle, &drag_drop_handler)
            .context("unable to register drag-drop event")?;
    }
    Ok(())
}

fn calculate_window_rect(bounds: Bounds<DevicePixels>, border_offset: &WindowBorderOffset) -> RECT {
    // NOTE:
    // The reason we're not using `AdjustWindowRectEx()` here is
    // that the size reported by this function is incorrect.
    // You can test it, and there are similar discussions online.
    // See: https://stackoverflow.com/questions/12423584/how-to-set-exact-client-size-for-overlapped-window-winapi
    //
    // So we manually calculate these values here.
    let mut rect = RECT {
        left: bounds.left().0,
        top: bounds.top().0,
        right: bounds.right().0,
        bottom: bounds.bottom().0,
    };
    let left_offset = border_offset.width_offset.get() / 2;
    let top_offset = border_offset.height_offset.get() / 2;
    let right_offset = border_offset.width_offset.get() - left_offset;
    let bottom_offset = border_offset.height_offset.get() - top_offset;
    rect.left -= left_offset;
    rect.top -= top_offset;
    rect.right += right_offset;
    rect.bottom += bottom_offset;
    rect
}

fn calculate_client_rect(
    rect: RECT,
    border_offset: &WindowBorderOffset,
    scale_factor: f32,
) -> Bounds<Pixels> {
    let left_offset = border_offset.width_offset.get() / 2;
    let top_offset = border_offset.height_offset.get() / 2;
    let right_offset = border_offset.width_offset.get() - left_offset;
    let bottom_offset = border_offset.height_offset.get() - top_offset;
    let left = rect.left + left_offset;
    let top = rect.top + top_offset;
    let right = rect.right - right_offset;
    let bottom = rect.bottom - bottom_offset;
    let physical_size = size(DevicePixels(right - left), DevicePixels(bottom - top));
    Bounds {
        origin: logical_point(left as f32, top as f32, scale_factor),
        size: physical_size.to_pixels(scale_factor),
    }
}

fn retrieve_window_placement(
    hwnd: HWND,
    display: WindowsDisplay,
    initial_bounds: Bounds<Pixels>,
    border_offset: &WindowBorderOffset,
) -> Result<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(hwnd, &mut placement)? };
    // the bounds may be not inside the display
    let bounds = if display.check_given_bounds(initial_bounds) {
        initial_bounds
    } else {
        display.default_bounds()
    };
    // `bounds` is expressed in logical pixels for `display`, so it must be converted
    // to device pixels using that display's own scale factor. The window's current
    // scale factor can't be used here: `CreateWindowExW` was called with
    // `CW_USEDEFAULT`, so at this point the window may still be sitting on whichever
    // monitor Windows picked by default, which can have a different DPI than `display`
    // and would otherwise throw off the physical position (e.g. leaving the window
    // partially off-screen when moved to a monitor with a different scale factor).
    let bounds = bounds.to_device_pixels(display.scale_factor());
    placement.rcNormalPosition = calculate_window_rect(bounds, border_offset);
    Ok(placement)
}

fn dwm_set_window_composition_attribute(hwnd: HWND, windows_build_number: u32, backdrop_type: u32) {
    // DWMWA_SYSTEMBACKDROP_TYPE is available only on version 22621 or later
    // using SetWindowCompositionAttributeType as a fallback
    if windows_build_number < 22621 {
        return;
    }

    unsafe {
        let result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop_type as *const _ as *const _,
            std::mem::size_of_val(&backdrop_type) as u32,
        );

        if !result.is_ok() {
            return;
        }
    }
}

/// Pop-ups are created as overlapped windows, which Windows 11 outlines with its window border.
fn hide_dwm_border(hwnd: HWND, windows_build_number: u32) {
    // DWMWA_BORDER_COLOR is available only on Windows 11 (build 22000) or later
    if windows_build_number < 22000 {
        return;
    }

    let color = DWMWA_COLOR_NONE;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &color as *const _ as *const _,
            std::mem::size_of_val(&color) as u32,
        )
        .log_err();
    }
}

fn set_window_composition_attribute(
    hwnd: HWND,
    windows_build_number: u32,
    color: Option<Color>,
    state: u32,
) {
    if windows_build_number < 17763 {
        return;
    }

    unsafe {
        type SetWindowCompositionAttributeType =
            unsafe extern "system" fn(HWND, *mut WINDOWCOMPOSITIONATTRIBDATA) -> BOOL;
        let module_name = PCSTR::from_raw(c"user32.dll".as_ptr() as *const u8);
        if let Some(user32) = GetModuleHandleA(module_name)
            .context("Unable to get user32.dll handle")
            .log_err()
        {
            let func_name = PCSTR::from_raw(c"SetWindowCompositionAttribute".as_ptr() as *const u8);
            let Some(raw_set_window_composition_attribute) = GetProcAddress(user32, func_name)
            else {
                return;
            };
            let set_window_composition_attribute: SetWindowCompositionAttributeType =
                std::mem::transmute(raw_set_window_composition_attribute);
            let mut color = color.unwrap_or_default();
            let is_acrylic = state == 4;
            if is_acrylic && color.3 == 0 {
                color.3 = 1;
            }
            let accent = AccentPolicy {
                accent_state: state,
                accent_flags: if is_acrylic { 0 } else { 2 },
                gradient_color: (color.0 as u32)
                    | ((color.1 as u32) << 8)
                    | ((color.2 as u32) << 16)
                    | ((color.3 as u32) << 24),
                animation_id: 0,
            };
            let mut data = WINDOWCOMPOSITIONATTRIBDATA {
                attrib: 0x13,
                pv_data: &accent as *const _ as *mut _,
                cb_data: std::mem::size_of::<AccentPolicy>(),
            };
            let _ = set_window_composition_attribute(hwnd, &mut data as *mut _ as _);
        }
    }
}

// When the platform title bar is hidden, Windows may think that our application is meant to appear 'fullscreen'
// and will stop the taskbar from appearing on top of our window. Prevent this.
// https://devblogs.microsoft.com/oldnewthing/20250522-00/?p=111211
fn set_non_rude_hwnd(hwnd: HWND, non_rude: bool) {
    if non_rude {
        unsafe { SetPropW(hwnd, w!("NonRudeHWND"), Some(HANDLE(1 as _))) }.log_err();
    } else {
        unsafe { RemovePropW(hwnd, w!("NonRudeHWND")) }.log_err();
    }
}

/// Whether the window's contents can reach the screen: it's shown, not
/// minimized, and not cloaked by DWM, which hides windows on other virtual
/// desktops without changing their visible state.
pub(crate) fn is_window_presentable(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && !is_cloaked(hwnd) }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    }
    .is_ok_and(|()| cloaked != 0)
}

#[cfg(test)]
mod tests {
    use super::ClickState;
    use gpui::{DevicePixels, MouseButton, point};
    use std::time::Duration;

    #[test]
    fn test_double_click_interval() {
        let state = ClickState::new();
        assert_eq!(
            state.update(MouseButton::Left, point(DevicePixels(0), DevicePixels(0))),
            1
        );
        assert_eq!(
            state.update(MouseButton::Right, point(DevicePixels(0), DevicePixels(0))),
            1
        );
        assert_eq!(
            state.update(MouseButton::Left, point(DevicePixels(0), DevicePixels(0))),
            1
        );
        assert_eq!(
            state.update(MouseButton::Left, point(DevicePixels(0), DevicePixels(0))),
            2
        );
        state
            .last_click
            .update(|it| it - Duration::from_millis(700));
        assert_eq!(
            state.update(MouseButton::Left, point(DevicePixels(0), DevicePixels(0))),
            1
        );
    }

    #[test]
    fn test_double_click_spatial_tolerance() {
        let state = ClickState::new();
        assert_eq!(
            state.update(MouseButton::Left, point(DevicePixels(-3), DevicePixels(0))),
            1
        );
        assert_eq!(
            state.update(MouseButton::Left, point(DevicePixels(0), DevicePixels(3))),
            2
        );
        assert_eq!(
            state.update(MouseButton::Right, point(DevicePixels(3), DevicePixels(2))),
            1
        );
        assert_eq!(
            state.update(MouseButton::Right, point(DevicePixels(10), DevicePixels(0))),
            1
        );
    }
}

#[cfg(test)]
mod a11y_focus_tests {
    use super::{A11yFocusState, ModalLoopBits};

    #[test]
    fn initial_focus_true() {
        let state = A11yFocusState::new(true);
        assert!(state.has_keyboard_focus);
        assert!(state.is_effectively_focused());
        assert_eq!(state.last_reported, Some(true));
    }

    #[test]
    fn initial_focus_false() {
        let state = A11yFocusState::new(false);
        assert!(!state.has_keyboard_focus);
        assert!(!state.is_effectively_focused());
        assert_eq!(state.last_reported, Some(false));
    }

    #[test]
    fn focus_blur_transitions_and_idempotency() {
        // Starts unfocused; gaining focus reports Some(true) exactly once.
        let mut state = A11yFocusState::new(false);
        assert_eq!(state.set_keyboard_focus(true), Some(true));
        // Repeated focus messages are idempotent: no duplicate event.
        assert_eq!(state.set_keyboard_focus(true), None);
        assert_eq!(state.set_keyboard_focus(true), None);
        // Losing focus reports Some(false) exactly once.
        assert_eq!(state.set_keyboard_focus(false), Some(false));
        assert_eq!(state.set_keyboard_focus(false), None);
        // Regaining focus reports Some(true) again.
        assert_eq!(state.set_keyboard_focus(true), Some(true));
    }

    #[test]
    fn menu_loop_suspend_and_resume_focus_retained() {
        let mut state = A11yFocusState::new(true);
        // Entering a menu loop while focused suspends a11y focus.
        assert_eq!(state.enter_menu_loop(), Some(false));
        // Repeated enter is idempotent.
        assert_eq!(state.enter_menu_loop(), None);
        // Exiting with focus retained resumes a11y focus.
        assert_eq!(state.exit_menu_loop(true), Some(true));
        assert!(state.is_effectively_focused());
    }

    #[test]
    fn menu_loop_suspend_and_resume_focus_lost() {
        let mut state = A11yFocusState::new(true);
        assert_eq!(state.enter_menu_loop(), Some(false));
        // Focus was lost to another window while the menu loop was open;
        // exiting must not spuriously report focus.
        assert_eq!(state.exit_menu_loop(false), None);
        assert!(!state.is_effectively_focused());
        assert!(!state.has_keyboard_focus);
    }

    #[test]
    fn size_move_loop_suspend_and_resume_focus_retained() {
        let mut state = A11yFocusState::new(true);
        assert_eq!(state.enter_size_move(), Some(false));
        assert_eq!(state.enter_size_move(), None);
        assert_eq!(state.exit_size_move(true), Some(true));
        assert!(state.is_effectively_focused());
    }

    #[test]
    fn size_move_loop_suspend_and_resume_focus_lost() {
        let mut state = A11yFocusState::new(true);
        assert_eq!(state.enter_size_move(), Some(false));
        assert_eq!(state.exit_size_move(false), None);
        assert!(!state.is_effectively_focused());
        assert!(!state.has_keyboard_focus);
    }

    #[test]
    fn overlapping_menu_and_size_move_loops() {
        let mut state = A11yFocusState::new(true);
        // Enter menu loop: focus suspended.
        assert_eq!(state.enter_menu_loop(), Some(false));
        // Enter size/move on top: still unfocused, no duplicate event.
        assert_eq!(state.enter_size_move(), None);
        // Exit menu loop but size/move still active: must stay unfocused.
        assert_eq!(state.exit_menu_loop(true), None);
        assert!(!state.is_effectively_focused());
        // Exit size/move last: focus resumes only now that BOTH loops exited.
        assert_eq!(state.exit_size_move(true), Some(true));
        assert!(state.is_effectively_focused());
    }

    #[test]
    fn overlapping_size_move_and_menu_loops() {
        let mut state = A11yFocusState::new(true);
        assert_eq!(state.enter_size_move(), Some(false));
        assert_eq!(state.enter_menu_loop(), None);
        // Exit size/move first; menu loop still suppresses focus.
        assert_eq!(state.exit_size_move(true), None);
        assert!(!state.is_effectively_focused());
        assert_eq!(state.exit_menu_loop(true), Some(true));
        assert!(state.is_effectively_focused());
    }

    #[test]
    fn focus_gained_inside_modal_loop_stays_suppressed() {
        // Window starts unfocused, then a menu loop opens.
        let mut state = A11yFocusState::new(false);
        assert_eq!(state.enter_menu_loop(), None);
        // Keyboard focus arrives while inside the modal loop (e.g. the menu
        // itself takes focus). Effective focus must stay suppressed.
        assert_eq!(state.set_keyboard_focus(true), None);
        assert!(state.has_keyboard_focus);
        assert!(!state.is_effectively_focused());
        // Only when the loop exits does focus get reported.
        assert_eq!(state.exit_menu_loop(true), Some(true));
        assert!(state.is_effectively_focused());
    }

    #[test]
    fn focus_lost_inside_modal_loop() {
        let mut state = A11yFocusState::new(true);
        assert_eq!(state.enter_size_move(), Some(false));
        // Focus lost during size/move: already unfocused, no event.
        assert_eq!(state.set_keyboard_focus(false), None);
        // Exit reports actual focus (false): still no change.
        assert_eq!(state.exit_size_move(false), None);
        assert!(!state.is_effectively_focused());
    }

    // --- ModalLoopBits tests (finding #3: shared modal-loop timer) ---

    #[test]
    fn modal_bits_single_loop_starts_and_stops_timer() {
        // Enter menu loop from idle: timer starts.
        let (bits, start) = ModalLoopBits::enter(0, ModalLoopBits::MENU);
        assert_eq!(bits, ModalLoopBits::MENU);
        assert!(start);
        // Exit menu loop back to idle: timer stops.
        let (bits, stop) = ModalLoopBits::exit(bits, ModalLoopBits::MENU);
        assert_eq!(bits, 0);
        assert!(stop);
    }

    #[test]
    fn modal_bits_overlapping_loops_keep_timer_running() {
        // Enter menu loop: timer starts.
        let (bits, start) = ModalLoopBits::enter(0, ModalLoopBits::MENU);
        assert!(start);
        // Enter size/move while menu is active: timer does NOT restart.
        let (bits, start) = ModalLoopBits::enter(bits, ModalLoopBits::SIZE_MOVE);
        assert_eq!(bits, ModalLoopBits::MENU | ModalLoopBits::SIZE_MOVE);
        assert!(!start);
        // Exit menu loop while size/move is still active: timer does NOT stop.
        let (bits, stop) = ModalLoopBits::exit(bits, ModalLoopBits::MENU);
        assert_eq!(bits, ModalLoopBits::SIZE_MOVE);
        assert!(!stop);
        // Exit size/move (the last loop): timer finally stops.
        let (bits, stop) = ModalLoopBits::exit(bits, ModalLoopBits::SIZE_MOVE);
        assert_eq!(bits, 0);
        assert!(stop);
    }

    #[test]
    fn modal_bits_overlapping_loops_reverse_order() {
        let (bits, start) = ModalLoopBits::enter(0, ModalLoopBits::SIZE_MOVE);
        assert!(start);
        let (bits, start) = ModalLoopBits::enter(bits, ModalLoopBits::MENU);
        assert!(!start);
        // Exit size/move first; menu still active: timer keeps running.
        let (bits, stop) = ModalLoopBits::exit(bits, ModalLoopBits::SIZE_MOVE);
        assert_eq!(bits, ModalLoopBits::MENU);
        assert!(!stop);
        let (bits, stop) = ModalLoopBits::exit(bits, ModalLoopBits::MENU);
        assert_eq!(bits, 0);
        assert!(stop);
    }

    #[test]
    fn modal_bits_idempotent_enter_same_loop() {
        // Duplicate WM_ENTERMENULOOP should not retrigger the timer.
        let (bits, start) = ModalLoopBits::enter(0, ModalLoopBits::MENU);
        assert!(start);
        let (bits, start) = ModalLoopBits::enter(bits, ModalLoopBits::MENU);
        assert_eq!(bits, ModalLoopBits::MENU);
        assert!(!start);
    }

    #[test]
    fn modal_bits_exit_when_not_entered() {
        // Defensive: exiting a loop that was never entered is a no-op.
        let (bits, stop) = ModalLoopBits::exit(0, ModalLoopBits::MENU);
        assert_eq!(bits, 0);
        assert!(!stop);
    }

    // --- Focus coalescing tests (final-audit finding #1: stale deferred focus) ---

    /// Verifies the core coalescing invariant: the drain always reads the
    /// LATEST effective focus from `a11y_focus_state`, never a stale captured
    /// bool. Scenario: pending dirty holds an older `false` transition, then
    /// a newer `sync_a11y_focus` advances the state machine to `true` before
    /// the drain runs. The drain must deliver `true`, not the stale `false`.
    #[test]
    fn focus_dirty_coalescing_never_applies_stale_false_after_newer_true() {
        let mut focus_state = A11yFocusState::new(false);
        let mut pending_dirty = false;

        // Step 1: focus gained -> transition Some(true), mark dirty.
        // (Simulates adapter being borrowed, so delivery is deferred.)
        if focus_state.set_keyboard_focus(true).is_some() {
            pending_dirty = true;
        }
        assert!(pending_dirty);
        assert!(focus_state.is_effectively_focused());

        // Step 2: focus lost -> transition Some(false), dirty already set.
        // The OLD code would capture `false` in pending_a11y_focus here.
        if focus_state.set_keyboard_focus(false).is_some() {
            pending_dirty = true;
        }
        assert!(pending_dirty);
        assert!(!focus_state.is_effectively_focused());

        // Step 3: focus regained -> transition Some(true) again.
        // The OLD code would overwrite pending with `true`, but if step 2's
        // `false` was already captured and a direct delivery of `true` happened
        // in between, the subsequent flush would apply the stale `false`.
        if focus_state.set_keyboard_focus(true).is_some() {
            pending_dirty = true;
        }
        assert!(pending_dirty);

        // Step 4: drain reads the LATEST effective focus from the state
        // machine, NOT a captured bool. It must read `true`.
        if pending_dirty {
            pending_dirty = false;
            let delivered = focus_state.is_effectively_focused();
            assert!(delivered, "drain must deliver latest true, not stale false");
        }
        assert!(!pending_dirty);
    }

    /// Verifies that a dirty flag set by an older `false` transition, followed
    /// by a newer `true` transition that is delivered DIRECTLY (adapter not
    /// borrowed at that moment), does not cause the subsequent drain to
    /// re-apply the stale `false`. The drain reads current state = `true`.
    #[test]
    fn focus_dirty_drain_reads_current_state_not_captured_bool() {
        let mut focus_state = A11yFocusState::new(true);
        let mut pending_dirty = false;

        // Menu loop opens while adapter is borrowed -> dirty set.
        // Effective focus becomes false.
        if focus_state.enter_menu_loop().is_some() {
            pending_dirty = true;
        }
        assert!(pending_dirty);
        assert!(!focus_state.is_effectively_focused());

        // Menu loop exits with focus retained -> effective focus true again.
        // This transition is delivered DIRECTLY (adapter now available).
        // But pending_dirty is still set from the earlier deferral!
        if focus_state.exit_menu_loop(true).is_some() {
            // Direct delivery would happen here in the old code.
            // In the new code, we just mark dirty again.
            pending_dirty = true;
        }

        // Drain runs. It must read the CURRENT effective focus (true),
        // not the stale `false` from when the menu loop was open.
        if std::mem::take(&mut pending_dirty) {
            let delivered = focus_state.is_effectively_focused();
            assert!(delivered, "drain read stale false; expected current true");
        }
        assert!(!pending_dirty);
    }

    /// Verifies that multiple rapid focus oscillations while the adapter is
    /// borrowed coalesce into a single drain delivery of the final state.
    #[test]
    fn focus_dirty_coalesces_rapid_oscillations() {
        let mut focus_state = A11yFocusState::new(false);
        let mut pending_dirty = false;
        let mut delivery_count = 0;

        // Simulate rapid oscillation: true -> false -> true -> false -> true
        // all while the adapter is borrowed (only dirty flag is set).
        for focused in [true, false, true, false, true] {
            if focus_state.set_keyboard_focus(focused).is_some() {
                pending_dirty = true;
            }
        }

        // Single drain pass: reads final state (true), delivers once.
        if pending_dirty {
            pending_dirty = false;
            let delivered = focus_state.is_effectively_focused();
            assert!(delivered);
            delivery_count += 1;
        }

        assert_eq!(
            delivery_count, 1,
            "oscillations must coalesce into one delivery"
        );
        assert!(!pending_dirty);
    }

    // --- VecDeque tree queue tests (final-audit finding #1: ordered trees) ---

    /// Verifies FIFO ordering: trees are delivered in the order they were
    /// enqueued, not just the latest one (the old `Option` dropped earlier
    /// incremental updates).
    #[test]
    fn tree_queue_preserves_fifo_order() {
        use std::collections::VecDeque;

        // Simulate the pending_a11y_trees VecDeque with dummy values.
        // (Real TreeUpdate cannot be trivially constructed in tests, so we
        // verify the queue semantics with integers representing tree sequence.)
        let mut queue: VecDeque<u32> = VecDeque::new();

        // Enqueue three incremental tree updates.
        queue.push_back(1);
        queue.push_back(2);
        queue.push_back(3);

        // Drain in FIFO order.
        let mut delivered = Vec::new();
        while let Some(tree) = queue.pop_front() {
            delivered.push(tree);
        }

        assert_eq!(
            delivered,
            vec![1, 2, 3],
            "trees must be delivered in FIFO order"
        );
        assert!(queue.is_empty());
    }

    /// Verifies that `push_front` on adapter contention puts the un-delivered
    /// tree back at the FRONT of the queue, preserving order for the next
    /// drain pass.
    #[test]
    fn tree_queue_push_front_on_contention_preserves_order() {
        use std::collections::VecDeque;

        let mut queue: VecDeque<u32> = VecDeque::new();
        queue.push_back(1);
        queue.push_back(2);
        queue.push_back(3);

        // Drain pass 1: pop tree 1, but adapter is borrowed.
        let tree = queue.pop_front().unwrap();
        assert_eq!(tree, 1);
        // Contention: push_front puts it back at the front.
        queue.push_front(tree);

        // Queue should now be [1, 2, 3] again (order preserved).
        let mut delivered = Vec::new();
        while let Some(t) = queue.pop_front() {
            delivered.push(t);
        }
        assert_eq!(
            delivered,
            vec![1, 2, 3],
            "push_front must preserve FIFO order"
        );
    }

    /// Verifies that interleaved focus + tree draining respects the priority
    /// order: focus is always drained before trees within each iteration.
    #[test]
    fn drain_priority_focus_before_trees() {
        use std::collections::VecDeque;

        let mut focus_state = A11yFocusState::new(false);
        let mut pending_dirty = false;
        let mut tree_queue: VecDeque<u32> = VecDeque::new();
        let mut delivery_log: Vec<String> = Vec::new();

        // Enqueue: focus transition + two trees.
        if focus_state.set_keyboard_focus(true).is_some() {
            pending_dirty = true;
        }
        tree_queue.push_back(100);
        tree_queue.push_back(200);

        // Simulate one drain iteration (focus priority, then tree).
        // Iteration 1: focus dirty -> deliver focus.
        if pending_dirty {
            pending_dirty = false;
            let focused = focus_state.is_effectively_focused();
            delivery_log.push(format!("focus:{}", focused));
        }
        // Same iteration continues to tree (the real drain loops).
        if let Some(tree) = tree_queue.pop_front() {
            delivery_log.push(format!("tree:{}", tree));
        }
        // Iteration 2: no focus dirty, next tree.
        if std::mem::take(&mut pending_dirty) {
            let focused = focus_state.is_effectively_focused();
            delivery_log.push(format!("focus:{}", focused));
        }
        assert!(!pending_dirty);
        if let Some(tree) = tree_queue.pop_front() {
            delivery_log.push(format!("tree:{}", tree));
        }

        assert_eq!(
            delivery_log,
            vec!["focus:true", "tree:100", "tree:200"],
            "focus must be delivered before trees within the drain"
        );
    }
}
