// @author kongweiguang

//! Compact top-right floating PDF search bar backed by `gmark_ui::TextInput`.
//!
//! Surface fill, border, and shadow are resolved via
//! `WorkbenchThemeTokens::material(SurfaceKind::Elevated, visual_preferences)` and the
//! input is mounted through `gmark_ui::text_input_host` so it never collapses to 1px
//! inside horizontal flex containers and retains full IME / clipboard editing.

use std::sync::Arc;

use gmark_ui::{
    TextInput, text_input_host,
    theme::{SurfaceKind, Theme},
    ui_tooltip,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use super::PdfViewerView;
use super::layout::PdfLayout;
use crate::engine::PdfEngine;
use crate::engine::text::SearchMatch;
use crate::i18n::PdfStrings;

/// Mutable in-document search state shared by `PdfViewerView` and `render_pdf_find_bar`.
pub struct PdfFindState {
    pub open: bool,
    pub input: Entity<TextInput>,
    pub query: String,
    pub search_id: u64,
    pub matches: Vec<SearchMatch>,
    pub active_match: Option<usize>,
    pub in_progress: bool,
    pub truncated: bool,
    pub debounce_task: Option<Task<()>>,
    pub button_focus_handles: [FocusHandle; 3],
}

impl PdfFindState {
    /// Creates closed find state backed by a dedicated single-line `TextInput`.
    #[must_use]
    pub fn new(input: Entity<TextInput>, button_focus_handles: [FocusHandle; 3]) -> Self {
        Self {
            open: false,
            input,
            query: String::new(),
            search_id: 0,
            matches: Vec::new(),
            active_match: None,
            in_progress: false,
            truncated: false,
            debounce_task: None,
            button_focus_handles,
        }
    }

    /// Cancels any active search and resets collected matches.
    pub fn clear_results(&mut self, engine: &PdfEngine) {
        self.debounce_task = None;
        engine.cancel_search();
        self.matches.clear();
        self.active_match = None;
        self.in_progress = false;
        self.truncated = false;
    }

    /// Closes the find bar and cancels active searches.
    pub fn close(&mut self, engine: &PdfEngine) {
        self.open = false;
        self.clear_results(engine);
    }

    /// Starts a fresh background search on `engine` for the current trimmed query.
    pub fn start_search(
        &mut self,
        engine: &PdfEngine,
        doc_id: u64,
        from_page: u32,
        doc_ready: bool,
    ) {
        self.matches.clear();
        self.active_match = None;
        self.truncated = false;
        let trimmed = self.query.trim().to_owned();
        if trimmed.is_empty() || !doc_ready {
            self.in_progress = false;
            engine.cancel_search();
            return;
        }
        self.in_progress = true;
        self.search_id = engine.start_search(doc_id, trimmed, from_page);
    }

    /// Appends incremental matches and reveals the first hit when transitioning from empty.
    pub fn push_matches(
        &mut self,
        search_id: u64,
        batch: Vec<SearchMatch>,
        layout: &mut PdfLayout,
    ) -> bool {
        if search_id != self.search_id {
            return false;
        }
        let was_empty = self.matches.is_empty();
        self.matches.extend(batch);
        if was_empty && !self.matches.is_empty() {
            self.active_match = Some(0);
            self.reveal_active(layout);
        }
        true
    }

    /// Marks the active search finished and records whether `MATCH_LIMIT` was reached.
    pub fn mark_finished(&mut self, search_id: u64, truncated: bool) -> bool {
        if search_id != self.search_id {
            return false;
        }
        self.in_progress = false;
        self.truncated = truncated;
        true
    }

    /// Steps to the next or previous match (wrapping around) and scrolls it into view.
    pub fn step(&mut self, forward: bool, layout: &mut PdfLayout) -> bool {
        let len = self.matches.len();
        if len == 0 {
            return false;
        }
        let next = match (self.active_match, forward) {
            (None, true) => 0,
            (None, false) => len - 1,
            (Some(idx), true) => (idx + 1) % len,
            (Some(idx), false) => (idx + len - 1) % len,
        };
        self.active_match = Some(next);
        self.reveal_active(layout);
        true
    }

    /// Scrolls `layout` so the currently active match is comfortably visible.
    pub fn reveal_active(&self, layout: &mut PdfLayout) {
        let Some(found) = self.active_match.and_then(|idx| self.matches.get(idx)) else {
            return;
        };
        if let Some(&rect) = found.rects.first() {
            layout.reveal_rect(found.page, rect);
        } else {
            layout.scroll_to_page(found.page);
        }
    }

    /// Renders the floating find bar wired to `weak` when `self.open` is true.
    pub fn render_overlay(
        &self,
        weak: WeakEntity<PdfViewerView>,
        theme: &Theme,
        cx: &App,
    ) -> Option<AnyElement> {
        self.open.then(|| {
            render_pdf_find_bar(
                PdfFindBarProps {
                    input: &self.input,
                    has_query: !self.query.trim().is_empty(),
                    active_index: self.active_match,
                    match_count: self.matches.len(),
                    searching: self.in_progress,
                    truncated: self.truncated,
                    button_focus_handles: &self.button_focus_handles,
                    theme,
                    on_action: Arc::new(move |act, w, cx| {
                        let _ = weak.update(cx, |this, cx| match act {
                            PdfFindBarAction::Previous => this.find_previous(cx),
                            PdfFindBarAction::Next => this.find_next(cx),
                            PdfFindBarAction::Close => this.close_find(w, cx),
                        });
                    }),
                },
                cx,
            )
        })
    }
}

/// Semantic actions emitted by the floating PDF search bar buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfFindBarAction {
    Previous,
    Next,
    Close,
}

