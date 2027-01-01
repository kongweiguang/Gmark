// @author kongweiguang

//! Settings page theme/style/language/snippet/export-template pack operations, plugin toggling, and global observer synchronization.
//!
//! Split out of `state.rs` to keep files small; swatch previews read `ThemeManager::preview_swatch_for` directly,
//! and language packs are managed directly by `I18nManager`, completely eliminating duplicate disk registries and static caches inside the settings page.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use gmark_config::{AppDirs, PackKey, PackKind, ThemeAppearance, ThemePalette, is_optional_plugin};
use gmark_plugin_sdk::{NoticeLevel, OpenPolicyGlobal};
use gmark_ui::{
    extensions::{ExportTemplateManager, PreferencesStore, SnippetManager},
    i18n::I18nManager,
    theme::{
        MarkdownStyleSummary, Theme, ThemeFamily, ThemeManager, ThemePackAppearance,
        ThemePreviewSwatch, ThemeSummary, sync_current_gpui_kit_theme,
    },
};
use gpui::{App, BorrowAppContext as _, Context, SharedString, Subscription, Window};

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

impl SettingsView {
    /// Registers observers on `PreferencesStore`, `ThemeManager`, `I18nManager`, `SnippetManager`,
    /// `ExportTemplateManager`, and `OpenPolicyGlobal`, ensuring external changes,
    /// save errors, and hot reloads sync to the settings page immediately.
    pub(crate) fn register_global_observers(cx: &mut Context<Self>) -> Vec<Subscription> {
        vec![
            cx.observe_global::<PreferencesStore>(|this: &mut Self, cx| {
                if let Some(store) = cx.try_global::<PreferencesStore>() {
                    let rev = store.revision();
                    let next_error = store.last_save_error().map(SharedString::from);
                    let rev_changed = this.last_preferences_revision != Some(rev);
                    let err_changed = this.save_error != next_error;
                    if rev_changed {
                        this.last_preferences_revision = Some(rev);
                        let next_prefs = store.snapshot();
                        let font_changed =
                            this.preferences.editor_font_family != next_prefs.editor_font_family;
                        this.preferences = next_prefs;
                        if font_changed {
                            // Only sync the input box when the font config actually changed, avoiding overwrites by unrelated revisions while typing trailing commas or spaces.
                            this.sync_font_family_input_silent(cx);
                            this.reset_font_picker_state(cx);
                        }
                    }
                    if err_changed {
                        this.save_error = next_error;
                    }
                    if rev_changed || err_changed {
                        cx.notify();
                    }
                }
            }),
            cx.observe_global::<ThemeManager>(|this: &mut Self, cx| {
                if let Some(manager) = cx.try_global::<ThemeManager>() {
                    this.preferences.theme_appearance = manager.selected_appearance();
                    this.preferences.theme_palette = manager.selected_palette();
                    this.preferences.custom_theme_id = manager.custom_theme_id().map(str::to_owned);
                    this.preferences.markdown_style_id =
                        manager.current_markdown_style_id().to_owned();
                    this.last_theme_reload_generation = Some(manager.reload_generation());
                }
                cx.notify();
            }),
            cx.observe_global::<I18nManager>(|this: &mut Self, cx| {
                if let Some(manager) = cx.try_global::<I18nManager>() {
                    this.preferences.default_language_id = manager.current_language_id().to_owned();
                    this.last_i18n_reload_generation = Some(manager.reload_generation());
                }
                cx.notify();
            }),
            cx.observe_global::<SnippetManager>(|this: &mut Self, cx| {
                let next = cx
                    .try_global::<SnippetManager>()
                    .map(SnippetManager::reload_generation);
                if next != this.last_snippet_reload_generation {
                    this.last_snippet_reload_generation = next;
                    cx.notify();
                }
            }),
            cx.observe_global::<ExportTemplateManager>(|this: &mut Self, cx| {
                let next = cx
                    .try_global::<ExportTemplateManager>()
                    .map(ExportTemplateManager::reload_generation);
                if next != this.last_export_template_reload_generation {
                    this.last_export_template_reload_generation = next;
                    cx.notify();
                }
            }),
            cx.observe_global::<OpenPolicyGlobal>(|this: &mut Self, cx| {
                let next = cx
                    .try_global::<OpenPolicyGlobal>()
                    .map(OpenPolicyGlobal::revision);
                if next != this.last_open_policy_revision {
                    this.last_open_policy_revision = next;
                    if let Some(store) = cx.try_global::<PreferencesStore>() {
                        this.preferences.plugins = store.current().plugins.clone();
                    }
                    cx.notify();
                }
            }),
        ]
    }

