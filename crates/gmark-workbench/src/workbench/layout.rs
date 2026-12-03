// @author kongweiguang

//! 工作台响应式三列布局预算（参考 Zed / Kerminal `<900px` 抽屉降级模型）。
//!
//! 关键不变量：
//! - 视口宽度 `< 900px` 时，展开的左侧工作区文件树与右侧文档大纲自动降级为覆盖抽屉
//!   （`SidebarPresentation::Drawer`），不挤占主编辑区宽度；
//! - 收起抽屉只修改工作台瞬态标志，绝不篡改用户持久化的侧栏停靠偏好；
//! - 视口拉宽回 `>= 900px` 时自动恢复停靠态（`SidebarPresentation::Docked`）。

/// 工作台进入紧凑抽屉降级模式的视口宽度断点（px）。
pub const WORKBENCH_COMPACT_BREAKPOINT_PX: f32 = 900.0;

/// 客户端窗口的阴影宽度同时用于布局预算和组件配置，避免自由边尺寸漂移。
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
pub(super) const CLIENT_WINDOW_SHADOW_SIZE: gpui::Pixels = gpui::px(20.0);

/// 响应式布局以可见正文宽度为准；平台窗口边框仅在客户端装饰时占用内容空间。
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn client_content_width(viewport: f32, decorations: gpui::Decorations) -> f32 {
    client_content_axis(viewport, decorations, |tiling| (tiling.left, tiling.right))
}

/// 拖动纵向分隔线时必须以正文高度计算比例，不能将窗口阴影算入分屏空间。
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn client_content_height(viewport: f32, decorations: gpui::Decorations) -> f32 {
    client_content_axis(viewport, decorations, |tiling| (tiling.top, tiling.bottom))
}

/// 宽高统一按每条自由边扣除框线，贴靠或服务器装饰不减去不存在的阴影。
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
    // gpui-kit 在每条自由边绘制阴影及 1px 边框；贴靠边两者都不占位。
    let edge = f32::from(CLIENT_WINDOW_SHADOW_SIZE + gpui::px(1.0));
    let (first_tiled, second_tiled) = tiled_edges(tiling);
    let free_edges = u8::from(!first_tiled) + u8::from(!second_tiled);
    (viewport - edge * f32::from(free_edges)).max(0.0)
}

/// 非客户端装饰平台沿用原视口尺寸，保证 Windows 和 macOS 的布局和拖拽行为不变。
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
mod client_window_layout_tests {
    use super::*;
    use gpui::{Decorations, Tiling};

    /// 阈值附近要扣除实际自由边，避免侧栏在正文空间不足时误判为停靠。
    #[test]
    fn client_frame_width_tracks_free_edges_at_compact_breakpoint() {
        let client = |tiling| Decorations::Client { tiling };
        let free = client(Tiling::default());
        let one_tiled = client(Tiling {
            left: true,
            ..Tiling::default()
        });
        let all_tiled = client(Tiling::tiled());
        let layout = |width, decorations| {
            resolve_workbench_layout(
                client_content_width(width, decorations),
                true,
                true,
                false,
                false,
            )
        };
        assert!(layout(920.0, free).is_compact);
        assert!(layout(920.0, one_tiled).is_compact);
        assert!(!layout(921.0, one_tiled).is_compact);
        assert!(!layout(900.0, all_tiled).is_compact);
        assert!(!layout(900.0, Decorations::Server).is_compact);
    }

    /// 不同贴靠状态下的纵向跨度必须排除存在的阴影和边框。
    #[test]
    fn client_frame_height_tracks_free_edges_for_pane_resize() {
        assert_eq!(
            client_content_height(
                800.0,
                Decorations::Client {
                    tiling: Tiling::default()
                }
            ),
            758.0
        );
        assert_eq!(
            client_content_height(
                800.0,
                Decorations::Client {
                    tiling: Tiling {
                        top: true,
                        ..Tiling::default()
                    }
                }
            ),
            779.0
        );
        assert_eq!(
            client_content_height(
                800.0,
                Decorations::Client {
                    tiling: Tiling::tiled()
                }
            ),
            800.0
        );
        assert_eq!(client_content_height(800.0, Decorations::Server), 800.0);
    }
}

