// @author kongweiguang

//! 设置页与桌面宿主之间的解耦回调契约与插件元数据快照。
//!
//! 插件自身不触碰平台文件对话框、全局菜单重建或主包状态，而是全部通过 [`SettingsHostHooks`]
//! 注入；无头测试可直接替换内存回调，确保防抖自动保存、主题导入导出与偏好同步 100% 可测。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gmark_application::DocumentPluginRegistry;
use gmark_config::{
    AppPreferences, PackKey, PackKind, normalize_editor_content_width, normalize_editor_font_size,
    normalize_editor_line_height_percent,
};
use gmark_plugin_sdk::PaneItemEventSink;
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, resolved_theme_id, sync_current_gpui_kit_theme},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{App, BorrowAppContext as _, SharedString, WeakEntity, Window, WindowAppearance};

use crate::state::{DEFAULT_AUTOSAVE_DEBOUNCE, SettingsView};

/// 立即将最新偏好应用到内存运行态（主题、语言、编辑器设置、视觉无障碍等）的回调。
pub type ApplyPreferencesCallback = Arc<dyn Fn(&AppPreferences, &mut App) + Send + Sync>;

/// 将偏好快照原子持久化到磁盘的后台落盘回调。
pub type PersistPreferencesCallback = Arc<dyn Fn(AppPreferences) -> Result<()> + Send + Sync>;

/// 触发宿主窗口级交互动作（如打开文件选择器、检查更新）的回调。
pub type WindowHostCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// 触发需回写至当前 [`SettingsView`] 的宿主交互动作（如导入主题/样式文件选择器）的回调。
pub type SettingsViewHostCallback =
    Arc<dyn Fn(WeakEntity<SettingsView>, &mut Window, &mut App) + Send + Sync>;

/// 触发可返回错误的宿主动作（如打开系统目录）的回调。
pub type FallibleWindowHostCallback =
    Arc<dyn Fn(&mut Window, &mut App) -> Result<()> + Send + Sync>;

/// 触发重新加载主题/样式包或全部扩展包的回调。
pub type ReloadPacksCallback = Arc<dyn Fn(&mut App) -> Result<bool> + Send + Sync>;

/// 切换可选内置插件启用/禁用状态时的宿主回调。
pub type TogglePluginCallback = Arc<dyn Fn(&str, bool, &mut App) -> Result<()> + Send + Sync>;

/// 导入指定类别声明式扩展包的宿主回调（返回 `Ok(true)` 表示已完成导入）。
pub type ImportPackCallback =
    Arc<dyn Fn(PackKind, &mut Window, &mut App) -> Result<bool> + Send + Sync>;

/// 导出指定扩展包的宿主回调（返回 `Ok(true)` 表示已完成导出）。
pub type ExportPackCallback =
    Arc<dyn Fn(PackKey, &mut Window, &mut App) -> Result<bool> + Send + Sync>;

/// 删除指定用户扩展包的宿主回调（返回 `Ok(true)` 表示已删除）。
pub type DeletePackCallback = Arc<dyn Fn(PackKey, &mut App) -> Result<bool> + Send + Sync>;

/// 在系统文件管理器中打开指定类别扩展包目录的宿主回调。
pub type OpenPackDirCallback = Arc<dyn Fn(PackKind, &mut App) -> Result<()> + Send + Sync>;

/// 设置页「插件」分区展示的只读内置插件元数据条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsPluginMetadata {
    pub id: SharedString,
    pub display_name: SharedString,
    pub version: SharedString,
    pub description: SharedString,
    pub formats: Vec<SharedString>,
}

impl SettingsPluginMetadata {
    /// 从运行期 `DocumentPluginRegistry` 提取真实已注册内置插件目录，零硬编码假数据。
    #[must_use]
    pub fn from_registry(registry: &DocumentPluginRegistry) -> Vec<Self> {
        registry
            .all()
            .iter()
            .map(|plugin| Self {
                id: SharedString::from(plugin.id.clone().into_owned()),
                display_name: SharedString::from(plugin.display_name.clone().into_owned()),
                version: SharedString::from(plugin.version.clone().into_owned()),
                description: SharedString::from(plugin.description.clone().into_owned()),
                formats: plugin
                    .formats
                    .iter()
                    .map(|format| SharedString::from(format.label.clone().into_owned()))
                    .collect(),
            })
            .collect()
    }
}

