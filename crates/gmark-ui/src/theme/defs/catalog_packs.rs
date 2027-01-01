// @author kongweiguang

//! Implementation of external theme/style package import and export, open ID switching, and hot reload extensions for `ThemeManager`.

use std::{path::Path, sync::Arc};

use gmark_config::DEFAULT_MARKDOWN_STYLE_ID;

use super::{
    ResolvedAppearance, ThemeAppearance, ThemeManager, ThemePalette, ThemePreference, build_theme,
    parse_builtin_concrete_id, resolve_theme_appearance, resolved_theme_id,
};
use crate::theme::{
    MarkdownStylePack, MarkdownStyleSummary, PackError, PackLoadDiagnostic, Theme, ThemeFamily,
    ThemePack, ThemePackAppearance, ThemePackColors, ThemePackRegistry, ThemeSummary,
    pack_io::{
        delete_loaded_pack_file, remove_alternate_pack_file, validate_pack_id, write_pack_file,
    },
};
use gpui::{Hsla, WindowAppearance};

/// Preview palette for a single theme card (all colors are derived from semantic theme tokens, with no raw color literals).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemePreviewSwatch {
    pub background: Hsla,
    pub surface: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub accent: Hsla,
}

/// Parse the palette preview colors of the specified theme from `ThemePackRegistry`. If necessary, revert to the default colors of Gmark's built-in palette based on the polarity setting.
#[must_use]
pub fn resolve_theme_swatch(
    registry: &ThemePackRegistry,
    summary: &ThemeSummary,
) -> ThemePreviewSwatch {
    let theme = registry
        .resolve_theme(&summary.id)
        .unwrap_or_else(|_| match summary.appearance {
            ThemePackAppearance::Light => Theme::gmark_light(),
            ThemePackAppearance::Dark => Theme::gmark_dark(),
        });
    let wb = &theme.colors.workbench;
    ThemePreviewSwatch {
        background: wb.editor_surface,
        surface: wb.navigation_surface,
        border: wb.border_subtle,
        text: wb.text_primary,
        accent: wb.accent,
    }
}

impl ThemeManager {
    /// A generation of overloaded generation numbers; any changes that affect the activated theme, available packages, diagnostics, or preview palettes will be incremented.
    #[must_use]
    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    /// Directly parse the preview palette of the specified theme card from the authoritative `ThemePackRegistry`, eliminating any duplicate registrations in the registry.
    #[must_use]
    pub fn preview_swatch_for(&self, summary: &ThemeSummary) -> ThemePreviewSwatch {
        resolve_theme_swatch(&self.theme_registry, summary)
    }

    /// Returns the ID of the currently effective Markdown style package.
    #[must_use]
    pub fn current_markdown_style_id(&self) -> &str {
        &self.current_markdown_style_id
    }

    /// Returns the ID of the explicitly selected open topic (located under the `ThemePalette` path, which is `None`).
    #[must_use]
    pub fn custom_theme_id(&self) -> Option<&str> {
        self.custom_theme_id.as_deref()
    }

    /// List all available themes (built-in core themes, built-in JSON preset themes, and user-defined theme packages).
    #[must_use]
    pub fn available_themes(&self) -> Vec<ThemeSummary> {
        self.theme_registry.summaries()
    }

    /// List the themes merged according to the palette families (fixed order: native family → built-in package family → user family).
    #[must_use]
    pub fn available_theme_families(&self) -> Vec<ThemeFamily> {
        self.theme_registry.families()
    }

    /// Pure query: Requests for specific topic IDs based on the given topic request ID, brightness mode, and platform polarity, with no side effects.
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

    /// All available Markdown styling options are listed here: both built-in presets and user-created style packages.
    #[must_use]
    pub fn available_markdown_styles(&self) -> Vec<MarkdownStyleSummary> {
        self.style_registry.summaries()
    }

    /// Return the diagnostic errors from the most recent scan of the user's theme directory.
    #[must_use]
    pub fn theme_diagnostics(&self) -> &[PackLoadDiagnostic] {
        self.theme_registry.diagnostics()
    }

    /// Returns the diagnostic errors that occurred during the last scan of the user's style directory.
    #[must_use]
    pub fn style_diagnostics(&self) -> &[PackLoadDiagnostic] {
        self.style_registry.diagnostics()
    }

