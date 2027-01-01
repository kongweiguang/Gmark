// @author kongweiguang

//! GPUI `Render` implementation and viewport-prioritized page render scheduling for [`TypstPreviewView`].

use std::collections::HashSet;

use gmark_ui::{
    theme::{SurfaceKind, Theme},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::cache::PageCacheKey;
use super::canvas::TypstCanvasElement;
use super::diagnostics::render_diagnostic_bar;
use super::layout::TypstPreviewLayout;
use super::toolbar::{TypstToolbarProps, render_typst_toolbar};
use super::worker::PageRenderRequest;
use super::{TypstPreviewView, current_theme};
use crate::i18n::TypstStrings;

impl TypstPreviewView {
    /// Computes visible + 1-screen lookahead page render requests and updates the worker queue.
    pub(super) fn request_wanted_pages(&mut self) {
        if !self.preview_visible {
            return;
        }
        let (vw, vh) = self.layout.viewport_size();
        if self.compiled_doc.is_none() || self.layout.page_count() == 0 || vw <= 1.0 || vh <= 1.0 {
            return;
        }
        let scale_milli = self.layout.render_scale_milli(self.device_scale);
        let pixels_per_pt = self.layout.pixels_per_pt(self.device_scale);
        self.cache.set_active_scale(scale_milli);

        let visible = self.layout.visible_pages(self.layout.scroll_y(), vh);
        let prefetch = self.layout.prefetch_pages(self.scroll_dir_down);
        self.cache.retain_visible_fallbacks(visible.clone());
        let mut protected = HashSet::new();
        let mut wanted = Vec::new();
        let mut all_visible_complete = !visible.is_empty();

        // Visible pages first (prioritized by distance to viewport center).
        let center_y = self.layout.scroll_y() + f64::from(vh) * 0.5;
        let mut visible_order: Vec<usize> = visible.clone().collect();
        visible_order.sort_by(|&a, &b| {
            page_center_dist(&self.layout, a, center_y).total_cmp(&page_center_dist(
                &self.layout,
                b,
                center_y,
            ))
        });

        let tone = self.preview_tone;
        for page_index in visible_order {
            if let Some(meta) = self.layout.pages().get(page_index) {
                let key = PageCacheKey::with_tone(page_index, meta.content_hash, scale_milli, tone);
                protected.insert(key);
                if self.cache.contains(&key) {
                    self.cache.touch(&key);
                } else {
                    all_visible_complete = false;
                    wanted.push(PageRenderRequest {
                        page_index,
                        content_hash: meta.content_hash,
                        scale_milli,
                        pixels_per_pt,
                        tone,
                    });
                }
            }
        }

        self.cache
            .clear_stale_scales_if_complete(all_visible_complete);

        // 1-screen lookahead prefetch pages.
        for page_index in prefetch {
            if visible.contains(&page_index) {
                continue;
            }
            if let Some(meta) = self.layout.pages().get(page_index) {
                let key = PageCacheKey::with_tone(page_index, meta.content_hash, scale_milli, tone);
                protected.insert(key);
                if !self.cache.contains(&key) {
                    wanted.push(PageRenderRequest {
                        page_index,
                        content_hash: meta.content_hash,
                        scale_milli,
                        pixels_per_pt,
                        tone,
                    });
                }
            }
        }

        self.cache.evict_over_budget(&protected);
        self.worker.set_wanted_pages(wanted);
    }

    /// When there is no preview, clear steps for restoration are displayed, and the text remains centered on a narrow window with line wrap.
    fn render_empty_state(&self, theme: &Theme, strings: &TypstStrings) -> AnyElement {
        let wb = &theme.colors.workbench;
        let is_error = !self.compiling && !self.diagnostics.is_empty();
        let is_blank_guide = !self.compiling && self.diagnostics.is_empty();
        let guidance = is_error
            .then(|| {
                super::diagnostics::package_guidance(
                    &self.diagnostics,
                    self.active_main_path.is_some(),
                )
            })
            .flatten();
        let (icon, message) = if self.compiling {
            ("icon/ui/refresh.svg", strings.compiling_label())
        } else if is_error {
            (
                "icon/ui/triangle-alert.svg",
                if let Some(guidance) = guidance {
                    strings.package_error_title(guidance)
                } else {
                    strings.compile_error_empty_label()
                },
            )
        } else {
            ("icon/ui/type.svg", strings.empty_preview_label())
        };
        let icon_color = if is_error {
            wb.danger
        } else {
            wb.text_tertiary
        };
        let subtitle = strings.empty_preview_subtitle();

        let hint_chip = |snippet: &'static str| {
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .border(px(1.0))
                .border_color(wb.border_subtle)
                .bg(wb.control_surface)
                .text_size(px(11.5))
                .text_color(wb.text_secondary)
                .child(snippet)
        };

        div()
            .id("typst-preview-empty")
            .debug_selector(|| "typst-preview-empty".to_owned())
            .size_full()
            .p(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(svg().path(icon).size(px(26.0)).text_color(icon_color))
            .child(
                div()
                    .w_full()
                    .text_center()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(wb.text_primary)
                    .child(message),
            )
            .when_some(guidance, |el, guidance| {
                el.child(
                    div()
                        .w_full()
                        .text_center()
                        .text_size(px(12.0))
                        .text_color(wb.text_tertiary)
                        .child(strings.package_guidance(guidance)),
                )
            })
            .when(is_blank_guide, |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(wb.text_tertiary)
                        .child(subtitle),
                )
                .child(
                    div()
                        .pt(px(6.0))
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(6.0))
                        .child(hint_chip("= Heading"))
                        .child(hint_chip("*bold*  _italic_"))
                        .child(hint_chip("$ E = m c^2 $")),
                )
            })
            .into_any_element()
    }
}

