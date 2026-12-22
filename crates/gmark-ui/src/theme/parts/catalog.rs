// @author kongweiguang

use super::*;
use std::{path::PathBuf, sync::Arc};

use gmark_config::{
    AppDirs, DEFAULT_MARKDOWN_STYLE_ID, normalize_editor_content_width, normalize_editor_font_size,
    normalize_editor_line_height_percent, read_app_preferences,
};
use gpui::{App, Global, WindowAppearance};

#[path = "catalog_packs.rs"]
mod packs;
pub use packs::{ThemePreviewSwatch, resolve_theme_swatch};

const GMARK_DARK_ID: &str = "gmark-dark";
const GMARK_LIGHT_ID: &str = "gmark-light";
const PAPER_DARK_ID: &str = "paper-dark";
const PAPER_LIGHT_ID: &str = "paper-light";
const XCODE_DARK_ID: &str = "xcode-dark";
const XCODE_LIGHT_ID: &str = "xcode-light";
const FLEET_DARK_ID: &str = "fleet-dark";
const FLEET_LIGHT_ID: &str = "fleet-light";
const OBSIDIAN_DARK_ID: &str = "obsidian-dark";
const OBSIDIAN_LIGHT_ID: &str = "obsidian-light";
const CLAUDE_DARK_ID: &str = "claude-dark";
const CLAUDE_LIGHT_ID: &str = "claude-light";

/// Persisted theme dimensions are configuration-domain values. The UI keeps
/// only platform appearance resolution and rendering behavior.
pub use gmark_config::{ThemeAppearance, ThemePalette};

fn resolve_theme_appearance(
    appearance: ThemeAppearance,
    platform: WindowAppearance,
) -> ThemeAppearance {
    match appearance {
        ThemeAppearance::System => match platform {
            WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeAppearance::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeAppearance::Dark,
        },
        fixed => fixed,
    }
}

/// The two persisted theme dimensions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThemePreference {
    pub appearance: ThemeAppearance,
    pub palette: ThemePalette,
}

impl ThemePreference {
    /// Creates a theme preference from explicit appearance and palette dimensions.
    #[must_use]
    pub const fn new(appearance: ThemeAppearance, palette: ThemePalette) -> Self {
        Self {
            appearance,
            palette,
        }
    }
}

/// Stable identifier for the concrete theme currently rendered by the app.
#[must_use]
pub fn resolved_theme_id(
    appearance: ThemeAppearance,
    palette: ThemePalette,
    platform: WindowAppearance,
) -> &'static str {
    let appearance = resolve_theme_appearance(appearance, platform);
    match (palette, appearance) {
        (ThemePalette::GMark, ThemeAppearance::Dark) => GMARK_DARK_ID,
        (ThemePalette::GMark, ThemeAppearance::Light) => GMARK_LIGHT_ID,
        (ThemePalette::Paper, ThemeAppearance::Dark) => PAPER_DARK_ID,
        (ThemePalette::Paper, ThemeAppearance::Light) => PAPER_LIGHT_ID,
        (ThemePalette::Xcode, ThemeAppearance::Dark) => XCODE_DARK_ID,
        (ThemePalette::Xcode, ThemeAppearance::Light) => XCODE_LIGHT_ID,
        (ThemePalette::Fleet, ThemeAppearance::Dark) => FLEET_DARK_ID,
        (ThemePalette::Fleet, ThemeAppearance::Light) => FLEET_LIGHT_ID,
        (ThemePalette::Obsidian, ThemeAppearance::Dark) => OBSIDIAN_DARK_ID,
        (ThemePalette::Obsidian, ThemeAppearance::Light) => OBSIDIAN_LIGHT_ID,
        (ThemePalette::Claude, ThemeAppearance::Dark) => CLAUDE_DARK_ID,
        (ThemePalette::Claude, ThemeAppearance::Light) => CLAUDE_LIGHT_ID,
        (
            ThemePalette::GMark
            | ThemePalette::Paper
            | ThemePalette::Xcode
            | ThemePalette::Fleet
            | ThemePalette::Obsidian
            | ThemePalette::Claude,
            ThemeAppearance::System,
        ) => {
            unreachable!("system appearance must be resolved before selecting a theme")
        }
    }
}