    /// Toggles an optional built-in plugin's enabled state (core plugins are ignored); persists via the authoritative preferences stream first, then calls back the host to refresh policy.
    pub fn toggle_plugin_enabled(
        &mut self,
        plugin_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_optional_plugin(plugin_id) {
            return;
        }
        let id_owned = plugin_id.to_owned();
        self.mutate_preferences(
            |prefs| {
                prefs.plugins.set_enabled(&id_owned, enabled);
            },
            cx,
        );
        if let Some(cb) = self.hooks.toggle_plugin.clone()
            && let Err(error) = cb(plugin_id, enabled, cx)
        {
            self.status_notice = Some((NoticeLevel::Error, SharedString::from(error.to_string())));
            cx.notify();
            return;
        }
        let msg = SettingsI18n::current(cx)
            .text("status_plugin_toggled")
            .replace("{id}", plugin_id);
        self.status_notice = Some((NoticeLevel::Info, SharedString::from(msg)));
        cx.notify();
    }

    /// Toggles the expanded/collapsed state of the five declarative extension pack groups; collapsing clears pending delete confirmations in that kind.
    pub fn toggle_pack_kind_expanded(&mut self, kind: PackKind, cx: &mut Context<Self>) {
        if !self.expanded_pack_kinds.remove(&kind) {
            self.expanded_pack_kinds.insert(kind);
        } else if self
            .pending_delete_pack
            .as_ref()
            .is_some_and(|key| key.kind == kind)
        {
            self.pending_delete_pack = None;
        }
        cx.notify();
    }

    /// Enters the inline two-step delete confirmation state for the given user extension pack.
    pub fn request_delete_pack(&mut self, key: PackKey, cx: &mut Context<Self>) {
        self.pending_delete_pack = Some(key);
        cx.notify();
    }

    /// Cancels the inline delete confirmation state.
    pub fn cancel_delete_pack(&mut self, cx: &mut Context<Self>) {
        if self.pending_delete_pack.take().is_some() {
            cx.notify();
        }
    }

    /// Executes the user-confirmed extension pack deletion (preferring `hooks.delete_pack`, falling back to the bound directory when missing).
    pub fn confirm_delete_pack(&mut self, key: PackKey, cx: &mut Context<Self>) {
        self.pending_delete_pack = None;
        let outcome = if let Some(cb) = self.hooks.delete_pack.clone() {
            cb(key.clone(), cx)
        } else {
            self.delete_pack_from_bound_dir(&key, cx)
        };
        match outcome {
            Ok(true) => {
                let msg = SettingsI18n::current(cx)
                    .text("status_pack_deleted")
                    .replace("{name}", &key.id);
                self.status_notice = Some((NoticeLevel::Info, SharedString::from(msg)));
            }
            Ok(false) => {}
            Err(error) => {
                self.status_notice =
                    Some((NoticeLevel::Error, SharedString::from(error.to_string())));
            }
        }
        cx.notify();
    }

    fn delete_pack_from_bound_dir(
        &mut self,
        key: &PackKey,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        match key.kind {
            PackKind::Theme => {
                let dir = self
                    .hooks
                    .themes_dir
                    .clone()
                    .context("no themes directory or delete hook configured")?;
                let deleted = cx.update_global::<ThemeManager, _>(|manager, _| {
                    manager.delete_theme_pack(&key.id, &dir)
                })?;
                if deleted {
                    sync_current_gpui_kit_theme(cx);
                }
                Ok(deleted)
            }
            PackKind::Snippet => {
                let dir = cx
                    .try_global::<SnippetManager>()
                    .and_then(|m| m.snippets_dir().map(Path::to_path_buf))
                    .context("no snippets directory or delete hook configured")?;
                cx.update_global::<SnippetManager, _>(|manager, _| {
                    manager.delete_pack(&key.id, &dir)
                })
            }
            PackKind::ExportTemplate => {
                let dir = cx
                    .try_global::<ExportTemplateManager>()
                    .and_then(|m| m.templates_dir().map(Path::to_path_buf))
                    .context("no export templates directory or delete hook configured")?;
                cx.update_global::<ExportTemplateManager, _>(|manager, _| {
                    manager.delete_pack(&key.id, &dir)
                })
            }
            PackKind::MarkdownStyle | PackKind::Language => {
                anyhow::bail!("no delete hook configured for pack kind '{}'", key.kind)
            }
        }
    }