/// 单个侧栏在当前帧中的最终呈现方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarPresentation {
    /// 不渲染。
    Hidden,
    /// 在主水平 flex 行中常规停靠占位。
    Docked,
    /// 紧凑视口下以半透明遮罩覆盖抽屉悬浮呈现，不挤占正文宽度。
    Drawer,
}

impl SidebarPresentation {
    /// 返回是否处于常规停靠占位态。
    #[must_use]
    pub const fn is_docked(self) -> bool {
        matches!(self, Self::Docked)
    }

    /// 返回是否处于悬浮抽屉态。
    #[must_use]
    pub const fn is_drawer(self) -> bool {
        matches!(self, Self::Drawer)
    }
}

/// 一帧工作台布局的纯计算结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResponsiveWorkbenchLayout {
    pub is_compact: bool,
    pub workspace_sidebar: SidebarPresentation,
    pub document_sidebar: SidebarPresentation,
    pub drawer_scrim_visible: bool,
}

/// 根据当前视口宽度与用户停靠偏好纯计算左右侧栏的停靠/抽屉/隐藏呈现状态。
///
/// 绝不修改调用方传入的持久化偏好：紧凑态临时收起标志仅在 `viewport_width < 900px` 时生效，
/// 一旦视口恢复至 `>= 900px` 则自动忽略临时收起标志并还原停靠态。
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
    /// 以可见工作台宽度计算布局，客户端窗口阴影不得占用侧栏预算。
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

    /// 结合当前窗口视口布局生成包含真实侧栏有效可见态的 `ChromeSnapshot`。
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

    /// 以正文实际宽度同步抽屉状态，避免阴影区导致抽屉过早恢复停靠。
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

    /// 返回左侧工作区侧栏当前是否处于打开状态（供菜单栏实时勾选态消费）。
    #[must_use]
    pub fn is_workspace_sidebar_open(&self) -> bool {
        self.workspace_slot.sidebar_open().unwrap_or(false)
    }

    /// 返回右侧文档导航侧栏当前是否处于打开状态（供菜单栏实时勾选态消费）。
    #[must_use]
    pub fn is_document_sidebar_open(&self) -> bool {
        self.chrome_slot.document_sidebar_open().unwrap_or(false)
    }

    /// 紧凑模式下临时收起覆盖抽屉，绝不修改底层持久化停靠偏好；有抽屉被收起时返回 `true`。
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

    /// 当用户在紧凑模式下主动触发侧栏切换时清除临时抽屉收起标志，使抽屉可立即再次展开。
    pub fn clear_compact_drawer_dismissal(&mut self, cx: &mut gpui::Context<Self>) {
        if self.modal_aux.compact_drawer_dismissed_workspace
            || self.modal_aux.compact_drawer_dismissed_document
        {
            self.modal_aux.compact_drawer_dismissed_workspace = false;
            self.modal_aux.compact_drawer_dismissed_document = false;
            cx.notify();
        }
    }

    /// 紧凑模式下若左侧抽屉刚被 `Escape`/遮罩临时收起，再次点击状态栏按钮时直接恢复抽屉并返回 `true`，
    /// 避免把仍为 `true` 的持久化停靠偏好误切为关闭导致需要点击两次。
    pub fn restore_compact_workspace_drawer(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        if self.modal_aux.compact_drawer_dismissed_workspace {
            self.modal_aux.compact_drawer_dismissed_workspace = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// 紧凑模式下若右侧文档抽屉刚被 `Escape`/遮罩临时收起，再次点击状态栏按钮时直接恢复抽屉并返回 `true`。
    pub fn restore_compact_document_drawer(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        if self.modal_aux.compact_drawer_dismissed_document {
            self.modal_aux.compact_drawer_dismissed_document = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// 渲染 `<900px` 紧凑视口下的半透明遮罩与左右悬浮覆盖抽屉层。
    pub(super) fn render_compact_drawer_layers(
        &self,
        drawer_workspace: Option<gpui::AnyElement>,
        drawer_document: Option<gpui::AnyElement>,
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
