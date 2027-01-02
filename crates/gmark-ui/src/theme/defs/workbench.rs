// @author kongweiguang

//! Semantic workbench colors and the single material-resolution entry point.

use gpui::{Hsla, rgba};
use serde::{Deserialize, Serialize};

pub use gmark_config::ResolvedVisualPreferences;

/// Stable visual roles shared by chrome, navigation, controls and transient UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbenchThemeTokens {
    pub app_background: Hsla,
    pub editor_surface: Hsla,
    pub solid_surface: Hsla,
    pub navigation_surface: Hsla,
    pub elevated_surface: Hsla,
    pub glass_surface: Hsla,
    pub glass_strong_surface: Hsla,
    pub overlay_scrim: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_inverse: Hsla,
    pub icon: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_pressed: Hsla,
    pub accent_soft: Hsla,
    pub focus_ring: Hsla,
    pub selection: Hsla,
    pub caret: Hsla,
    pub control_surface: Hsla,
    pub control_hover: Hsla,
    pub control_pressed: Hsla,
    pub input_surface: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub danger: Hsla,
    #[serde(default)]
    pub danger_hover: Hsla,
    #[serde(default)]
    pub danger_active: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub info: Hsla,
    pub shadow: Hsla,
}

/// Surface intent; dense content deliberately has no glass variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    App,
    Editor,
    Navigation,
    Solid,
    Elevated,
    Glass,
    GlassStrong,
}

/// Fully resolved material colors for one render pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialStyle {
    pub background: Hsla,
    pub border: Hsla,
    pub shadow: Hsla,
    pub is_translucent: bool,
}

/// Grouped raw RGBA hex values used to build dark and light workbench palettes cleanly.
struct PaletteSeed {
    app: u32,
    editor: u32,
    solid: u32,
    navigation: u32,
    elevated: u32,
    text_primary: u32,
    text_secondary: u32,
    text_tertiary: u32,
    accent: u32,
    accent_hover: u32,
    accent_pressed: u32,
    info: u32,
    border_subtle: u32,
    border_strong: u32,
}

/// Semantic status and elevation tones that differ only between dark and light polarity.
struct PolarityDefaults {
    is_dark: bool,
    text_inverse: u32,
    danger: u32,
    danger_hover: u32,
    danger_active: u32,
    warning: u32,
    success: u32,
    shadow: u32,
}

impl WorkbenchThemeTokens {
    /// Resolves transparency and contrast centrally so call sites cannot invent
    /// their own glass fallback.
    #[must_use]
    pub fn material(
        &self,
        kind: SurfaceKind,
        preferences: ResolvedVisualPreferences,
    ) -> MaterialStyle {
        let wants_glass = matches!(kind, SurfaceKind::Glass | SurfaceKind::GlassStrong);
        let force_solid = preferences.reduced_transparency || preferences.high_contrast;
        let background = match kind {
            SurfaceKind::App => self.app_background,
            SurfaceKind::Editor => self.editor_surface,
            SurfaceKind::Navigation => self.navigation_surface,
            SurfaceKind::Solid => self.solid_surface,
            SurfaceKind::Elevated => self.elevated_surface,
            SurfaceKind::Glass if !force_solid => self.glass_surface,
            SurfaceKind::GlassStrong if !force_solid => self.glass_strong_surface,
            SurfaceKind::Glass | SurfaceKind::GlassStrong => self.elevated_surface,
        };
        MaterialStyle {
            background,
            border: if preferences.high_contrast {
                self.border_strong
            } else {
                self.border_subtle
            },
            shadow: if preferences.high_contrast {
                transparent()
            } else {
                self.shadow
            },
            is_translucent: wants_glass && !force_solid,
        }
    }

