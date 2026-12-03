// @author kongweiguang

//! `ThemeManager` 的外置主题/样式包导入导出、开放 ID 切换与热重载扩展实现。

use std::{path::Path, sync::Arc};

use gmark_config::DEFAULT_MARKDOWN_STYLE_ID;

use super::{
    ThemeAppearance, ThemeManager, ThemePalette, ThemePreference, build_theme,
    parse_builtin_concrete_id, resolve_theme_appearance, resolved_theme_id,
};
use crate::theme::{
    MarkdownStylePack, MarkdownStyleSummary, PackError, PackLoadDiagnostic, Theme, ThemeFamily,
    ThemePack, ThemePackAppearance, ThemePackColors, ThemeSummary,
    pack_io::{remove_alternate_pack_file, write_pack_file},
};
use gpui::WindowAppearance;

impl ThemeManager {
    /// 返回当前生效的 Markdown 样式包 ID。
    #[must_use]
    pub fn current_markdown_style_id(&self) -> &str {
        &self.current_markdown_style_id
    }

    /// 返回当前显式选择的开放主题 ID（内置 `ThemePalette` 路径下为 `None`）。
    #[must_use]
    pub fn custom_theme_id(&self) -> Option<&str> {
        self.custom_theme_id.as_deref()
    }

    /// 列出全部可用主题（内置 10 套核心 + 内置 JSON 预设 + 用户目录主题包）。
    #[must_use]
    pub fn available_themes(&self) -> Vec<ThemeSummary> {
        self.theme_registry.summaries()
    }

    /// 列出按调色板家族合并后的主题列表（固定顺序：5 原生族 → 内置包族 → 用户族）。
    #[must_use]
    pub fn available_theme_families(&self) -> Vec<ThemeFamily> {
        self.theme_registry.families()
    }

    /// 纯查询：按给定主题请求 ID、明暗模式与平台极性预解析最终生效的具体主题 ID（无副作用）。
    #[must_use]
    pub fn preview_resolved_theme_id(
        &self,
        id: &str,
        appearance: ThemeAppearance,
        platform: WindowAppearance,
    ) -> Option<String> {
        self.resolve_requested_theme_id_for_platform(id.trim(), appearance, platform)
            .ok()
            .map(|(resolved, _, _)| resolved)
    }

    /// 列出全部可用 Markdown 样式预设（内置 3 套 + 用户目录样式包）。
    #[must_use]
    pub fn available_markdown_styles(&self) -> Vec<MarkdownStyleSummary> {
        self.style_registry.summaries()
    }

    /// 返回最近一次扫描用户主题目录的诊断错误。
    #[must_use]
    pub fn theme_diagnostics(&self) -> &[PackLoadDiagnostic] {
        self.theme_registry.diagnostics()
    }

    /// 返回最近一次扫描用户样式目录的诊断错误。
    #[must_use]
    pub fn style_diagnostics(&self) -> &[PackLoadDiagnostic] {
        self.style_registry.diagnostics()
    }

    /// 按开放字符串 ID 切换主题：支持具体主题 ID（如 `"nord-dark"` / `"paper-dark"`）
    /// 与按明暗自动拼接的族名（如 `"paper"` / `"solarized"` + `appearance`）。
    pub fn set_theme_by_id(
        &mut self,
        id: &str,
        appearance: ThemeAppearance,
    ) -> Result<bool, PackError> {
        let trimmed = id.trim();
        let (resolved_id, next_custom_id, next_pref) =
            self.resolve_requested_theme_id(trimmed, appearance)?;
        let mut theme = self.theme_registry.resolve_theme(&resolved_id)?;
        let apply_custom_style = self.current_markdown_style_id != DEFAULT_MARKDOWN_STYLE_ID;
        self.apply_style_and_overrides(&mut theme, apply_custom_style);
        let changed = self.current_theme_id != resolved_id
            || self.custom_theme_id != next_custom_id
            || self.selected_preference != next_pref
            || !theme_visually_equal(&self.current, &theme);
        self.current_theme_id = resolved_id;
        self.custom_theme_id = next_custom_id;
        self.selected_preference = next_pref;
        self.current = Arc::new(theme);
        Ok(changed)
    }

    /// 按样式包 ID 切换 Markdown 排版与块渲染样式，并保留用户显式字号/宽度覆盖。
    pub fn set_markdown_style_by_id(&mut self, id: &str) -> Result<bool, PackError> {
        let trimmed = id.trim();
        let tokens = self.style_registry.resolve_tokens(trimmed)?;
        let mut theme = (*self.current).clone();
        tokens.apply_to_theme(&mut theme);
        self.apply_editor_overrides_to(&mut theme);
        let changed = self.current_markdown_style_id != trimmed
            || self.current.markdown_style != theme.markdown_style;
        self.current_markdown_style_id = trimmed.to_owned();
        self.current = Arc::new(theme);
        Ok(changed)
    }

    /// 校验并导入外置 JSON/TOML 主题包文件至目标目录，随后立即可供切换。
    pub fn import_theme_file(
        &mut self,
        src: &Path,
        dest_dir: &Path,
    ) -> Result<ThemeSummary, PackError> {
        let (format, raw_text, pack) = ThemePack::from_file(src)?;
        // 先在临时克隆注册表上预检继承链，避免写入破坏性或循环继承文件。
        let mut preview = self.theme_registry.clone();
        let summary = preview.register_user_pack(pack.clone())?;
        write_pack_file(dest_dir, &pack.id, format, &raw_text)?;
        // 写入新格式成功后再清理同 id 异扩展名旧文件，防止旧 .toml 按字典序覆盖新导入 .json。
        remove_alternate_pack_file(dest_dir, &pack.id, format)?;
        self.themes_dir = Some(dest_dir.to_path_buf());
        let _ = self.reload_user_packs();
        Ok(self.theme_registry.summary(&summary.id).unwrap_or(summary))
    }

