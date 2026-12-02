// @author kongweiguang

//! 10. 关于与更新（About & Updates）分区：版本信息、检查更新、崩溃日志目录与带内联二次确认的恢复默认。

use std::sync::{Arc, OnceLock};

use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{Theme, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{settings_block, settings_row};

/// 进程级缓存高清 GMark PNG 应用图标，避免 GPUI 单色 `svg().text_color(...)` 将多色 Logo 渲染为纯色方块。
fn app_logo_image() -> Arc<Image> {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    Arc::clone(LOGO.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../../../assets/icon/gmark-icon-256.png").to_vec(),
        ))
    }))
}

/// 渲染「关于与更新」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let ui = i18n.ui();
    let mut blocks = Vec::new();

    // 1. 应用信息与更新
    if matches_query(
        query,
        &[
            &i18n.text("group_app_info"),
            &i18n.text("btn_check_updates"),
            "about version update crash 关于 版本 更新 崩溃日志",
        ],
    ) {
        let mut actions = div().flex().flex_wrap().items_center().gap(px(8.0));
        if let Some(check_cb) = view.hooks.check_updates.clone() {
            actions = actions.child(
                Button::new("settings-check-updates")
                    .debug_selector("settings-check-updates")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Compact)
                    .icon("icon/ui/refresh.svg")
                    .label(i18n.text("btn_check_updates"))
                    .on_click(move |_, window, cx| check_cb(window, cx)),
            );
        }
        if let Some(crash_cb) = view.hooks.open_crash_reports.clone() {
            actions = actions.child(
                Button::new("settings-open-crash-reports")
                    .debug_selector("settings-open-crash-reports")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .icon("icon/workspace/folder.svg")
                    .label(i18n.text("btn_open_crash_reports"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Err(error) = crash_cb(window, cx) {
                            this.set_status_notice(
                                NoticeLevel::Error,
                                SharedString::from(error.to_string()),
                                cx,
                            );
                        }
                    })),
            );
        }

        let header = div()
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
                                            .child("GMark"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(wb.text_tertiary)
                                            .child(format!(
                                                "{} v{}",
                                                i18n.text("about_version_label"),
                                                view.hooks.app_version
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(wb.text_secondary)
                                    .child(ui.shell.about_tagline.clone()),
                            ),
                    ),
            )
            .child(div().flex_shrink_0().child(actions))
            .into_any_element();

        blocks.push(settings_block(
            i18n.text("group_app_info"),
            None,
            vec![header],
            theme,
            visual_prefs,
        ));
    }

    // 2. 恢复默认设置（内联二次确认防误触）
    let label_reset = i18n.text("label_reset_defaults");
    let desc_reset = i18n.text("desc_reset_defaults");
    if matches_query(
        query,
        &[&label_reset, &desc_reset, "reset restore default factory 重置 恢复默认"],
    ) {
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
                        .on_click(cx.listener(|this, _, _window, cx| {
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
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.reset_to_defaults(cx);
                        })),
                )
                .into_any_element()
        } else {
            Button::new("settings-reset-defaults")
                .debug_selector("settings-reset-defaults")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .label(i18n.text("btn_reset_defaults"))
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.confirm_reset_pending = true;
                    cx.notify();
                }))
                .into_any_element()
        };

        blocks.push(settings_block(
            i18n.text("group_reset"),
            None,
            vec![settings_row(
                "settings-row-reset-defaults",
                Some("icon/ui/refresh.svg"),
                label_reset,
                Some(desc_reset.into()),
                control,
                theme,
            )],
            theme,
            visual_prefs,
        ));
    }

    blocks
}