/// 注入给 [`crate::SettingsView`] 的宿主能力钩子与只读元数据。
#[derive(Clone)]
pub struct SettingsHostHooks {
    /// 每次控件变更后立即同步运行态全局对象的回调。
    pub apply_preferences: ApplyPreferencesCallback,
    /// 防抖单飞 CAS 落盘回调（在后台线程执行）。
    pub persist_preferences: PersistPreferencesCallback,
    /// 防抖延迟时长（生产默认 250ms，测试可覆写缩短）。
    pub autosave_debounce: Duration,
    /// 可选用户主题目录路径，供主题色板预览读取自定义主题颜色。
    pub themes_dir: Option<PathBuf>,
    /// 导入 JSON/TOML 主题包动作（传入当前 `SettingsView` 弱引用以便导入后同步视图状态）。
    pub import_theme: Option<SettingsViewHostCallback>,
    /// 导出当前主题为 JSON 动作。
    pub export_theme: Option<WindowHostCallback>,
    /// 在系统文件管理器中打开主题目录动作。
    pub open_themes_dir: Option<FallibleWindowHostCallback>,
    /// 立即重新扫描用户主题与样式包目录。
    pub reload_packs: Option<ReloadPacksCallback>,
    /// 导入 JSON/TOML Markdown 样式包动作（传入当前 `SettingsView` 弱引用以便导入后同步视图状态）。
    pub import_style: Option<SettingsViewHostCallback>,
    /// 导出当前 Markdown 样式为 JSON 动作。
    pub export_style: Option<WindowHostCallback>,
    /// 在系统文件管理器中打开样式目录动作。
    pub open_styles_dir: Option<FallibleWindowHostCallback>,
    /// 导入自定义语言包动作（传入当前 `SettingsView` 弱引用以便导入后同步视图状态）。
    pub import_language: Option<SettingsViewHostCallback>,
    /// 切换可选内置插件启停状态后的宿主回调（如刷新开放策略快照与菜单）。
    pub toggle_plugin: Option<TogglePluginCallback>,
    /// 按类别导入声明式扩展包的统一宿主回调。
    pub import_pack: Option<ImportPackCallback>,
    /// 按 `(PackKind, id)` 导出声明式扩展包的统一宿主回调。
    pub export_pack: Option<ExportPackCallback>,
    /// 按 `(PackKind, id)` 安全删除用户声明式扩展包的统一宿主回调。
    pub delete_pack: Option<DeletePackCallback>,
    /// 按类别在系统文件管理器中打开扩展包目录的统一宿主回调。
    pub open_pack_dir: Option<OpenPackDirCallback>,
    /// 重新扫描全部五类声明式扩展包目录的统一宿主回调。
    pub reload_all_packs: Option<ReloadPacksCallback>,
    /// 触发手动检查更新动作。
    pub check_updates: Option<WindowHostCallback>,
    /// 在系统文件管理器中打开崩溃日志目录动作。
    pub open_crash_reports: Option<FallibleWindowHostCallback>,
    /// 宿主展示的应用版本号（如 `0.2.13`）。
    pub app_version: SharedString,
    /// 由宿主注入的已注册插件元数据列表。
    pub plugins: Vec<SettingsPluginMetadata>,
    /// 供 `SettingsPaneItemHandle` 向工作台发送标题变更或提示事件的防重入通道。
    pub event_sink: Option<PaneItemEventSink>,
}

impl Default for SettingsHostHooks {
    /// 默认钩子同步 `I18nManager` / `ThemeManager` / `VisualPreferencesManager` 并走 `gmark_config` 落盘。
    fn default() -> Self {
        Self {
            apply_preferences: Arc::new(default_apply_preferences),
            persist_preferences: Arc::new(|prefs| gmark_config::save_app_preferences(&prefs)),
            autosave_debounce: DEFAULT_AUTOSAVE_DEBOUNCE,
            themes_dir: gmark_config::AppDirs::from_system()
                .ok()
                .map(|dirs| dirs.themes_dir()),
            import_theme: None,
            export_theme: None,
            open_themes_dir: None,
            reload_packs: Some(Arc::new(default_reload_packs)),
            import_style: None,
            export_style: None,
            open_styles_dir: None,
            import_language: None,
            toggle_plugin: None,
            import_pack: None,
            export_pack: None,
            delete_pack: None,
            open_pack_dir: None,
            reload_all_packs: None,
            check_updates: None,
            open_crash_reports: None,
            app_version: SharedString::from(env!("CARGO_PKG_VERSION")),
            plugins: Vec::new(),
            event_sink: None,
        }
    }
}

