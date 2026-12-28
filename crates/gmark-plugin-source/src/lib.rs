// @author kongweiguang

//! GMark Source & Paged large-file document plugin (`Layer 4`).
//!
//! Provides:
//! - [`SourceSurfaceView`]: Reusable plain-text and >16 MiB Paged source editor built on
//!   `gmark_ui::text::{SourceLine, TextInput}` (zero Markdown `Block` or root `gmark` dependency),
//!   also embedded by downstream `gmark-plugin-structured` Split views;
//! - [`SourcePluginFactory`] & [`SourcePaneItemHandle`]: Non-reentrant `Workbench` plugin
//!   implementing `FormatId::PLAIN_TEXT` and `DocumentBackendKind::Paged` fallback opening;
//! - [`SharedSourceDocument`], [`FoldProjectionIndex`], and [`SharedRecoveryState`].

#![forbid(unsafe_code)]

pub mod folding;
pub mod highlight;
pub mod i18n;
mod info;
mod menu;
pub mod plugin;
pub mod recovery;
pub mod shared_doc;
pub mod surface;
pub mod window;

pub use folding::{FoldProjectionIndex, FoldRegion, discover_fold_regions};
pub use highlight::{
    HighlightBatchOutput, SourceHighlightState, resolve_source_language,
    resolve_source_language_with_content,
};
pub use plugin::{
    SourceOpenOptions, SourcePaneItemHandle, SourcePluginFactory, builtin_source_descriptor,
};
pub use recovery::{
    RecoveryJob, RetiredRecoveryJournal, SharedRecoveryState, SourceRecoveryJournal,
    flush_recovery_workers, retired_recovery_journal_path, retry_retired_recovery_artifacts,
    shutdown_recovery_workers, suppression_marker_path,
};
pub use shared_doc::{SharedSourceDocument, build_session_for_path};
use std::sync::Arc;
pub use surface::{
    PlacedStickyRow, PointerDragSession, SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND,
    SOURCE_PASTE_COMMAND, SOURCE_SELECT_ALL_COMMAND, SourceContextMenuProvider,
    SourceCtrlClickHandler, SourceEditorSettings, SourceSurfaceConfig, SourceSurfaceEvent,
    SourceSurfaceView, SourceTextPoint, SourceTextRange, StickyScope, compute_sticky_scopes,
    place_sticky_rows, project_reading_ranges, scope_has_closing_delimiter,
    shift_scope_headers_for_edit, source_gutter_extra_gap,
};

/// Failure reason when strictly reading a selection range without silent truncation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionReadError {
    /// Selection byte length exceeds `max`.
    BudgetExceeded { required: u64, max: u64 },
    /// Underlying Resident/Paged document storage failed to serve the range.
    ReadFailed,
    /// Selection bytes are not valid UTF-8 (including mid-codepoint endpoints).
    InvalidUtf8,
}

impl std::fmt::Display for SelectionReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BudgetExceeded { required, max } => write!(
                f,
                "selection requires {required} bytes, exceeding the {max}-byte budget"
            ),
            Self::ReadFailed => f.write_str("failed to read the complete selection range"),
            Self::InvalidUtf8 => f.write_str("selected bytes are not valid UTF-8"),
        }
    }
}

impl std::error::Error for SelectionReadError {}

use gmark_config::{
    MAX_SNIPPET_EXPANDED_BYTES, SnippetEntry, SnippetScope, snippet_body_uses_selection,
    try_expand_snippet_body,
};
use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_sdk::{CommandDispatchResult, NoticeLevel};
use gmark_source_tools::SourceLanguage;
use gpui::{App, Context, Global, Window};

pub use window::{
    BoundedLineWindow, BoundedSourceReader, MAX_RENDERED_LINE_BYTES, SOURCE_LIST_WINDOW_ROWS,
    read_bounded_line_window, source_row_height_px, text_encoding_label,
};

/// Custom command prefix for inserting a declarative snippet into a source-backed view.
pub const SOURCE_INSERT_SNIPPET_COMMAND_PREFIX: &str = "source:insert_snippet:";
/// Custom command prefix alias for inserting a declarative Typst snippet.
pub const TYPST_INSERT_SNIPPET_COMMAND_PREFIX: &str = "typst:insert_snippet:";

/// Callback type supplying snippets for a given scope and optional source language.
pub type SnippetProviderFn =
    Arc<dyn Fn(SnippetScope, Option<&str>) -> Vec<SnippetEntry> + Send + Sync>;

