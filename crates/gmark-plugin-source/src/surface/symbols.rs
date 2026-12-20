// @author kongweiguang

//! Cancellable zero-LSP symbol outlines for Resident and bounded Paged source snapshots.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gmark_paged_document::SearchCancellation;
use gmark_source_tools::{SourceLanguage, SourceSymbol, SymbolKind, extract_symbols_cancellable};
use gpui::{AppContext as _, Context, Task};

use super::SourceSurfaceView;

const MAX_SOURCE_SYMBOLS: usize = 4_096;
const PAGED_SYMBOL_WINDOW_BYTES: u64 = 4 * 1024 * 1024;

/// Builds the stable outline ID shared by sidebar contributions and jump routing.
#[must_use]
pub(crate) fn source_symbol_outline_id(symbol: &SourceSymbol, index: usize) -> String {
    format!("sym:{}:{}:{index}", symbol.line, symbol.column)
}

/// Formats a concise symbol title without exposing internal extractor IDs or containers.
#[must_use]
pub(crate) fn source_symbol_outline_title(symbol: &SourceSymbol) -> String {
    let prefix = match symbol.kind {
        SymbolKind::Function | SymbolKind::Method => Some("fn"),
        SymbolKind::Struct => Some("struct"),
        SymbolKind::Enum => Some("enum"),
        SymbolKind::Trait => Some("trait"),
        SymbolKind::Class => Some("class"),
        SymbolKind::Interface => Some("interface"),
        SymbolKind::Module => Some("module"),
        SymbolKind::Impl
        | SymbolKind::Constant
        | SymbolKind::TypeAlias
        | SymbolKind::Field
        | SymbolKind::Heading
        | SymbolKind::Section => None,
    };
    prefix.map_or_else(
        || symbol.name.clone(),
        |prefix| format!("{prefix} {}", symbol.name),
    )
}

impl SourceSurfaceView {
    /// Returns the latest completed symbol snapshot for outline and navigation consumers.
    #[must_use]
    pub fn symbols(&self) -> &[SourceSymbol] {
        &self.symbols
    }

    /// Schedules extraction when either document revision or manual language identity changes.
    pub(super) fn maybe_schedule_symbol_refresh(&mut self, cx: &mut Context<Self>) {
        // Embedded split hosts (e.g. Markdown/Structured) own their own outlines and never read
        // source symbols; skip scheduling so they pay zero background work.
        if self.embedded_in_split {
            return;
        }
        let revision = self.document.revision();
        if self.symbols_revision == Some(revision)
            && self.symbols_language == Some(self.source_language)
        {
            return;
        }
        self.invalidate_symbols();
        let generation = self.symbols_generation;
        self.symbols_revision = Some(revision);
        self.symbols_language = Some(self.source_language);
        if self.source_language == SourceLanguage::PlainText {
            return;
        }

        let paged = self.is_paged();
        let read_range = 0..self.document.len().min(if paged {
            PAGED_SYMBOL_WINDOW_BYTES
        } else {
            u64::MAX
        });
        let cancellation = SearchCancellation::default();
        let read_cancellation = cancellation.clone();
        let cancel_flag = Arc::new(AtomicUsize::new(0));
        let worker_flag = Arc::clone(&cancel_flag);
        self.symbols_cancellation = Some(cancellation);
        self.symbols_cancel_flag = Some(Arc::clone(&cancel_flag));
        let language = self.source_language;
        let trim_partial_line = paged && read_range.end < self.document.len();

        // Acquire the document clone inside the task via WeakEntity so an unpolled cancelled
        // runnable cannot pin a closed DocumentHandle or recovery worker.
        self.symbols_task = cx.spawn(async move |this, cx| {
            let Ok(document) = this.read_with(cx, |view, _| view.document.clone()) else {
                return;
            };
            let extracted = cx
                .background_spawn(async move {
                    let bytes = document
                        .read_range_cancellable(read_range, &read_cancellation)
                        .ok()?;
                    if read_cancellation.is_cancelled() || worker_flag.load(Ordering::Acquire) != 0
                    {
                        return None;
                    }
                    let source = decode_symbol_snapshot(bytes, trim_partial_line)?;
                    extract_symbols_cancellable(language, &source, MAX_SOURCE_SYMBOLS, &worker_flag)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.symbols_generation != generation
                    || view.document.revision() != revision
                    || view.source_language != language
                {
                    return;
                }
                view.symbols = extracted.unwrap_or_default();
                view.symbols_cancellation = None;
                view.symbols_cancel_flag = None;
                cx.notify();
            });
        });
    }

    /// Cancels stale extraction and marks the next render/command as requiring a fresh snapshot.
    pub(super) fn invalidate_symbols(&mut self) {
        self.symbols_generation = self.symbols_generation.wrapping_add(1);
        if let Some(cancellation) = self.symbols_cancellation.take() {
            cancellation.cancel();
        }
        if let Some(flag) = self.symbols_cancel_flag.take() {
            flag.store(1, Ordering::Release);
        }
        self.symbols_task = Task::ready(());
        self.symbols.clear();
        self.symbols_revision = None;
        self.symbols_language = None;
    }
}

/// Decodes a complete UTF-8 snapshot, trimming Paged input to a complete-line head window.
fn decode_symbol_snapshot(mut bytes: Vec<u8>, trim_partial_line: bool) -> Option<String> {
    loop {
        match std::str::from_utf8(&bytes) {
            Ok(_) => break,
            Err(error) if error.error_len().is_none() => bytes.truncate(error.valid_up_to()),
            Err(_) => return None,
        }
    }
    if trim_partial_line {
        let complete_end = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index.saturating_add(1));
        bytes.truncate(complete_end);
    }
    String::from_utf8(bytes).ok()
}
