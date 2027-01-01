// @author kongweiguang

//! Declarative schema rendering engine for the settings page's 10 sections, plus page-level action bar.

mod about;
mod cards;
mod controls;
mod font_picker;
mod plugins;

use std::rc::Rc;

use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    actions::{
        ShortcutCategory, ShortcutPlatform, format_shortcut_for_platform,
        resolved_shortcut_keys_for_platform, shortcut_definitions,
    },
    controls::{Button, ButtonSize, ButtonVariant},
    extensions::ExportTemplateManager,
    i18n::I18nManager,
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::{SettingsI18n, shortcut_category_label, shortcut_command_label};
use crate::model::{SettingsSection, matches_query};
use crate::search_index::{
    CustomGroupKind, CustomRowKind, DropdownKind, GroupKind, RowKind, SCHEMA_GROUPS,
    SettingGroupSchema, SettingRowSchema,
};
use crate::state::SettingsView;
use crate::ui::{
    ChildSwitchState, SegmentedOption, segmented_selector, settings_block,
    settings_child_switch_row, settings_readonly_badge, settings_row, settings_switch_row,
};

pub(crate) use plugins::{export_template_target_label, localized_plugin_display};

const SHORTCUT_CATEGORIES: [ShortcutCategory; 6] = [
    ShortcutCategory::File,
    ShortcutCategory::Edit,
    ShortcutCategory::Navigation,
    ShortcutCategory::Formatting,
    ShortcutCategory::Block,
    ShortcutCategory::Other,
];

/// Renders the optional page-header right-side action buttons (appearance theme packs, Markdown style packs, shortcut platform switcher).
pub(crate) fn render_page_actions(
    view: &SettingsView,
    section: SettingsSection,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let mut btns: Vec<Button> = Vec::new();
    match section {
        SettingsSection::Appearance => {
            if let Some(cb) = view.hooks.import_theme.clone() {
                let w = cx.entity().downgrade();
                btns.push(page_btn(
                    "settings-import-theme",
                    ButtonVariant::Secondary,
                    "icon/ui/plus.svg",
                    i18n.text("btn_import_theme"),
                    move |_, win, cx| cb(w.clone(), win, cx),
                ));
            }
            if let Some(cb) = view.hooks.export_theme.clone() {
                btns.push(page_btn(
                    "settings-export-theme",
                    ButtonVariant::Secondary,
                    "icon/ui/file-output.svg",
                    i18n.text("btn_export_theme"),
                    move |_, win, cx| cb(win, cx),
                ));
            }
            if let Some(cb) = view.hooks.open_themes_dir.clone() {
                btns.push(page_btn(
                    "settings-open-themes-dir",
                    ButtonVariant::Ghost,
                    "icon/workspace/folder.svg",
                    i18n.text("btn_open_themes_dir"),
                    cx.listener(move |this, _, win, cx| {
                        if let Err(err) = cb(win, cx) {
                            this.set_status_notice(NoticeLevel::Error, err.to_string(), cx);
                        }
                    }),
                ));
            }
            btns.push(page_btn(
                "settings-reload-packs",
                ButtonVariant::Ghost,
                "icon/ui/refresh.svg",
                i18n.text("btn_reload_packs"),
                cx.listener(|this, _, _, cx| this.trigger_reload_packs(cx)),
            ));
        }
        SettingsSection::MarkdownMedia => {
            if let Some(cb) = view.hooks.import_style.clone() {
                let w = cx.entity().downgrade();
                btns.push(page_btn(
                    "settings-import-style",
                    ButtonVariant::Secondary,
                    "icon/ui/plus.svg",
                    i18n.text("btn_import_style"),
                    move |_, win, cx| cb(w.clone(), win, cx),
                ));
            }
            if let Some(cb) = view.hooks.export_style.clone() {
                btns.push(page_btn(
                    "settings-export-style",
                    ButtonVariant::Secondary,
                    "icon/ui/file-output.svg",
                    i18n.text("btn_export_style"),
                    move |_, win, cx| cb(win, cx),
                ));
            }
            if let Some(cb) = view.hooks.open_styles_dir.clone() {
                btns.push(page_btn(
                    "settings-open-styles-dir",
                    ButtonVariant::Ghost,
                    "icon/workspace/folder.svg",
                    i18n.text("btn_open_styles_dir"),
                    cx.listener(move |this, _, win, cx| {
                        if let Err(err) = cb(win, cx) {
                            this.set_status_notice(NoticeLevel::Error, err.to_string(), cx);
                        }
                    }),
                ));
            }
        }
        SettingsSection::Shortcuts => {
            let weak = cx.entity().downgrade();
            let options = ShortcutPlatform::all()
                .into_iter()
                .map(|p| SegmentedOption {
                    value: p,
                    label: p.display_name().into(),
                    slug: p.slug(),
                })
                .collect();
            return Some(segmented_selector(
                "settings-shortcuts-platform",
                options,
                view.shortcut_platform,
                Rc::new(move |next, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.set_shortcut_platform(next, cx));
                }),
                theme,
                visual_prefs,
            ));
        }
        _ => return None,
    }
    (!btns.is_empty()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .children(btns)
            .into_any_element()
    })
}