/// Callback type looking up a snippet by its qualified ID (`pack_id.snippet_id`).
pub type SnippetLookupFn = Arc<dyn Fn(&str) -> Option<SnippetEntry> + Send + Sync>;

/// Lightweight GPUI global decoupling `gmark-plugin-source` from host-level snippet managers.
#[derive(Clone, Default)]
pub struct SourceSnippetProvider {
    entries: Vec<SnippetEntry>,
    provider: Option<SnippetProviderFn>,
    finder: Option<SnippetLookupFn>,
}

impl Global for SourceSnippetProvider {}

impl SourceSnippetProvider {
    /// Builds a provider backed by a static list of snippet entries.
    #[must_use]
    pub fn from_entries(entries: Vec<SnippetEntry>) -> Self {
        Self {
            entries,
            provider: None,
            finder: None,
        }
    }

    /// Builds a provider backed by a dynamic scope query callback.
    #[must_use]
    pub fn from_provider(provider: SnippetProviderFn) -> Self {
        Self {
            entries: Vec::new(),
            provider: Some(provider),
            finder: None,
        }
    }

    /// Builds a provider backed by dynamic scope-query and qualified-ID lookup callbacks.
    #[must_use]
    pub fn from_provider_with_lookup(provider: SnippetProviderFn, finder: SnippetLookupFn) -> Self {
        Self {
            entries: Vec::new(),
            provider: Some(provider),
            finder: Some(finder),
        }
    }

    /// Replaces the global provider with a static list of snippet entries.
    pub fn set_entries(entries: Vec<SnippetEntry>, cx: &mut App) {
        cx.set_global(Self::from_entries(entries));
    }

    /// Replaces the global provider with a dynamic scope query callback.
    pub fn set_provider(provider: SnippetProviderFn, cx: &mut App) {
        cx.set_global(Self::from_provider(provider));
    }

    /// Replaces the global provider with dynamic query and direct lookup callbacks.
    pub fn set_provider_with_lookup(
        provider: SnippetProviderFn,
        finder: SnippetLookupFn,
        cx: &mut App,
    ) {
        cx.set_global(Self::from_provider_with_lookup(provider, finder));
    }

    /// Returns snippets matching `scope` and optional `language`, or empty if unset.
    #[must_use]
    pub fn entries_for_scope(
        scope: SnippetScope,
        language: Option<&str>,
        cx: &App,
    ) -> Vec<SnippetEntry> {
        let Some(state) = cx.try_global::<Self>() else {
            return Vec::new();
        };
        if let Some(provider) = &state.provider {
            return provider(scope, language);
        }
        state
            .entries
            .iter()
            .filter(|entry| entry.matches_scope(scope, language))
            .cloned()
            .collect()
    }

    /// Looks up a single snippet by its `qualified_id` (`pack_id.snippet_id`).
    #[must_use]
    pub fn find_snippet(qualified_id: &str, cx: &App) -> Option<SnippetEntry> {
        let state = cx.try_global::<Self>()?;
        if let Some(finder) = &state.finder {
            return finder(qualified_id);
        }
        if let Some(entry) = state
            .entries
            .iter()
            .find(|entry| entry.qualified_id == qualified_id)
        {
            return Some(entry.clone());
        }
        let provider = state.provider.as_ref()?;
        for scope in [
            SnippetScope::Source,
            SnippetScope::Typst,
            SnippetScope::Markdown,
        ] {
            if let Some(entry) = provider(scope, None)
                .into_iter()
                .find(|entry| entry.qualified_id == qualified_id)
            {
                return Some(entry);
            }
        }
        None
    }
}

