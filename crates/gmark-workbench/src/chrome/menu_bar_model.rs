// @author kongweiguang

//! 自绘菜单栏的数据模型与默认顶层菜单入口（统一消费 `I18nStrings`）。

use std::path::PathBuf;

use gmark_document_core::FormatId;
use gmark_ui::i18n::I18nStrings;
use gpui::SharedString;

use crate::chrome::command_palette_catalog::{CommandCapabilityRequirement, PaletteAction};
use crate::chrome::menu_bar_defaults::{
    build_edit_menu, build_file_menu, build_help_menu, build_recent_menu_items, build_view_menu,
};
use crate::chrome::menu_bar_format::build_format_top_level_menu;
use crate::contracts::DocumentMenuContribution;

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

/// 一级菜单定义（如 File / Edit / View / Help 或 文件 / 编辑 / 视图 / 帮助）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopLevelMenu {
    pub id: SharedString,
    pub label: SharedString,
    pub items: Vec<MenuBarItem>,
}

/// 使用默认英文文案构造应用自绘菜单定义（File / Edit / View / Help）。
#[must_use]
pub fn default_top_level_menus() -> Vec<TopLevelMenu> {
    default_top_level_menus_localized(&I18nStrings::en_us())
}

/// 按当前 `I18nStrings` 构造本地化应用自绘菜单定义，消除中文环境下的中英混排。
#[must_use]
pub fn default_top_level_menus_localized(strings: &I18nStrings) -> Vec<TopLevelMenu> {
    default_top_level_menus_with_recent(strings, &[])
}

/// 按当前 `I18nStrings` 与最近文件列表构造完整应用自绘菜单定义（无焦点文档时附「文本」格式菜单）。
#[must_use]
pub fn default_top_level_menus_with_recent(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
) -> Vec<TopLevelMenu> {
    default_top_level_menus_for_format(strings, recent_files, None, None)
}

/// 按焦点文档格式与可选插件菜单贡献构造完整顶栏一级菜单（文件 / 编辑 / 视图 / `<格式>` / 帮助）。
#[must_use]
pub fn default_top_level_menus_for_format(
    strings: &I18nStrings,
    recent_files: &[PathBuf],
    format_id: Option<FormatId>,
    custom_menu: Option<&DocumentMenuContribution>,
) -> Vec<TopLevelMenu> {
    let recent_items = build_recent_menu_items(strings, recent_files);
    let mut menus = vec![
        build_file_menu(strings, recent_items),
        build_edit_menu(strings),
        build_view_menu(strings),
    ];
    if let Some(format_menu) = build_format_top_level_menu(format_id, custom_menu, strings) {
        menus.push(format_menu);
    }
    menus.push(build_help_menu(strings));
    menus
}