fn parse_builtin_concrete_id(id: &str) -> Option<(ThemePalette, ThemeAppearance)> {
    match id {
        GMARK_DARK_ID => Some((ThemePalette::GMark, ThemeAppearance::Dark)),
        GMARK_LIGHT_ID => Some((ThemePalette::GMark, ThemeAppearance::Light)),
        PAPER_DARK_ID => Some((ThemePalette::Paper, ThemeAppearance::Dark)),
        PAPER_LIGHT_ID => Some((ThemePalette::Paper, ThemeAppearance::Light)),
        XCODE_DARK_ID => Some((ThemePalette::Xcode, ThemeAppearance::Dark)),
        XCODE_LIGHT_ID => Some((ThemePalette::Xcode, ThemeAppearance::Light)),
        FLEET_DARK_ID => Some((ThemePalette::Fleet, ThemeAppearance::Dark)),
        FLEET_LIGHT_ID => Some((ThemePalette::Fleet, ThemeAppearance::Light)),
        OBSIDIAN_DARK_ID => Some((ThemePalette::Obsidian, ThemeAppearance::Dark)),
        OBSIDIAN_LIGHT_ID => Some((ThemePalette::Obsidian, ThemeAppearance::Light)),
        CLAUDE_DARK_ID => Some((ThemePalette::Claude, ThemeAppearance::Dark)),
        CLAUDE_LIGHT_ID => Some((ThemePalette::Claude, ThemeAppearance::Light)),
        _ => None,
    }
}

fn build_theme(
    appearance: ThemeAppearance,
    palette: ThemePalette,
    platform: WindowAppearance,
) -> (String, Theme) {
    let resolved_appearance = resolve_theme_appearance(appearance, platform);
    let (id, theme) = match (palette, resolved_appearance) {
        (ThemePalette::GMark, ThemeAppearance::Dark) => (GMARK_DARK_ID, Theme::gmark_dark()),
        (ThemePalette::GMark, ThemeAppearance::Light) => (GMARK_LIGHT_ID, Theme::gmark_light()),
        (ThemePalette::Paper, ThemeAppearance::Dark) => (PAPER_DARK_ID, Theme::paper_dark()),
        (ThemePalette::Paper, ThemeAppearance::Light) => (PAPER_LIGHT_ID, Theme::paper_light()),
        (ThemePalette::Xcode, ThemeAppearance::Dark) => (XCODE_DARK_ID, Theme::xcode_dark()),
        (ThemePalette::Xcode, ThemeAppearance::Light) => (XCODE_LIGHT_ID, Theme::xcode_light()),
        (ThemePalette::Fleet, ThemeAppearance::Dark) => (FLEET_DARK_ID, Theme::fleet_dark()),
        (ThemePalette::Fleet, ThemeAppearance::Light) => (FLEET_LIGHT_ID, Theme::fleet_light()),
        (ThemePalette::Obsidian, ThemeAppearance::Dark) => {
            (OBSIDIAN_DARK_ID, Theme::obsidian_dark())
        }
        (ThemePalette::Obsidian, ThemeAppearance::Light) => {
            (OBSIDIAN_LIGHT_ID, Theme::obsidian_light())
        }
        (ThemePalette::Claude, ThemeAppearance::Dark) => (CLAUDE_DARK_ID, Theme::claude_dark()),
        (ThemePalette::Claude, ThemeAppearance::Light) => (CLAUDE_LIGHT_ID, Theme::claude_light()),
        (
            ThemePalette::GMark
            | ThemePalette::Paper
            | ThemePalette::Xcode
            | ThemePalette::Fleet
            | ThemePalette::Obsidian
            | ThemePalette::Claude,
            ThemeAppearance::System,
        ) => {
            unreachable!("system appearance must be resolved before building a theme")
        }
    };
    (id.into(), theme)
}

/// Global theme state. It stores built-in & external theme/style pack registries,
/// user preference dimensions, and live editor overrides.
pub struct ThemeManager {
    current: Arc<Theme>,
    current_theme_id: String,
    selected_preference: ThemePreference,
    custom_theme_id: Option<String>,
    current_markdown_style_id: String,
    last_platform_appearance: WindowAppearance,
    editor_typography_override: Option<(u8, u16)>,
    editor_content_width_override: Option<u16>,
    editor_content_width_unlimited_override: Option<bool>,
    themes_dir: Option<PathBuf>,
    styles_dir: Option<PathBuf>,
    theme_registry: ThemePackRegistry,
    style_registry: MarkdownStyleRegistry,
    reload_generation: u64,
}

impl Global for ThemeManager {}

impl Default for ThemeManager {
    fn default() -> Self {
        Self {
            current: Arc::new(Theme::gmark_dark()),
            current_theme_id: GMARK_DARK_ID.into(),
            selected_preference: ThemePreference::default(),
            custom_theme_id: None,
            current_markdown_style_id: DEFAULT_MARKDOWN_STYLE_ID.into(),
            last_platform_appearance: WindowAppearance::Dark,
            editor_typography_override: None,
            editor_content_width_override: None,
            editor_content_width_unlimited_override: None,
            themes_dir: None,
            styles_dir: None,
            theme_registry: ThemePackRegistry::with_builtins(),
            style_registry: MarkdownStyleRegistry::with_builtins(),
            reload_generation: 0,
        }
    }
}

