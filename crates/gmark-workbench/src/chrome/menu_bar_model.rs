// @author kongweiguang

//! 自绘菜单栏的数据模型、运行态快照与默认顶层菜单入口（统一消费 `I18nStrings`）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::{
    i18n::I18nStrings,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeAppearance},
};
use gpui::{App, Hsla, SharedString, WeakEntity};

use crate::chrome::command_palette_catalog::{CommandCapabilityRequirement, PaletteAction};
use crate::chrome::menu_bar_defaults::{
    build_edit_menu, build_file_menu, build_help_menu, build_recent_menu_items, build_view_menu,
};
use crate::chrome::menu_bar_format::build_format_top_level_menu_with_policy;
use crate::contracts::DocumentMenuContribution;
use crate::workbench::Workbench;

/// 自绘菜单栏样式令牌解析结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuBarSurfaceStyle {
    pub bar_material: MaterialStyle,
    pub panel_material: MaterialStyle,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_disabled: Hsla,
    pub hover_bg: Hsla,
    pub icon: Hsla,
    pub show_shadow: bool,
}

/// 经 `WorkbenchThemeTokens::material` 解析自绘菜单栏与下拉面板材质。
#[must_use]
pub fn menu_bar_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> MenuBarSurfaceStyle {
    let wb = &theme.colors.workbench;
    let bar_material = wb.material(SurfaceKind::Glass, visual_preferences);
    let panel_material = wb.material(SurfaceKind::Elevated, visual_preferences);
    MenuBarSurfaceStyle {
        bar_material,
        panel_material,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        text_disabled: wb.text_tertiary,
        hover_bg: wb.control_hover,
        icon: wb.icon,
        show_shadow: !visual_preferences.high_contrast && panel_material.shadow.a > 0.0,
    }
}

/// 自绘菜单栏构建所需的窗口级实时运行态（勾选态、历史/窗格门禁与真实用户快捷键覆盖）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBarRuntimeState {
    pub has_closed_tabs: bool,
    pub pane_count: usize,
    pub workspace_sidebar_open: bool,
    pub document_sidebar_open: bool,
    pub theme_appearance: ThemeAppearance,
    pub shortcut_overrides: BTreeMap<String, Vec<String>>,
}

impl Default for MenuBarRuntimeState {
    fn default() -> Self {
        Self {
            has_closed_tabs: false,
            pane_count: 1,
            workspace_sidebar_open: false,
            document_sidebar_open: false,
            theme_appearance: ThemeAppearance::System,
            shortcut_overrides: BTreeMap::new(),
        }
    }
}

/// 菜单条目模型：命令项、子菜单或分隔线。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuBarItem {
    Action {
        id: SharedString,
        label: SharedString,
        shortcut: Option<SharedString>,
        checked: bool,
        requirement: CommandCapabilityRequirement,
        action: PaletteAction,
    },
    Submenu {
        id: SharedString,
        label: SharedString,
        items: Vec<MenuBarItem>,
    },
    Separator,
}

/// 一级菜单定义（如 File / Edit / View / `<Format>` / Help 或 文件 / 编辑 / 视图 / `<格式>` / 帮助）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopLevelMenu {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<MenuBarItem>,
}

/// 使用默认英文文案构造应用自绘菜单定义（无焦点文档时为 File / Edit / View / Help）。
#[must_use]
pub fn default_top_level_menus() -> Vec<TopLevelMenu> {
    default_top_level_menus_localized(&I18nStrings::en_us())
}

/// 按当前 `I18nStrings` 构造本地化应用自绘菜单定义，消除中文环境下的中英混排。
#[must_use]
pub fn default_top_level_menus_localized(strings: &I18nStrings) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_recent(strings, &[])
}

/// 按当前 `I18nStrings` 与最近文件列表构造完整应用自绘菜单定义（无焦点文档时不伪造格式菜单）。
#[must_use]
pub fn default_top_level_menus_with_recent(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
) -> Vec<TopLevelMenu> {
    default_top_level_menus_for_format(strings, recent_files, None, None)
}

/// 按焦点文档格式与可选插件菜单贡献构造顶栏一级菜单（默认运行态）。
#[must_use]
pub fn default_top_level_menus_for_format(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_state(
        strings,
        recent_files,
        format_id,
        custom_menu,
        &MenuBarRuntimeState::default(),
    )
}

/// 按焦点文档格式、插件贡献与窗口实时运行态构造完整顶栏一级菜单（含勾选态、门禁与用户快捷键）。
#[must_use]
pub fn default_top_level_menus_with_state(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
    state: &MenuBarRuntimeState,
) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_state_and_policy(
        strings,
        recent_files,
        format_id,
        custom_menu,
        state,
        &BTreeSet::new(),
    )
}

/// 按焦点文档格式、插件贡献、窗口运行态与禁用插件集合构造顶栏一级菜单。
#[must_use]
pub fn default_top_level_menus_with_state_and_policy(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
    state: &MenuBarRuntimeState,
    disabled_plugins: &BTreeSet<String>,
) -> Vec<TopLevelMenu> {
    let recent_items = build_recent_menu_items(strings, recent_files);
    let mut menus = vec![
        build_file_menu(strings, recent_items, state),
        build_edit_menu(strings, state),
        build_view_menu(strings, state),
    ];
    if let Some(format_menu) = build_format_top_level_menu_with_policy(
        format_id,
        custom_menu,
        strings,
        &state.shortcut_overrides,
        disabled_plugins,
    ) {
        menus.push(format_menu);
    }
    menus.push(build_help_menu(strings));
    menus
}

pub(super) fn find_item_enabled_in(
    items: &[MenuBarItem],
    item_id: &str,
    capabilities: DocumentCapabilities,
) -> Option<bool> {
    for item in items {
        match item {
            MenuBarItem::Action {
                id, requirement, ..
            } if id.as_ref() == item_id => {
                return Some(requirement.is_satisfied_by(capabilities));
            }
            MenuBarItem::Submenu { items, .. } => {
                if let Some(found) = find_item_enabled_in(items, item_id, capabilities) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn focused_format_and_menu(
    workbench: &WeakEntity<Workbench>,
    cx: &App,
) -> (Option<FormatId>, Option<DocumentMenuContribution>) {
    let Some(wb) = workbench.upgrade() else {
        return (None, None);
    };
    let Some(item) = wb.read(cx).focused_item() else {
        return (None, None);
    };
    (Some(item.format_id()), item.document_menu_contribution(cx))
}

pub(super) fn collect_runtime_state(
    workbench: &WeakEntity<Workbench>,
    cx: &App,
) -> MenuBarRuntimeState {
    let mut state = MenuBarRuntimeState::default();
    if let Some(wb) = workbench.upgrade() {
        let view = wb.read(cx);
        state.has_closed_tabs = !view.closed_tabs().is_empty();
        state.pane_count = view.pane_tree().pane_count();
        state.workspace_sidebar_open = view.is_workspace_sidebar_open();
        state.document_sidebar_open = view.is_document_sidebar_open();
    }
    if let Some(manager) = cx.try_global::<gmark_ui::theme::ThemeManager>() {
        state.theme_appearance = manager.selected_appearance();
    }
    state.shortcut_overrides = gmark_ui::actions::active_shortcut_overrides(cx);
    state
}
