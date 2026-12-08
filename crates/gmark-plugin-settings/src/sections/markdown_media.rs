// @author kongweiguang

//! 5. Markdown 分区：
//!    - 表格表头突出与拼写检查；
//!    - 扁平 3 列 Markdown 样式预设卡片（零卡片套卡片）+ 页头导入/导出/打开目录 + 排版参数摘要；
//!    - 媒体展示模式（`MediaDisplayPreferences`）与粘贴/拖入资源策略（`ImagePasteBehavior`）。

use std::rc::Rc;

use gmark_config::{
    AttachmentDisplayMode, ExportEnginePreference, ImageDisplayMode, ImagePasteBehavior,
};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{Theme, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::sections::style_cards::render_markdown_style_block;
use crate::state::SettingsView;
use crate::ui::{
    SegmentedOption, segmented_selector, settings_block, settings_row, settings_switch_row,
};
use crate::ui_select::{SelectAppearance, SelectOption, dropdown_select};

/// 渲染「Markdown」页头右侧页级操作按钮（导入/导出/打开样式目录）。
pub(crate) fn render_page_actions(
    view: &SettingsView,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let mut has_any = false;
    let mut actions = div().flex().flex_wrap().items_center().gap(px(6.0));
    if let Some(import_cb) = view.hooks.import_style.clone() {
        has_any = true;
        let weak_view = cx.entity().downgrade();
        actions = actions.child(
            Button::new("settings-import-style")
                .debug_selector("settings-import-style")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/plus.svg")
                .label(i18n.text("btn_import_style"))
                .on_click(move |_, window, cx| import_cb(weak_view.clone(), window, cx)),
        );
    }
    if let Some(export_cb) = view.hooks.export_style.clone() {
        has_any = true;
        actions = actions.child(
            Button::new("settings-export-style")
                .debug_selector("settings-export-style")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/file-output.svg")
                .label(i18n.text("btn_export_style"))
                .on_click(move |_, window, cx| export_cb(window, cx)),
        );
    }
    if let Some(open_dir_cb) = view.hooks.open_styles_dir.clone() {
        has_any = true;
        actions = actions.child(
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
    has_any.then(|| actions.into_any_element())
}

/// 渲染「Markdown」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let prefs = &view.preferences;
    let mut blocks = Vec::new();

    // 1. 默认打开模式与写作行为
    let mut md_behavior_rows = Vec::new();
    let label_th = i18n.text("label_show_table_headers");
    let desc_th = i18n.text("desc_show_table_headers");
    if matches_query(query, &[&label_th, &desc_th, "table header 表格 表头"]) {
        md_behavior_rows.push(settings_switch_row(
            "settings-show-table-headers",
            Some("icon/ui/table.svg"),
            label_th,
            desc_th,
            prefs.show_table_headers,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.show_table_headers = !p.show_table_headers, cx);
            }),
            theme,
        ));
    }

    let label_spell = i18n.text("label_spell_check");
    let desc_spell = i18n.text("desc_spell_check");
    if matches_query(query, &[&label_spell, &desc_spell, "spell check 拼写"]) {
        md_behavior_rows.push(settings_switch_row(
            "settings-spell-check",
            Some("icon/ui/list-checks.svg"),
            label_spell,
            desc_spell,
            prefs.spell_check,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.spell_check = !p.spell_check, cx);
            }),
            theme,
        ));
    }

    if !md_behavior_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_markdown_behavior"),
            None,
            md_behavior_rows,
            theme,
            visual_prefs,
        ));
    }

    // 2. Markdown 样式预设卡片网格（直接平铺于小标题下方，零卡片套卡片）
    let style_group_title = i18n.text("group_markdown_styles");
    if matches_query(
        query,
        &[
            &style_group_title,
            "markdown style preset default editorial compact import export 样式 预设 排版",
        ],
    ) {
        blocks.push(render_markdown_style_block(
            view,
            style_group_title,
            theme,
            visual_prefs,
            i18n,
            cx,
        ));
    }

    // 3. 媒体展示模式与资源插入策略（同一单层扁平容器）
    let media_rows = render_media_and_insert_rows(view, query, theme, visual_prefs, i18n, cx);
    if !media_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_media_display"),
            None,
            media_rows,
            theme,
            visual_prefs,
        ));
    }

    // 4. 导出配色与 PDF/图片导出引擎
    let export_rows = render_export_rows(view, query, theme, visual_prefs, i18n, cx);
    if !export_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_export"),
            None,
            export_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}

