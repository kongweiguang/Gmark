// @author kongweiguang

//! Workbench responsive three-column layout for budgeting purposes (refer to Zed/Kerminal `<900px` drawer degradation model).
//!
//! Key invariant:
//! - When the viewport width is `< 900px`, the expanded left-side workspace file tree and
//!   right-side document outline automatically degrade into overwrite drawers
//!   (`SidebarPresentation::Drawer`), without occupying the width of the main editing area.
//! - The drawer only modifies the transient flag of the workbench, and never alters the user's persistent sidebar docking preferences.
//! - The viewport will automatically return to the docked state when it is widened back to `>= 900px` (`SidebarPresentation::Docked`).

use crate::chrome::WorkbenchChromeSlot;

use super::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, SidebarGeometry, SidebarWidths,
    WORKSPACE_SIDEBAR_DEFAULT_WIDTH, resolve_sidebar_geometry,
};

/// The viewport width breakpoint (in px) of the workbench in the degrade mode of the compact drawer.
pub(super) const COMPACT_DRAWER_BORDER_PX: f32 = 1.0;
pub const WORKBENCH_COMPACT_BREAKPOINT_PX: f32 = 900.0;

/// The shadow width of the client window is used for both layout budgeting and component configuration, to avoid fluctuations in the dimensions of free edges.
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
pub(super) const CLIENT_WINDOW_SHADOW_SIZE: gpui::Pixels = gpui::px(20.0);

/// The responsive layout is based on the visible text width; the platform window borders only occupy content space during client-side decoration.
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn client_content_width(viewport: f32, decorations: gpui::Decorations) -> f32 {
    client_content_axis(viewport, decorations, |tiling| (tiling.left, tiling.right))
}

/// When dragging the vertical split line, it is necessary to calculate the proportion based on the text height. Do not include the window shadow in the split pane space.
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn client_content_height(viewport: f32, decorations: gpui::Decorations) -> f32 {
    client_content_axis(viewport, decorations, |tiling| (tiling.top, tiling.bottom))
}

/// The width and height are unified; any frame lines along the free edges are removed. Shadows that do not exist will not be removed, regardless of whether they are related to decorations or other elements on the server.
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn client_content_axis(
    viewport: f32,
    decorations: gpui::Decorations,
    tiled_edges: impl FnOnce(gpui::Tiling) -> (bool, bool),
) -> f32 {
    if !viewport.is_finite() {
        return viewport;
    }
    let gpui::Decorations::Client { tiling } = decorations else {
        return viewport;
    };
    // The gpui-kit draws shadows and a 1px border on each free edge; both options do not occupy any space.
    let edge = f32::from(CLIENT_WINDOW_SHADOW_SIZE + gpui::px(1.0));
    let (first_tiled, second_tiled) = tiled_edges(tiling);
    let free_edges = u8::from(!first_tiled) + u8::from(!second_tiled);
    (viewport - edge * f32::from(free_edges)).max(0.0)
}

/// The non-client decoration platform continues to use the original viewport dimensions, ensuring that the layout and drag behaviors in Windows and macOS remain unchanged.
pub(super) fn workbench_content_size(window: &gpui::Window) -> (f32, f32) {
    let viewport = window.viewport_size();
    let width = f32::from(viewport.width);
    let height = f32::from(viewport.height);
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let decorations = window.window_decorations();
        (
            client_content_width(width, decorations),
            client_content_height(height, decorations),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        (width, height)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/client_window_layout.rs"]
mod client_window_layout_tests;

/// The final appearance of a single sidebar in the current frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarPresentation {
    /// Do not render.
    Hidden,
    /// In the main horizontal flex row, it is placed in a regular docking position.
    Docked,
    /// The drawer is displayed in a semi-transparent mask within a compact viewport, without occupying the width of the text.
    Drawer,
}

impl SidebarPresentation {
    /// Returns whether it is in a regular docking placeholder state.
    #[must_use]
    pub const fn is_docked(self) -> bool {
        matches!(self, Self::Docked)
    }

    /// Returns whether the drawer is in a floating state.
    #[must_use]
    pub const fn is_drawer(self) -> bool {
        matches!(self, Self::Drawer)
    }
}

/// The pure calculation result of the workbench layout for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResponsiveWorkbenchLayout {
    pub is_compact: bool,
    pub workspace_sidebar: SidebarPresentation,
    pub document_sidebar: SidebarPresentation,
    pub drawer_scrim_visible: bool,
}

