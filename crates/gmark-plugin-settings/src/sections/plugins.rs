// @author kongweiguang

//! Plugins & Extensions section: built-in plugin list (with deep-link scroll positioning and temporary highlight), five kinds of declarative extension packs, and the unified diagnostics banner.

use std::path::Path;
use std::rc::Rc;

use gmark_config::{OPEN_FAILURE_PLUGIN_ID, PackKey, PackKind, is_core_plugin, is_optional_plugin};
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant, Switch},
    extensions::{ExportTemplateManager, SnippetManager},
    i18n::I18nManager,
    theme::{Theme, ThemeManager, ThemePackAppearance, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::hooks::SettingsPluginMetadata;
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

struct DiagnosticItem {
    kind_label: String,
    source: String,
    message: String,
}

/// Localizes built-in plugin names, descriptions, and format labels per the current settings page language; unknown plugins fall back to raw host info.
#[must_use]
pub(crate) fn localized_plugin_display(
    plugin: &SettingsPluginMetadata,
    i18n: &SettingsI18n,
) -> (String, String, Vec<String>) {
    let (name, desc) = match plugin.id.as_ref() {
        "gmark.markdown" => (
            i18n.text("plugin_name_markdown"),
            i18n.text("plugin_desc_markdown"),
        ),
        "gmark.structured" => (
            i18n.text("plugin_name_structured"),
            i18n.text("plugin_desc_structured"),
        ),
        "gmark.media" => (
            i18n.text("plugin_name_media"),
            i18n.text("plugin_desc_media"),
        ),
        "gmark.pdf" => (i18n.text("plugin_name_pdf"), i18n.text("plugin_desc_pdf")),
        "gmark.typst" => (
            i18n.text("plugin_name_typst"),
            i18n.text("plugin_desc_typst"),
        ),
        "gmark.source" => (
            i18n.text("plugin_name_source"),
            i18n.text("plugin_desc_source"),
        ),
        "gmark.settings" => (
            i18n.text("plugin_name_settings"),
            i18n.text("plugin_desc_settings"),
        ),
        _ => (
            plugin.display_name.to_string(),
            plugin.description.to_string(),
        ),
    };
    let formats = plugin
        .formats
        .iter()
        .map(|f| match f.as_ref() {
            "JSON Lines" => i18n.text("plugin_format_json_lines"),
            "Image" => i18n.text("plugin_format_image"),
            "Plain Text" => i18n.text("plugin_format_plain_text"),
            "Settings" => i18n.text("plugin_format_settings"),
            other => other.to_owned(),
        })
        .collect();
    (name, desc, formats)
}

/// Localizes the export template target scope into a short label, shared by dropdown options and extension pack badges.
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

pub(super) fn render_builtin_plugins(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let wb = &theme.colors.workbench;
    let mut visible: Vec<&SettingsPluginMetadata> = view
        .hooks
        .plugins
        .iter()
        .filter(|p| p.id.as_ref() != OPEN_FAILURE_PLUGIN_ID)
        .collect();
    visible.sort_by_key(|p| !is_core_plugin(p.id.as_ref()));

    let mut rows = Vec::new();
    for plugin in &visible {
        let (display_name, description, loc_formats) = localized_plugin_display(plugin, i18n);
        let raw_fmt = plugin
            .formats
            .iter()
            .map(SharedString::as_ref)
            .collect::<Vec<_>>()
            .join(" ");
        if !matches_query(
            query,
            &[
                &display_name,
                &description,
                &loc_formats.join(" "),
                plugin.display_name.as_ref(),
                plugin.id.as_ref(),
                plugin.description.as_ref(),
                &raw_fmt,
                "plugin 插件",
            ],
        ) {
            continue;
        }
        let pid = plugin.id.to_string();
        let enabled = view.preferences.plugins.is_enabled(&pid);
        let highlighted = view.highlighted_plugin_id() == Some(pid.as_str());
        let right = if is_optional_plugin(&pid) {
            let tid = SharedString::from(format!("settings-plugin-toggle-{pid}"));
            let sel = tid.to_string();
            let target = pid.clone();
            Some(
                div()
                    .debug_selector(move || sel.clone())
                    .child(Switch::new(tid).checked(enabled).on_click(cx.listener(
                        move |this, _, _, cx| this.toggle_plugin_enabled(&target, !enabled, cx),
                    )))
                    .into_any_element(),
            )
        } else if is_core_plugin(&pid) {
            let cid = pid.clone();
            Some(
                div()
                    .debug_selector(move || format!("settings-plugin-core-{cid}"))
                    .child(settings_readonly_badge(
                        i18n.text("plugins_core_badge"),
                        theme,
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

        let mut pills = div().flex().flex_wrap().items_center().gap(px(5.0));
        for f in loc_formats {
            pills = pills.child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(99.0))
                    .bg(wb.control_hover.opacity(0.65))
                    .text_xs()
                    .text_color(wb.text_secondary)
                    .child(f),
            );
        }

        let row_sel = format!("settings-plugin-{}", plugin.id);
        let hl_sel = format!("settings-plugin-highlight-{}", plugin.id);
        let probe = highlighted.then(|| {
            let pending = Rc::clone(&view.pending_scroll_to_plugin);
            let handle = view.content_scroll_handle.clone();
            let target_id = plugin.id.clone();
            canvas(
                move |bounds, _, _| {
                    if pending.borrow().as_ref() == Some(&target_id) {
                        let cur = handle.offset();
                        let delta = bounds.top() - handle.bounds().top() - px(16.0);
                        handle.set_offset(point(
                            cur.x,
                            (cur.y - delta).clamp(-handle.max_offset().y, px(0.0)),
                        ));
                        pending.borrow_mut().take();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        });

        rows.push(
            div()
                .id(SharedString::from(row_sel.clone()))
                .debug_selector(move || row_sel.clone())
                .relative()
                .w_full()
                .min_w(px(0.0))
                .px(px(14.0))
                .py(px(12.0))
                .when(highlighted, |el| el.bg(wb.accent_soft))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .when_some(probe, |el, p| el.child(p))
                .when(highlighted, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(hl_sel.clone()))
                            .debug_selector(move || hl_sel.clone())
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(3.0))
                            .bg(wb.accent),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .when(!enabled, |c| c.opacity(0.6))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    svg()
                                        .path("icon/ui/files.svg")
                                        .size(px(14.0))
                                        .flex_shrink_0()
                                        .text_color(wb.icon),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(wb.text_primary)
                                        .child(display_name),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(wb.text_tertiary)
                                        .child(plugin.id.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(7.0))
                                        .py(px(1.5))
                                        .rounded(px(99.0))
                                        .bg(wb.accent_soft)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(wb.accent)
                                        .child(format!("v{}", plugin.version)),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(wb.text_secondary)
                                .child(description),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(wb.text_tertiary)
                                        .child(format!("{}:", i18n.text("plugins_formats_label"))),
                                )
                                .child(pills),
                        ),
                )
                .when_some(right, |r, c| r.child(div().flex_shrink_0().child(c)))
                .into_any_element(),
        );
    }
    if rows.is_empty() && visible.is_empty() {
        rows.push(
            div()
                .px(px(14.0))
                .py(px(14.0))
                .text_xs()
                .text_color(wb.text_tertiary)
                .child(i18n.text("plugins_empty"))
                .into_any_element(),
        );
    }
    (!rows.is_empty())
        .then(|| settings_block(i18n.text("group_builtin_plugins"), None, rows, theme, vp))
}

pub(super) fn render_unified_diagnostics(
    view: &SettingsView,
    theme: &Theme,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let diags = collect_all_diagnostics(i18n, cx);
    if diags.is_empty() {
        return None;
    }
    let wb = &theme.colors.workbench;
    let expanded = view.is_plugin_diagnostics_expanded();
    let count_text = i18n
        .text("plugins_diagnostics_count")
        .replace("{count}", &diags.len().to_string());
    let mut banner = div()
        .id("settings-plugins-diagnostics")
        .debug_selector(|| "settings-plugins-diagnostics".to_owned())
        .w_full()
        .min_w(px(0.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(wb.warning.opacity(0.45))
        .bg(wb.warning.opacity(0.10))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path("icon/ui/triangle-alert.svg")
                                .size(px(14.0))
                                .flex_shrink_0()
                                .text_color(wb.warning),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(wb.text_primary)
                                .child(i18n.text("plugins_diagnostics_title")),
                        )
                        .child(settings_readonly_badge(count_text, theme)),
                )
                .child(
                    Button::new("settings-plugins-toggle-diagnostics")
                        .debug_selector("settings-plugins-toggle-diagnostics")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .label(i18n.text(if expanded {
                            "diagnostics_toggle_hide"
                        } else {
                            "diagnostics_toggle_show"
                        }))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_plugin_diagnostics(cx))),
                ),
        );
    if expanded {
        for (i, item) in diags.into_iter().enumerate() {
            let did = format!("settings-plugins-diag-{i}");
            let dsel = did.clone();
            banner = banner.child(
                div()
                    .id(SharedString::from(did))
                    .debug_selector(move || dsel.clone())
                    .w_full()
                    .min_w(px(0.0))
                    .text_xs()
                    .text_color(wb.text_secondary)
                    .child(format!(
                        "[{}] {} — {}",
                        item.kind_label, item.source, item.message
                    )),
            );
        }
    }
    Some(banner.into_any_element())
}

