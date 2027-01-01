// @author kongweiguang

use super::*;

/// Marking of the render status of task list items.
#[derive(Clone, Copy)]
pub(super) struct TaskListRenderFlags {
    pub(super) focused: bool,
    pub(super) is_placeholder: bool,
    pub(super) checked: bool,
    pub(super) showing_rendered_image: bool,
}

/// Render parameters for the content shared between list items and task items.
#[derive(Clone, Copy)]
pub(super) struct ListItemBodySpec {
    pub(super) focused: bool,
    pub(super) is_placeholder: bool,
    pub(super) showing_rendered_image: bool,
    pub(super) checked_task: bool,
    pub(super) text_color: Hsla,
    pub(super) image_max_height: f32,
}

/// The list items share the same row structure with tasks, consisting of a "left marker column" and a "right content column".
pub(super) struct ListItemRowSpec {
    pub(super) marker_width: f32,
    pub(super) marker_slot: Div,
    pub(super) body: ListItemBodySpec,
}

impl Block {
    /// Unify the formatting of unordered lists, ordered lists, and task list items, ensuring that
    /// the baseline, spacing, and text layout of the first line of each type of list are exactly
    /// the same as those of the token.
    pub(super) fn render_list_item_row(
        &self,
        focused_base: Stateful<Div>,
        spec: ListItemRowSpec,
        env: BlockRenderEnv<'_>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let d = &env.theme.dimensions;
        let typo = &env.theme.markdown_style.typography;
        let first_line_height = typo.text_size * typo.text_line_height;
        focused_base
            .text_size(px(typo.text_size))
            .text_color(spec.body.text_color)
            .line_height(rems(typo.text_line_height))
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(d.list_marker_gap))
            .children([
                spec.marker_slot
                    .w(px(spec.marker_width))
                    .h(px(first_line_height))
                    .flex_shrink_0()
                    .flex(),
                self.render_list_item_body(spec.body, env, window, cx),
            ])
            .into_any_element()
    }

    /// Unify the content columns of unordered lists, ordered lists, and task lists (including
    /// resource cards, independent images, text, or a combination of these). Eliminate duplicate
    /// branches in three locations, while maintaining the transparency of completed task items and
    /// the semantic meaning of deletion lines.
    pub(super) fn render_list_item_body(
        &self,
        spec: ListItemBodySpec,
        env: BlockRenderEnv<'_>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = env.theme;
        let d = &theme.dimensions;
        let typo = &theme.markdown_style.typography;
        let col = div().min_w(px(0.0)).flex_grow_1();
        if self.record.resource.is_some() && (!spec.focused || self.resource_selected) {
            return col
                .when(spec.checked_task, |c| c.opacity(0.82))
                .child(self.render_resource_content(theme, cx));
        }
        if spec.showing_rendered_image {
            let viewport_width = f32::from(window.viewport_size().width.max(px(1.0)));
            let resize_basis_width = effective_list_item_image_width(self, viewport_width, d);
            if let Some(mut runtime) = self.image_runtime().cloned() {
                let width_percent = self.current_image_width_percent();
                let explicit_width = self.has_explicit_image_width();
                runtime.width_percent = width_percent;
                let max_width = Length::Definite(relative(f32::from(width_percent) / 100.0));
                return col.when(spec.checked_task, |c| c.opacity(0.82)).child(
                    self.render_image_content(
                        runtime,
                        ImageBoxLayout {
                            max_width,
                            explicit_width,
                            max_height: px(spec.image_max_height),
                            placeholder_height: px(d.image_root_placeholder_height),
                            resize_basis_width,
                            allow_resize: true,
                        },
                        env,
                        ImageRetryTarget::Standalone,
                        cx,
                    ),
                );
            }
        }
        col.when(spec.checked_task, |c| c.opacity(0.76).line_through())
            .child(self.render_text_or_mixed_inline_visuals(
                theme,
                spec.focused,
                spec.is_placeholder,
                None,
                InlineTextStyle {
                    base_color: spec.text_color,
                    font_size: typo.text_size,
                    font_weight: FontWeight::NORMAL,
                },
                cx,
            ))
    }

    /// Render task item checkbox and text.
    pub(super) fn render_task_list_content(
        &mut self,
        focused_base: Stateful<Div>,
        flags: TaskListRenderFlags,
        env: BlockRenderEnv<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let TaskListRenderFlags {
            focused,
            is_placeholder,
            checked,
            showing_rendered_image,
        } = flags;
        let theme = env.theme;
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let blocks = &theme.markdown_style.blocks;
        let checkbox_size = d.task_checkbox_size.max(15.0);
        let checkbox_radius = d.task_checkbox_radius.max(4.0);
        let check_icon_size = d.task_checkbox_check_size.max(10.5);
        let marker_width = d.list_marker_width.max(checkbox_size);
        let checkbox = div()
            .id(ElementId::Name(
                format!("task-checkbox-{}", self.record.id).into(),
            ))
            .debug_selector(|| "task-checkbox".to_owned())
            .size(px(checkbox_size))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(checkbox_radius))
            .border(px(d.task_checkbox_border_width.max(1.25)))
            .border_color(if checked {
                c.task_checkbox_checked_bg
            } else {
                c.task_checkbox_border
            })
            .bg(if checked {
                c.task_checkbox_checked_bg
            } else {
                c.task_checkbox_bg
            })
            .text_color(c.task_checkbox_check);
        let checkbox = if self.is_read_only() {
            checkbox
        } else {
            let accent = wb.accent;
            checkbox
                .cursor_pointer()
                .hover(move |this| {
                    if checked {
                        this.opacity(0.90)
                    } else {
                        this.border_color(accent).bg(accent.opacity(0.08))
                    }
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(Self::on_task_checkbox_mouse_down),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(Self::on_task_checkbox_mouse_up),
                )
        };
        let task_text_color = if checked {
            c.task_checked_text
        } else {
            c.text_default
        };
        let focused_base = focused_base.debug_selector(move || {
            if checked {
                "task-item-checked".to_owned()
            } else {
                "task-item-unchecked".to_owned()
            }
        });
        let marker_slot = div()
            .items_center()
            .justify_center()
            .child(checkbox.children(checked.then(|| {
                svg()
                    .path(CHECK_ICON)
                    .size(px(check_icon_size))
                    .text_color(c.task_checkbox_check)
                    .debug_selector(|| "task-checkbox-check".to_owned())
            })));
        self.render_list_item_row(
            focused_base,
            ListItemRowSpec {
                marker_width,
                marker_slot,
                body: ListItemBodySpec {
                    focused,
                    is_placeholder,
                    showing_rendered_image,
                    checked_task: checked,
                    text_color: task_text_color,
                    image_max_height: blocks.image_root_max_height,
                },
            },
            env,
            window,
            cx,
        )
    }
}
