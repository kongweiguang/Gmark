// @author kongweiguang

//! Status-bar metadata and code-reading capability flags for the focused source pane.

use gmark_plugin_sdk::StatusBarContribution;
use gpui::SharedString;

use crate::i18n;
use crate::window::text_encoding_label;

use super::SourceSurfaceView;

impl SourceSurfaceView {
    /// Builds bottom status-bar metadata for the focused pane.
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (line, col) = self.cursor_line_and_column();
        let selection_chars = self.selection_grapheme_count();
        let mode_label = if self.is_paged() {
            "Paged Source"
        } else {
            "Source"
        };
        let language_label = if self.source_language_manual {
            self.source_language.display_name()
        } else {
            i18n::format_language_label_for_path(
                self.format_id.clone(),
                self.file_path.as_deref(),
                self.source_language,
            )
        };
        StatusBarContribution {
            mode_label: Some(SharedString::from(mode_label)),
            cursor_line: Some(line),
            cursor_column: Some(col),
            selection_chars,
            encoding_label: Some(SharedString::from(text_encoding_label(&self.encoding()))),
            line_ending_label: Some(SharedString::from(self.document.line_ending_label())),
            word_count: None,
            language_label: Some(SharedString::from(language_label)),
            read_only: self.is_read_only(),
            soft_wrap: Some(self.soft_wrap_enabled()),
            can_toggle_read_only: !self.encoding_read_only_locked,
            can_pick_language: true,
            can_toggle_soft_wrap: !self.is_paged(),
            custom_segments: Vec::new(),
        }
    }
}