    /// Switch themes by using the open string ID, following the `base -> embedded style -> active/user default style -> overrides` format.
    pub fn set_theme_by_id(
        &mut self,
        id: &str,
        appearance: ThemeAppearance,
    ) -> Result<bool, PackError> {
        let trimmed = id.trim();
        let (resolved_id, next_custom_id, next_pref) =
            self.resolve_requested_theme_id(trimmed, appearance)?;
        let mut theme = self.theme_registry.resolve_theme(&resolved_id)?;
        let apply_style = self.should_apply_markdown_style_layer();
        self.apply_style_and_overrides(&mut theme, apply_style);
        let changed = self.current_theme_id != resolved_id
            || self.custom_theme_id != next_custom_id
            || self.selected_preference != next_pref
            || !theme_visually_equal(&self.current, &theme);
        self.current_theme_id = resolved_id;
        self.custom_theme_id = next_custom_id;
        self.selected_preference = next_pref;
        self.current = Arc::new(theme);
        if changed {
            self.bump_reload_generation();
        }
        Ok(changed)
    }

    /// Switch between Markdown formatting and block rendering based on the style package ID, while retaining users' explicit font size/width settings.
    ///
    /// When returning to the unmodified built-in `default`, re-parse the current theme to restore the `markdown_style` embedded within the theme itself.
    pub fn set_markdown_style_by_id(&mut self, id: &str) -> Result<bool, PackError> {
        let trimmed = id.trim();
        let is_builtin_default = trimmed == DEFAULT_MARKDOWN_STYLE_ID
            && !self
                .style_registry
                .is_user_override(DEFAULT_MARKDOWN_STYLE_ID);
        let mut theme = if is_builtin_default {
            self.theme_registry
                .resolve_theme(&self.current_theme_id)
                .unwrap_or_else(|_| {
                    build_theme(
                        self.selected_preference.appearance,
                        self.selected_preference.palette,
                        self.last_platform_appearance,
                    )
                    .1
                })
        } else {
            let tokens = self.style_registry.resolve_tokens(trimmed)?;
            let mut next = (*self.current).clone();
            tokens.apply_to_theme(&mut next);
            next
        };
        self.apply_editor_overrides_to(&mut theme);
        let changed = self.current_markdown_style_id != trimmed
            || self.current.markdown_style != theme.markdown_style;
        self.current_markdown_style_id = trimmed.to_owned();
        self.current = Arc::new(theme);
        if changed {
            self.bump_reload_generation();
        }
        Ok(changed)
    }

    /// Validate and import the external JSON/TOML theme package file to the target directory. It will be ready for use immediately after the process is completed.
    pub fn import_theme_file(
        &mut self,
        src: &Path,
        dest_dir: &Path,
    ) -> Result<ThemeSummary, PackError> {
        let (format, raw_text, pack) = ThemePack::from_file(src)?;
        let mut preview = self.theme_registry.clone();
        let summary = preview.register_user_pack(pack.clone())?;
        write_pack_file(dest_dir, &pack.id, format, &raw_text)?;
        remove_alternate_pack_file(dest_dir, &pack.id, format)?;
        self.themes_dir = Some(dest_dir.to_path_buf());
        let _ = self.reload_user_packs();
        Ok(self.theme_registry.summary(&summary.id).unwrap_or(summary))
    }

    /// Safely delete the user's theme package file based on the actual loading path, and reload the registry. If the deleted theme is currently active, revert to the built-in `gmark`.
    pub fn delete_theme_pack(&mut self, id: &str, dir: &Path) -> Result<bool, PackError> {
        let trimmed = id.trim();
        validate_pack_id(trimmed)?;
        let Some(source_path) = self
            .theme_registry
            .source_path(trimmed)
            .map(Path::to_path_buf)
        else {
            return Ok(false);
        };
        let deleted = delete_loaded_pack_file(dir, trimmed, &source_path)?;
        self.themes_dir = Some(dir.to_path_buf());
        let was_active =
            self.current_theme_id == trimmed || self.custom_theme_id.as_deref() == Some(trimmed);
        if deleted && was_active {
            self.custom_theme_id = None;
            self.selected_preference.palette = ThemePalette::GMark;
            self.current_theme_id = resolved_theme_id(
                self.selected_preference.appearance,
                ThemePalette::GMark,
                self.last_platform_appearance,
            )
            .to_owned();
        }
        let reloaded = self.reload_user_packs();
        if deleted && !reloaded {
            self.bump_reload_generation();
        }
        Ok(deleted)
    }