/// Calculate the display states of the left and right sidebars based on the current viewport width and the user's preference for docking.
///
/// Never modify the persistence preferences provided by the caller: The temporary collapse flag in
/// compact mode only takes effect when `viewport_width < 900px` is reached. Once the viewport
/// returns to `>= 900px`, the temporary collapse flag will be automatically ignored, and the docked
/// state will be restored.
#[must_use]
pub fn resolve_workbench_layout(
    viewport_width: f32,
    sidebar_open: bool,
    outline_open: bool,
    compact_dismissed_workspace: bool,
    compact_dismissed_outline: bool,
) -> ResponsiveWorkbenchLayout {
    let is_compact = viewport_width.is_finite() && viewport_width < WORKBENCH_COMPACT_BREAKPOINT_PX;
    if !is_compact {
        return ResponsiveWorkbenchLayout {
            is_compact: false,
            workspace_sidebar: if sidebar_open {
                SidebarPresentation::Docked
            } else {
                SidebarPresentation::Hidden
            },
            document_sidebar: if outline_open {
                SidebarPresentation::Docked
            } else {
                SidebarPresentation::Hidden
            },
            drawer_scrim_visible: false,
        };
    }

    let workspace_sidebar = if sidebar_open && !compact_dismissed_workspace {
        SidebarPresentation::Drawer
    } else {
        SidebarPresentation::Hidden
    };
    let document_sidebar = if outline_open && !compact_dismissed_outline {
        SidebarPresentation::Drawer
    } else {
        SidebarPresentation::Hidden
    };
    let drawer_scrim_visible = workspace_sidebar.is_drawer() || document_sidebar.is_drawer();

    ResponsiveWorkbenchLayout {
        is_compact: true,
        workspace_sidebar,
        document_sidebar,
        drawer_scrim_visible,
    }
}

impl super::Workbench {
    /// Analyze the unique sidebar geometry budget for this frame based on the current window content width, layout, and preferences for both sides.
    ///
    /// Prefer a read-only width from the slot. The effective width will never be overwritten, ensuring that passive scaling does not corrupt the user's persisted width intentions.
    #[must_use]
    pub(super) fn sidebar_geometry_for_layout(
        &self,
        window: &gpui::Window,
        layout: ResponsiveWorkbenchLayout,
    ) -> SidebarGeometry {
        let (content_width, _) = workbench_content_size(window);
        let preferred = SidebarWidths {
            workspace: self
                .workspace_slot
                .sidebar_width()
                .unwrap_or(WORKSPACE_SIDEBAR_DEFAULT_WIDTH),
            document: self
                .chrome_slot
                .document_sidebar_width()
                .unwrap_or(DOCUMENT_SIDEBAR_DEFAULT_WIDTH),
        };
        resolve_sidebar_geometry(content_width, layout, preferred, self.pane_tree.root())
    }

    /// The layout should be calculated based on the width of the workbench. The shadow of the client window must not occupy any space allocated for the sidebar.
    #[must_use]
    pub fn responsive_layout(&self, window: &gpui::Window) -> ResponsiveWorkbenchLayout {
        let (width, _) = workbench_content_size(window);
        let ws_open = self.workspace_slot.sidebar_open().unwrap_or(false);
        let doc_open = self.chrome_slot.document_sidebar_open().unwrap_or(false);
        resolve_workbench_layout(
            width,
            ws_open,
            doc_open,
            self.modal_aux.compact_drawer_dismissed_workspace,
            self.modal_aux.compact_drawer_dismissed_document,
        )
    }

    /// Generate `ChromeSnapshot` that includes the real sidebar in a visible state, based on the current window viewport layout.
    #[must_use]
    pub fn chrome_snapshot_for_window(
        &self,
        window: &gpui::Window,
        cx: &gpui::App,
    ) -> crate::chrome::ChromeSnapshot {
        let layout = self.responsive_layout(window);
        let mut snapshot = self.chrome_snapshot(cx);
        snapshot.effective_workspace_sidebar_open =
            Some(layout.workspace_sidebar != SidebarPresentation::Hidden);
        snapshot.effective_document_sidebar_open =
            Some(layout.document_sidebar != SidebarPresentation::Hidden);
        snapshot
    }

    /// Synchronizes the drawer state with the actual width of the text area, preventing the drawer from resuming its stationary position too early due to the shaded area.
    pub(super) fn sync_and_resolve_layout(
        &mut self,
        window: &gpui::Window,
    ) -> ResponsiveWorkbenchLayout {
        let (width, _) = workbench_content_size(window);
        let ws_open = self.workspace_slot.sidebar_open().unwrap_or(false);
        let doc_open = self.chrome_slot.document_sidebar_open().unwrap_or(false);
        if !width.is_finite() || width >= WORKBENCH_COMPACT_BREAKPOINT_PX {
            self.modal_aux.compact_drawer_dismissed_workspace = false;
            self.modal_aux.compact_drawer_dismissed_document = false;
        } else {
            if !ws_open {
                self.modal_aux.compact_drawer_dismissed_workspace = false;
            }
            if !doc_open {
                self.modal_aux.compact_drawer_dismissed_document = false;
            }
        }
        resolve_workbench_layout(
            width,
            ws_open,
            doc_open,
            self.modal_aux.compact_drawer_dismissed_workspace,
            self.modal_aux.compact_drawer_dismissed_document,
        )
    }