/// 判断偏好快照是否与当前运行态 `ThemeManager` 存在主题、样式或排版差异。
///
/// 避免仅修改非主题偏好（如字体族输入、拼写检查、折叠开关等）时无谓触发
/// `cx.update_global::<ThemeManager>` 及其全部全局观察者。
#[must_use]
pub fn theme_manager_needs_update(
    manager: &ThemeManager,
    preferences: &AppPreferences,
    platform_appearance: WindowAppearance,
) -> bool {
    let target_font_size = f32::from(normalize_editor_font_size(preferences.editor_font_size));
    let target_line_height = f32::from(normalize_editor_line_height_percent(
        preferences.editor_line_height_percent,
    )) / 100.0;
    let target_content_width = f32::from(normalize_editor_content_width(
        preferences.editor_content_width,
    ));
    let current = manager.current();
    if (current.typography.text_size - target_font_size).abs() > f32::EPSILON
        || (current.typography.text_line_height - target_line_height).abs() > 1e-4
        || (current.dimensions.centered_max_width - target_content_width).abs() > f32::EPSILON
        || current.dimensions.content_width_unlimited != preferences.editor_content_width_unlimited
    {
        return true;
    }
    if manager.current_markdown_style_id() != preferences.markdown_style_id.trim() {
        return true;
    }
    match preferences.custom_theme_id.as_deref().map(str::trim) {
        Some(custom_id) if !custom_id.is_empty() => {
            let expected_concrete = manager.preview_resolved_theme_id(
                custom_id,
                preferences.theme_appearance,
                platform_appearance,
            );
            let matches_concrete = expected_concrete
                .as_deref()
                .is_some_and(|expected| manager.current_theme_id() == expected);
            let matches_custom = manager.custom_theme_id() == Some(custom_id)
                || manager.current_theme_id() == custom_id
                || matches_concrete;
            !(matches_custom
                && matches_concrete
                && manager.selected_appearance() == preferences.theme_appearance)
        }
        _ => {
            let expected_id = resolved_theme_id(
                preferences.theme_appearance,
                preferences.theme_palette,
                platform_appearance,
            );
            manager.custom_theme_id().is_some()
                || manager.current_theme_id() != expected_id
                || manager.selected_appearance() != preferences.theme_appearance
                || manager.selected_palette() != preferences.theme_palette
        }
    }
}

/// 在仅加载 `gmark-ui` 的最小环境中即时应用语言、主题、样式、排版与无障碍偏好。
pub fn default_apply_preferences(preferences: &AppPreferences, cx: &mut App) {
    if cx.try_global::<I18nManager>().is_some() {
        cx.update_global::<I18nManager, _>(|manager, _cx| {
            let _ = manager.set_language_by_id(&preferences.default_language_id);
        });
    }
    let visual_changed = if cx.try_global::<VisualPreferencesManager>().is_some() {
        cx.update_global::<VisualPreferencesManager, _>(|manager, _cx| {
            manager.set_preferences(preferences.visual_accessibility)
        })
    } else {
        false
    };
    let platform_appearance = cx.window_appearance();
    let theme_needs_update = cx.try_global::<ThemeManager>().is_some_and(|manager| {
        theme_manager_needs_update(manager, preferences, platform_appearance)
    });
    if theme_needs_update {
        cx.update_global::<ThemeManager, _>(|manager, _cx| {
            if let Some(custom_id) = preferences.custom_theme_id.as_deref() {
                if manager
                    .set_theme_by_id(custom_id, preferences.theme_appearance)
                    .is_err()
                {
                    manager.set_theme_preference(
                        preferences.theme_appearance,
                        preferences.theme_palette,
                        platform_appearance,
                    );
                }
            } else {
                manager.set_theme_preference(
                    preferences.theme_appearance,
                    preferences.theme_palette,
                    platform_appearance,
                );
            }
            let _ = manager.set_markdown_style_by_id(&preferences.markdown_style_id);
            manager.set_editor_typography(
                preferences.editor_font_size,
                preferences.editor_line_height_percent,
            );
            manager.set_editor_content_width(preferences.editor_content_width);
            manager.set_editor_content_width_unlimited(preferences.editor_content_width_unlimited);
        });
    }
    if (theme_needs_update || visual_changed) && cx.try_global::<ThemeManager>().is_some() {
        sync_current_gpui_kit_theme(cx);
    }
    cx.refresh_windows();
}

/// 默认重新加载用户主题与样式包目录并同步 `gpui-kit` 主题。
pub fn default_reload_packs(cx: &mut App) -> Result<bool> {
    if cx.try_global::<ThemeManager>().is_none() {
        return Ok(false);
    }
    let changed = cx.update_global::<ThemeManager, _>(|manager, _cx| manager.reload_user_packs());
    sync_current_gpui_kit_theme(cx);
    cx.refresh_windows();
    Ok(changed)
}