/// 将资源插入策略与媒体设置放在一起，便于用同一搜索词查找。
fn render_media_and_insert_rows(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let media = view.preferences.media_display;
    let mut rows = Vec::new();
    let media_hit = matches_query(
        query,
        &[
            &i18n.text("group_media_display"),
            &i18n.text("label_media_image"),
            &i18n.text("desc_media_image"),
            &i18n.text("label_media_video_audio"),
            &i18n.text("desc_media_video_audio"),
            &i18n.text("label_media_file"),
            &i18n.text("desc_media_file"),
            "media image video audio file attachment inline card link 媒体 图片 视频 音频 附件 卡片 链接",
        ],
    );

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

    if media_hit {
        let weak_img = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-media-image",
            Some("icon/ui/image.svg"),
            i18n.text("label_media_image"),
            Some(i18n.text("desc_media_image").into()),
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
                        this.mutate_preferences(|prefs| prefs.media_display.image_mode = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));

        let weak_av = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-media-video-audio",
            Some("icon/ui/monitor.svg"),
            i18n.text("label_media_video_audio"),
            Some(i18n.text("desc_media_video_audio").into()),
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
        ));

        let weak_file = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-media-file",
            Some("icon/ui/link.svg"),
            i18n.text("label_media_file"),
            Some(i18n.text("desc_media_file").into()),
            segmented_selector(
                "settings-media-file",
                attach_opts(),
                media.file_mode,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_file.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.media_display.file_mode = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    let insert_label = i18n.text("label_resource_insert");
    let insert_desc = i18n.text("desc_resource_insert");
    if matches_query(
        query,
        &[
            &insert_label,
            &insert_desc,
            "paste drop image resource assets 粘贴 拖入 图片 资源",
        ],
    ) {
        rows.push(settings_row(
            "settings-row-resource-insert",
            Some("icon/ui/clipboard.svg"),
            insert_label,
            Some(insert_desc.into()),
            dropdown_select(
                view,
                "settings-resource-insert",
                vec![
                    SelectOption {
                        value: ImagePasteBehavior::None,
                        label: i18n.text("opt_insert_none").into(),
                        slug: "none".to_owned(),
                    },
                    SelectOption {
                        value: ImagePasteBehavior::CopyToDocumentFolder,
                        label: i18n.text("opt_insert_doc_folder").into(),
                        slug: "doc".to_owned(),
                    },
                    SelectOption {
                        value: ImagePasteBehavior::CopyToAssetsFolder,
                        label: i18n.text("opt_insert_assets").into(),
                        slug: "assets".to_owned(),
                    },
                    SelectOption {
                        value: ImagePasteBehavior::CopyToNamedAssetsFolder,
                        label: i18n.text("opt_insert_named").into(),
                        slug: "named".to_owned(),
                    },
                ],
                view.preferences.image_paste_behavior,
                Rc::new(move |next, this, cx| {
                    this.mutate_preferences(|prefs| prefs.image_paste_behavior = next, cx);
                }),
                SelectAppearance {
                    theme,
                    visual_prefs,
                },
                cx,
            ),
            theme,
        ));
    }

    rows
}

/// 渲染导出主题配色跟随开关与 PDF/图片导出引擎分段选择器。
fn render_export_rows(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let export = view.preferences.export;
    let group_export = i18n.text("group_export");
    let mut rows = Vec::new();

    let follow_label = i18n.text("label_export_follow_theme");
    let follow_desc = i18n.text("desc_export_follow_theme");
    if matches_query(
        query,
        &[
            &group_export,
            &follow_label,
            &follow_desc,
            "export theme color paper light dark pdf png html 导出 导出配色 主题 配色 白底 深色 浅色",
        ],
    ) {
        rows.push(settings_switch_row(
            "settings-export-follow-theme",
            Some("icon/ui/palette.svg"),
            follow_label,
            follow_desc,
            export.follow_editor_theme,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |prefs| prefs.export.follow_editor_theme = !prefs.export.follow_editor_theme,
                    cx,
                );
            }),
            theme,
        ));
    }

    let engine_label = i18n.text("label_export_engine");
    let engine_desc = i18n.text("desc_export_engine");
    let opt_typst = i18n.text("opt_export_engine_typst");
    let opt_browser = i18n.text("opt_export_engine_browser");
    if matches_query(
        query,
        &[
            &group_export,
            &engine_label,
            &engine_desc,
            &opt_typst,
            &opt_browser,
            "export engine pdf png image typst browser chromium 导出 引擎 图片 浏览器",
        ],
    ) {
        let weak_engine = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-export-engine",
            Some("icon/ui/file-output.svg"),
            engine_label,
            Some(engine_desc.into()),
            segmented_selector(
                "settings-export-engine",
                vec![
                    SegmentedOption {
                        value: ExportEnginePreference::Typst,
                        label: opt_typst.into(),
                        slug: "typst",
                    },
                    SegmentedOption {
                        value: ExportEnginePreference::Browser,
                        label: opt_browser.into(),
                        slug: "browser",
                    },
                ],
                export.engine,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_engine.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.export.engine = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    rows
}