/// Parses `source:insert_snippet:<id>` or `typst:insert_snippet:<id>` into a non-empty qualified ID.
#[must_use]
pub fn parse_insert_snippet_command(raw: &str) -> Option<&str> {
    raw.strip_prefix(SOURCE_INSERT_SNIPPET_COMMAND_PREFIX)
        .or_else(|| raw.strip_prefix(TYPST_INSERT_SNIPPET_COMMAND_PREFIX))
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

impl SourceSurfaceView {
    /// Returns `true` when this surface is editing a Typst document or Typst syntax source.
    #[must_use]
    pub fn is_typst_surface(&self) -> bool {
        self.format_id == FormatId::TYPST || self.source_language() == SourceLanguage::Typst
    }

    /// Re-validates a snippet's scopes and language filter against this surface's active language.
    fn snippet_matches_surface(&self, entry: &SnippetEntry, typst_command_only: bool) -> bool {
        let is_typst = self.is_typst_surface();
        if typst_command_only {
            return is_typst && entry.matches_scope(SnippetScope::Typst, None);
        }
        let lang = self.source_language().canonical_name();
        if is_typst {
            entry.matches_scope(SnippetScope::Typst, None)
                || entry.matches_scope(SnippetScope::Source, Some(lang))
        } else {
            entry.matches_scope(SnippetScope::Source, Some(lang))
        }
    }

    /// Expands and inserts a declarative snippet at the active selection in a single undo step.
    ///
    /// Uses UTF-8 byte offsets returned by `try_expand_snippet_body`, validates scopes/languages
    /// against the active surface, and aborts without mutation if reading or expanding `$SELECTION`
    /// exceeds [`MAX_SNIPPET_EXPANDED_BYTES`].
    pub fn insert_snippet_entry(
        &mut self,
        entry: &SnippetEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        matches!(
            self.insert_snippet_entry_checked(entry, false, window, cx),
            CommandDispatchResult::Handled
        )
    }

    pub(crate) fn insert_snippet_entry_checked(
        &mut self,
        entry: &SnippetEntry,
        typst_command_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.is_read_only() {
            return CommandDispatchResult::Unsupported(format!(
                "cannot insert snippet '{}' in current read-only mode",
                entry.qualified_id
            ));
        }
        if !self.snippet_matches_surface(entry, typst_command_only) {
            let msg = format!(
                "snippet '{}' does not match the active editor scope or language ('{}')",
                entry.qualified_id,
                self.source_language().canonical_name()
            );
            self.status_message = Some(msg.clone().into());
            self.emit_notice_deferred(NoticeLevel::Warning, msg.clone(), window, cx);
            cx.notify();
            return CommandDispatchResult::Unsupported(msg);
        }
        let range = self.document.selection().range();
        let selected = if snippet_body_uses_selection(&entry.spec.body) {
            match self.read_selection_exact(range.clone(), MAX_SNIPPET_EXPANDED_BYTES) {
                Ok(text) => text,
                Err(err) => {
                    let msg = format!("cannot expand snippet '{}': {err}", entry.qualified_id);
                    self.status_message = Some(msg.clone().into());
                    self.emit_notice_deferred(NoticeLevel::Error, msg.clone(), window, cx);
                    cx.notify();
                    return CommandDispatchResult::Unsupported(msg);
                }
            }
        } else {
            String::new()
        };
        let expansion = match try_expand_snippet_body(
            &entry.spec.body,
            &selected,
            MAX_SNIPPET_EXPANDED_BYTES,
        ) {
            Ok(expansion) => expansion,
            Err(err) => {
                let msg = format!("cannot expand snippet '{}': {err}", entry.qualified_id);
                self.status_message = Some(msg.clone().into());
                self.emit_notice_deferred(NoticeLevel::Error, msg.clone(), window, cx);
                cx.notify();
                return CommandDispatchResult::Unsupported(msg);
            }
        };
        if !self.replace_document_range(range.clone(), &expansion.text, cx) {
            return CommandDispatchResult::Unsupported(format!(
                "failed to insert snippet '{}'",
                entry.qualified_id
            ));
        }
        let caret_start = range.start.saturating_add(expansion.selection.start as u64);
        let caret_end = range.start.saturating_add(expansion.selection.end as u64);
        let _ = self
            .document
            .set_selection(SourceSelection::from_range(caret_start..caret_end, false));
        self.focus_active_selection_line_preserving_selection(window, cx);
        cx.notify();
        CommandDispatchResult::Handled
    }

    pub(crate) fn handle_insert_snippet_command(
        &mut self,
        qualified_id: &str,
        typst_command_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let lang = self.source_language().canonical_name();
        let entry = SourceSnippetProvider::find_snippet(qualified_id, cx).or_else(|| {
            let scopes: &[SnippetScope] = if typst_command_only {
                &[SnippetScope::Typst]
            } else if self.is_typst_surface() {
                &[SnippetScope::Typst, SnippetScope::Source]
            } else {
                &[SnippetScope::Source]
            };
            scopes.iter().find_map(|&scope| {
                let query_lang = (scope == SnippetScope::Source).then_some(lang);
                SourceSnippetProvider::entries_for_scope(scope, query_lang, cx)
                    .into_iter()
                    .find(|entry| entry.qualified_id == qualified_id)
            })
        });
        let Some(entry) = entry else {
            return CommandDispatchResult::Unsupported(format!(
                "source plugin could not find snippet '{qualified_id}'"
            ));
        };
        self.insert_snippet_entry_checked(&entry, typst_command_only, window, cx)
    }
}
