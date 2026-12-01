// @author kongweiguang

//! 包裹 `SourceSurfaceView` 并支持 SVG `源码` / `分屏`（左源码 + 右实时 `SvgPreviewView`）的宿主视图。

use std::sync::Arc;

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_plugin_media::{MediaHostHooks, SvgPreviewView};
use gmark_plugin_source::SourceSurfaceView;
use gmark_ui::{
    controls::ui_tooltip,
    i18n::{I18nManager, I18nStrings},
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::PaneItemId;
use gpui::{prelude::FluentBuilder as _, *};

const PREVIEW_ICON: &str = "icon/ui/preview.svg";

pub(super) type SwitchToPreviewCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// 基于 `SourceSurfaceView` 当前持有的 `DocumentLease` 构造共享租约的实时 `SvgPreviewView`。
pub(super) fn build_shared_preview_entity(
    item_id: PaneItemId,
    surface: &Entity<SourceSurfaceView>,
    saved_preview_state: Option<&WorkspaceSessionPaneViewState>,
    hooks: MediaHostHooks,
    cx: &mut App,
) -> Option<Entity<SvgPreviewView>> {
    let (path, document_id, lease, is_paged) = {
        let view = surface.read(cx);
        (
            view.file_path(),
            view.shared_document_id(),
            view.document().handle().lease(),
            view.is_paged(),
        )
    };
    if is_paged {
        return None;
    }
    if let Some(document_id) = document_id {
        Some(cx.new(|cx| {
            SvgPreviewView::from_shared_lease(
                item_id,
                path,
                lease,
                document_id,
                saved_preview_state,
                hooks,
                cx,
            )
        }))
    } else {
        path.map(|path| {
            cx.new(|cx| SvgPreviewView::from_path(item_id, path, saved_preview_state, hooks, cx))
        })
    }
}

/// 格式化 SVG 视图切换失败的本地化错误提示。
pub(super) fn format_svg_switch_error(to_preview: bool, error: &impl std::fmt::Display, cx: &App) -> String {
    let template = cx
        .try_global::<I18nManager>()
        .map(|m| {
            if to_preview {
                m.strings().shell.svg_switch_to_preview_failed.clone()
            } else {
                m.strings().shell.svg_switch_to_source_failed.clone()
            }
        })
        .unwrap_or_else(|| {
            let en = I18nStrings::en_us();
            if to_preview {
                en.shell.svg_switch_to_preview_failed
            } else {
                en.shell.svg_switch_to_source_failed
            }
        });
    template.replace("{error}", &error.to_string())
}

/// SVG 源码宿主视图支持的编辑态子模式：纯源码或左右同步分屏。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SvgHostMode {
    Source,
    Split,
}

/// 包裹 `SourceSurfaceView` 与可选实时 `SvgPreviewView`（共享同一 `DocumentLease`）的宿主视图。
pub(in crate::composition) struct SvgSourceHostView {
    pub(super) mode: SvgHostMode,
    pub(in crate::composition) surface: Entity<SourceSurfaceView>,
    pub(super) preview: Option<Entity<SvgPreviewView>>,
    pub(super) switch_focus_handle: FocusHandle,
    pub(super) can_switch_preview: bool,
    pub(super) on_switch_to_preview: SwitchToPreviewCallback,
    pub(super) _surface_observer: Subscription,
}

