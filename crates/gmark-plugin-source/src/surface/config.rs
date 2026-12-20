// @author kongweiguang

//! Construction configuration, parent events, focus, and bounded first-line language probing.

use std::path::PathBuf;

use gmark_application::EditorSettingsState;
use gmark_document_core::{SourceSelection, TextEncoding};
use gmark_plugin_sdk::{PaneItemEventSink, PaneItemId};
use gpui::{App, FocusHandle, Focusable};

use crate::shared_doc::SharedSourceDocument;
use crate::window::split_source_lines;

use super::SourceSurfaceView;

/// Configuration injected when instantiating a [`SourceSurfaceView`].
#[derive(Clone)]
pub struct SourceSurfaceConfig {
    pub item_id: PaneItemId,
    pub recovery_dir: Option<PathBuf>,
    pub show_line_numbers: bool,
    pub folding_enabled: bool,
    pub soft_wrap: bool,
    pub show_line_endings: bool,
    pub embedded_in_split: bool,
    pub editor_settings: Option<EditorSettingsState>,
    pub event_sink: Option<PaneItemEventSink>,
}

impl Default for SourceSurfaceConfig {
    fn default() -> Self {
        Self {
            item_id: PaneItemId::new(),
            recovery_dir: None,
            show_line_numbers: true,
            folding_enabled: true,
            soft_wrap: false,
            show_line_endings: false,
            embedded_in_split: false,
            editor_settings: None,
            event_sink: None,
        }
    }
}

/// High-level events emitted by [`SourceSurfaceView`] to parent plugins (such as structured Split).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceSurfaceEvent {
    ContentChanged { revision: u64, dirty: bool },
    SelectionChanged(SourceSelection),
    Saved(PathBuf),
    Reloaded,
    EncodingChanged(TextEncoding),
}

impl Focusable for SourceSurfaceView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Reads only a small first-line prefix for shebang detection, never a large-file body scan.
pub(crate) fn first_line_snapshot(document: &SharedSourceDocument) -> Option<String> {
    let line = document.line_range(0)?;
    let end = line.end.min(line.start.saturating_add(4 * 1024));
    let bytes = document.read_range(line.start..end).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(
        split_source_lines(text.as_ref())
            .first()
            .copied()
            .unwrap_or_default()
            .to_owned(),
    )
}
