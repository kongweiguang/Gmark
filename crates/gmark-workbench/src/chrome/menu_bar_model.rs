// @author kongweiguang

//! 自绘菜单栏的数据模型、运行态快照与默认顶层菜单入口（统一消费 `I18nStrings`）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use gmark_config::ResolvedVisualPreferences;
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_ui::{
    actions::ActiveShortcutOverrides,
    i18n::{I18nManager, I18nStrings},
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

#[derive(Clone, Copy)]
pub(super) struct MenuBarRuntimeScalars {
    has_closed_tabs: bool,
    pane_count: usize,
    workspace_sidebar_open: bool,
    document_sidebar_open: bool,
    theme_appearance: ThemeAppearance,
}

/// 缓存本地化词条来源：有 `I18nManager` 时同时校验世代号与 `Arc` 地址（持有强引用杜绝 ABA 地址复用）。
pub(super) enum I18nCacheKey {
    FallbackEnUs(Arc<I18nStrings>),
    Managed {
        generation: u64,
        strings: Arc<I18nStrings>,
    },
}

impl I18nCacheKey {
    fn capture(manager: Option<&I18nManager>) -> Self {
        match manager {
            Some(manager) => Self::Managed {
                generation: manager.reload_generation(),
                strings: manager.strings_arc(),
            },
            None => Self::FallbackEnUs(Arc::new(I18nStrings::en_us())),
        }
    }

    fn matches(&self, manager: Option<&I18nManager>) -> bool {
        match (self, manager) {
            (Self::FallbackEnUs(_), None) => true,
            (
                Self::Managed {
                    generation,
                    strings,
                },
                Some(manager),
            ) => {
                *generation == manager.reload_generation()
                    && std::ptr::eq(Arc::as_ptr(strings), manager.strings())
            }
            _ => false,
        }
    }

    pub(super) fn strings(&self) -> &I18nStrings {
        match self {
            Self::FallbackEnUs(strings) | Self::Managed { strings, .. } => strings,
        }
    }
}

/// 默认菜单栏构建输入的精确记忆化键，避免每帧重复克隆快捷键表、禁用插件集合并重建全部菜单树。
pub(super) struct MenuBarCacheKey {
    i18n: I18nCacheKey,
    recent_files: Vec<PathBuf>,
    format_id: Option<FormatId>,
    custom_menu: Option<DocumentMenuContribution>,
    state: MenuBarRuntimeState,
    disabled_plugins: BTreeSet<String>,
}

/// 待比对的菜单栏实时输入借用视图；热路径命中时无需克隆 `shortcut_overrides` 与静态 `disabled_plugins`。
pub(super) struct MenuBarCacheInput<'a> {
    pub(super) i18n_manager: Option<&'a I18nManager>,
    pub(super) recent_files: &'a [PathBuf],
    pub(super) format_id: Option<&'a FormatId>,
    pub(super) custom_menu: Option<&'a DocumentMenuContribution>,
    pub(super) scalars: MenuBarRuntimeScalars,
    pub(super) shortcut_overrides: &'a BTreeMap<String, Vec<String>>,
    pub(super) disabled_plugins: &'a BTreeSet<String>,
}

/// 默认菜单重建时的禁用插件更新来源，动态来源直接移交所有权避免额外克隆。
pub(super) enum DisabledPluginsUpdate<'a> {
    Dynamic(BTreeSet<String>),
    Static(&'a BTreeSet<String>),
}

/// 缓存 miss 时一次性提交的输入载荷，避免多参数签名并复用已持有的堆分配。
pub(super) struct MenuBarCacheUpdate<'a> {
    pub(super) i18n_manager: Option<&'a I18nManager>,
    pub(super) recent_files: Vec<PathBuf>,
    pub(super) format_id: Option<FormatId>,
    pub(super) custom_menu: Option<DocumentMenuContribution>,
    pub(super) scalars: MenuBarRuntimeScalars,
    pub(super) shortcut_overrides: &'a BTreeMap<String, Vec<String>>,
    pub(super) disabled: DisabledPluginsUpdate<'a>,
}

impl MenuBarCacheKey {
    /// 以精确值比较判断缓存是否仍然有效，消除哈希碰撞风险。
    pub(super) fn matches(&self, input: &MenuBarCacheInput<'_>) -> bool {
        self.i18n.matches(input.i18n_manager)
            && self.recent_files.as_slice() == input.recent_files
            && self.format_id.as_ref() == input.format_id
            && self.custom_menu.as_ref() == input.custom_menu
            && self.state.has_closed_tabs == input.scalars.has_closed_tabs
            && self.state.pane_count == input.scalars.pane_count
            && self.state.workspace_sidebar_open == input.scalars.workspace_sidebar_open
            && self.state.document_sidebar_open == input.scalars.document_sidebar_open
            && self.state.theme_appearance == input.scalars.theme_appearance
            && self.state.shortcut_overrides == *input.shortcut_overrides
            && self.disabled_plugins == *input.disabled_plugins
    }