impl SvgSourceHostView {
    /// 创建 SVG 源码/分屏宿主视图，并监听源码编辑以实时驱动右侧 `SvgPreviewView` 重绘。
    pub(super) fn new(
        mode: SvgHostMode,
        surface: Entity<SourceSurfaceView>,
        preview: Option<Entity<SvgPreviewView>>,
        can_switch_preview: bool,
        on_switch_to_preview: SwitchToPreviewCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let observer = cx.observe(&surface, |this, _surface, cx| {
            if let Some(preview) = &this.preview {
                preview.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        });
        Self {
            mode,
            surface,
            preview,
            switch_focus_handle: cx.focus_handle(),
            can_switch_preview,
            on_switch_to_preview,
            _surface_observer: observer,
        }
    }

    /// 返回当前宿主子模式（`Source` 或 `Split`）。
    #[must_use]
    pub(super) const fn mode(&self) -> SvgHostMode {
        self.mode
    }

    /// 在 `Source` 与 `Split` 之间原地切换，必要时挂载共享同一租约的实时 `SvgPreviewView`。
    pub(super) fn set_mode(
        &mut self,
        mode: SvgHostMode,
        preview: Option<Entity<SvgPreviewView>>,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        match mode {
            SvgHostMode::Source => {}
            SvgHostMode::Split => {
                if let Some(view) = preview {
                    self.preview = Some(view);
                }
                if let Some(view) = &self.preview {
                    view.update(cx, |_, cx| cx.notify());
                }
            }
        }
        cx.notify();
    }
}

impl Focusable for SvgSourceHostView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.surface.focus_handle(cx)
    }
}

impl Render for SvgSourceHostView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = cx
            .try_global::<I18nManager>()
            .map(I18nManager::strings_arc)
            .unwrap_or_else(|| Arc::new(I18nStrings::en_us()));
        let wb = &theme.colors.workbench;

        if self.mode == SvgHostMode::Split
            && let Some(preview) = self.preview.clone()
        {
            let divider_color = wb.material(SurfaceKind::Solid, visual_prefs).border;
            return div()
                .id("svg-split-host")
                .debug_selector(|| "svg-split-host".to_owned())
                .size_full()
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(
                    div()
                        .id("svg-split-source-pane")
                        .debug_selector(|| "svg-split-source-pane".to_owned())
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .overflow_hidden()
                        .child(self.surface.clone()),
                )
                .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(divider_color))
                .child(
                    div()
                        .id("svg-split-preview-pane")
                        .debug_selector(|| "svg-split-preview-pane".to_owned())
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .overflow_hidden()
                        .child(preview),
                )
                .into_any_element();
        }

        let material = wb.material(SurfaceKind::Glass, visual_prefs);
        let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
        let tooltip: SharedString = strings.view_mode_switch_to_rendered.clone().into();
        let (click_cb, key_cb) = (
            Arc::clone(&self.on_switch_to_preview),
            Arc::clone(&self.on_switch_to_preview),
        );
        let focus = self.switch_focus_handle.clone();
        let pointer_focus = focus.clone();

        div()
            .id("svg-source-host")
            .debug_selector(|| "svg-source-host".to_owned())
            .size_full()
            .relative()
            .overflow_hidden()
            .child(self.surface.clone())
            .when(self.can_switch_preview, |this| {
                this.child(
                    div()
                        .id("svg-source-floating-toolbar")
                        .debug_selector(|| "svg-source-floating-toolbar".to_owned())
                        .absolute()
                        .top(px(12.0))
                        .right(px(16.0))
                        .h(px(38.0))
                        .px(px(4.0))
                        .flex()
                        .items_center()
                        .rounded(px(10.0))
                        .border(px(1.0))
                        .border_color(material.border)
                        .bg(material.background)
                        .when(show_shadow, |el| el.shadow_md())
                        .occlude()
                        .child(
                            div()
                                .id("svg-source-switch-preview")
                                .debug_selector(|| "svg-source-switch-preview".to_owned())
                                .size(px(30.0))
                                .tab_index(0)
                                .track_focus(&focus)
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.0))
                                .border(px(1.0))
                                .border_color(wb.control_surface.opacity(0.0))
                                .hover(|btn| btn.bg(wb.control_hover))
                                .focus(|btn| btn.border_color(wb.focus_ring))
                                .cursor_pointer()
                                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                                .child(svg().path(PREVIEW_ICON).size(px(14.0)).text_color(wb.icon))
                                .on_click(move |_event, window, cx| {
                                    pointer_focus.focus(window, cx);
                                    click_cb(window, cx);
                                    cx.stop_propagation();
                                })
                                .on_key_down(move |event, window, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        key_cb(window, cx);
                                        cx.stop_propagation();
                                    }
                                }),
                        ),
                )
            })
            .into_any_element()
    }
}
