// @author kongweiguang

//! Pointer, scrollbar-scrubbing, keyboard, link-click, and inline page-jump
//! interaction handlers for [`PdfViewerView`].

use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gmark_ui::actions::DismissTransientUi;
use gpui::*;

use super::PdfViewerView;
use super::layout::FitMode;
use crate::actions::{PdfKeyAction, build_pdf_context_menu, classify_pdf_key_action};
use crate::engine::text::PdfLinkTarget;
use crate::i18n::PdfStrings;

const WHEEL_LINE_HEIGHT_PX: f32 = 42.0;
const WHEEL_ZOOM_STEP: f32 = 1.12;

impl PdfViewerView {
    /// Opens the inline page-jump input in the floating toolbar and selects the current 1-based page number.
    /// 页表可能来自上一次加载，只有当前文档就绪后才能聚焦实际挂载的输入框。
    pub fn open_page_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_find() {
            return;
        }
        self.page_jump_open = true;
        let current = self
            .layout
            .current_page()
            .saturating_add(1)
            .min(self.layout.page_count())
            .to_string();
        let input_focus = self.page_jump_input.read(cx).focus_handle(cx);
        self.page_jump_input.update(cx, |input, cx| {
            input.set_text(current, cx);
            input.select_all(cx);
        });
        window.focus(&input_focus, cx);
        cx.notify();
    }

    /// Closes the inline page-jump input and returns keyboard focus to the PDF canvas.
    pub fn close_page_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_jump_open {
            self.page_jump_open = false;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub(super) fn commit_page_jump(&mut self, raw: &str, cx: &mut Context<Self>) {
        self.page_jump_open = false;
        self.pending_focus_canvas = true;
        if let Ok(page_1_based) = raw.trim().parse::<u32>()
            && page_1_based > 0
        {
            let clamped = page_1_based
                .saturating_sub(1)
                .min(self.layout.page_count().saturating_sub(1));
            self.layout.scroll_to_page(clamped);
            self.request_wanted();
        }
        cx.notify();
    }

    /// 处理滚轮平移以及 `Ctrl`/`Cmd` + 滚轮缩放。
    ///
    /// 鼠标滚轮（`ScrollDelta::Lines`）按固定档位倍率缩放；触摸板 `Ctrl` + 双指滚动
    /// （`ScrollDelta::Pixels`）高频发送细粒度像素增量，按像素幅度折算倍率以保持平滑。
    pub(super) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = event.delta.pixel_delta(px(WHEEL_LINE_HEIGHT_PX));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if event.modifiers.control || event.modifiers.platform {
            if dy.abs() > 0.01 {
                let factor = match event.delta {
                    ScrollDelta::Lines(_) => {
                        if dy > 0.0 {
                            WHEEL_ZOOM_STEP
                        } else {
                            1.0 / WHEEL_ZOOM_STEP
                        }
                    }
                    ScrollDelta::Pixels(_) => (1.0 + dy / 240.0).clamp(0.5, 2.0),
                };
                self.layout.zoom_at(
                    self.layout.zoom() * factor,
                    self.local_point(event.position),
                );
                self.request_wanted();
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if dy != 0.0 {
            self.scroll_dir_down = dy < 0.0;
        }
        self.layout.scroll_by(-dx, f64::from(-dy));
        self.request_wanted();
        cx.notify();
        cx.stop_propagation();
    }

    /// 处理触摸板双指捏合手势，围绕手势锚点按比例缩放 PDF 视口。
    pub(super) fn on_pinch(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.phase == TouchPhase::Moved
            && event.delta.is_finite()
            && event.delta.abs() >= 1e-5
        {
            let factor = (1.0 + event.delta).clamp(0.25, 4.0);
            self.layout.zoom_at(
                self.layout.zoom() * factor,
                self.local_point(event.position),
            );
            self.request_wanted();
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn on_left_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_jump_open = false;
        window.focus(&self.focus_handle, cx);
        let local = self.local_point(event.position);
        if let Some(dir_down) = self
            .pointer
            .try_begin_scrollbar_drag(local, &mut self.layout)
        {
            self.scroll_dir_down = dir_down;
            self.request_wanted();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.pointer.space_held {
            self.pointer.begin_pan(event.position, &self.layout);
            cx.notify();
            return;
        }
        self.pointer.pending_link = (event.click_count == 1)
            .then(|| {
                let (page, x, y) = self.layout.hit_test_page(local.0, local.1)?;
                let target = self.cache.peek_text(page)?.hit_link(x, y)?.target.clone();
                Some((event.position, target))
            })
            .flatten();
        self.pointer
            .begin_selection(event.click_count, local, &self.layout);
        cx.notify();
    }

    pub(super) fn on_middle_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page_jump_open = false;
        window.focus(&self.focus_handle, cx);
        self.pointer.begin_pan(event.position, &self.layout);
        cx.notify();
    }

    pub(super) fn on_right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let request = build_pdf_context_menu(
            self.title(),
            f32::from(event.position.x),
            f32::from(event.position.y),
            self.selected_text().is_some(),
            &PdfStrings::for_app(cx),
        );
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request,
            },
            window,
            cx,
        );
        cx.stop_propagation();
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.local_point(event.position);
        if let Some(dir_down) = self
            .pointer
            .update_scrollbar_drag(local.1, &mut self.layout)
        {
            self.scroll_dir_down = dir_down;
            self.request_wanted();
            cx.notify();
            return;
        }
        if let Some(dir_down) = self.pointer.update_pan(event.position, &mut self.layout) {
            self.scroll_dir_down = dir_down;
            self.request_wanted();
            cx.notify();
            return;
        }
        if self
            .pointer
            .update_move(event.position, local, &self.layout, &self.cache)
        {
            cx.notify();
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dirty, link) = self.pointer.finish(Some(event.position));
        if let Some(target) = link {
            self.activate_link(target, window, cx);
        }
        if dirty {
            cx.notify();
        }
    }

    pub(super) fn on_mouse_up_out(
        &mut self,
        _: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pointer.finish(None).0 {
            cx.notify();
        }
    }

    pub(super) fn on_dismiss_transient_ui(
        &mut self,
        _: &DismissTransientUi,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page_jump_open {
            self.close_page_jump(window, cx);
        } else if self.find.open {
            self.close_find(window, cx);
        } else if self.pointer.selection.take().is_some() {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input_focused = self.is_text_input_focused(window, cx);
        let Some(action) = classify_pdf_key_action(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers,
            input_focused,
        ) else {
            return;
        };
        match action {
            PdfKeyAction::ZoomIn => self.zoom_in(cx),
            PdfKeyAction::ZoomOut => self.zoom_out(cx),
            PdfKeyAction::ZoomReset => self.zoom_reset(cx),
            PdfKeyAction::FitWidth => self.set_fit_mode(FitMode::Width, cx),
            PdfKeyAction::FitPage => self.set_fit_mode(FitMode::Page, cx),
            PdfKeyAction::OpenFind => self.open_find(window, cx),
            PdfKeyAction::GoToPage => self.open_page_jump(window, cx),
            PdfKeyAction::CopySelection => {
                if !self.copy_selection(cx) {
                    return;
                }
            }
            PdfKeyAction::SelectPageText => self.select_current_page_text(cx),
            PdfKeyAction::FindNext => self.find_next(cx),
            PdfKeyAction::FindPrev => self.find_previous(cx),
            PdfKeyAction::Escape => {
                if self.page_jump_open {
                    self.close_page_jump(window, cx);
                } else if self.find.open {
                    self.close_find(window, cx);
                } else if self.pointer.selection.take().is_some() {
                    cx.notify();
                } else {
                    return;
                }
            }
            PdfKeyAction::HoldSpace => {
                self.pointer.space_held = true;
                cx.notify();
                return;
            }
            PdfKeyAction::PrevPage => self.prev_page(cx),
            PdfKeyAction::NextPage => self.next_page(cx),
            PdfKeyAction::FirstPage => self.go_to_page(0, cx),
            PdfKeyAction::LastPage => {
                self.go_to_page(self.layout.page_count().saturating_sub(1), cx)
            }
            PdfKeyAction::ScrollDown => {
                self.scroll_dir_down = true;
                self.layout.scroll_by(0.0, 64.0);
                self.request_wanted();
                cx.notify();
            }
            PdfKeyAction::ScrollUp => {
                self.scroll_dir_down = false;
                self.layout.scroll_by(0.0, -64.0);
                self.request_wanted();
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    pub(super) fn on_key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key.as_str() == "space" && self.pointer.space_held {
            self.pointer.space_held = false;
            cx.notify();
        }
    }

    fn activate_link(
        &mut self,
        target: PdfLinkTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            PdfLinkTarget::Page(p) => self.go_to_page(p, cx),
            PdfLinkTarget::Uri(url) => {
                if let Err(err) = self.hooks.system_actions.open_external_url(&url) {
                    let msg = PdfStrings::for_app(cx).open_url_failed_notice(&err.to_string());
                    self.emit_notice(NoticeLevel::Warning, msg, window, cx);
                }
            }
        }
    }

    fn is_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        (self.find.open && self.find.input.read(cx).focus_handle(cx).is_focused(window))
            || (self.page_jump_open
                && self
                    .page_jump_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
    }

    fn local_point(&self, pos: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(pos.x - self.canvas_origin.x),
            f32::from(pos.y - self.canvas_origin.y),
        )
    }
}
