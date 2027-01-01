// @author kongweiguang

//! Select the link URL of the floating toolbar and enter it into the controller to reuse the shared single-line control [`gmark_ui::TextInput`].

use gmark_ui::theme::{Theme, workbench::SurfaceKind};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_ui::{TextInput, TextInputOptions};
use gpui::prelude::FluentBuilder;

use super::*;

/// Render the layout and theme context required for the overlay that displays the inline link URL.
pub(super) struct LinkEditorRenderSpec<'a> {
    pub(super) theme: &'a Theme,
    pub(super) position: ToolbarPosition,
    pub(super) toolbar_width: f32,
    pub(super) text_bounds: Bounds<Pixels>,
    pub(super) owner_viewport: Bounds<Pixels>,
    pub(super) opens_above: bool,
    pub(super) max_height: f32,
}

impl Block {
    /// Returns the URL of the currently selected floating toolbar that is enabled. This function works only if such a toolbar exists.
    pub fn selection_toolbar_link_input(&self) -> Option<&Entity<TextInput>> {
        self.selection_toolbar_link_input.as_ref()
    }

    /// The preview cannot create a writable overlay; pre-cache the input focus to prevent reentrancy of the callback when submitting the borrowed input entity.
    pub fn open_selection_link_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_read_only() {
            self.clear_selection_link_editor_state();
            cx.notify();
            return;
        }
        let Some(range) = self.selection_toolbar_range() else {
            return;
        };
        let target = self
            .record
            .title
            .selection_link_destination(range.clone())
            .unwrap_or_default();
        let had_target = self.record.title.selection_has_link(range.clone());
        let parent_submit = cx.entity().downgrade();
        let parent_cancel = cx.entity().downgrade();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "https://example.com".into(),
                    sanitize_newlines: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_text_silent(target, cx);
            input.on_submit(move |destination, window, cx| {
                let destination = {
                    let destination = destination.trim();
                    (!destination.is_empty()).then(|| destination.to_owned())
                };
                let _ = parent_submit.update(cx, |block, cx| {
                    block.commit_selection_link_destination(destination, window, cx)
                });
            });
            input.on_cancel(move |window, cx| {
                let _ = parent_cancel.update(cx, |block, cx| {
                    block.cancel_selection_link_editor(window, cx)
                });
            });
            input
        });
        let focus_handle = input.read(cx).focus_handle(cx);
        focus_handle.focus(window, cx);
        self.selection_toolbar_link_focus = Some(focus_handle);
        self.selection_toolbar_link_input = Some(input);
        self.selection_toolbar_link_range = Some(range);
        self.selection_toolbar_link_had_target = had_target;
        self.selection_toolbar_overflow_open = false;
        self.selection_toolbar_type_menu_open = false;
        cx.notify();
    }

    /// Submit the value of the current link input box, or clear the links within the selection when `remove == true` is triggered.
    pub fn commit_selection_link_editor(
        &mut self,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let destination = if remove {
            None
        } else {
            self.selection_toolbar_link_input
                .as_ref()
                .map(|input| input.read(cx).text().trim().to_owned())
                .filter(|target| !target.is_empty())
        };
        self.commit_selection_link_destination(destination, window, cx);
    }

    /// The submitted link target only changes the link properties while retaining the selection; the read-only view discards late submissions without changing the focus.
    fn commit_selection_link_destination(
        &mut self,
        destination: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            self.clear_selection_link_editor_state();
            cx.notify();
            return;
        }
        let Some(range) = self.selection_toolbar_link_range.clone() else {
            return;
        };
        let mut next_title = self.record.title.clone();
        if next_title.set_inline_link_destination(range.clone(), destination) {
            self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
            self.apply_title_edit(
                next_title,
                range.end,
                crate::blocks::runtime::TitleEditOptions {
                    selected_range_clean: Some(range),
                    selected_range_reversed: Some(self.selection_reversed),
                    ..Default::default()
                },
                cx,
            );
        }
        self.close_selection_link_editor(window, cx);
    }

    fn cancel_selection_link_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_selection_link_editor(window, cx);
    }

    /// The reject or late action only clears the overlay, without taking over the focus that has already been transferred to the user.
    fn clear_selection_link_editor_state(&mut self) {
        self.selection_toolbar_link_input = None;
        self.selection_toolbar_link_focus = None;
        self.selection_toolbar_link_range = None;
        self.selection_toolbar_link_had_target = false;
    }

    /// Only the cache handle is used to restore the input focus, which avoids real-time reentrancy and prevents late cancels from taking away the search box.
    fn close_selection_link_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let return_focus = self
            .selection_toolbar_link_focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window));
        self.clear_selection_link_editor_state();
        if return_focus {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    /// The render is connected to the inline link URL next to the floating format bar, allowing you to edit the overlay.
    pub(super) fn render_selection_link_editor(
        &self,
        spec: LinkEditorRenderSpec<'_>,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let LinkEditorRenderSpec {
            theme,
            position,
            toolbar_width,
            text_bounds,
            owner_viewport,
            opens_above: link_editor_above,
            max_height: link_editor_max_height,
        } = spec;
        let input = self.selection_toolbar_link_input.as_ref()?.clone();
        let d = &theme.dimensions;
        let palette = &theme.colors.workbench;
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let material = palette.material(SurfaceKind::Elevated, visual_preferences);
        let solid_material = palette.material(SurfaceKind::Solid, visual_preferences);
        let strings = cx.global::<I18nManager>().strings();
        let apply_label = strings
            .slash_commands
            .get("apply_link")
            .cloned()
            .unwrap_or_else(|| "Apply".to_owned());
        let remove_label = strings
            .slash_commands
            .get("remove_link")
            .cloned()
            .unwrap_or_else(|| "Remove".to_owned());
        let popover_min_left = (f32::from(text_bounds.left()) + VIEWPORT_INSET)
            .max(f32::from(owner_viewport.left()) + VIEWPORT_INSET);
        let popover_right = (f32::from(text_bounds.right()).min(f32::from(owner_viewport.right()))
            - VIEWPORT_INSET)
            .max(popover_min_left + 1.0);
        let popover_width = 292.0_f32.min(popover_right - popover_min_left);
        let popover_window_left = (position.left + toolbar_width - popover_width).clamp(
            popover_min_left,
            (popover_right - popover_width).max(popover_min_left),
        );
        let popover = div()
            .id("selection-toolbar-link-editor")
            .debug_selector(|| "selection-toolbar-link-editor".to_owned())
            .absolute()
            .left(px(popover_window_left - position.left))
            .w(px(popover_width))
            .max_h(px(link_editor_max_height))
            .overflow_y_scroll()
            .p(px(6.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .bg(material.background)
            .border(px(d.dialog_border_width))
            .border_color(material.border)
            .rounded(px(10.0))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_1()
                    .h(px(28.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .border(px(d.dialog_border_width))
                    .border_color(solid_material.border)
                    .bg(solid_material.background)
                    .child(gmark_ui::text_input_host(&input)),
            )
            .when(self.selection_toolbar_link_had_target, |popover| {
                popover.child(
                    div()
                        .id("selection-toolbar-link-remove")
                        .h(px(28.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .text_size(px(d.menu_text_size))
                        .text_color(palette.text_secondary)
                        .hover(|button| button.bg(palette.control_hover))
                        .cursor_pointer()
                        .child(remove_label)
                        .on_click(cx.listener(|block, _event, window, cx| {
                            block.commit_selection_link_editor(true, window, cx);
                        })),
                )
            })
            .child(
                div()
                    .id("selection-toolbar-link-apply")
                    .h(px(28.0))
                    .px(px(9.0))
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .text_size(px(d.menu_text_size))
                    .text_color(palette.text_inverse)
                    .bg(palette.accent)
                    .hover(|button| button.bg(palette.accent_hover))
                    .cursor_pointer()
                    .child(apply_label)
                    .on_click(cx.listener(|block, _event, window, cx| {
                        block.commit_selection_link_editor(false, window, cx);
                    })),
            );
        Some(if link_editor_above {
            popover.bottom(px(TOOLBAR_HEIGHT + 4.0))
        } else {
            popover.top(px(TOOLBAR_HEIGHT + 4.0))
        })
    }
}
