// @author kongweiguang

//! Header render: Supports clicking on icons to switch between 5 variants (Note/Tip/Important/Warning/Caution), and the fold button can be displayed when hovered over.

use gmark_ui::theme::workbench::SurfaceKind;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use uuid::Uuid;

use super::*;
use crate::blocks::CalloutVariant;

#[derive(Default)]
pub struct CalloutVariantPickerStore {
    open_block: Option<Uuid>,
}

impl Global for CalloutVariantPickerStore {}

impl CalloutVariantPickerStore {
    pub fn is_open(block_id: Uuid, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|store| store.open_block == Some(block_id))
    }

    pub fn open_block(cx: &App) -> Option<Uuid> {
        cx.try_global::<Self>().and_then(|store| store.open_block)
    }

    pub fn toggle(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        if store.open_block == Some(block_id) {
            store.open_block = None;
        } else {
            store.open_block = Some(block_id);
        }
    }

    pub fn close(cx: &mut App) -> bool {
        let was_open = cx
            .try_global::<Self>()
            .is_some_and(|store| store.open_block.is_some());
        if was_open {
            cx.global_mut::<Self>().open_block = None;
        }
        was_open
    }

    pub fn remove_block(block_id: Uuid, cx: &mut App) {
        if cx
            .try_global::<Self>()
            .is_some_and(|store| store.open_block == Some(block_id))
        {
            cx.global_mut::<Self>().open_block = None;
        }
    }
}