pub(super) fn page_btn(
    id: &'static str,
    variant: ButtonVariant,
    icon: &'static str,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .debug_selector(id)
        .variant(variant)
        .size(ButtonSize::Compact)
        .icon(icon)
        .label(label)
        .on_click(on_click)
}

/// Renders all visible blocks from `SCHEMA_GROUPS` based on the active section and search query.
pub(crate) fn render_section(
    view: &SettingsView,
    section: SettingsSection,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    window: &Window,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let mut blocks = Vec::new();
    for group in SCHEMA_GROUPS.iter().filter(|g| g.section == section) {
        match group.kind {
            GroupKind::Rows(rows) => {
                let title = i18n.text(group.title_key);
                let items: Vec<AnyElement> = rows
                    .iter()
                    .filter(|r| row_matches_query(query, group, r, &title, i18n, cx))
                    .map(|r| render_schema_row(view, r, theme, visual_prefs, i18n, window, cx))
                    .collect();
                if !items.is_empty() {
                    blocks.push(settings_block(title, None, items, theme, visual_prefs));
                }
            }
            GroupKind::Custom(custom) => {
                let el = match custom {
                    CustomGroupKind::ThemeDiagnostics => {
                        cards::render_theme_diagnostics(view, theme, i18n, cx)
                    }
                    CustomGroupKind::ThemeGallery => cards::render_theme_gallery(
                        view,
                        query,
                        group,
                        theme,
                        visual_prefs,
                        i18n,
                        cx,
                    ),
                    CustomGroupKind::MarkdownStyles => cards::render_markdown_styles(
                        view,
                        query,
                        group,
                        theme,
                        visual_prefs,
                        i18n,
                        cx,
                    ),
                    CustomGroupKind::PluginsDiagnostics => {
                        plugins::render_unified_diagnostics(view, theme, i18n, cx)
                    }
                    CustomGroupKind::BuiltinPlugins => {
                        plugins::render_builtin_plugins(view, query, theme, visual_prefs, i18n, cx)
                    }
                    CustomGroupKind::DeclarativeExtensions => {
                        plugins::render_declarative_extensions(
                            view,
                            query,
                            theme,
                            visual_prefs,
                            i18n,
                            cx,
                        )
                    }
                    CustomGroupKind::Shortcuts => {
                        blocks.extend(render_shortcuts(view, query, theme, visual_prefs, i18n));
                        None
                    }
                };
                if let Some(node) = el {
                    blocks.push(node);
                }
            }
        }
    }
    blocks
}

fn row_matches_query(
    query: &str,
    group: &SettingGroupSchema,
    row: &SettingRowSchema,
    group_title: &str,
    i18n: &SettingsI18n,
    cx: &App,
) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    match row.kind {
        RowKind::Dropdown(DropdownKind::Language)
            if cx.try_global::<I18nManager>().is_some_and(|m| {
                m.custom_language_summaries().into_iter().any(|l| {
                    matches_query(
                        query,
                        &[&l.id, &l.name, l.description.as_deref().unwrap_or("")],
                    )
                })
            }) =>
        {
            return true;
        }
        RowKind::Dropdown(DropdownKind::ExportTemplate)
            if cx.try_global::<ExportTemplateManager>().is_some_and(|m| {
                m.summaries().into_iter().any(|t| {
                    matches_query(
                        query,
                        &[&t.id, &t.name, t.description.as_deref().unwrap_or("")],
                    )
                })
            }) =>
        {
            return true;
        }
        _ => {}
    }
    let label = i18n.text(row.label_key);
    let desc = resolve_row_desc(row, i18n);
    let (g_title, g_kw) = if row.group_searchable {
        (group_title, group.group_keywords)
    } else {
        ("", "")
    };
    matches_query(
        query,
        &[&label, &desc, g_title, g_kw, row.keywords, row.item_id],
    )
}

fn resolve_row_desc(row: &SettingRowSchema, i18n: &SettingsI18n) -> String {
    if matches!(
        row.kind,
        RowKind::Dropdown(DropdownKind::DefaultNewFileFormat)
    ) {
        let shortcut = gmark_ui::actions::format_shortcut_for_display("secondary-n");
        i18n.text(row.desc_key).replace("Ctrl+N", &shortcut)
    } else {
        i18n.text(row.desc_key)
    }
}