impl Render for TypstPreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // When there is a blur, the Space key is automatically released in the drag state, preventing the caret from freezing in the grab mode after switching to other panes/overlays using Alt+Tab.
        if self.pointer.space_held && !self.focus_handle.is_focused(window) {
            self.pointer.space_held = false;
        }
        let theme = current_theme(cx);
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let canvas_material = theme
            .colors
            .workbench
            .material(SurfaceKind::Solid, visual_prefs);
        let strings = TypstStrings::for_app(cx);
        let weak = cx.entity().downgrade();
        let show_pages = !self.source_empty && self.layout.page_count() > 0;
        if !show_pages {
            // Ensure GPU textures evicted while clearing or entering empty state are released promptly.
            self.flush_pending_drops(window);
        }
        let diag_bar = render_diagnostic_bar(self, weak.clone(), &theme, cx);

        let canvas_area: AnyElement = if show_pages {
            let toolbar = render_typst_toolbar(
                TypstToolbarProps {
                    layout: &self.layout,
                    has_jump_to_preview: self.embedded_in_split
                        && self.on_jump_to_preview.is_some(),
                    bottom_offset_px: 14.0,
                    preview_focus: self.focus_handle.clone(),
                    focus_handles: &self.toolbar_focus_handles,
                    weak,
                },
                &theme,
                cx,
            );
            div()
                .id("typst-canvas-host")
                .debug_selector(|| "typst-canvas-host".to_owned())
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_hidden()
                .cursor(self.pointer.cursor_style())
                .on_scroll(cx.listener(Self::on_scroll))
                .on_pinch(cx.listener(Self::on_pinch))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_left_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle_down))
                .on_mouse_move(cx.listener(Self::on_mouse_move))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
                .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up_out))
                .child(TypstCanvasElement::new(cx.entity()))
                .child(toolbar)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(self.render_empty_state(&theme, &strings))
                .into_any_element()
        };

        div()
            .id("typst-preview-root")
            .debug_selector(|| "typst-preview-root".to_owned())
            .size_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(canvas_material.background)
            .tab_index(0)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .child(canvas_area)
            .children(diag_bar)
    }
}

fn page_center_dist(layout: &TypstPreviewLayout, page_index: usize, center_y: f64) -> f64 {
    layout.page_rect(page_index).map_or(f64::INFINITY, |rect| {
        ((rect.y + f64::from(rect.height) * 0.5) - center_y).abs()
    })
}