    /// Export the specified theme (built-in or user-defined) as a standard JSON file based on the exact ID. The original TOML will never be returned, and the theme that was activated will not be reverted to.
    pub fn export_theme_json_by_id(&self, id: &str) -> Result<String, PackError> {
        self.theme_registry.export_pack_json(id.trim())
    }

    /// Export the currently active theme (including color and style tokens) as a human-readable Hex JSON text.
    pub fn export_active_theme_json(&self) -> Result<String, PackError> {
        let pack = ThemePack::from_theme(
            self.current_theme_id.clone(),
            self.current.name.clone(),
            Some("GMark".to_owned()),
            &self.current,
        );
        pack.to_json_pretty()
    }

    /// Validate and import the external JSON/TOML Markdown style package file into the target directory.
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

    /// Safely delete the user's Markdown style package file based on the actual loading path. Reload the package and revert to the default `default` when the activated package is removed.
    pub fn delete_style_pack(&mut self, id: &str, dir: &Path) -> Result<bool, PackError> {
        let trimmed = id.trim();
        validate_pack_id(trimmed)?;
        let Some(source_path) = self
            .style_registry
            .source_path(trimmed)
            .map(Path::to_path_buf)
        else {
            return Ok(false);
        };
        let deleted = delete_loaded_pack_file(dir, trimmed, &source_path)?;
        self.styles_dir = Some(dir.to_path_buf());
        if deleted && self.current_markdown_style_id == trimmed {
            self.current_markdown_style_id = DEFAULT_MARKDOWN_STYLE_ID.to_owned();
        }
        let reloaded = self.reload_user_packs();
        if deleted && !reloaded {
            self.bump_reload_generation();
        }
        Ok(deleted)
    }

    /// Export the specified Markdown style package (built-in or user-defined) as standard JSON text based on the exact ID. The original TOML will never be returned, and the style will not be reverted to the active state.
    pub fn export_style_json_by_id(&self, id: &str) -> Result<String, PackError> {
        self.style_registry.export_pack_json(id.trim())
    }

    /// Export the currently effective Markdown style tokens as standard JSON text.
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

    /// The directory for hot reload user theme packages and style packages; any activated themes, package lists, preview palettes, or diagnosed changes will increment `reload_generation`.
    pub fn reload_user_packs(&mut self) -> bool {
        let prev_themes = self.theme_registry.summaries();
        let prev_swatches: Vec<(String, ThemePreviewSwatch)> = prev_themes
            .iter()
            .map(|summary| (summary.id.clone(), self.preview_swatch_for(summary)))
            .collect();
        let prev_styles = self.style_registry.summaries();
        let prev_theme_diags = self.theme_registry.diagnostics().to_vec();
        let prev_style_diags = self.style_registry.diagnostics().to_vec();
        let prev_default_override = self
            .style_registry
            .is_user_override(DEFAULT_MARKDOWN_STYLE_ID);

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
                    self.selected_preference.palette = ThemePalette::GMark;
                    build_theme(
                        self.selected_preference.appearance,
                        ThemePalette::GMark,
                        self.last_platform_appearance,
                    )
                }
            };
        let apply_style = self.should_apply_markdown_style_layer();
        self.apply_style_and_overrides(&mut next_theme, apply_style);

        let next_themes = self.theme_registry.summaries();
        let next_swatches: Vec<(String, ThemePreviewSwatch)> = next_themes
            .iter()
            .map(|summary| (summary.id.clone(), self.preview_swatch_for(summary)))
            .collect();
        let next_default_override = self
            .style_registry
            .is_user_override(DEFAULT_MARKDOWN_STYLE_ID);

        let active_changed =
            self.current_theme_id != next_id || !theme_visually_equal(&self.current, &next_theme);
        let meta_changed = prev_themes != next_themes
            || prev_swatches != next_swatches
            || prev_styles != self.style_registry.summaries()
            || prev_theme_diags != self.theme_registry.diagnostics()
            || prev_style_diags != self.style_registry.diagnostics()
            || prev_default_override != next_default_override;

        self.current_theme_id = next_id;
        self.current = Arc::new(next_theme);
        let changed = active_changed || meta_changed;
        if changed {
            self.bump_reload_generation();
        }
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
            ResolvedAppearance::Light => ThemePackAppearance::Light,
            ResolvedAppearance::Dark => ThemePackAppearance::Dark,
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
