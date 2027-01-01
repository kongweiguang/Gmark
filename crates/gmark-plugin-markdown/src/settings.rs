// @author kongweiguang

//! GPUI provides a global Markdown editor interface during operation, allowing users to work with [`gmark_application::EditorSettingsState`] that do not support GPUI.

use std::borrow::Cow;

use gmark_application::EditorSettingsState;
use gmark_config::{MediaDisplayPreferences, ResourceInsertBehavior};
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_code_font_stack, resolve_gpui_font_stack};
use gmark_ui::theme::Theme;
use gpui::{App, BorrowAppContext as _, Global, SharedString};

/// The snapshot of the Markdown editor settings stored in the GPUI `App` global slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownEditorSettings {
    pub state: EditorSettingsState,
    pub image_paste_behavior: ResourceInsertBehavior,
    pub table_stripe_enabled: bool,
}

impl Default for MarkdownEditorSettings {
    /// By default, `CopyToAssetsFolder` is used to ensure consistency with the established resource persistence and regression contract. Explicit preferences can override all four strategies.
    fn default() -> Self {
        Self {
            state: EditorSettingsState::default(),
            image_paste_behavior: ResourceInsertBehavior::CopyToAssetsFolder,
            table_stripe_enabled: true,
        }
    }
}

impl Global for MarkdownEditorSettings {}

impl MarkdownEditorSettings {
    /// Construct a global snapshot based on the state of authoritative application layers.
    #[must_use]
    pub const fn new(state: EditorSettingsState) -> Self {
        Self {
            state,
            image_paste_behavior: ResourceInsertBehavior::CopyToAssetsFolder,
            table_stripe_enabled: true,
        }
    }

    /// Paste images/resources into the persist to disk strategy to create a global snapshot.
    #[must_use]
    pub const fn with_image_paste_behavior(
        state: EditorSettingsState,
        image_paste_behavior: ResourceInsertBehavior,
    ) -> Self {
        Self {
            state,
            image_paste_behavior,
            table_stripe_enabled: true,
        }
    }

    /// Write the current GPUI global snapshot (retain the paste strategy for synchronized images and the zebra pattern preferences for tables).
    pub fn set(state: EditorSettingsState, cx: &mut App) {
        let (preserved_behavior, preserved_stripe) = cx
            .try_global::<Self>()
            .map(|settings| (settings.image_paste_behavior, settings.table_stripe_enabled))
            .unwrap_or((ResourceInsertBehavior::CopyToAssetsFolder, true));
        let mut next = Self::with_image_paste_behavior(state, preserved_behavior);
        next.table_stripe_enabled = preserved_stripe;
        cx.set_global(next);
    }

    /// Set the policy of pasting snapshots and images persist to disk for one-time synchronous operation.
    pub fn set_with_image_paste_behavior(
        state: EditorSettingsState,
        behavior: ResourceInsertBehavior,
        cx: &mut App,
    ) {
        let preserved_stripe = cx
            .try_global::<Self>()
            .map(|settings| settings.table_stripe_enabled)
            .unwrap_or(true);
        let mut next = Self::with_image_paste_behavior(state, behavior);
        next.table_stripe_enabled = preserved_stripe;
        cx.set_global(next);
    }

