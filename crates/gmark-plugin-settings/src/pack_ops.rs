// @author kongweiguang

//! 设置页的主题/样式包导入导出与热重载辅助方法（从 `state.rs` 拆出以保持单文件精简）。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gmark_config::{AppDirs, ThemeAppearance, ThemePalette};
use gmark_i18n::{DEFAULT_LANGUAGE_ID, I18nCatalog};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    i18n::I18nManager,
    theme::{
        MarkdownStyleSummary, ThemeFamily, ThemeManager, ThemePackAppearance, ThemeSummary,
        sync_current_gpui_kit_theme,
    },
};
use gpui::{App, BorrowAppContext as _, Context, SharedString};

use crate::i18n::{SettingsI18n, cache_custom_language_bundle};
use crate::model::{ThemePreviewSwatch, resolve_theme_swatch};
use crate::state::SettingsView;

/// `ThemeManager` 可用主题目录与诊断集合的轻量签名，用于过滤无关的全局主题更新，
/// 防止仅修改字号/字体族/普通开关时触发同步全量磁盘扫描 `themes_dir`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ThemeCatalogSignature {
    themes: Vec<(String, String, bool, bool)>,
    diagnostics: Vec<(PathBuf, String)>,
}

/// 从运行态 `ThemeManager` 采样当前主题清单与诊断签名（纯内存 O(N)，零磁盘 I/O）。
#[must_use]
pub(crate) fn capture_theme_catalog_signature(cx: &App) -> ThemeCatalogSignature {
    cx.try_global::<ThemeManager>()
        .map(|manager| ThemeCatalogSignature {
            themes: manager
                .available_themes()
                .into_iter()
                .map(|summary| {
                    (
                        summary.id,
                        summary.name,
                        matches!(summary.appearance, ThemePackAppearance::Dark),
                        summary.is_builtin,
                    )
                })
                .collect(),
            diagnostics: manager
                .theme_diagnostics()
                .iter()
                .map(|diag| (diag.path.clone(), diag.message.clone()))
                .collect(),
        })
        .unwrap_or_default()
}

impl SettingsView {
    /// 选择主题家族：原生 5 族写入 `theme_palette` 并清空 `custom_theme_id`，包/用户族写入家族 ID；
    /// 绝不改写 `prefs.theme_appearance`，确保明暗模式独立生效。
    pub fn select_theme_family(&mut self, family: &ThemeFamily, cx: &mut Context<Self>) {
        let family_id = family.id.clone();
        self.mutate_preferences(
            |prefs| {
                if let Some(palette) = ThemePalette::parse(&family_id) {
                    prefs.theme_palette = palette;
                    prefs.custom_theme_id = None;
                } else {
                    prefs.custom_theme_id = Some(family_id);
                }
            },
            cx,
        );
    }

    /// 选择任意主题（内置调色板或外置主题包 ID）并立即刷新全窗与自动落盘。
    pub fn select_theme_id(&mut self, summary: &ThemeSummary, cx: &mut Context<Self>) {
        let id = summary.id.clone();
        let summary_appearance = summary.appearance;
        self.mutate_preferences(
            |prefs| {
                if let Some((palette, appearance)) = parse_builtin_theme_id(&id) {
                    prefs.theme_palette = palette;
                    prefs.custom_theme_id = None;
                    prefs.theme_appearance = appearance;
                } else {
                    prefs.custom_theme_id = Some(id);
                    prefs.theme_appearance = match summary_appearance {
                        ThemePackAppearance::Light => ThemeAppearance::Light,
                        ThemePackAppearance::Dark => ThemeAppearance::Dark,
                    };
                }
            },
            cx,
        );
    }

    /// 切换 Markdown 样式预设并立即刷新全窗与自动落盘。
    pub fn select_markdown_style_id(
        &mut self,
        style_id: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let style_id = style_id.into();
        self.mutate_preferences(
            |prefs| {
                prefs.markdown_style_id = style_id;
            },
            cx,
        );
    }

    /// 切换界面语言 ID 并同步写入 `SettingsView` 偏好快照、即时刷新运行态与自动落盘。
    pub fn select_language_id(&mut self, language_id: impl Into<String>, cx: &mut Context<Self>) {
        let language_id = language_id.into();
        self.mutate_preferences(
            |prefs| {
                prefs.default_language_id = language_id;
            },
            cx,
        );
    }

    /// 编程式导入语言包并经 `SettingsView` 同步选中，防止后续修改其他设置时回滚语言。
    pub fn import_language_from_path(
        &mut self,
        src: &Path,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let dirs = AppDirs::from_system().context("failed to resolve app directories")?;
        self.import_language_from_path_with_dirs(src, &dirs, cx)
    }

    /// 使用显式 [`AppDirs`] 导入语言包并同步更新 `SettingsView.preferences`（供宿主与隔离测试共用）。
    pub fn import_language_from_path_with_dirs(
        &mut self,
        src: &Path,
        dirs: &AppDirs,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let imported_id = cx
            .update_global::<I18nManager, _>(|manager, _cx| {
                manager.import_language_config_with_dirs(src, dirs)
            })
            .context("failed to import language config")?;

        let mut catalog = I18nCatalog::new_with_language_id(DEFAULT_LANGUAGE_ID);
        let _ = catalog.load_language_directory(dirs.languages_dir());
        if catalog.set_language_by_id(&imported_id) || catalog.current_language_id() == imported_id
        {
            cache_custom_language_bundle(imported_id.clone(), catalog.strings_arc());
        }

        self.select_language_id(imported_id.clone(), cx);
        Ok(imported_id)
    }