impl ThemeManager {
    /// 构造绑定到显式用户包目录的主题管理器并立即扫描用户主题与样式包。
    #[must_use]
    pub fn with_pack_dirs(themes_dir: Option<PathBuf>, styles_dir: Option<PathBuf>) -> Self {
        let mut manager = Self {
            themes_dir,
            styles_dir,
            ..Self::default()
        };
        let _ = manager.reload_user_packs();
        manager
    }

    /// 配置用户主题包与样式包目录并立即触发一次热重载。
    pub fn set_pack_dirs(&mut self, themes_dir: Option<PathBuf>, styles_dir: Option<PathBuf>) {
        self.themes_dir = themes_dir;
        self.styles_dir = styles_dir;
        let _ = self.reload_user_packs();
    }

    /// Installs the configured theme into GPUI's global state.
    pub fn init(cx: &mut App) {
        let preferences = read_app_preferences().unwrap_or_default();
        let (themes_dir, styles_dir) = AppDirs::from_system()
            .map(|dirs| (Some(dirs.themes_dir()), Some(dirs.styles_dir())))
            .unwrap_or((None, None));
        let mut manager = Self::with_pack_dirs(themes_dir, styles_dir);
        manager.last_platform_appearance = cx.window_appearance();
        if let Some(custom_id) = preferences.custom_theme_id.as_deref() {
            if manager
                .set_theme_by_id(custom_id, preferences.theme_appearance)
                .is_err()
            {
                manager.set_theme_preference(
                    preferences.theme_appearance,
                    preferences.theme_palette,
                    cx.window_appearance(),
                );
            }
        } else {
            manager.set_theme_preference(
                preferences.theme_appearance,
                preferences.theme_palette,
                cx.window_appearance(),
            );
        }
        let _ = manager.set_markdown_style_by_id(&preferences.markdown_style_id);
        let theme = manager.current_arc();
        cx.set_global(manager);
        let visual_prefs = crate::visual_preferences::VisualPreferencesManager::resolved_in(cx);
        crate::theme::kit::sync_gpui_kit_theme(&theme, visual_prefs, cx);
    }

    /// Installs a selected palette and appearance into GPUI's global state.
    pub fn init_with_preference(cx: &mut App, appearance: ThemeAppearance, palette: ThemePalette) {
        let mut manager = Self::default();
        manager.set_theme_preference(appearance, palette, cx.window_appearance());
        let theme = manager.current_arc();
        cx.set_global(manager);
        let visual_prefs = crate::visual_preferences::VisualPreferencesManager::resolved_in(cx);
        crate::theme::kit::sync_gpui_kit_theme(&theme, visual_prefs, cx);
    }

    #[must_use]
    pub fn current(&self) -> &Theme {
        &self.current
    }

    /// Returns an `Arc` clone for hot render paths without copying theme tokens.
    #[must_use]
    pub fn current_arc(&self) -> Arc<Theme> {
        self.current.clone()
    }

    #[must_use]
    pub fn current_theme_id(&self) -> &str {
        &self.current_theme_id
    }

    #[must_use]
    pub fn selected_appearance(&self) -> ThemeAppearance {
        self.selected_preference.appearance
    }

    #[must_use]
    pub fn selected_palette(&self) -> ThemePalette {
        self.selected_preference.palette
    }

    /// 返回当前生效的明暗极性（将 `System` 解析为具体 `Light` 或 `Dark`）。
    #[must_use]
    pub fn resolved_appearance(&self) -> ThemePackAppearance {
        match resolve_theme_appearance(
            self.selected_preference.appearance,
            self.last_platform_appearance,
        ) {
            ThemeAppearance::Light => ThemePackAppearance::Light,
            ThemeAppearance::Dark | ThemeAppearance::System => ThemePackAppearance::Dark,
        }
    }

    pub fn set_editor_typography(&mut self, font_size: u8, line_height_percent: u16) {
        self.editor_typography_override = Some((font_size, line_height_percent));
        let mut theme = (*self.current).clone();
        apply_typography_override(&mut theme, font_size, line_height_percent);
        self.current = Arc::new(theme);
        self.bump_reload_generation();
    }

    pub fn set_editor_content_width(&mut self, content_width: u16) {
        let normalized = normalize_editor_content_width(content_width);
        self.editor_content_width_override = Some(normalized);
        let mut theme = (*self.current).clone();
        let width = f32::from(normalized);
        theme.dimensions.centered_max_width = width;
        theme.markdown_style.layout.content_max_width = width;
        self.current = Arc::new(theme);
        self.bump_reload_generation();
    }

