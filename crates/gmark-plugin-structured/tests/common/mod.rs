// @author kongweiguang

//! Shared GPUI test harness initialization and in-memory snapshot helpers for
//! `gmark-plugin-structured` integration tests.

use std::ops::Range;

use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::{DocumentRevision, DocumentSnapshot, SnapshotError};
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::TestAppContext;

/// Initializes `ThemeManager`, `VisualPreferencesManager`, and default keybindings in `TestAppContext`.
// reason: shared test helper module compiled by multiple integration test binaries; remove when merged.
#[allow(dead_code)]
pub fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

/// Minimal immutable in-memory [`DocumentSnapshot`] for backend-agnostic projection tests.
// reason: shared test helper module compiled by multiple integration test binaries; remove when merged.
#[allow(dead_code)]
pub struct MemorySnapshot {
    bytes: Vec<u8>,
    revision: DocumentRevision,
}

// reason: shared test helper module compiled by multiple integration test binaries; remove when merged.
#[allow(dead_code)]
impl MemorySnapshot {
    pub fn new(text: &str, revision: u64) -> Self {
        Self {
            bytes: text.as_bytes().to_vec(),
            revision: DocumentRevision(revision),
        }
    }
}

impl DocumentSnapshot for MemorySnapshot {
    fn revision(&self) -> DocumentRevision {
        self.revision
    }

    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, SnapshotError> {
        let len = self.len();
        if range.start > range.end || range.end > len {
            return Err(SnapshotError::InvalidRange {
                start: range.start,
                end: range.end,
                len,
            });
        }
        Ok(self.bytes[range.start as usize..range.end as usize].to_vec())
    }
}