fn render_schema_row(
    view: &SettingsView,
    row: &SettingRowSchema,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    window: &Window,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let label = i18n.text(row.label_key);
    let desc = resolve_row_desc(row, i18n);
    match row.kind {
        RowKind::Switch {
            control_id,
            get,
            toggle,
            parent_enabled,
        } => {
            let checked = get(&view.preferences);
            let on_toggle = cx.listener(move |this, _, _, cx| this.mutate_preferences(toggle, cx));
            match parent_enabled {
                Some(parent_on) => settings_child_switch_row(
                    control_id,
                    row.icon,
                    label,
                    desc,
                    ChildSwitchState {
                        checked,
                        disabled: !parent_on(&view.preferences),
                    },
                    on_toggle,
                    theme,
                ),
                None => settings_switch_row(
                    control_id, row.icon, label, desc, checked, on_toggle, theme,
                ),
            }
        }
        RowKind::Segmented(kind) => settings_row(
            row.row_id,
            row.icon,
            label,
            Some(desc.into()),
            controls::render_segmented(view, kind, theme, vp, i18n, cx),
            theme,
        ),
        RowKind::Dropdown(kind) => {
            let (ctrl, badge) = controls::render_dropdown(view, kind, theme, vp, i18n, window, cx);
            if row.single_line {
                controls::single_line_mode_row(
                    row.row_id,
                    label,
                    desc,
                    ctrl,
                    row.icon.unwrap_or("icon/ui/file.svg"),
                    badge,
                    theme,
                )
            } else {
                settings_row(row.row_id, row.icon, label, Some(desc.into()), ctrl, theme)
            }
        }
        RowKind::Stepper(kind) => settings_row(
            row.row_id,
            row.icon,
            label,
            Some(desc.into()),
            controls::render_stepper(view, kind, theme, vp, i18n, cx),
            theme,
        ),
        RowKind::ReadonlyBadge {
            badge_key,
            owning_plugin,
        } => {
            let disabled =
                owning_plugin.is_some_and(|pid| !view.preferences.plugins.is_enabled(pid));
            let badge = if disabled {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(settings_readonly_badge(
                        i18n.text("plugins_disabled_badge"),
                        theme,
                    ))
                    .child(settings_readonly_badge(i18n.text(badge_key), theme))
                    .into_any_element()
            } else {
                settings_readonly_badge(i18n.text(badge_key), theme)
            };
            div()
                .when(disabled, |d| d.opacity(0.55))
                .child(settings_row(
                    row.row_id,
                    row.icon,
                    label,
                    Some(desc.into()),
                    badge,
                    theme,
                ))
                .into_any_element()
        }
        RowKind::Custom(custom) => match custom {
            CustomRowKind::FontFamily => {
                font_picker::render_font_family_section(view, label, desc, theme, vp, i18n, cx)
            }
            CustomRowKind::MaxResidentThreshold => {
                controls::render_max_resident_row(view, row, label, desc, theme, vp, cx)
            }
            CustomRowKind::AboutInfo => about::render_about_info(view, theme, i18n, cx),
            CustomRowKind::ResetDefaults => {
                about::render_reset_defaults(view, label, desc, theme, i18n, cx)
            }
        },
    }
}

fn render_shortcuts(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let ui = i18n.ui();
    let platform = view.shortcut_platform;
    let unbound = i18n.text("shortcuts_unbound");
    SHORTCUT_CATEGORIES
        .into_iter()
        .filter_map(|cat| {
            let cat_label = shortcut_category_label(cat, ui);
            let rows: Vec<AnyElement> = shortcut_definitions()
                .iter()
                .filter(|d| d.category == cat)
                .filter_map(|def| {
                    let cmd = shortcut_command_label(def.command, ui);
                    let keys: Vec<String> = resolved_shortcut_keys_for_platform(
                        &view.preferences.keybindings,
                        def.command,
                        platform,
                    )
                    .iter()
                    .map(|raw| format_shortcut_for_platform(raw, platform))
                    .collect();
                    if !matches_query(query, &[&cmd, &cat_label, def.id, &keys.join(" ")]) {
                        return None;
                    }
                    let mut pills = div().flex().flex_wrap().items_center().gap(px(4.0));
                    if keys.is_empty() {
                        pills = pills.child(
                            div()
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(unbound.clone()),
                        );
                    } else {
                        for k in keys {
                            pills = pills.child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(solid.border)
                                    .bg(wb.app_background)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(wb.text_primary)
                                    .child(k),
                            );
                        }
                    }
                    Some(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .px(px(14.0))
                            .py(px(9.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(div().text_sm().text_color(wb.text_primary).child(cmd))
                                    .child(
                                        div().text_xs().text_color(wb.text_tertiary).child(def.id),
                                    ),
                            )
                            .child(div().flex_shrink_0().child(pills))
                            .into_any_element(),
                    )
                })
                .collect();
            (!rows.is_empty()).then(|| settings_block(cat_label, None, rows, theme, visual_prefs))
        })
        .collect()
}