    pub(super) fn gmark_dark() -> Self {
        let mut tokens = dark_palette(PaletteSeed {
            app: 0x12161fff,
            editor: 0x161a23ff,
            solid: 0x11141cff,
            navigation: 0x11141cff,
            elevated: 0x1d2230ff,
            text_primary: 0xe2e8f2ff,
            text_secondary: 0x9aa6bcff,
            text_tertiary: 0x7d889eff,
            accent: 0x3574f0ff,
            accent_hover: 0x4b86f5ff,
            accent_pressed: 0x2762d9ff,
            info: 0x5c9dffff,
            border_subtle: 0x252b3bff,
            border_strong: 0x525d75ff,
        });
        let highlight_blue = color(0x5c9dffff);
        tokens.accent_soft = alpha(highlight_blue, 0.16);
        tokens.focus_ring = alpha(highlight_blue, 0.78);
        tokens.selection = alpha(highlight_blue, 0.22);
        tokens
    }

    pub(super) fn gmark_light() -> Self {
        let mut tokens = light_palette(PaletteSeed {
            app: 0xf6f8fcff,
            editor: 0xfcfcfdff,
            solid: 0xf3f6faff,
            navigation: 0xf4f6faff,
            elevated: 0xffffffff,
            text_primary: 0x18202cff,
            text_secondary: 0x526074ff,
            text_tertiary: 0x64748bff,
            accent: 0x2b6ce6ff,
            accent_hover: 0x1e56c5ff,
            accent_pressed: 0x1846a3ff,
            info: 0x2b6ce6ff,
            border_subtle: 0xe2e8f0ff,
            border_strong: 0x94a3b8ff,
        });
        let brand_cobalt = color(0x2b6ce6ff);
        tokens.accent_soft = alpha(brand_cobalt, 0.12);
        tokens.selection = alpha(brand_cobalt, 0.12);
        tokens
    }

    pub(super) fn paper_dark() -> Self {
        dark_palette(PaletteSeed {
            app: 0x16181dff,
            editor: 0x1e2026ff,
            solid: 0x17191fff,
            navigation: 0x191b21ff,
            elevated: 0x262932ff,
            text_primary: 0xdce1eaff,
            text_secondary: 0x9ea6b5ff,
            text_tertiary: 0x7a8394ff,
            accent: 0x2563ebff,
            accent_hover: 0x3b82f6ff,
            accent_pressed: 0x1d4ed8ff,
            info: 0x60a5faff,
            border_subtle: 0x333742b3,
            border_strong: 0x666e80ff,
        })
    }

    pub(super) fn paper_light() -> Self {
        light_palette(PaletteSeed {
            app: 0xefece6ff,
            editor: 0xfaf9f6ff,
            solid: 0xf3f1ebff,
            navigation: 0xf4f2ecff,
            elevated: 0xffffffff,
            text_primary: 0x24272bff,
            text_secondary: 0x575d66ff,
            text_tertiary: 0x7e8590ff,
            accent: 0x2563ebff,
            accent_hover: 0x1d4ed8ff,
            accent_pressed: 0x1e40afff,
            info: 0x2563ebff,
            border_subtle: 0xdedad0cc,
            border_strong: 0x9a9589ff,
        })
    }

    pub(super) fn xcode_dark() -> Self {
        dark_palette(PaletteSeed {
            app: 0x1c1d2aff,
            editor: 0x292a30ff,
            solid: 0x21222eff,
            navigation: 0x1c1d2aff,
            elevated: 0x303139ff,
            text_primary: 0xffffffff,
            text_secondary: 0xd1d1d6ff,
            text_tertiary: 0x8f8f98ff,
            accent: 0x0a84ffff,
            accent_hover: 0x409cffff,
            accent_pressed: 0x0077e6ff,
            info: 0x64d2ffff,
            border_subtle: 0x48495099,
            border_strong: 0x6d6e78ff,
        })
    }