    /// 响应外部 `ThemeManager` 变更（如用户目录 `file_watch` 热重载），刷新主题色板预览缓存。
    pub fn sync_swatch_registry_from_disk(&mut self) {
        self.swatch_disk_sync_count = self.swatch_disk_sync_count.saturating_add(1);
        self.swatch_registry
            .reload_from_dir(self.hooks.themes_dir.as_deref());
    }

    /// 解析指定主题摘要对应的预览色板（内置或热重载后的自定义主题）。
    #[must_use]
    pub fn preview_swatch(&self, summary: &ThemeSummary) -> ThemePreviewSwatch {
        resolve_theme_swatch(&self.swatch_registry, summary)
    }

    /// 重新加载用户主题/样式目录并同步色板预览缓存。
    pub fn trigger_reload_packs(&mut self, cx: &mut Context<Self>) {
        self.sync_swatch_registry_from_disk();
        if let Some(reload) = self.hooks.reload_packs.clone() {
            match reload(cx) {
                Ok(_) => {
                    let msg = SettingsI18n::current(cx).text("status_reloaded");
                    self.status_notice = Some((NoticeLevel::Info, SharedString::from(msg)));
                }
                Err(error) => {
                    self.status_notice =
                        Some((NoticeLevel::Error, SharedString::from(error.to_string())));
                }
            }
        }
        cx.notify();
    }

    /// 编程式导入主题文件并立即切换到导入主题（供宿主文件选择回调与集成测试共用）。
    pub fn import_theme_from_path(
        &mut self,
        src: &Path,
        dest_dir: &Path,
        cx: &mut Context<Self>,
    ) -> Result<ThemeSummary> {
        let summary = cx
            .update_global::<ThemeManager, _>(|manager, _cx| {
                manager.import_theme_file(src, dest_dir)
            })
            .context("failed to import theme file")?;
        self.hooks.themes_dir = Some(dest_dir.to_path_buf());
        self.swatch_registry.reload_from_dir(Some(dest_dir));
        self.last_theme_catalog_signature = capture_theme_catalog_signature(cx);
        self.select_theme_id(&summary, cx);
        sync_current_gpui_kit_theme(cx);
        Ok(summary)
    }

    /// 编程式将当前激活主题导出为格式化 JSON 文件。
    pub fn export_active_theme_to_path(&self, dest: &Path, cx: &App) -> Result<()> {
        let json = cx
            .global::<ThemeManager>()
            .export_active_theme_json()
            .context("failed to serialize active theme")?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(dest, json).with_context(|| format!("failed to write '{}'", dest.display()))
    }

    /// 编程式导入 Markdown 样式文件并立即切换应用。
    pub fn import_style_from_path(
        &mut self,
        src: &Path,
        dest_dir: &Path,
        cx: &mut Context<Self>,
    ) -> Result<MarkdownStyleSummary> {
        let summary = cx
            .update_global::<ThemeManager, _>(|manager, _cx| {
                manager.import_style_file(src, dest_dir)
            })
            .context("failed to import markdown style file")?;
        self.select_markdown_style_id(summary.id.clone(), cx);
        Ok(summary)
    }

    /// 编程式将当前激活 Markdown 样式导出为格式化 JSON 文件。
    pub fn export_active_style_to_path(&self, dest: &Path, cx: &App) -> Result<()> {
        let json = cx
            .global::<ThemeManager>()
            .export_active_style_json()
            .context("failed to serialize active markdown style")?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(dest, json).with_context(|| format!("failed to write '{}'", dest.display()))
    }
}

fn parse_builtin_theme_id(id: &str) -> Option<(ThemePalette, ThemeAppearance)> {
    match id {
        "gmark-dark" => Some((ThemePalette::GMark, ThemeAppearance::Dark)),
        "gmark-light" => Some((ThemePalette::GMark, ThemeAppearance::Light)),
        "paper-dark" => Some((ThemePalette::Paper, ThemeAppearance::Dark)),
        "paper-light" => Some((ThemePalette::Paper, ThemeAppearance::Light)),
        "xcode-dark" => Some((ThemePalette::Xcode, ThemeAppearance::Dark)),
        "xcode-light" => Some((ThemePalette::Xcode, ThemeAppearance::Light)),
        "fleet-dark" => Some((ThemePalette::Fleet, ThemeAppearance::Dark)),
        "fleet-light" => Some((ThemePalette::Fleet, ThemeAppearance::Light)),
        "obsidian-dark" => Some((ThemePalette::Obsidian, ThemeAppearance::Dark)),
        "obsidian-light" => Some((ThemePalette::Obsidian, ThemeAppearance::Light)),
        "claude-dark" => Some((ThemePalette::Claude, ThemeAppearance::Dark)),
        "claude-light" => Some((ThemePalette::Claude, ThemeAppearance::Light)),
        _ => None,
    }
}