/// Callback invoked when prev/next/close buttons in the PDF find bar activate.
pub type PdfFindBarCallback = Arc<dyn Fn(PdfFindBarAction, &mut Window, &mut App) + Send + Sync>;

/// Parameters required to render the floating PDF search bar.
pub struct PdfFindBarProps<'a> {
    pub input: &'a Entity<TextInput>,
    pub has_query: bool,
    pub active_index: Option<usize>,
    pub match_count: usize,
    pub searching: bool,
    pub truncated: bool,
    pub button_focus_handles: &'a [FocusHandle; 3],
    pub theme: &'a Theme,
    pub on_action: PdfFindBarCallback,
}

/// Renders the compact top-right floating PDF find bar with live match counter
/// and keyboard-accessible Prev / Next / Close controls.
pub fn render_pdf_find_bar(props: PdfFindBarProps<'_>, cx: &App) -> AnyElement {
    let wb = &props.theme.colors.workbench;
    let visual_preferences = VisualPreferencesManager::resolved_in(cx);
    let material = wb.material(SurfaceKind::Elevated, visual_preferences);
    let show_shadow = !visual_preferences.high_contrast && material.shadow.a > 0.0;
    let strings = PdfStrings::for_app(cx);

    let counter_text = strings.find_counter(
        props.has_query,
        props.active_index,
        props.match_count,
        props.searching,
        props.truncated,
    );
    let no_results = props.has_query && props.match_count == 0 && !props.searching;
    let counter_color = if no_results {
        wb.warning
    } else {
        wb.text_tertiary
    };
    let can_step = props.match_count > 0;

    let prev_btn = find_icon_button(
        "pdf-find-prev",
        "icon/ui/chevron-up.svg",
        strings.find_prev_tooltip(),
        PdfFindBarAction::Previous,
        props.button_focus_handles[0].clone(),
        !can_step,
        props.theme,
        Arc::clone(&props.on_action),
    );
    let next_btn = find_icon_button(
        "pdf-find-next",
        "icon/ui/chevron-down.svg",
        strings.find_next_tooltip(),
        PdfFindBarAction::Next,
        props.button_focus_handles[1].clone(),
        !can_step,
        props.theme,
        Arc::clone(&props.on_action),
    );
    let close_btn = find_icon_button(
        "pdf-find-close",
        "icon/ui/close.svg",
        strings.close_find_tooltip(),
        PdfFindBarAction::Close,
        props.button_focus_handles[2].clone(),
        false,
        props.theme,
        props.on_action,
    );

    let input_box = div()
        .id("pdf-find-input-shell")
        .debug_selector(|| "pdf-find-input-shell".to_owned())
        .flex_1()
        .min_w(px(120.0))
        .h(px(28.0))
        .pl(px(4.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            svg()
                .path("icon/ui/search.svg")
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(if no_results {
                    wb.warning
                } else {
                    wb.text_tertiary
                }),
        )
        .child(text_input_host(props.input));

    let bar = div()
        .id("pdf-find-bar")
        .debug_selector(|| "pdf-find-bar".to_owned())
        .w(px(336.0))
        .max_w_full()
        .h(px(40.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(10.0))
        .border(px(1.0))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |this| this.shadow_md())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation();
        })
        .child(input_box)
        .when(!counter_text.is_empty(), |this| {
            this.child(
                div()
                    .id("pdf-find-counter")
                    .debug_selector(|| "pdf-find-counter".to_owned())
                    .flex_shrink_0()
                    .px(px(4.0))
                    .text_size(px(11.5))
                    .text_color(counter_color)
                    .child(counter_text),
            )
        })
        .child(prev_btn)
        .child(next_btn)
        .child(close_btn);

    div()
        .absolute()
        .top(px(12.0))
        .right(px(16.0))
        .left(px(16.0))
        .flex()
        .justify_end()
        .child(bar)
        .into_any_element()
}

// reason: compact find-bar icon button takes explicit id/icon/tooltip/action/focus/theme; remove when: find controls share a generic button spec.
#[allow(clippy::too_many_arguments)]
fn find_icon_button(
    id: &'static str,
    icon: &'static str,
    tooltip: SharedString,
    action: PdfFindBarAction,
    focus: FocusHandle,
    disabled: bool,
    theme: &Theme,
    on_action: PdfFindBarCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let pointer_focus = focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let icon_color = if disabled { wb.text_tertiary } else { wb.icon };

    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(26.0))
        .flex_shrink_0()
        .tab_index(0)
        .track_focus(&focus)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .when(!disabled, |this| {
            this.cursor_pointer()
                .hover(|button| button.bg(wb.control_hover))
        })
        .focus(|button| button.border_color(wb.focus_ring))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(svg().path(icon).size(px(13.0)).text_color(icon_color))
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            if disabled {
                return;
            }
            pointer_focus.focus(window, cx);
            click_cb(action, window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if !disabled && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_cb(action, window, cx);
                cx.stop_propagation();
            }
        })
        .into_any_element()
}