    /// 首次 miss 时捕获完整缓存快照（仅克隆仍为借用的配置表）。
    pub(super) fn from_update(update: MenuBarCacheUpdate<'_>) -> Self {
        let state = MenuBarRuntimeState {
            has_closed_tabs: update.scalars.has_closed_tabs,
            pane_count: update.scalars.pane_count,
            workspace_sidebar_open: update.scalars.workspace_sidebar_open,
            document_sidebar_open: update.scalars.document_sidebar_open,
            theme_appearance: update.scalars.theme_appearance,
            shortcut_overrides: update.shortcut_overrides.clone(),
        };
        let disabled_plugins = match update.disabled {
            DisabledPluginsUpdate::Dynamic(set) => set,
            DisabledPluginsUpdate::Static(set) => set.clone(),
        };
        Self {
            i18n: I18nCacheKey::capture(update.i18n_manager),
            recent_files: update.recent_files,
            format_id: update.format_id,
            custom_menu: update.custom_menu,
            state,
            disabled_plugins,
        }
    }

    /// 按需就地更新缓存快照，未变更的 `i18n` / `shortcut_overrides` / `disabled_plugins` 不触发额外克隆。
    pub(super) fn update(&mut self, update: MenuBarCacheUpdate<'_>) {
        if !self.i18n.matches(update.i18n_manager) {
            self.i18n = I18nCacheKey::capture(update.i18n_manager);
        }
        self.recent_files = update.recent_files;
        self.format_id = update.format_id;
        self.custom_menu = update.custom_menu;
        self.state.has_closed_tabs = update.scalars.has_closed_tabs;
        self.state.pane_count = update.scalars.pane_count;
        self.state.workspace_sidebar_open = update.scalars.workspace_sidebar_open;
        self.state.document_sidebar_open = update.scalars.document_sidebar_open;
        self.state.theme_appearance = update.scalars.theme_appearance;
        if self.state.shortcut_overrides != *update.shortcut_overrides {
            self.state
                .shortcut_overrides
                .clone_from(update.shortcut_overrides);
        }
        match update.disabled {
            DisabledPluginsUpdate::Dynamic(set) => self.disabled_plugins = set,
            DisabledPluginsUpdate::Static(set) => {
                if self.disabled_plugins != *set {
                    self.disabled_plugins.clone_from(set);
                }
            }
        }
    }

    /// 基于已更新的缓存快照直接重建默认顶层菜单，避免二次克隆运行时状态。
    pub(super) fn build_menus(&self) -> Vec<TopLevelMenu> {
        default_top_level_menus_with_state_and_policy(
            self.i18n.strings(),
            &self.recent_files,
            self.format_id.clone(),
            self.custom_menu.as_ref(),
            &self.state,
            &self.disabled_plugins,
        )
    }
}

/// 读取不涉及堆分配的窗口级菜单运行态标量，供渲染热路径先比对缓存再决定是否克隆快捷键表。
pub(super) fn collect_runtime_scalars(
    workbench: &WeakEntity<Workbench>,
    cx: &App,
) -> MenuBarRuntimeScalars {
    let mut scalars = MenuBarRuntimeScalars {
        has_closed_tabs: false,
        pane_count: 1,
        workspace_sidebar_open: false,
        document_sidebar_open: false,
        theme_appearance: ThemeAppearance::System,
    };
    if let Some(wb) = workbench.upgrade() {
        let view = wb.read(cx);
        scalars.has_closed_tabs = !view.closed_tabs().is_empty();
        scalars.pane_count = view.pane_tree().pane_count();
        scalars.workspace_sidebar_open = view.is_workspace_sidebar_open();
        scalars.document_sidebar_open = view.is_document_sidebar_open();
    }
    if let Some(manager) = cx.try_global::<gmark_ui::theme::ThemeManager>() {
        scalars.theme_appearance = manager.selected_appearance();
    }
    scalars
}

/// 借用当前全局用户快捷键覆盖表引用，无覆盖或测试未初始化时返回空表引用避免堆分配。
pub(super) fn borrow_shortcut_overrides(cx: &App) -> &BTreeMap<String, Vec<String>> {
    static EMPTY: BTreeMap<String, Vec<String>> = BTreeMap::new();
    cx.try_global::<ActiveShortcutOverrides>()
        .map(|state| &state.0)
        .unwrap_or(&EMPTY)
}