    pub fn set_editor_content_width_unlimited(&mut self, unlimited: bool) {
        self.editor_content_width_unlimited_override = Some(unlimited);
        let mut theme = (*self.current).clone();
        theme.dimensions.content_width_unlimited = unlimited;
        self.current = Arc::new(theme);
        self.bump_reload_generation();
    }

    /// Applies both preference dimensions and resolves `system` immediately.
    pub fn set_theme_preference(
        &mut self,
        appearance: ThemeAppearance,
        palette: ThemePalette,
        platform: WindowAppearance,
    ) -> bool {
        self.last_platform_appearance = platform;
        let (theme_id, mut theme) = build_theme(appearance, palette, platform);
        let preference = ThemePreference::new(appearance, palette);
        let changed = self.current_theme_id != theme_id
            || self.selected_preference != preference
            || self.custom_theme_id.is_some();
        if !changed {
            return false;
        }
        self.current_theme_id = theme_id;
        self.selected_preference = preference;
        self.custom_theme_id = None;
        let apply_style = self.should_apply_markdown_style_layer();
        self.apply_style_and_overrides(&mut theme, apply_style);
        self.current = Arc::new(theme);
        self.bump_reload_generation();
        true
    }

    /// Refreshes only a `system` appearance selection; fixed modes are stable.
    pub fn update_system_appearance(&mut self, platform: WindowAppearance) -> bool {
        self.last_platform_appearance = platform;
        if self.selected_preference.appearance != ThemeAppearance::System {
            return false;
        }
        if let Some(custom_id) = self.custom_theme_id.clone() {
            return self
                .set_theme_by_id(&custom_id, ThemeAppearance::System)
                .unwrap_or(false);
        }
        let (theme_id, mut theme) = build_theme(
            self.selected_preference.appearance,
            self.selected_preference.palette,
            platform,
        );
        if self.current_theme_id == theme_id {
            return false;
        }
        self.current_theme_id = theme_id;
        let apply_style = self.should_apply_markdown_style_layer();
        self.apply_style_and_overrides(&mut theme, apply_style);
        self.current = Arc::new(theme);
        self.bump_reload_generation();
        true
    }

    pub(super) fn bump_reload_generation(&mut self) {
        self.reload_generation = self.reload_generation.wrapping_add(1);
    }

    pub(super) fn should_apply_markdown_style_layer(&self) -> bool {
        self.current_markdown_style_id != DEFAULT_MARKDOWN_STYLE_ID
            || self
                .style_registry
                .is_user_override(DEFAULT_MARKDOWN_STYLE_ID)
    }

    fn apply_style_and_overrides(&self, theme: &mut Theme, apply_active_style: bool) {
        if apply_active_style
            && let Ok(tokens) = self
                .style_registry
                .resolve_tokens(&self.current_markdown_style_id)
        {
            tokens.apply_to_theme(theme);
        }
        self.apply_editor_overrides_to(theme);
    }

    fn apply_editor_overrides_to(&self, theme: &mut Theme) {
        if let Some((font_size, line_height_percent)) = self.editor_typography_override {
            apply_typography_override(theme, font_size, line_height_percent);
        }
        if let Some(content_width) = self.editor_content_width_override {
            let width = f32::from(normalize_editor_content_width(content_width));
            theme.dimensions.centered_max_width = width;
            theme.markdown_style.layout.content_max_width = width;
        }
        if let Some(unlimited) = self.editor_content_width_unlimited_override {
            theme.dimensions.content_width_unlimited = unlimited;
        }
    }
}

fn apply_typography_override(theme: &mut Theme, font_size: u8, line_height_percent: u16) {
    let font_size = f32::from(normalize_editor_font_size(font_size));
    let line_height = f32::from(normalize_editor_line_height_percent(line_height_percent)) / 100.0;
    let scale = font_size / theme.typography.text_size.max(1.0);
    theme.typography.text_size = font_size;
    theme.typography.text_line_height = line_height;
    theme.typography.h1_size *= scale;
    theme.typography.h2_size *= scale;
    theme.typography.h3_size *= scale;
    theme.typography.h4_size *= scale;
    theme.typography.h5_size *= scale;
    theme.typography.h6_size *= scale;
    theme.typography.code_size *= scale;

    theme.markdown_style.typography.text_size = font_size;
    theme.markdown_style.typography.text_line_height = line_height;
    theme.markdown_style.typography.code_size *= scale;
    theme.markdown_style.typography.h1.size *= scale;
    theme.markdown_style.typography.h2.size *= scale;
    theme.markdown_style.typography.h3.size *= scale;
    theme.markdown_style.typography.h4.size *= scale;
    theme.markdown_style.typography.h5.size *= scale;
    theme.markdown_style.typography.h6.size *= scale;
}