impl Block {
    /// Render callouts, icon variants, and fold states, fully utilizing `Theme.markdown_style` and semantic `ThemeColors`.
    pub(super) fn render_callout_content(
        &mut self,
        focused_base: Stateful<Div>,
        focused: bool,
        is_placeholder: bool,
        variant: CalloutVariant,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ms = &theme.markdown_style;
        let typo = &ms.typography;
        let blocks = &ms.blocks;
        let wb = &theme.colors.workbench;
        let title_weight = typo.callout_title_weight.to_font_weight();
        let (accent, _) = callout_accent_and_background(variant, theme);
        let title_is_empty = self.record.title.visible_text().is_empty();
        let show_static_default_label = title_is_empty && !focused;
        let header_label = SharedString::from(variant.label());
        let header_text = if show_static_default_label {
            div()
                .min_w(px(0.0))
                .flex_grow_1()
                .text_size(px(typo.text_size))
                .line_height(relative(typo.text_line_height))
                .font_weight(title_weight)
                .text_color(accent)
                .child(header_label.clone())
                .into_any_element()
        } else if self.record.resource.is_some() && (!focused || self.resource_selected) {
            div()
                .min_w(px(0.0))
                .flex_grow_1()
                .child(self.render_resource_content(theme, cx))
                .into_any_element()
        } else {
            div()
                .min_w(px(0.0))
                .flex_grow_1()
                .text_size(px(typo.text_size))
                .line_height(relative(typo.text_line_height))
                .font_weight(title_weight)
                .text_color(accent)
                .child(self.render_text_or_mixed_inline_visuals(
                    theme,
                    focused,
                    is_placeholder,
                    Some((header_label, Some(accent))),
                    InlineTextStyle {
                        base_color: accent,
                        font_size: typo.text_size,
                        font_weight: title_weight,
                    },
                    cx,
                ))
                .into_any_element()
        };

        let block_id = self.record.id;
        let header_group: SharedString = format!("callout-header-{block_id}").into();
        let collapsed = self.presentation_collapsed;
        let first_line_height = typo.text_size * typo.text_line_height;
        // When not folded, the fold button appears faintly when hovered over it. When folded, it becomes visible for easy one-click unfolding.
        let fold_button = self.render_fold_button(theme, false, cx).map(|button| {
            div()
                .h(px(first_line_height))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(!collapsed, |slot| {
                    slot.opacity(0.0)
                        .group_hover(header_group.clone(), |this| this.opacity(1.0))
                })
                .child(button)
        });

        let picker_open = !self.is_read_only() && CalloutVariantPickerStore::is_open(block_id, cx);
        let variant_menu = picker_open.then(|| {
            let visual_prefs = VisualPreferencesManager::resolved_in(cx);
            let material = wb.material(SurfaceKind::Elevated, visual_prefs);
            let variants = [
                CalloutVariant::Note,
                CalloutVariant::Tip,
                CalloutVariant::Important,
                CalloutVariant::Warning,
                CalloutVariant::Caution,
            ];
            let weak = cx.entity().downgrade();
            deferred(
                div()
                    .id(SharedString::from(format!(
                        "callout-variant-menu-{block_id}"
                    )))
                    .debug_selector(|| "callout-variant-menu".to_owned())
                    .absolute()
                    .left_0()
                    .top(px(first_line_height + 4.0))
                    .w(px(148.0))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .occlude()
                    .bg(material.background)
                    .border(px(1.0))
                    .border_color(material.border)
                    .rounded(px(8.0))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .children(variants.into_iter().map(|candidate| {
                        let (item_accent, _) = callout_accent_and_background(candidate, theme);
                        let active = candidate == variant;
                        let target = weak.clone();
                        div()
                            .id(SharedString::from(format!(
                                "callout-variant-{}-{block_id}",
                                candidate.marker()
                            )))
                            .debug_selector(move || {
                                format!(
                                    "callout-variant-option-{}",
                                    candidate.marker().to_ascii_lowercase()
                                )
                            })
                            .w_full()
                            .h(px(28.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded(px(5.0))
                            .when(active, |this| this.bg(wb.control_hover))
                            .hover(|this| this.bg(wb.control_hover))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                            .on_click(move |_e, _w, cx| {
                                cx.stop_propagation();
                                CalloutVariantPickerStore::close(cx);
                                let _ = target.update(cx, |_blk, cx| {
                                    cx.emit(BlockEvent::RequestChangeCalloutVariant {
                                        variant: candidate,
                                    });
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(
                                        svg()
                                            .path(callout_icon(candidate))
                                            .size(px(14.0))
                                            .text_color(item_accent),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(wb.text_primary)
                                            .child(candidate.label()),
                                    ),
                            )
                            .when(active, |row| {
                                row.child(
                                    svg()
                                        .path(CHECK_ICON)
                                        .size(px(12.0))
                                        .text_color(item_accent),
                                )
                            })
                    })),
            )
            .with_priority(35)
        });

        let read_only = self.is_read_only();
        let icon_button = div()
            .id(ElementId::Name(
                format!("callout-icon-{}-{block_id}", variant.marker()).into(),
            ))
            .debug_selector(move || {
                format!("callout-icon-{}", variant.marker().to_ascii_lowercase())
            })
            .relative()
            .w(px(20.0))
            .h(px(first_line_height))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_color(accent)
            .when(!read_only, |btn| {
                btn.cursor_pointer()
                    .hover(|this| this.bg(wb.control_hover))
                    .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_block, _e, _w, cx| {
                        cx.stop_propagation();
                        crate::blocks::slash_command::BlockActionMenuStore::close_menu(cx);
                        super::TableUiOverlayStore::close_all(cx);
                        CalloutVariantPickerStore::toggle(block_id, cx);
                        cx.refresh_windows();
                        cx.notify();
                    }))
            })
            .child(
                svg()
                    .path(callout_icon(variant))
                    .size(px(16.0))
                    .text_color(accent),
            )
            .children(variant_menu);

        // The fold button is located at the very right side of the title bar, ensuring that the Callout icon is perfectly aligned with the text below the title. This eliminates any indentation on the left side.
        focused_base
            .group(header_group)
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(blocks.callout_header_gap.max(8.0)))
            .child(icon_button)
            .child(header_text)
            .children(fold_button)
            .into_any_element()
    }
}
