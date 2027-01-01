// @author kongweiguang

//! Custom rows for "About & Updates": high-resolution PNG app icon, version and update actions, and inline two-step confirm for restoring defaults.

use std::sync::{Arc, OnceLock};

use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::Theme,
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;
use crate::ui::settings_row;

/// Process-level cache of the high-resolution PNG app icon, avoiding monochrome `svg().text_color(...)` destroying the multi-color logo.
fn app_logo_image() -> Arc<Image> {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    Arc::clone(LOGO.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../../../assets/icon/gmark-icon-256.png").to_vec(),
        ))
    }))
}

pub(super) fn render_about_info(
    view: &SettingsView,
    theme: &Theme,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let mut actions = div().flex().flex_wrap().items_center().gap(px(8.0));
    if let Some(cb) = view.hooks.check_updates.clone() {
        actions = actions.child(
            Button::new("settings-check-updates")
                .debug_selector("settings-check-updates")
                .variant(ButtonVariant::Primary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/update.svg")
                .label(i18n.text("btn_check_updates"))
                .on_click(move |_, w, cx| cb(w, cx)),
        );
    }
    if let Some(cb) = view.hooks.open_crash_reports.clone() {
        actions = actions.child(
            Button::new("settings-open-crash-reports")
                .debug_selector("settings-open-crash-reports")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/workspace/folder.svg")
                .label(i18n.text("btn_open_crash_reports"))
                .on_click(cx.listener(move |this, _, w, cx| {
                    if let Err(err) = cb(w, cx) {
                        this.set_status_notice(NoticeLevel::Error, err.to_string(), cx);
                    }
                })),
        );
    }
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(14.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(14.0))
        .child(
            div()
                .flex_1()
                .min_w(px(200.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .id("settings-about-app-logo")
                        .debug_selector(|| "settings-about-app-logo".to_owned())
                        .size(px(36.0))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .flex_shrink_0()
                        .child(
                            img(app_logo_image())
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(wb.text_primary)
                                        .child("Gmark"),
                                )
                                .child(div().text_xs().text_color(wb.text_tertiary).child(
                                    format!(
                                        "{} v{}",
                                        i18n.text("about_version_label"),
                                        view.hooks.app_version
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(wb.text_secondary)
                                .child(i18n.ui().shell.about_tagline.clone()),
                        ),
                ),
        )
        .child(div().flex_shrink_0().child(actions))
        .into_any_element()
}

pub(super) fn render_reset_defaults(
    view: &SettingsView,
    label_reset: String,
    desc_reset: String,
    theme: &Theme,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let control = if view.confirm_reset_pending {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_xs()
                    .text_color(wb.warning)
                    .child(i18n.text("reset_confirm_hint")),
            )
            .child(
                Button::new("settings-reset-cancel")
                    .debug_selector("settings-reset-cancel")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .label(i18n.text("btn_reset_cancel"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_reset_pending = false;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("settings-reset-confirm")
                    .debug_selector("settings-reset-confirm")
                    .variant(ButtonVariant::Danger)
                    .size(ButtonSize::Compact)
                    .label(i18n.text("btn_reset_confirm"))
                    .on_click(cx.listener(|this, _, _, cx| this.reset_to_defaults(cx))),
            )
            .into_any_element()
    } else {
        Button::new("settings-reset-defaults")
            .debug_selector("settings-reset-defaults")
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Compact)
            .label(i18n.text("btn_reset_defaults"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.confirm_reset_pending = true;
                cx.notify();
            }))
            .into_any_element()
    };
    settings_row(
        "settings-row-reset-defaults",
        Some("icon/ui/refresh.svg"),
        label_reset,
        Some(desc_reset.into()),
        control,
        theme,
    )
}