    /// Updated the preferences for the zebra pattern switch in the table.
    pub fn set_table_stripe_enabled(enabled: bool, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _| {
                settings.table_stripe_enabled = enabled;
            });
        } else {
            cx.set_global(Self {
                table_stripe_enabled: enabled,
                ..Self::default()
            });
        }
    }

    /// Update the current GPUI global paste-to-disk policy.
    pub fn set_image_paste_behavior(behavior: ResourceInsertBehavior, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _| {
                settings.image_paste_behavior = behavior;
            });
        } else {
            cx.set_global(Self::with_image_paste_behavior(
                EditorSettingsState::default(),
                behavior,
            ));
        }
    }

    /// Read the current snapshot. If it has not been explicitly initialized, the safe default value will be returned, and no disk operation is required.
    #[must_use]
    pub fn current(cx: &App) -> EditorSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.state.clone())
            .unwrap_or_default()
    }

    /// Read the currently valid images/resources and paste them into the disk for persistence (default value will be restored if not initialized).
    #[must_use]
    pub fn image_paste_behavior(cx: &App) -> ResourceInsertBehavior {
        cx.try_global::<Self>()
            .map(|settings| settings.image_paste_behavior)
            .unwrap_or(ResourceInsertBehavior::CopyToAssetsFolder)
    }

    /// Read the original editor font configuration string without being split, for use in merging code blocks with the fallback link.
    #[must_use]
    pub fn raw_editor_font_family(cx: &App) -> String {
        Self::current(cx).editor_font_family
    }

    /// Return the currently effective original editor font configuration string: If the user's
    /// settings are not empty (as determined by `trim()`), it will be used preferentially.
    /// Otherwise, the theme text of `body_font_family` will be borrowed to avoid losing the theme
    /// fallback chain during renderings when custom fonts are not defined.
    #[must_use]
    pub(crate) fn effective_editor_font_raw<'a>(theme: &'a Theme, cx: &App) -> Cow<'a, str> {
        let raw = Self::raw_editor_font_family(cx);
        if !raw.trim().is_empty() {
            Cow::Owned(raw)
        } else {
            Cow::Borrowed(
                theme
                    .markdown_style
                    .typography
                    .body_font_family
                    .as_deref()
                    .unwrap_or(""),
            )
        }
    }

    /// Unify the font specifications for code blocks and inline code: Merge the `code_font_family`
    /// style package with the effective editor fallback chain. This ensures that the theme's body
    /// fallback font is retained even when users do not configure fonts. This eliminates duplicate
    /// concatenation in different render branches and prevents behavior drift.
    #[must_use]
    pub(crate) fn effective_code_font_spec(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
        resolve_gpui_code_font_stack(
            theme.markdown_style.typography.code_font_family.as_deref(),
            &Self::effective_editor_font_raw(theme, cx),
        )
    }

    /// Parse the current editor font configuration into a combination of GPUI primary font family and fallback chain.
    #[must_use]
    pub fn editor_font_spec(cx: &App) -> ResolvedGpuiFont {
        resolve_gpui_font_stack(&Self::current(cx).editor_font_family)
    }

    /// Read the canonical font family used by the editor. If it is an empty string, return `None` to use the default font of the theme.
    #[must_use]
    pub fn editor_font_family(cx: &App) -> Option<SharedString> {
        Self::editor_font_spec(cx).family
    }

    /// Whether to enable local offline spellcheck.
    #[must_use]
    pub fn spell_check(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.spell_check)
            .unwrap_or_else(|| EditorSettingsState::default().spell_check)
    }

    /// Whether to display the table header style during the rendering of the table.
    #[must_use]
    pub fn show_table_headers(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_table_headers)
            .unwrap_or_else(|| EditorSettingsState::default().show_table_headers)
    }

    /// Whether to fix the table header rows at the top of the viewport when scrolling through long Markdown tables (default: enabled).
    #[must_use]
    pub fn sticky_table_headers(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.sticky_table_headers)
            .unwrap_or_else(|| EditorSettingsState::default().sticky_table_headers)
    }

    /// Whether to enable extremely soft zebra stripes when rendering the table body rows.
    #[must_use]
    pub fn table_stripe_enabled(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.table_stripe_enabled)
            .unwrap_or(true)
    }

    /// Whether to allow folding Markdown headings and callout blocks (default: enabled).
    #[must_use]
    pub fn code_folding(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.code_folding)
            .unwrap_or_else(|| EditorSettingsState::default().code_folding)
    }

    /// Whether to automatically complete parentheses.
    #[must_use]
    pub fn auto_pair_brackets(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.auto_pair_brackets)
            .unwrap_or_else(|| EditorSettingsState::default().auto_pair_brackets)
    }

    /// Whether to automatically complete the paired tags in inline Markdown.
    #[must_use]
    pub fn auto_pair_markdown(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.auto_pair_markdown)
            .unwrap_or_else(|| EditorSettingsState::default().auto_pair_markdown)
    }

    /// Read the current standard preferences for media and attachment rendering (images, audio/videos, files) that are in effect.
    #[must_use]
    pub fn media_display(cx: &App) -> MediaDisplayPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.media_display)
            .unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "../tests/unit/settings.rs"]
mod tests;
