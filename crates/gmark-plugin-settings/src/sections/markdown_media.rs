// @author kongweiguang

//! 3. Markdown 样式与媒体（Markdown Styles & Media）分区：
//!    Markdown 样式预设切换（内置 + 用户样式）、导入/导出/打开样式目录、排版摘要、
//!    媒体展示模式（`MediaDisplayPreferences`）与粘贴/拖入资源策略（`ImagePasteBehavior`）。

use std::rc::Rc;

use gmark_config::{AttachmentDisplayMode, ImageDisplayMode, ImagePasteBehavior};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{SurfaceKind, Theme, ThemeManager, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::widgets::{SegmentedOption, segmented_selector, setting_group, setting_row};

/// 渲染「Markdown 样式与媒体」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut groups = Vec::new();

    // 1. Markdown 样式预设 + 导入/导出/打开目录 + 排版摘要
    let style_group_title = i18n.text("group_markdown_styles");
    if matches_query(
        query,
        &[
            &style_group_title,
            "markdown style preset default editorial compact import export 样式 预设 排版",
        ],
    ) {
        let styles = cx
            .try_global::<ThemeManager>()
            .map(ThemeManager::available_markdown_styles)
            .unwrap_or_default();
        let active_style = cx
            .try_global::<ThemeManager>()
            .map(|manager| manager.current_markdown_style_id().to_owned())
            .unwrap_or_else(|| view.preferences.markdown_style_id.clone());

        let mut action_bar = div()
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0));

        if let Some(import_cb) = view.hooks.import_style.clone() {
            let weak_view = cx.entity().downgrade();
            action_bar = action_bar.child(
                Button::new("settings-import-style")
                    .debug_selector("settings-import-style")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .label(i18n.text("btn_import_style"))
                    .on_click(move |_, window, cx| import_cb(weak_view.clone(), window, cx)),
            );
        }
        if let Some(export_cb) = view.hooks.export_style.clone() {
            action_bar = action_bar.child(
                Button::new("settings-export-style")
                    .debug_selector("settings-export-style")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .label(i18n.text("btn_export_style"))
                    .on_click(move |_, window, cx| export_cb(window, cx)),
            );
        }
        if let Some(open_dir_cb) = view.hooks.open_styles_dir.clone() {
            action_bar = action_bar.child(
                Button::new("settings-open-styles-dir")
                    .debug_selector("settings-open-styles-dir")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .icon("icon/workspace/folder.svg")
                    .label(i18n.text("btn_open_styles_dir"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Err(error) = open_dir_cb(window, cx) {
                            this.set_status_notice(
                                NoticeLevel::Error,
                                SharedString::from(error.to_string()),
                                cx,
                            );
                        }
                    })),
            );
        }

        let mut preset_row = div()
            .w_full()
            .p(px(14.0))
            .flex()
            .flex_wrap()
            .gap(px(10.0));

        for preset in styles {
            let is_active = preset.id == active_style;
            let style_id = preset.id.clone();
            let card_id = format!("settings-md-style-{}", preset.id);
            let selector = card_id.clone();
            let origin = if preset.is_builtin {
                i18n.text("badge_builtin")
            } else {
                i18n.text("badge_custom")
            };

            preset_row = preset_row.child(
                div()
                    .id(SharedString::from(card_id))
                    .debug_selector(move || selector.clone())
                    .min_w(px(150.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if is_active { wb.accent } else { solid.border })
                    .bg(if is_active {
                        wb.accent_soft
                    } else {
                        wb.editor_surface
                    })
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .when(!is_active, |this| {
                        this.hover(move |style| style.bg(wb.control_hover))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            this.select_markdown_style_id(style_id.clone(), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(wb.text_primary)
                                    .child(preset.name),
                            )
                            .when(is_active, |this| {
                                this.child(
                                    svg()
                                        .path("icon/ui/check.svg")
                                        .size(px(12.0))
                                        .text_color(wb.accent),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(wb.text_tertiary)
                            .child(format!("{} · {origin}", preset.id)),
                    ),
            );
        }

        // 当前激活样式排版参数摘要
        let md_style = &theme.markdown_style;
        let summary_row = div()
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .flex_wrap()
            .gap(px(14.0))
            .text_xs()
            .text_color(wb.text_secondary)
            .child(format!(
                "{}: {:.0}px",
                i18n.text("preview_body_size"),
                md_style.typography.text_size
            ))
            .child(format!(
                "{}: {:.0}px",
                i18n.text("preview_heading_size"),
                md_style.typography.h1.size
            ))
            .child(format!(
                "{}: {:.0}px",
                i18n.text("preview_code_size"),
                md_style.typography.code_size
            ))
            .child(format!(
                "{}: {:.2}",
                i18n.text("preview_line_height"),
                md_style.typography.text_line_height
            ))
            .child(format!(
                "{}: {:.0}px",
                i18n.text("preview_max_width"),
                md_style.layout.content_max_width
            ));

        groups.push(setting_group(
            style_group_title,
            vec![
                action_bar.into_any_element(),
                preset_row.into_any_element(),
                summary_row.into_any_element(),
            ],
            theme,
            visual_prefs,
        ));
    }

    // 2. 媒体展示模式（图片 / 音视频 / 本地附件）
    let media_title = i18n.text("group_media_display");
    if matches_query(
        query,
        &[
            &media_title,
            "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接",
        ],
    ) {
        let media = view.preferences.media_display;
        let weak_img = cx.entity().downgrade();
        let weak_av = cx.entity().downgrade();
        let weak_file = cx.entity().downgrade();

        let attach_opts = || {
            vec![
                SegmentedOption {
                    value: AttachmentDisplayMode::Card,
                    label: i18n.text("opt_attachment_card").into(),
                    slug: "card",
                },
                SegmentedOption {
                    value: AttachmentDisplayMode::Link,
                    label: i18n.text("opt_attachment_link").into(),
                    slug: "link",
                },
            ]
        };

        groups.push(setting_group(
            media_title,
            vec![
                setting_row(
                    "settings-row-media-image",
                    i18n.text("label_media_image"),
                    i18n.text("desc_media_image"),
                    segmented_selector(
                        "settings-media-image",
                        vec![
                            SegmentedOption {
                                value: ImageDisplayMode::Inline,
                                label: i18n.text("opt_image_inline").into(),
                                slug: "inline",
                            },
                            SegmentedOption {
                                value: ImageDisplayMode::Card,
                                label: i18n.text("opt_image_card").into(),
                                slug: "card",
                            },
                            SegmentedOption {
                                value: ImageDisplayMode::Link,
                                label: i18n.text("opt_image_link").into(),
                                slug: "link",
                            },
                        ],
                        media.image_mode,
                        Rc::new(move |next, _window, cx| {
                            let _ = weak_img.update(cx, |this, cx| {
                                this.mutate_preferences(
                                    |prefs| prefs.media_display.image_mode = next,
                                    cx,
                                );
                            });
                        }),
                        theme,
                        visual_prefs,
                    ),
                    theme,
                ),
                setting_row(
                    "settings-row-media-video-audio",
                    i18n.text("label_media_video_audio"),
                    i18n.text("desc_media_video_audio"),
                    segmented_selector(
                        "settings-media-video-audio",
                        attach_opts(),
                        media.video_audio_mode,
                        Rc::new(move |next, _window, cx| {
                            let _ = weak_av.update(cx, |this, cx| {
                                this.mutate_preferences(
                                    |prefs| prefs.media_display.video_audio_mode = next,
                                    cx,
                                );
                            });
                        }),
                        theme,
                        visual_prefs,
                    ),
                    theme,
                ),
                setting_row(
                    "settings-row-media-file",
                    i18n.text("label_media_file"),
                    i18n.text("desc_media_file"),
                    segmented_selector(
                        "settings-media-file",
                        attach_opts(),
                        media.file_mode,
                        Rc::new(move |next, _window, cx| {
                            let _ = weak_file.update(cx, |this, cx| {
                                this.mutate_preferences(
                                    |prefs| prefs.media_display.file_mode = next,
                                    cx,
                                );
                            });
                        }),
                        theme,
                        visual_prefs,
                    ),
                    theme,
                ),
            ],
            theme,
            visual_prefs,
        ));
    }

    // 3. 粘贴与拖入资源行为
    let insert_label = i18n.text("label_resource_insert");
    let insert_desc = i18n.text("desc_resource_insert");
    if matches_query(
        query,
        &[&insert_label, &insert_desc, "paste drop image resource assets 粘贴 拖入 图片 资源"],
    ) {
        let weak_paste = cx.entity().downgrade();
        let control = segmented_selector(
            "settings-resource-insert",
            vec![
                SegmentedOption {
                    value: ImagePasteBehavior::None,
                    label: i18n.text("opt_insert_none").into(),
                    slug: "none",
                },
                SegmentedOption {
                    value: ImagePasteBehavior::CopyToDocumentFolder,
                    label: i18n.text("opt_insert_doc_folder").into(),
                    slug: "doc",
                },
                SegmentedOption {
                    value: ImagePasteBehavior::CopyToAssetsFolder,
                    label: i18n.text("opt_insert_assets").into(),
                    slug: "assets",
                },
                SegmentedOption {
                    value: ImagePasteBehavior::CopyToNamedAssetsFolder,
                    label: i18n.text("opt_insert_named").into(),
                    slug: "named",
                },
            ],
            view.preferences.image_paste_behavior,
            Rc::new(move |next, _window, cx| {
                let _ = weak_paste.update(cx, |this, cx| {
                    this.mutate_preferences(|prefs| prefs.image_paste_behavior = next, cx);
                });
            }),
            theme,
            visual_prefs,
        );
        groups.push(setting_group(
            i18n.text("group_resource_insert"),
            vec![setting_row(
                "settings-row-resource-insert",
                insert_label,
                insert_desc,
                control,
                theme,
            )],
            theme,
            visual_prefs,
        ));
    }

    groups
}
