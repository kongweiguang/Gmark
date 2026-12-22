// @author kongweiguang

//! 插件页分组 2「声明式扩展」（5 类单层可折叠行 + 行内工具栏 + 行内两步删除确认）
//! 与分组 3「统一扩展诊断」可折叠横幅。

use gmark_config::{PackKey, PackKind};
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    extensions::{ExportTemplateManager, SnippetManager},
    i18n::I18nManager,
    theme::{Theme, ThemeManager, ThemePackAppearance, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{settings_block, settings_readonly_badge};

struct UserPackItem {
    key: PackKey,
    name: String,
    meta: Option<String>,
    description: Option<String>,
    is_active: bool,
}

/// 渲染分组 2「声明式扩展」单层扁平容器（默认折叠，头部右侧提供「全部重载」按钮）。
pub(crate) fn render_declarative_extensions(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let wb = &theme.colors.workbench;
    let group_title = i18n.text("group_declarative_extensions");
    let group_hit = matches_query(
        query,
        &[
            &group_title,
            "extension pack theme style language snippet export template reload import delete 扩展 扩展包 主题 样式 语言包 片段 导出模板 重载 导入 删除",
        ],
    );

    let mut rows = Vec::new();
    for kind in PackKind::all() {
        let slug = pack_kind_slug(kind);
        let label = pack_kind_label(kind, i18n);
        let icon = pack_kind_icon(kind);
        let all_packs = collect_user_packs(view, kind, i18n, cx);
        let total_count = all_packs.len();

        let filtered_packs: Vec<UserPackItem> = if query.trim().is_empty()
            || group_hit
            || matches_query(query, &[&label, kind.as_str(), slug])
        {
            all_packs
        } else {
            all_packs
                .into_iter()
                .filter(|item| {
                    let desc = item.description.as_deref().unwrap_or("");
                    matches_query(query, &[&item.key.id, &item.name, desc])
                })
                .collect()
        };

        let kind_hit = group_hit || matches_query(query, &[&label, kind.as_str(), slug]);
        if !query.trim().is_empty() && !kind_hit && filtered_packs.is_empty() {
            continue;
        }

        let auto_expand_for_search =
            !query.trim().is_empty() && !kind_hit && !filtered_packs.is_empty();
        let expanded = view.is_pack_kind_expanded(kind) || auto_expand_for_search;

        let header_id = format!("settings-pack-kind-{slug}");
        let header_sel = header_id.clone();
        let header = div()
            .id(SharedString::from(header_id))
            .debug_selector(move || header_sel.clone())
            .w_full()
            .min_w(px(0.0))
            .px(px(14.0))
            .py(px(11.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .cursor_pointer()
            .hover(move |style| style.bg(wb.control_hover.opacity(0.6)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _window, cx| {
                    this.toggle_pack_kind_expanded(kind, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        svg()
                            .path(icon)
                            .size(px(15.0))
                            .flex_shrink_0()
                            .text_color(wb.icon),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(wb.text_primary)
                            .truncate()
                            .child(label),
                    )
                    .child(settings_readonly_badge(total_count.to_string(), theme)),
            )
            .child(
                svg()
                    .path(if expanded {
                        "icon/ui/chevron-down.svg"
                    } else {
                        "icon/ui/chevron-right.svg"
                    })
                    .size(px(14.0))
                    .flex_shrink_0()
                    .text_color(wb.icon),
            );

        let mut kind_container = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(header);
        if expanded {
            let body = render_expanded_pack_list(view, kind, slug, filtered_packs, theme, i18n, cx);
            kind_container = kind_container.child(body);
        }
        rows.push(kind_container.into_any_element());
    }

    if rows.is_empty() {
        return None;
    }

    let reload_all_btn = Button::new("settings-packs-reload-all")
        .debug_selector("settings-packs-reload-all")
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Compact)
        .icon("icon/ui/refresh.svg")
        .label(i18n.text("plugins_reload_all"))
        .on_click(cx.listener(|this, _, _window, cx| {
            this.trigger_reload_all_packs(cx);
        }))
        .into_any_element();

    Some(settings_block(
        group_title,
        Some(reload_all_btn),
        rows,
        theme,
        visual_prefs,
    ))
}

fn render_expanded_pack_list(
    view: &SettingsView,
    kind: PackKind,
    slug: &'static str,
    packs: Vec<UserPackItem>,
    theme: &Theme,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let can_import = view.hooks.import_pack.is_some()
        || matches!(
            kind,
            PackKind::Theme if view.hooks.import_theme.is_some()
        )
        || matches!(
            kind,
            PackKind::MarkdownStyle if view.hooks.import_style.is_some()
        )
        || matches!(
            kind,
            PackKind::Language if view.hooks.import_language.is_some()
        );
    let can_open_dir = view.hooks.open_pack_dir.is_some()
        || matches!(kind, PackKind::Theme if view.hooks.open_themes_dir.is_some())
        || matches!(kind, PackKind::MarkdownStyle if view.hooks.open_styles_dir.is_some());

    let mut panel = div()
        .id(SharedString::from(format!("settings-pack-panel-{slug}")))
        .w_full()
        .min_w(px(0.0))
        .border_t_1()
        .border_color(wb.border_subtle)
        .bg(wb.navigation_surface.opacity(0.45))
        .flex()
        .flex_col();

    if can_import || can_open_dir {
        let mut toolbar = div()
            .w_full()
            .px(px(14.0))
            .pl(px(39.0))
            .py(px(8.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        if can_import {
            let import_id = format!("settings-pack-import-{slug}");
            toolbar = toolbar.child(
                Button::new(SharedString::from(import_id.clone()))
                    .debug_selector(import_id)
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .icon("icon/ui/plus.svg")
                    .label(i18n.text("plugins_import_pack"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.trigger_import_pack(kind, window, cx);
                    })),
            );
        }
        if can_open_dir {
            let open_id = format!("settings-pack-open-dir-{slug}");
            toolbar = toolbar.child(
                Button::new(SharedString::from(open_id.clone()))
                    .debug_selector(open_id)
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .icon("icon/workspace/folder.svg")
                    .label(i18n.text("plugins_open_folder"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.trigger_open_pack_dir(kind, window, cx);
                    })),
            );
        }
        panel = panel.child(toolbar);
    }

    if packs.is_empty() {
        panel = panel.child(
            div()
                .px(px(14.0))
                .pl(px(39.0))
                .py(px(10.0))
                .border_t_1()
                .border_color(wb.border_subtle.opacity(0.6))
                .text_xs()
                .text_color(wb.text_tertiary)
                .child(i18n.text("plugins_empty_user_packs")),
        );
        return panel.into_any_element();
    }

    let show_export = view.hooks.export_pack.is_some();
    for item in packs {
        let confirming = view.pending_delete_pack() == Some(&item.key);
        let row_id = format!("settings-pack-item-{slug}-{}", item.key.id);
        let row_sel = row_id.clone();
        let active_badge_id = format!("settings-pack-active-{slug}-{}", item.key.id);

        let mut actions = div().flex_shrink_0().flex().items_center().gap(px(6.0));
        if confirming {
            let confirm_key = item.key.clone();
            let confirm_id = format!("settings-pack-confirm-delete-{slug}-{}", item.key.id);
            let cancel_id = format!("settings-pack-cancel-delete-{slug}-{}", item.key.id);
            actions = actions
                .child(
                    Button::new(SharedString::from(confirm_id.clone()))
                        .debug_selector(confirm_id)
                        .variant(ButtonVariant::Danger)
                        .size(ButtonSize::Compact)
                        .label(i18n.text("plugins_confirm_delete"))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.confirm_delete_pack(confirm_key.clone(), cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(cancel_id.clone()))
                        .debug_selector(cancel_id)
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .label(i18n.text("plugins_cancel_delete"))
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.cancel_delete_pack(cx);
                        })),
                );
        } else {
            if show_export {
                let export_key = item.key.clone();
                let export_id = format!("settings-pack-export-{slug}-{}", item.key.id);
                actions = actions.child(
                    Button::new(SharedString::from(export_id.clone()))
                        .debug_selector(export_id)
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .icon("icon/ui/file-output.svg")
                        .label(i18n.text("plugins_export_pack"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.trigger_export_pack(export_key.clone(), window, cx);
                        })),
                );
            }
            let delete_key = item.key.clone();
            let delete_id = format!("settings-pack-delete-{slug}-{}", item.key.id);
            actions = actions.child(
                Button::new(SharedString::from(delete_id.clone()))
                    .debug_selector(delete_id)
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Compact)
                    .icon("icon/ui/trash.svg")
                    .label(i18n.text("plugins_delete_pack"))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.request_delete_pack(delete_key.clone(), cx);
                    })),
            );
        }

        panel = panel.child(
            div()
                .id(SharedString::from(row_id))
                .debug_selector(move || row_sel.clone())
                .w_full()
                .min_w(px(0.0))
                .border_t_1()
                .border_color(wb.border_subtle.opacity(0.6))
                .px(px(14.0))
                .pl(px(39.0))
                .py(px(9.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.0))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.text_primary)
                                .truncate()
                                .child(item.name),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(item.key.id),
                        )
                        .when(item.is_active, |row| {
                            let badge_sel = active_badge_id.clone();
                            row.child(
                                div()
                                    .id(SharedString::from(active_badge_id))
                                    .debug_selector(move || badge_sel.clone())
                                    .flex_shrink_0()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded(px(99.0))
                                    .bg(wb.accent_soft)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(wb.accent)
                                    .child(i18n.text("plugins_pack_active_badge")),
                            )
                        })
                        .when_some(item.meta, |row, meta| {
                            row.child(settings_readonly_badge(meta, theme))
                        }),
                )
                .child(actions),
        );
    }

    panel.into_any_element()
}