    /// Toggles the expanded/collapsed state of the unified diagnostics banner on the plugins page.
    pub fn toggle_plugin_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.plugin_diagnostics_expanded = !self.plugin_diagnostics_expanded;
        cx.notify();
    }

    /// Imports an extension pack of the given kind via the unified host callback; smoothly falls back to the legacy dedicated callbacks when not injected.
    pub fn trigger_import_pack(
        &mut self,
        kind: PackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = self.hooks.import_pack.clone() {
            match cb(kind, window, cx) {
                Ok(true) => {
                    let msg = SettingsI18n::current(cx).text("status_all_packs_reloaded");
                    self.status_notice = Some((NoticeLevel::Info, SharedString::from(msg)));
                }
                Ok(false) => {}
                Err(error) => {
                    self.status_notice =
                        Some((NoticeLevel::Error, SharedString::from(error.to_string())));
                }
            }
            cx.notify();
            return;
        }
        let legacy = match kind {
            PackKind::Theme => self.hooks.import_theme.clone(),
            PackKind::MarkdownStyle => self.hooks.import_style.clone(),
            PackKind::Language => self.hooks.import_language.clone(),
            PackKind::Snippet | PackKind::ExportTemplate => None,
        };
        if let Some(cb) = legacy {
            cb(cx.entity().downgrade(), window, cx);
        }
    }

    /// Exports the given user extension pack via the unified host callback.
    pub fn trigger_export_pack(
        &mut self,
        key: PackKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = self.hooks.export_pack.clone()
            && let Err(error) = cb(key, window, cx)
        {
            self.status_notice = Some((NoticeLevel::Error, SharedString::from(error.to_string())));
            cx.notify();
        }
    }

    /// Opens the extension pack directory of the given kind via the unified host callback; falls back to the legacy directory-open callback when missing.
    pub fn trigger_open_pack_dir(
        &mut self,
        kind: PackKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = if let Some(cb) = self.hooks.open_pack_dir.clone() {
            cb(kind, cx)
        } else {
            let legacy = match kind {
                PackKind::Theme => self.hooks.open_themes_dir.clone(),
                PackKind::MarkdownStyle => self.hooks.open_styles_dir.clone(),
                _ => None,
            };
            match legacy {
                Some(cb) => cb(window, cx),
                None => return,
            }
        };
        if let Err(error) = outcome {
            self.status_notice = Some((NoticeLevel::Error, SharedString::from(error.to_string())));
            cx.notify();
        }
    }

    /// Reloads all five declarative extension pack directories and shows a unified status notice; explicitly distinguishes partial success when diagnostics warnings exist.
    pub fn trigger_reload_all_packs(&mut self, cx: &mut Context<Self>) {
        let outcome = if let Some(cb) = self.hooks.reload_all_packs.clone() {
            cb(cx)
        } else {
            let theme_res = if let Some(reload) = self.hooks.reload_packs.clone() {
                reload(cx)
            } else {
                Ok(false)
            };
            if let Some(dir) = cx
                .try_global::<SnippetManager>()
                .and_then(|m| m.snippets_dir().map(Path::to_path_buf))
            {
                let _ = cx.update_global::<SnippetManager, _>(|m, _| m.reload_from_dir(&dir));
            }
            if let Some(dir) = cx
                .try_global::<ExportTemplateManager>()
                .and_then(|m| m.templates_dir().map(Path::to_path_buf))
            {
                let _ =
                    cx.update_global::<ExportTemplateManager, _>(|m, _| m.reload_from_dir(&dir));
            }
            theme_res
        };
        match outcome {
            Ok(_) => {
                let diag_count = count_all_pack_diagnostics(cx);
                let i18n = SettingsI18n::current(cx);
                if diag_count > 0 {
                    let msg = i18n
                        .text("status_all_packs_reloaded_partial")
                        .replace("{count}", &diag_count.to_string());
                    self.status_notice = Some((NoticeLevel::Warning, SharedString::from(msg)));
                } else {
                    let msg = i18n.text("status_all_packs_reloaded");
                    self.status_notice = Some((NoticeLevel::Info, SharedString::from(msg)));
                }
            }
            Err(error) => {
                self.status_notice =
                    Some((NoticeLevel::Error, SharedString::from(error.to_string())));
            }
        }
        cx.notify();
    }

    /// Selects a theme family: native families write `theme_palette` and clear `custom_theme_id`; pack/user families write the family ID.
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

    /// Selects any theme (built-in palette or external theme pack ID) and immediately refreshes the whole window with autosave.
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

    /// Switches the Markdown style preset and immediately refreshes the whole window with autosave.
    pub fn select_markdown_style_id(
        &mut self,
        style_id: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let style_id = style_id.into();
        self.mutate_preferences(|prefs| prefs.markdown_style_id = style_id, cx);
    }

    /// Switches the UI language ID, syncs it into the `SettingsView` preferences snapshot, instantly refreshes runtime state, and autosaves.
    pub fn select_language_id(&mut self, language_id: impl Into<String>, cx: &mut Context<Self>) {
        let language_id = language_id.into();
        self.mutate_preferences(|prefs| prefs.default_language_id = language_id, cx);
    }

    /// Programmatically imports a language pack and selects it via `SettingsView` sync, preventing later edits of other settings from rolling back the language.
    pub fn import_language_from_path(
        &mut self,
        src: &Path,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let dirs = AppDirs::from_system().context("failed to resolve app directories")?;
        self.import_language_from_path_with_dirs(src, &dirs, cx)
    }

    /// Imports a language pack with explicit [`AppDirs`] and synchronously updates `SettingsView.preferences` (relying on `I18nManager` to take effect directly).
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
        self.select_language_id(imported_id.clone(), cx);
        Ok(imported_id)
    }

    /// Resolves theme preview swatches directly from the authoritative `ThemeManager::preview_swatch_for`; zero duplicated local caches.
    #[must_use]
    pub fn preview_swatch(&self, summary: &ThemeSummary, cx: &App) -> ThemePreviewSwatch {
        if let Some(manager) = cx.try_global::<ThemeManager>() {
            return manager.preview_swatch_for(summary);
        }
        let fallback = match summary.appearance {
            ThemePackAppearance::Light => Theme::gmark_light(),
            ThemePackAppearance::Dark => Theme::gmark_dark(),
        };
        let wb = &fallback.colors.workbench;
        ThemePreviewSwatch {
            background: wb.editor_surface,
            surface: wb.navigation_surface,
            border: wb.border_subtle,
            text: wb.text_primary,
            accent: wb.accent,
        }
    }

    /// Reloads the user themes/styles directories.
    pub fn trigger_reload_packs(&mut self, cx: &mut Context<Self>) {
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

    /// Programmatically imports a theme file and immediately switches to the imported theme.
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
        self.select_theme_id(&summary, cx);
        sync_current_gpui_kit_theme(cx);
        Ok(summary)
    }

    /// Programmatically exports the currently active theme as a formatted JSON file.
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

    /// Programmatically imports a Markdown style file and immediately switches to it.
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

    /// Programmatically exports the currently active Markdown style as a formatted JSON file.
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

fn count_all_pack_diagnostics(cx: &App) -> usize {
    let theme_diags = cx.try_global::<ThemeManager>().map_or(0, |m| {
        m.theme_diagnostics().len() + m.style_diagnostics().len()
    });
    let lang_diags = cx
        .try_global::<I18nManager>()
        .map_or(0, |m| m.language_diagnostics().len());
    let snippet_diags = cx
        .try_global::<SnippetManager>()
        .map_or(0, |m| m.diagnostics().len());
    let template_diags = cx
        .try_global::<ExportTemplateManager>()
        .map_or(0, |m| m.diagnostics().len());
    theme_diags + lang_diags + snippet_diags + template_diags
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
