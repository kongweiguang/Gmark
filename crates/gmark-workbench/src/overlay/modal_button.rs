// @author kongweiguang

//! Modal action button backed by `gpui_kit::component::button::Button`.

use std::rc::Rc;

use gmark_ui::{
    controls::{ButtonVariant, button_style},
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::modal_focus::{ModalFocusControl, ModalFocusState};

type ModalActivate = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
struct ModalKitButton {
    id: &'static str,
    label: SharedString,
    variant: ButtonVariant,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    activate: ModalActivate,
    trailing_icon: Option<&'static str>,
    align_start: bool,
    compact_row: bool,
}

impl RenderOnce for ModalKitButton {
    /// Delegates modal button interaction and accessibility to `gpui_kit::component::button::Button`
    /// while reusing `button_style` theme tokens, keeping fixed-width focus ring borders, and
    /// suppressing held-key repeats and duplicate `ClickEvent::Keyboard` fires.
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::{
            Disableable as _, FocusableExt as _,
            button::{
                Button as KitButton, ButtonRounded, ButtonVariant as KitButtonVariant,
                ButtonVariants as _,
            },
        };

        gmark_ui::theme::kit::ensure_gpui_kit_initialized(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let preferences = VisualPreferencesManager::resolved_in(cx);
        let style = button_style(&theme, self.variant, self.disabled, preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let height = if self.compact_row {
            30.0
        } else {
            d.dialog_button_height
        };
        let padding_x = if self.compact_row {
            10.0
        } else {
            d.dialog_button_padding_x
        };
        let radius = if self.compact_row {
            d.menu_item_radius.clamp(5.0, 8.0)
        } else {
            (d.dialog_radius - 6.0).clamp(8.0, 12.0)
        };
        let text_size = if self.compact_row {
            (t.dialog_button_size - 1.0).max(11.0)
        } else {
            t.dialog_button_size
        };
        let border_base = if style.bordered {
            style.border
        } else {
            gpui::transparent_black()
        };
        let kit_variant = match self.variant {
            ButtonVariant::Primary => KitButtonVariant::Primary,
            ButtonVariant::Secondary => KitButtonVariant::Secondary,
            ButtonVariant::Ghost => KitButtonVariant::Ghost,
            ButtonVariant::Danger => KitButtonVariant::Danger,
        };
        let id = self.id;
        let label = self.label;
        let aria_label = label.clone();
        let icon_color = style.icon;
        let focus_ring = style.focus_ring;
        let disabled = self.disabled;
        let click_activate = Rc::clone(&self.activate);
        let key_activate = self.activate;
        let has_focus = self.focus_handle.is_some();

        KitButton::new(id)
            .with_variant(kit_variant)
            .focus_ring(false)
            .disabled(disabled)
            .rounded(ButtonRounded::Size(px(radius)))
            .debug_selector(move || id.to_owned())
            .accessibility_label(aria_label)
            .h(px(height))
            .min_w(px(if self.compact_row { 0.0 } else { 64.0 }))
            .when(self.compact_row, |this| this.w_full())
            .px(px(padding_x))
            .when(self.align_start, |this| this.justify_start())
            .when(!self.align_start, |this| this.justify_center())
            .gap(px(6.0))
            .flex_shrink_0()
            .whitespace_nowrap()
            .line_height(relative(1.0))
            .border(px(d.dialog_border_width))
            .border_color(border_base)
            .bg(style.background)
            .text_size(px(text_size))
            .font_weight(t.dialog_button_weight.to_font_weight())
            .text_color(style.text)
            .child(label)
            .when_some(self.trailing_icon, |this, path| {
                this.child(svg().path(path).size(px(12.0)).text_color(icon_color))
            })
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .on_click(move |event, window, cx| {
                        // Keyboard activation is handled via `on_key_down` so `KeyUp` never double-fires.
                        if has_focus && matches!(event, ClickEvent::Keyboard(_)) {
                            return;
                        }
                        click_activate(window, cx);
                    })
                    .when_some(self.focus_handle, |this, handle| {
                        this.tab_index(0)
                            .track_focus(&handle)
                            .focus(move |s| s.border_color(focus_ring))
                            .on_key_down(move |event, window, cx| {
                                if !event.is_held
                                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                                    && !event.keystroke.modifiers.modified()
                                {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    key_activate(window, cx);
                                }
                            })
                    })
            })
    }
}

/// Construct modal operation buttons with unified focus lifecycle and clear focus ring.
pub(crate) fn modal_button(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    modal_button_ext(
        id, label, variant, disabled, control, focus, None, false, false, activate,
    )
}

/// Construct a modal button backed by `gpui_kit::component::button::Button` (reusing `button_style`
/// tokens) while preserving modal focus registration, trailing icons, left alignment, compact
/// row sizing, held-key repeat suppression, and keyboard-click deduplication.
// Reason: Callers pass focus control and activation separately until a modal builder replaces this helper.
#[allow(clippy::too_many_arguments)]
pub(crate) fn modal_button_ext(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    trailing_icon: Option<&'static str>,
    align_start: bool,
    compact_row: bool,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    if let Some(focus) = focus {
        focus.register(control, !disabled);
    }
    let focus_handle = focus.and_then(|focus| focus.handle(control));
    ModalKitButton {
        id,
        label: label.into(),
        variant,
        disabled,
        focus_handle,
        activate: Rc::new(activate),
        trailing_icon,
        align_start,
        compact_row,
    }
    .into_any_element()
}