    pub(super) fn xcode_light() -> Self {
        light_palette(PaletteSeed {
            app: 0xf5f5f5ff,
            editor: 0xffffffff,
            solid: 0xffffffff,
            navigation: 0xf8fafaff,
            elevated: 0xffffffff,
            text_primary: 0x000000ff,
            text_secondary: 0x3a3a3cff,
            text_tertiary: 0x6e6e73ff,
            accent: 0x007affff,
            accent_hover: 0x1988ffff,
            accent_pressed: 0x006ee6ff,
            info: 0x007affff,
            border_subtle: 0xd1d1d699,
            border_strong: 0x8e8e93ff,
        })
    }

    pub(super) fn fleet_dark() -> Self {
        dark_palette(PaletteSeed {
            app: 0x090909ff,
            editor: 0x18191bff,
            solid: 0x202123ff,
            navigation: 0x18191bff,
            elevated: 0x28292bff,
            text_primary: 0xe0e1e4ff,
            text_secondary: 0xc7c8cbff,
            text_tertiary: 0x898e94ff,
            accent: 0x726cf9ff,
            accent_hover: 0x827cffff,
            accent_pressed: 0x625ce9ff,
            info: 0x82d2ceff,
            border_subtle: 0x36373999,
            border_strong: 0x6e747bff,
        })
    }

    pub(super) fn fleet_light() -> Self {
        light_palette(PaletteSeed {
            app: 0xf2f2f2ff,
            editor: 0xffffffff,
            solid: 0xffffffff,
            navigation: 0xf7f7f7ff,
            elevated: 0xffffffff,
            text_primary: 0x181818ff,
            text_secondary: 0x4f4f4fff,
            text_tertiary: 0x767676ff,
            accent: 0x726cf9ff,
            accent_hover: 0x827cffff,
            accent_pressed: 0x625ce9ff,
            info: 0x087f8cff,
            border_subtle: 0xe2e2e299,
            border_strong: 0x999999ff,
        })
    }

    pub(super) fn obsidian_dark() -> Self {
        dark_palette(PaletteSeed {
            app: 0x1e1e1eff,
            editor: 0x1e1e1eff,
            solid: 0x242424ff,
            navigation: 0x262626ff,
            elevated: 0x303030ff,
            text_primary: 0xdadadaff,
            text_secondary: 0xb3b3b3ff,
            text_tertiary: 0x999999ff,
            accent: 0x8a5cf5ff,
            accent_hover: 0xa68af9ff,
            accent_pressed: 0x7046d9ff,
            info: 0x53dfddff,
            border_subtle: 0x36363699,
            border_strong: 0x666666ff,
        })
    }

    pub(super) fn obsidian_light() -> Self {
        light_palette(PaletteSeed {
            app: 0xf6f6f6ff,
            editor: 0xffffffff,
            solid: 0xffffffff,
            navigation: 0xf4f4f4ff,
            elevated: 0xffffffff,
            text_primary: 0x222222ff,
            text_secondary: 0x5c5c5cff,
            text_tertiary: 0x707070ff,
            accent: 0x9873f7ff,
            accent_hover: 0xa68af9ff,
            accent_pressed: 0x8158e6ff,
            info: 0x087f8cff,
            border_subtle: 0xe0e0e099,
            border_strong: 0x9a9a9aff,
        })
    }

    pub(super) fn claude_dark() -> Self {
        dark_palette(PaletteSeed {
            app: 0x141413ff,
            editor: 0x141413ff,
            solid: 0x1a1918ff,
            navigation: 0x1a1918ff,
            elevated: 0x262624ff,
            text_primary: 0xfaf9f5ff,
            text_secondary: 0xb0aea5ff,
            text_tertiary: 0x87867fff,
            accent: 0xc6613fff,
            accent_hover: 0xd97757ff,
            accent_pressed: 0xa84f34ff,
            info: 0x6a9bccff,
            border_subtle: 0x3d3d3a99,
            border_strong: 0x6f6e68ff,
        })
    }