    /// 将当前生效的主题（含颜色与样式令牌）导出为人类可读的 Hex JSON 文本。
    pub fn export_active_theme_json(&self) -> Result<String, PackError> {
        let pack = ThemePack::from_theme(
            self.current_theme_id.clone(),
            self.current.name.clone(),
            Some("GMark".to_owned()),
            &self.current,
        );
        pack.to_json_pretty()
    }

    /// 校验并导入外置 JSON/TOML Markdown 样式包文件至目标目录。
    pub fn import_style_file(
        &mut self,
        src: &Path,
        dest_dir: &Path,
    ) -> Result<MarkdownStyleSummary, PackError> {
        let (format, raw_text, pack) = MarkdownStylePack::from_file(src)?;
        let mut preview = self.style_registry.clone();
        let summary = preview.register_user_pack(pack.clone())?;
        write_pack_file(dest_dir, &pack.id, format, &raw_text)?;
        remove_alternate_pack_file(dest_dir, &pack.id, format)?;
        self.styles_dir = Some(dest_dir.to_path_buf());
        let _ = self.reload_user_packs();
        Ok(self.style_registry.summary(&summary.id).unwrap_or(summary))
    }

    /// 将当前生效的 Markdown 样式令牌导出为标准 JSON 文本。
    pub fn export_active_style_json(&self) -> Result<String, PackError> {
        let name = self
            .style_registry
            .summary(&self.current_markdown_style_id)
            .map(|summary| summary.name)
            .unwrap_or_else(|| self.current_markdown_style_id.clone());
        let pack = MarkdownStylePack::from_tokens(
            self.current_markdown_style_id.clone(),
            name,
            Some("GMark".to_owned()),
            &self.current.markdown_style,
        );
        pack.to_json_pretty()
    }

    /// 热重载用户主题包与样式包目录（供 `file_watch` 回调直接触发），并刷新当前激活主题。
    pub fn reload_user_packs(&mut self) -> bool {
        self.theme_registry
            .reload_from_dir(self.themes_dir.as_deref());
        self.style_registry
            .reload_from_dir(self.styles_dir.as_deref());

        if self
            .style_registry
            .summary(&self.current_markdown_style_id)
            .is_none()
        {
            self.current_markdown_style_id = DEFAULT_MARKDOWN_STYLE_ID.to_owned();
        }

        let (next_id, mut next_theme) =
            match self.theme_registry.resolve_theme(&self.current_theme_id) {
                Ok(theme) => (self.current_theme_id.clone(), theme),
                Err(_) => {
                    self.custom_theme_id = None;
                    build_theme(
                        self.selected_preference.appearance,
                        self.selected_preference.palette,
                        self.last_platform_appearance,
                    )
                }
            };
        let apply_style = self.current_markdown_style_id != DEFAULT_MARKDOWN_STYLE_ID;
        self.apply_style_and_overrides(&mut next_theme, apply_style);

        let changed =
            self.current_theme_id != next_id || !theme_visually_equal(&self.current, &next_theme);
        self.current_theme_id = next_id;
        self.current = Arc::new(next_theme);
        changed
    }

    fn resolve_requested_theme_id(
        &self,
        id: &str,
        appearance: ThemeAppearance,
    ) -> Result<(String, Option<String>, ThemePreference), PackError> {
        self.resolve_requested_theme_id_for_platform(id, appearance, self.last_platform_appearance)
    }

    fn resolve_requested_theme_id_for_platform(
        &self,
        id: &str,
        appearance: ThemeAppearance,
        platform: WindowAppearance,
    ) -> Result<(String, Option<String>, ThemePreference), PackError> {
        if let Some(palette) = ThemePalette::parse(id) {
            let concrete = resolved_theme_id(appearance, palette, platform);
            return Ok((
                concrete.to_owned(),
                None,
                ThemePreference::new(appearance, palette),
            ));
        }
        if self.theme_registry.contains(id) {
            if let Some((palette, concrete_appearance)) = parse_builtin_concrete_id(id) {
                let effective = match appearance {
                    ThemeAppearance::System => concrete_appearance,
                    fixed => fixed,
                };
                return Ok((
                    id.to_owned(),
                    None,
                    ThemePreference::new(effective, palette),
                ));
            }
            return Ok((
                id.to_owned(),
                Some(id.to_owned()),
                ThemePreference::new(appearance, self.selected_preference.palette),
            ));
        }
        let target_polarity = match resolve_theme_appearance(appearance, platform) {
            ThemeAppearance::Light => ThemePackAppearance::Light,
            ThemeAppearance::Dark | ThemeAppearance::System => ThemePackAppearance::Dark,
        };
        if let Some(family) = self.theme_registry.family(id)
            && let Some(variant) = family.resolve_variant(target_polarity)
        {
            return Ok((
                variant.id.clone(),
                Some(family.id),
                ThemePreference::new(appearance, self.selected_preference.palette),
            ));
        }
        Err(PackError::NotFound { id: id.to_owned() })
    }
}

fn theme_visually_equal(lhs: &Theme, rhs: &Theme) -> bool {
    lhs.name == rhs.name
        && lhs.markdown_style == rhs.markdown_style
        && ThemePackColors::from_theme_colors(&lhs.colors)
            == ThemePackColors::from_theme_colors(&rhs.colors)
}