    /// Check whether the sidebar on the left side of the workspace is currently open (for real-time selection in the menu bar).
    #[must_use]
    pub fn is_workspace_sidebar_open(&self) -> bool {
        self.workspace_slot.sidebar_open().unwrap_or(false)
    }

    /// Check whether the document navigation sidebar on the right side is currently open (for real-time selection by the menu bar).
    #[must_use]
    pub fn is_document_sidebar_open(&self) -> bool {
        self.chrome_slot.document_sidebar_open().unwrap_or(false)
    }

    /// In compact mode, the overwrite drawer is temporarily hidden, and the underlying persistence docking preferences are not modified at all. When a drawer is hidden, it returns to `true`.
    pub fn dismiss_compact_drawers(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        let ws_open = self.workspace_slot.sidebar_open().unwrap_or(false);
        let doc_open = self.chrome_slot.document_sidebar_open().unwrap_or(false);
        let mut changed = false;
        if ws_open && !self.modal_aux.compact_drawer_dismissed_workspace {
            self.modal_aux.compact_drawer_dismissed_workspace = true;
            changed = true;
        }
        if doc_open && !self.modal_aux.compact_drawer_dismissed_document {
            self.modal_aux.compact_drawer_dismissed_document = true;
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    /// When the user actively triggers the sidebar switch in compact mode, the temporary indicator indicating that the drawer is closed is cleared, allowing the drawer to be opened again immediately.
    pub fn clear_compact_drawer_dismissal(&mut self, cx: &mut gpui::Context<Self>) {
        if self.modal_aux.compact_drawer_dismissed_workspace
            || self.modal_aux.compact_drawer_dismissed_document
        {
            self.modal_aux.compact_drawer_dismissed_workspace = false;
            self.modal_aux.compact_drawer_dismissed_document = false;
            cx.notify();
        }
    }

    /// In compact mode, if the left drawer is temporarily hidden by `Escape`/masking, clicking the
    /// status bar button again will directly restore the drawer and return to `true`. This prevents
    /// accidentally turning off the persistence docking preference that remains in `true`, which
    /// would require two clicks.
    pub fn restore_compact_workspace_drawer(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        if self.modal_aux.compact_drawer_dismissed_workspace {
            self.modal_aux.compact_drawer_dismissed_workspace = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// In compact mode, if the document drawer on the right is temporarily hidden by `Escape`/mask, clicking the status bar button again will directly restore the drawer and return to `true`.
    pub fn restore_compact_document_drawer(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        if self.modal_aux.compact_drawer_dismissed_document {
            self.modal_aux.compact_drawer_dismissed_document = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Render `<900px` the translucent mask in the compact viewport, along with the left and right
    /// floating overlay drawer layers. The width of the drawers is passed in pairs as
    /// `SidebarWidths`, to avoid expanding the parameter list and triggering
    /// clippy::too_many_arguments.
    pub(super) fn render_compact_drawer_layers(
        &self,
        drawer_workspace: Option<gpui::AnyElement>,
        drawer_document: Option<gpui::AnyElement>,
        drawer_widths: SidebarWidths,
        theme: &gmark_ui::theme::Theme,
        visual_prefs: gmark_ui::theme::workbench::ResolvedVisualPreferences,
        cx: &gpui::Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        use gpui::{
            InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _,
            Styled as _, div,
        };

        if drawer_workspace.is_none() && drawer_document.is_none() {
            return Vec::new();
        }
        let wb = &theme.colors.workbench;
        let elevated = wb.material(gmark_ui::theme::SurfaceKind::Elevated, visual_prefs);
        let mut layers = Vec::with_capacity(3);
        layers.push(
            div()
                .id("wb-compact-drawer-scrim")
                .debug_selector(|| "wb-compact-drawer-scrim".to_owned())
                .absolute()
                .inset_0()
                .bg(wb.overlay_scrim)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| {
                        let _ = this.dismiss_compact_drawers(cx);
                        cx.stop_propagation();
                    }),
                )
                .into_any_element(),
        );
        if let Some(element) = drawer_workspace {
            layers.push(
                div()
                    .id("wb-compact-workspace-drawer")
                    .debug_selector(|| "wb-compact-workspace-drawer".to_owned())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .h_full()
                    .w(gpui::px(drawer_widths.workspace.max(0.0)))
                    .overflow_hidden()
                    .bg(elevated.background)
                    .border_r_1()
                    .border_color(elevated.border)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(element)
                    .into_any_element(),
            );
        }
        if let Some(element) = drawer_document {
            layers.push(
                div()
                    .id("wb-compact-document-drawer")
                    .debug_selector(|| "wb-compact-document-drawer".to_owned())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .h_full()
                    .w(gpui::px(drawer_widths.document.max(0.0)))
                    .overflow_hidden()
                    .bg(elevated.background)
                    .border_l_1()
                    .border_color(elevated.border)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(element)
                    .into_any_element(),
            );
        }
        layers
    }
}
