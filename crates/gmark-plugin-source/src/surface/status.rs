// @author kongweiguang

//! Status-bar metadata and code-reading capability flags for the focused source pane.

use gmark_document_core::{FormatId, SourceAnchor, SourceSelection};
use gmark_plugin_sdk::StatusBarContribution;
use gmark_source_tools::SourceLanguage;
use gpui::{Context, SharedString};

use crate::i18n;
use crate::window::text_encoding_label;

use super::SourceSurfaceView;
use super::selection::SourceTextRange;

impl SourceSurfaceView {
    /// Return the source code byte selection in the shared controller of the current view.
    #[must_use]
    pub fn current_source_selection(&self) -> Option<SourceSelection> {
        Some(self.document.selection())
    }

    /// The source code bytes from the cross-plugin reconstruction are safely constrained according to the current document length and synchronized to the view line status.
    pub fn restore_source_selection(&mut self, selection: SourceSelection, cx: &mut Context<Self>) {
        let doc_len = self.document.len();
        let anchor_offset = selection.anchor.byte_offset.min(doc_len);
        let head_offset = selection.head.byte_offset.min(doc_len);
        let clamped = SourceSelection {
            anchor: SourceAnchor::new(anchor_offset, selection.anchor.affinity),
            head: SourceAnchor::new(head_offset, selection.head.affinity),
        };
        let _ = self.document.set_selection(clamped);
        let anchor_pt = self.point_for_doc_offset(anchor_offset);
        let focus_pt = self.point_for_doc_offset(head_offset);
        self.active_line = focus_pt.line;
        self.selection_anchor_line = Some(anchor_pt.line);
        let text_range = SourceTextRange::new(anchor_pt, focus_pt);
        self.selected_lines = Some(text_range.line_span());
        self.cross_line_selection = (!text_range.is_empty()).then_some(text_range);
        cx.notify();
    }

    /// It is recommended to use a custom extension for plain-text documents in languages specified manually. For documents with automatic detection or non-plain-text formats, use `None` as the extension.
    #[must_use]
    pub fn suggested_save_extension(&self) -> Option<String> {
        if self.format_id == FormatId::PLAIN_TEXT && self.source_language_manual {
            Some(self.source_language.preferred_extension().to_owned())
        } else {
            None
        }
    }

    /// Documents that have been restored from a crash state and do not contain any bound disk paths must be saved using the "Save As" option.
    #[must_use]
    pub fn is_recovery_forced_save_as(&self) -> bool {
        self.is_recovered_from_crash() && self.file_path.is_none()
    }

    /// During the crash recovery and reconstruction process, the explicitly specified source code syntax language is restored. This applies only to plain text surfaces; unknown names are ignored for security reasons.
    pub fn restore_manual_source_language(
        &mut self,
        language_name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.format_id != FormatId::PLAIN_TEXT {
            return false;
        }
        let Some(language) = SourceLanguage::from_canonical_name(language_name)
            .or_else(|| SourceLanguage::from_alias(language_name))
        else {
            return false;
        };
        self.set_source_language(language, cx);
        true
    }

    /// After the view is replaced by another plugin, the leased resources will be released accordingly, preventing GPUI from delaying the reclaim process during the `lease_count` period.
    pub fn release_replaced_lease(&mut self) {
        self.document.release_replaced_lease();
    }

    /// In internal scenarios such as split pane cloning, the syntax language of the source view and manual overwrite markers should be retained.
    pub(crate) fn copy_source_language_state(
        &mut self,
        language: SourceLanguage,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        self.apply_source_language(language, manual, cx);
    }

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
            can_pick_language: self.format_id == FormatId::PLAIN_TEXT,
            can_toggle_soft_wrap: !self.is_paged(),
            custom_segments: Vec::new(),
        }
    }
}