    pub(super) fn claude_light() -> Self {
        light_palette(PaletteSeed {
            app: 0xf5f4edff,
            editor: 0xfaf9f5ff,
            solid: 0xfaf9f5ff,
            navigation: 0xf5f4edff,
            elevated: 0xffffffff,
            text_primary: 0x141413ff,
            text_secondary: 0x30302eff,
            text_tertiary: 0x5e5d59ff,
            accent: 0xd97757ff,
            accent_hover: 0xe18667ff,
            accent_pressed: 0xc6613fff,
            info: 0x2f6f9fff,
            border_subtle: 0xd1cfc599,
            border_strong: 0x87867fff,
        })
    }
}

/// Construct a dark-colored workbench with a semantic palette.
///
/// The `is_dark = true` is explicitly used to control the intensity of the mask, eliminating the
/// need for `text_inverse` to determine brightness and darkness. The main operation and danger
/// operation buttons use pure white text in a dark theme to ensure high contrast readability.
fn dark_palette(seed: PaletteSeed) -> WorkbenchThemeTokens {
    build_palette(
        seed,
        PolarityDefaults {
            is_dark: true,
            text_inverse: 0xffffffff,
            danger: 0xe5484dff,
            danger_hover: 0xec6166ff,
            danger_active: 0xcd2b31ff,
            warning: 0xf0a83aff,
            success: 0x34c759ff,
            shadow: 0x00000070,
        },
    )
}

/// Construct a light-colored workbench with a semantic palette.
fn light_palette(seed: PaletteSeed) -> WorkbenchThemeTokens {
    build_palette(
        seed,
        PolarityDefaults {
            is_dark: false,
            text_inverse: 0xffffffff,
            danger: 0xd70015ff,
            danger_hover: 0xb80012ff,
            danger_active: 0x99000fff,
            warning: 0xb25000ff,
            success: 0x1e7e45ff,
            shadow: 0x00000024,
        },
    )
}

fn build_palette(seed: PaletteSeed, polarity: PolarityDefaults) -> WorkbenchThemeTokens {
    let elevated = color(seed.elevated);
    let accent = color(seed.accent);
    WorkbenchThemeTokens {
        app_background: color(seed.app),
        editor_surface: color(seed.editor),
        solid_surface: color(seed.solid),
        navigation_surface: color(seed.navigation),
        elevated_surface: elevated,
        glass_surface: alpha(elevated, 0.88),
        glass_strong_surface: alpha(elevated, 0.96),
        overlay_scrim: color(if polarity.is_dark {
            0x0000008f
        } else {
            0x1d1d1f47
        }),
        text_primary: color(seed.text_primary),
        text_secondary: color(seed.text_secondary),
        text_tertiary: color(seed.text_tertiary),
        text_inverse: color(polarity.text_inverse),
        icon: color(seed.text_secondary),
        accent,
        accent_hover: color(seed.accent_hover),
        accent_pressed: color(seed.accent_pressed),
        accent_soft: alpha(accent, 0.18),
        focus_ring: alpha(accent, 0.78),
        selection: alpha(accent, 0.22),
        caret: color(seed.text_primary),
        control_surface: color(seed.solid),
        control_hover: alpha(color(seed.text_secondary), 0.16),
        control_pressed: alpha(color(seed.text_secondary), 0.24),
        input_surface: color(seed.editor),
        border_subtle: color(seed.border_subtle),
        border_strong: color(seed.border_strong),
        danger: color(polarity.danger),
        danger_hover: color(polarity.danger_hover),
        danger_active: color(polarity.danger_active),
        warning: color(polarity.warning),
        success: color(polarity.success),
        info: color(seed.info),
        shadow: color(polarity.shadow),
    }
}

fn color(value: u32) -> Hsla {
    Hsla::from(rgba(value))
}

fn alpha(mut color: Hsla, value: f32) -> Hsla {
    color.a = value;
    color
}

fn transparent() -> Hsla {
    Hsla::from(rgba(0x00000000))
}