fn collect_user_packs(
    view: &SettingsView,
    kind: PackKind,
    i18n: &SettingsI18n,
    cx: &App,
) -> Vec<UserPackItem> {
    match kind {
        PackKind::Theme => cx
            .try_global::<ThemeManager>()
            .map(|manager| {
                let current_id = manager.current_theme_id();
                let custom_id = manager.custom_theme_id();
                manager
                    .available_themes()
                    .into_iter()
                    .filter(|t| !t.is_builtin)
                    .map(|t| {
                        let polarity = match t.appearance {
                            ThemePackAppearance::Light => i18n.text("badge_light"),
                            ThemePackAppearance::Dark => i18n.text("badge_dark"),
                        };
                        let is_active = current_id == t.id || custom_id == Some(t.id.as_str());
                        UserPackItem {
                            key: PackKey::new(PackKind::Theme, t.id),
                            name: t.name,
                            meta: Some(polarity),
                            description: None,
                            is_active,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::MarkdownStyle => cx
            .try_global::<ThemeManager>()
            .map(|manager| {
                let active_style = view.preferences.markdown_style_id.as_str();
                manager
                    .available_markdown_styles()
                    .into_iter()
                    .filter(|s| !s.is_builtin)
                    .map(|s| {
                        let is_active = s.id == active_style;
                        UserPackItem {
                            key: PackKey::new(PackKind::MarkdownStyle, s.id),
                            name: s.name,
                            meta: None,
                            description: None,
                            is_active,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::Language => cx
            .try_global::<I18nManager>()
            .map(|manager| {
                let active_lang = view.preferences.default_language_id.as_str();
                manager
                    .custom_language_summaries()
                    .into_iter()
                    .map(|l| {
                        let is_active = l.id == active_lang;
                        UserPackItem {
                            key: PackKey::new(PackKind::Language, l.id),
                            name: l.name,
                            meta: l.version,
                            description: l.description,
                            is_active,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::Snippet => cx
            .try_global::<SnippetManager>()
            .map(|manager| {
                manager
                    .summaries()
                    .into_iter()
                    .map(|s| {
                        let count_label = i18n
                            .text("plugins_snippet_count")
                            .replace("{count}", &s.snippet_count.to_string());
                        UserPackItem {
                            key: PackKey::new(PackKind::Snippet, s.id),
                            name: s.name,
                            meta: Some(count_label),
                            description: s.description,
                            is_active: false,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::ExportTemplate => cx
            .try_global::<ExportTemplateManager>()
            .map(|manager| {
                let active_template = view.preferences.export.template_id.as_deref();
                manager
                    .summaries()
                    .into_iter()
                    .filter(|t| !t.builtin)
                    .map(|t| {
                        let is_active = active_template == Some(t.id.as_str());
                        UserPackItem {
                            key: PackKey::new(PackKind::ExportTemplate, t.id),
                            name: t.name,
                            meta: Some(export_template_target_label(&t.target, i18n)),
                            description: t.description,
                            is_active,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// 将导出模板目标范围本地化为简短标签，供下拉选项与扩展包徽章共用。
pub(crate) fn export_template_target_label(
    target: &impl std::fmt::Debug,
    i18n: &SettingsI18n,
) -> String {
    match format!("{target:?}").to_ascii_lowercase().as_str() {
        "html" => i18n.text("export_template_target_html"),
        "typst" => i18n.text("export_template_target_typst"),
        _ => i18n.text("export_template_target_both"),
    }
}

fn pack_kind_slug(kind: PackKind) -> &'static str {
    match kind {
        PackKind::Theme => "theme",
        PackKind::MarkdownStyle => "style",
        PackKind::Language => "language",
        PackKind::Snippet => "snippet",
        PackKind::ExportTemplate => "export-template",
    }
}

pub(crate) fn pack_kind_label(kind: PackKind, i18n: &SettingsI18n) -> String {
    match kind {
        PackKind::Theme => i18n.text("plugins_kind_theme"),
        PackKind::MarkdownStyle => i18n.text("plugins_kind_style"),
        PackKind::Language => i18n.text("plugins_kind_language"),
        PackKind::Snippet => i18n.text("plugins_kind_snippet"),
        PackKind::ExportTemplate => i18n.text("plugins_kind_export_template"),
    }
}

fn pack_kind_icon(kind: PackKind) -> &'static str {
    match kind {
        PackKind::Theme => "icon/ui/palette.svg",
        PackKind::MarkdownStyle => "icon/ui/file.svg",
        PackKind::Language => "icon/ui/type.svg",
        PackKind::Snippet => "icon/ui/code.svg",
        PackKind::ExportTemplate => "icon/ui/file-output.svg",
    }
}
