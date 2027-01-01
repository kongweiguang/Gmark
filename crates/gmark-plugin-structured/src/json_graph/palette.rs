// @author kongweiguang

//! Semantic color palette for JSON Graph cards, edges, and find highlights.
//!
//! Derives every color strictly from `ThemeColors` and `WorkbenchThemeTokens::material(...)`
//! so `xtask ui-colors` stays clean across light, dark, and high-contrast themes.

use crate::json_graph_model::JsonValueKind;
use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::Hsla;

/// Resolved semantic color bundle for one JSON Graph render pass.
#[derive(Clone, Copy, Debug)]
pub struct JsonGraphPalette {
    pub canvas_bg: Hsla,
    pub grid: Hsla,
    pub card_bg: Hsla,
    pub card_header_bg: Hsla,
    pub card_border: Hsla,
    pub edge: Hsla,
    pub accent: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub find_match_bg: Hsla,
    pub find_match_active_bg: Hsla,
    pub string_color: Hsla,
    pub number_color: Hsla,
    pub bool_color: Hsla,
    pub null_color: Hsla,
    pub container_color: Hsla,
    pub branch_accents: [Hsla; 4],
}

impl JsonGraphPalette {
    /// Builds a theme-consistent palette with zero raw hex colors.
    #[must_use]
    pub fn from_theme(colors: &ThemeColors, prefs: ResolvedVisualPreferences) -> Self {
        let wb = &colors.workbench;
        let canvas_mat = wb.material(SurfaceKind::Editor, prefs);
        let card_mat = wb.material(SurfaceKind::Elevated, prefs);
        let header_mat = wb.material(SurfaceKind::Solid, prefs);
        Self {
            canvas_bg: canvas_mat.background,
            grid: wb.border_subtle.opacity(0.45),
            card_bg: card_mat.background,
            card_header_bg: header_mat.background,
            card_border: card_mat.border,
            edge: wb.border_strong,
            accent: wb.accent,
            text_primary: wb.text_primary,
            text_secondary: wb.text_secondary,
            text_muted: wb.text_tertiary,
            find_match_bg: colors.find_match_bg,
            find_match_active_bg: colors.find_match_active_bg,
            string_color: colors.code_syntax_string,
            number_color: colors.code_syntax_number,
            bool_color: colors.code_syntax_keyword,
            null_color: wb.text_tertiary,
            container_color: colors.code_syntax_type,
            branch_accents: [
                wb.accent,
                colors.code_syntax_string,
                colors.code_syntax_type,
                colors.code_syntax_number,
            ],
        }
    }

    /// Maps a JSON value kind to its semantic syntax token.
    #[must_use]
    pub const fn value_color(&self, kind: JsonValueKind) -> Hsla {
        match kind {
            JsonValueKind::String => self.string_color,
            JsonValueKind::Number => self.number_color,
            JsonValueKind::Boolean => self.bool_color,
            JsonValueKind::Null => self.null_color,
            JsonValueKind::Object | JsonValueKind::Array => self.container_color,
        }
    }

    /// Returns the semantic tint for a top-level branch ordinal.
    #[must_use]
    pub fn branch_color(&self, branch: Option<usize>) -> Hsla {
        match branch {
            Some(index) => self.branch_accents[index % self.branch_accents.len()],
            None => self.edge,
        }
    }
}