pub(super) fn render_declarative_extensions(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let wb = &theme.colors.workbench;
    let title = i18n.text("group_declarative_extensions");
    let group_hit = matches_query(
        query,
        &[
            &title,
            "extension pack theme style language snippet export template reload import delete 扩展 扩展包 主题 样式 语言包 片段 导出模板 重载 导入 删除",
        ],
    );
    let mut rows = Vec::new();
    for kind in PackKind::all() {
        let (slug, label, icon) = pack_kind_meta(kind, i18n);
        let all = collect_user_packs(view, kind, i18n, cx);
        let total = all.len();
        let kind_hit = group_hit || matches_query(query, &[&label, kind.as_str(), slug]);
        let filtered: Vec<_> = if query.trim().is_empty() || kind_hit {
            all
        } else {
            all.into_iter()
                .filter(|it| {
                    matches_query(
                        query,
                        &[
                            &it.key.id,
                            &it.name,
                            it.description.as_deref().unwrap_or(""),
                        ],
                    )
                })
                .collect()
        };
        if !query.trim().is_empty() && !kind_hit && filtered.is_empty() {
            continue;
        }
        let expanded = view.is_pack_kind_expanded(kind)
            || (!query.trim().is_empty() && !kind_hit && !filtered.is_empty());
        let hid = format!("settings-pack-kind-{slug}");
        let hsel = hid.clone();
        let header = div()
            .id(SharedString::from(hid))
            .debug_selector(move || hsel.clone())
            .w_full()
            .min_w(px(0.0))
            .px(px(14.0))
            .py(px(11.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(wb.control_hover.opacity(0.6)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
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
                    .child(settings_readonly_badge(total.to_string(), theme)),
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
        let mut c = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(header);
        if expanded {
            c = c.child(render_expanded_pack_list(
                view, kind, slug, filtered, theme, i18n, cx,
            ));
        }
        rows.push(c.into_any_element());
    }
    if rows.is_empty() {
        return None;
    }
    let reload = Button::new("settings-packs-reload-all")
        .debug_selector("settings-packs-reload-all")
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Compact)
        .icon("icon/ui/refresh.svg")
        .label(i18n.text("plugins_reload_all"))
        .on_click(cx.listener(|this, _, _, cx| this.trigger_reload_all_packs(cx)))
        .into_any_element();
    Some(settings_block(title, Some(reload), rows, theme, vp))
}

fn pack_btn(
    id: String,
    variant: ButtonVariant,
    icon: Option<&'static str>,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let mut b = Button::new(SharedString::from(id.clone()))
        .debug_selector(id)
        .variant(variant)
        .size(ButtonSize::Compact)
        .label(label)
        .on_click(on_click);
    if let Some(p) = icon {
        b = b.icon(p);
    }
    b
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
        || matches!(kind, PackKind::Theme if view.hooks.import_theme.is_some())
        || matches!(kind, PackKind::MarkdownStyle if view.hooks.import_style.is_some())
        || matches!(kind, PackKind::Language if view.hooks.import_language.is_some());
    let can_open = view.hooks.open_pack_dir.is_some()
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
    if can_import || can_open {
        let mut tb = div()
            .w_full()
            .px(px(14.0))
            .pl(px(39.0))
            .py(px(8.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        if can_import {
            tb = tb.child(pack_btn(
                format!("settings-pack-import-{slug}"),
                ButtonVariant::Secondary,
                Some("icon/ui/plus.svg"),
                i18n.text("plugins_import_pack"),
                cx.listener(move |this, _, w, cx| this.trigger_import_pack(kind, w, cx)),
            ));
        }
        if can_open {
            tb = tb.child(pack_btn(
                format!("settings-pack-open-dir-{slug}"),
                ButtonVariant::Ghost,
                Some("icon/workspace/folder.svg"),
                i18n.text("plugins_open_folder"),
                cx.listener(move |this, _, w, cx| this.trigger_open_pack_dir(kind, w, cx)),
            ));
        }
        panel = panel.child(tb);
    }
    if packs.is_empty() {
        return panel
            .child(
                div()
                    .px(px(14.0))
                    .pl(px(39.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(wb.border_subtle.opacity(0.6))
                    .text_xs()
                    .text_color(wb.text_tertiary)
                    .child(i18n.text("plugins_empty_user_packs")),
            )
            .into_any_element();
    }
    let show_export = view.hooks.export_pack.is_some();
    for item in packs {
        let confirming = view.pending_delete_pack() == Some(&item.key);
        let rid = format!("settings-pack-item-{slug}-{}", item.key.id);
        let rsel = rid.clone();
        let aid = format!("settings-pack-active-{slug}-{}", item.key.id);
        let mut acts = div().flex_shrink_0().flex().items_center().gap(px(6.0));
        if confirming {
            let ck = item.key.clone();
            acts = acts
                .child(pack_btn(
                    format!("settings-pack-confirm-delete-{slug}-{}", item.key.id),
                    ButtonVariant::Danger,
                    None,
                    i18n.text("plugins_confirm_delete"),
                    cx.listener(move |this, _, _, cx| this.confirm_delete_pack(ck.clone(), cx)),
                ))
                .child(pack_btn(
                    format!("settings-pack-cancel-delete-{slug}-{}", item.key.id),
                    ButtonVariant::Ghost,
                    None,
                    i18n.text("plugins_cancel_delete"),
                    cx.listener(|this, _, _, cx| this.cancel_delete_pack(cx)),
                ));
        } else {
            if show_export {
                let ek = item.key.clone();
                acts = acts.child(pack_btn(
                    format!("settings-pack-export-{slug}-{}", item.key.id),
                    ButtonVariant::Ghost,
                    Some("icon/ui/file-output.svg"),
                    i18n.text("plugins_export_pack"),
                    cx.listener(move |this, _, w, cx| this.trigger_export_pack(ek.clone(), w, cx)),
                ));
            }
            let dk = item.key.clone();
            acts = acts.child(pack_btn(
                format!("settings-pack-delete-{slug}-{}", item.key.id),
                ButtonVariant::Ghost,
                Some("icon/ui/trash.svg"),
                i18n.text("plugins_delete_pack"),
                cx.listener(move |this, _, _, cx| this.request_delete_pack(dk.clone(), cx)),
            ));
        }
        panel = panel.child(
            div()
                .id(SharedString::from(rid))
                .debug_selector(move || rsel.clone())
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
                        .when(item.is_active, |r| {
                            let asel = aid.clone();
                            r.child(
                                div()
                                    .id(SharedString::from(aid))
                                    .debug_selector(move || asel.clone())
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
                        .when_some(item.meta, |r, m| r.child(settings_readonly_badge(m, theme))),
                )
                .child(acts),
        );
    }
    panel.into_any_element()
}

fn format_diag(path: &Path, message: &str) -> (String, String) {
    let full = path.display().to_string();
    let src = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| full.clone());
    let mut cleaned = message.trim().to_owned();
    if !full.is_empty() {
        for sep in [": ", " — ", " - "] {
            if let Some(rest) = cleaned.strip_prefix(&format!("{full}{sep}")) {
                cleaned = rest.trim().to_owned();
                break;
            }
        }
        cleaned = cleaned.replace(&full, &src);
    }
    (src, cleaned)
}

fn collect_all_diagnostics(i18n: &SettingsI18n, cx: &App) -> Vec<DiagnosticItem> {
    let mut items = Vec::new();
    let push = |out: &mut Vec<DiagnosticItem>, kind: PackKind, path: &Path, msg: &str| {
        let (source, message) = format_diag(path, msg);
        out.push(DiagnosticItem {
            kind_label: pack_kind_meta(kind, i18n).1,
            source,
            message,
        });
    };
    if let Some(m) = cx.try_global::<ThemeManager>() {
        for d in m.theme_diagnostics() {
            push(&mut items, PackKind::Theme, &d.path, &d.message);
        }
        for d in m.style_diagnostics() {
            push(&mut items, PackKind::MarkdownStyle, &d.path, &d.message);
        }
    }
    if let Some(m) = cx.try_global::<I18nManager>() {
        for d in m.language_diagnostics() {
            push(&mut items, PackKind::Language, &d.path, &d.message);
        }
    }
    if let Some(m) = cx.try_global::<SnippetManager>() {
        for d in m.diagnostics() {
            push(&mut items, PackKind::Snippet, &d.path, &d.message);
        }
    }
    if let Some(m) = cx.try_global::<ExportTemplateManager>() {
        let kl = pack_kind_meta(PackKind::ExportTemplate, i18n).1;
        for d in m.diagnostics() {
            items.push(DiagnosticItem {
                kind_label: kl.clone(),
                source: d
                    .field
                    .clone()
                    .or_else(|| d.template_id.clone())
                    .unwrap_or_else(|| "—".to_owned()),
                message: d.message.clone(),
            });
        }
    }
    items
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
            .map(|m| {
                let (cur, custom) = (m.current_theme_id(), m.custom_theme_id());
                m.available_themes()
                    .into_iter()
                    .filter(|t| !t.is_builtin)
                    .map(|t| UserPackItem {
                        is_active: cur == t.id || custom == Some(t.id.as_str()),
                        meta: Some(i18n.text(match t.appearance {
                            ThemePackAppearance::Light => "badge_light",
                            ThemePackAppearance::Dark => "badge_dark",
                        })),
                        key: PackKey::new(PackKind::Theme, t.id),
                        name: t.name,
                        description: None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::MarkdownStyle => cx
            .try_global::<ThemeManager>()
            .map(|m| {
                let active = view.preferences.markdown_style_id.as_str();
                m.available_markdown_styles()
                    .into_iter()
                    .filter(|s| !s.is_builtin)
                    .map(|s| UserPackItem {
                        is_active: s.id == active,
                        key: PackKey::new(PackKind::MarkdownStyle, s.id),
                        name: s.name,
                        meta: None,
                        description: None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::Language => cx
            .try_global::<I18nManager>()
            .map(|m| {
                let active = view.preferences.default_language_id.as_str();
                m.custom_language_summaries()
                    .into_iter()
                    .map(|l| UserPackItem {
                        is_active: l.id == active,
                        key: PackKey::new(PackKind::Language, l.id),
                        name: l.name,
                        meta: l.version,
                        description: l.description,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::Snippet => cx
            .try_global::<SnippetManager>()
            .map(|m| {
                m.summaries()
                    .into_iter()
                    .map(|s| UserPackItem {
                        key: PackKey::new(PackKind::Snippet, s.id),
                        name: s.name,
                        description: s.description,
                        is_active: false,
                        meta: Some(
                            i18n.text("plugins_snippet_count")
                                .replace("{count}", &s.snippet_count.to_string()),
                        ),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PackKind::ExportTemplate => cx
            .try_global::<ExportTemplateManager>()
            .map(|m| {
                let active = view.preferences.export.template_id.as_deref();
                m.summaries()
                    .into_iter()
                    .filter(|t| !t.builtin)
                    .map(|t| UserPackItem {
                        is_active: active == Some(t.id.as_str()),
                        meta: Some(export_template_target_label(&t.target, i18n)),
                        key: PackKey::new(PackKind::ExportTemplate, t.id),
                        name: t.name,
                        description: t.description,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn pack_kind_meta(kind: PackKind, i18n: &SettingsI18n) -> (&'static str, String, &'static str) {
    match kind {
        PackKind::Theme => (
            "theme",
            i18n.text("plugins_kind_theme"),
            "icon/ui/palette.svg",
        ),
        PackKind::MarkdownStyle => ("style", i18n.text("plugins_kind_style"), "icon/ui/file.svg"),
        PackKind::Language => (
            "language",
            i18n.text("plugins_kind_language"),
            "icon/ui/type.svg",
        ),
        PackKind::Snippet => (
            "snippet",
            i18n.text("plugins_kind_snippet"),
            "icon/ui/code.svg",
        ),
        PackKind::ExportTemplate => (
            "export-template",
            i18n.text("plugins_kind_export_template"),
            "icon/ui/file-output.svg",
        ),
    }
}
