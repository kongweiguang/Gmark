// @author kongweiguang

//! 设置页的主题/样式包导入导出与热重载辅助方法（从 `state.rs` 拆出以保持单文件精简）。

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use gmark_config::{ThemeAppearance, ThemePalette};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::theme::{
    MarkdownStyleSummary, ThemeManager, ThemePackAppearance, ThemeSummary,
    sync_current_gpui_kit_theme,
};
use gpui::{App, BorrowAppContext as _, Context, SharedString};

use crate::i18n::SettingsI18n;
use crate::model::{ThemePreviewSwatch, resolve_theme_swatch};
use crate::state::SettingsView;

impl SettingsView {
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
    pub fn select_markdown_style_id(&mut self, style_id: impl Into<String>, cx: &mut Context<Self>) {
        let style_id = style_id.into();
        self.mutate_preferences(
            |prefs| {
                prefs.markdown_style_id = style_id;
            },
            cx,
        );
    }

    /// 响应外部 `ThemeManager` 变更（如用户目录 `file_watch` 热重载），刷新主题色板预览缓存。
    pub fn sync_swatch_registry_from_disk(&mut self) {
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
