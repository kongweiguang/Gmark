// @author kongweiguang

//! Optional editor performance event sampling (zero GPUI dependency).
//!
//! Disabled by default; setting `GMARK_PERF_TRACE=1` emits one JSON record per line to stderr.
//! Uses opaque `PerfTargetId(u64)` instead of `gpui::EntityId`, so the application layer and all
//! upper shells share the same sampler without a reverse dependency on GPUI.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gmark_document::Revision;
use gmark_document_core::{DocumentBackendKind, DocumentFormat, OpenPlan, OpenReason};
use serde::Serialize;

static ENABLED: OnceLock<bool> = OnceLock::new();
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
static INPUT_PAINT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Fixed number of input-interaction sampling slots; must strictly match the number of `InputPaintKind` variants.
pub const INPUT_PAINT_KIND_COUNT: usize = 4;

/// Framework-agnostic numeric identifier of a host render entity (the GPUI side passes `EntityId::as_u64()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PerfTargetId(pub u64);

thread_local! {
    /// High-frequency mouse and candidate updates keep only the latest sample per kind per frame, avoiding unbounded queuing.
    static INPUT_TO_PAINT: RefCell<[Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT]> =
        const { RefCell::new([None; INPUT_PAINT_KIND_COUNT]) };
}

#[derive(Serialize)]
struct TraceRecord<'a> {
    schema_version: u8,
    sequence: u64,
    unix_time_ms: u128,
    event: &'a str,
    elapsed_us: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    success: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_format: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    document_backend: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_reason: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<u64>,
}

/// Input-interaction categories that need tracing to the text paint boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPaintKind {
    Typing,
    SelectionDrag,
    ImePreedit,
    ImeCommit,
}

impl InputPaintKind {
    /// Fixed slots avoid constructing a map on the hot path; when adding enum variants, `INPUT_PAINT_KIND_COUNT` must be updated accordingly.
    pub const fn slot(self) -> usize {
        match self {
            Self::Typing => 0,
            Self::SelectionDrag => 1,
            Self::ImePreedit => 2,
            Self::ImeCommit => 3,
        }
    }

    /// Event names stay low-cardinality for offline p50/p95 aggregation and carry no document content.
    pub const fn event_name(self) -> &'static str {
        match self {
            Self::Typing => "typing_to_gpui_text_paint",
            Self::SelectionDrag => "selection_drag_to_gpui_text_paint",
            Self::ImePreedit => "ime_preedit_to_gpui_text_paint",
            Self::ImeCommit => "ime_commit_to_gpui_text_paint",
        }
    }
}

/// A text input surface within the same entity that can be painted independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPaintSurface {
    BlockText,
    CodeLanguage,
    MathSource,
}

/// Identifies one rendered input state, without holding text or view metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputPaintSnapshot {
    pub surface: InputPaintSurface,
    pub revision: Revision,
    pub selection_start: usize,
    pub selection_end: usize,
    pub selection_reversed: bool,
    pub editor_selection: Option<(usize, usize)>,
    pub composition_generation: Option<u64>,
}

/// Start timestamp captured before the input handler modifies the local model.
#[derive(Clone, Copy, Debug)]
pub struct InputPaintStart {
    started: Instant,
}

/// A pending sample awaiting claim by the text element's paint callback.
#[derive(Clone, Copy, Debug)]
pub struct PendingPaintTrace {
    pub kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
    pub started: Instant,
}

/// Parses an environment variable string to determine whether performance tracing is enabled.
pub fn env_value_enables_trace(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var("GMARK_PERF_TRACE")
            .ok()
            .is_some_and(|value| env_value_enables_trace(&value))
    })
}

/// Returns the current monotonic clock when sampling is enabled, otherwise returns `None` with zero overhead.
pub fn start() -> Option<Instant> {
    enabled().then(Instant::now)
}

/// Records a synchronous span only when sampling is explicitly enabled; by default no clock is read, early returns still preserve elapsed time, and no text is carried.
pub fn span(event: &'static str) -> TraceSpan {
    TraceSpan {
        event,
        started: start(),
    }
}

/// RAII guard for timing a synchronous span.
pub struct TraceSpan {
    event: &'static str,
    started: Option<Instant>,
}

impl Drop for TraceSpan {
    /// All exit paths share the same timing endpoint, without altering input transaction order for diagnostics.
    fn drop(&mut self) {
        if let Some(started) = self.started {
            emit(self.event, started, None, None, None);
        }
    }
}

/// Records the start time before the input handler modifies state.
pub fn start_input_to_gpui_paint() -> Option<InputPaintStart> {
    enabled().then(|| InputPaintStart {
        started: Instant::now(),
    })
}

/// Starts timing from a real input event; the element's `paint` callback is responsible for taking the sample and recording the paint boundary.
pub fn begin_input_to_gpui_paint(
    kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) {
    if !enabled() {
        return;
    }
    INPUT_TO_PAINT.with(|traces| {
        if let Ok(mut traces) = traces.try_borrow_mut() {
            store_input_to_gpui_paint(&mut traces, kind, target, snapshot, Instant::now());
        }
    });
}

/// Registers a timing with the post-edit state identity, preventing a stale caret from claiming a sample for a newer edit.
pub fn finish_input_to_gpui_paint(
    started: Option<InputPaintStart>,
    kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) {
    let Some(started) = started else {
        return;
    };
    if !enabled() {
        return;
    }
    INPUT_TO_PAINT.with(|traces| {
        if let Ok(mut traces) = traces.try_borrow_mut() {
            store_input_to_gpui_paint(&mut traces, kind, target, snapshot, started.started);
        }
    });
}

/// Allocates a composition-input generation only when sampling is enabled, distinguishing consecutive IME candidates sharing the same selection.
pub fn next_input_paint_generation() -> Option<u64> {
    enabled().then(|| INPUT_PAINT_GENERATION.fetch_add(1, Ordering::Relaxed))
}

/// Discards pending composition samples when the IME host reaches a terminal state, avoiding leakage into later paints.
pub fn invalidate_ime_input_to_gpui_paint(target: PerfTargetId, surface: InputPaintSurface) {
    if !enabled() {
        return;
    }
    INPUT_TO_PAINT.with(|traces| {
        let Ok(mut pending) = traces.try_borrow_mut() else {
            return;
        };
        invalidate_ime_pending_for_surface(&mut pending, target, surface);
    });
}

/// Takes the matching sample at real text paint time, and also cleans up stale samples for that surface.
pub fn take_input_to_gpui_paint(
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    if !enabled() {
        return [None; INPUT_PAINT_KIND_COUNT];
    }
    INPUT_TO_PAINT.with(|traces| {
        let Ok(mut pending) = traces.try_borrow_mut() else {
            return [None; INPUT_PAINT_KIND_COUNT];
        };
        take_input_to_gpui_paint_for_target(&mut pending, target, snapshot)
    })
}

/// Overwrites the latest pending sample per interaction category in the bounded slot array.
pub fn store_input_to_gpui_paint(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    kind: InputPaintKind,
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
    started: Instant,
) {
    pending[kind.slot()] = Some(PendingPaintTrace {
        kind,
        target,
        snapshot,
        started,
    });
}

/// Removes only IME composition samples for the given target and surface, preserving normal typing and drag samples.
pub fn invalidate_ime_pending_for_surface(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    target: PerfTargetId,
    surface: InputPaintSurface,
) {
    for kind in [InputPaintKind::ImePreedit, InputPaintKind::ImeCommit] {
        let slot = kind.slot();
        if pending[slot]
            .is_some_and(|trace| trace.target == target && trace.snapshot.surface == surface)
        {
            pending[slot] = None;
        }
    }
}

/// Preserves samples for other targets and surfaces, consumes samples matching the current surface, and discards stale samples in place.
pub fn take_input_to_gpui_paint_for_target(
    pending: &mut [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT],
    target: PerfTargetId,
    snapshot: InputPaintSnapshot,
) -> [Option<PendingPaintTrace>; INPUT_PAINT_KIND_COUNT] {
    let mut ready = [None; INPUT_PAINT_KIND_COUNT];
    for (slot, trace) in pending.iter_mut().enumerate() {
        let Some(sample) = trace.as_ref() else {
            continue;
        };
        if sample.target != target || sample.snapshot.surface != snapshot.surface {
            continue;
        }
        let Some(sample) = trace.take() else {
            continue;
        };
        if sample.snapshot.matches(sample.kind, snapshot) {
            ready[slot] = Some(sample);
        }
    }
    ready
}

impl InputPaintSnapshot {
    /// Local input allows the revision to increment by one immediately following a source commit; IME candidates still require an exact composition-generation match.
    fn matches(self, kind: InputPaintKind, current: Self) -> bool {
        let revision_matches = self.revision == current.revision
            || (matches!(kind, InputPaintKind::Typing | InputPaintKind::ImeCommit)
                && self
                    .revision
                    .get()
                    .checked_add(1)
                    .is_some_and(|revision| current.revision == Revision::from_u64(revision)));
        self.surface == current.surface
            && revision_matches
            && self.selection_start == current.selection_start
            && self.selection_end == current.selection_end
            && self.selection_reversed == current.selection_reversed
            && self.editor_selection == current.editor_selection
            && (!matches!(kind, InputPaintKind::ImePreedit | InputPaintKind::ImeCommit)
                || self.composition_generation == current.composition_generation)
    }
}

impl PendingPaintTrace {
    /// Records that the text element has entered GPUI paint; this still does not prove the OS has presented the frame.
    pub fn record_gpui_text_paint(self) {
        emit(
            self.kind.event_name(),
            self.started,
            None,
            None,
            Some("GPUI text element paint boundary; not platform present"),
        );
    }
}

/// Emits a general performance event record.
pub fn emit(
    event: &'static str,
    started: Instant,
    source_bytes: Option<usize>,
    success: Option<bool>,
    detail: Option<&str>,
) {
    if !enabled() {
        return;
    }
    let elapsed_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    let record = TraceRecord {
        schema_version: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
        unix_time_ms: unix_time_ms(),
        event,
        elapsed_us,
        source_bytes,
        success,
        detail,
        document_format: None,
        document_backend: None,
        open_reason: None,
        value: None,
    };
    emit_record(&record);
}

/// Records document lifecycle boundaries. Fields accept only closed domain enums and numbers; text, paths, and error messages
/// are forbidden from entering local diagnostics, so even when the user explicitly enables trace, document content and file locations cannot leak.
pub fn emit_document(
    event: &'static str,
    started: Instant,
    source_bytes: Option<usize>,
    success: Option<bool>,
    format: &DocumentFormat,
    plan: &OpenPlan,
    detail: Option<&'static str>,
) {
    if !enabled() {
        return;
    }
    let record = TraceRecord {
        schema_version: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
        unix_time_ms: unix_time_ms(),
        event,
        elapsed_us: started.elapsed().as_micros().min(u64::MAX as u128) as u64,
        source_bytes,
        success,
        detail,
        document_format: Some(document_format_name(format)),
        document_backend: Some(document_backend_name(plan.backend)),
        open_reason: Some(open_reason_name(plan.reason)),
        value: None,
    };
    emit_record(&record);
}

/// Records bounded cache and cancellation counts. Callers should only invoke it on new peaks or discrete state changes, avoiding per-frame log flooding.
pub fn emit_document_value(
    event: &'static str,
    value: u64,
    format: &DocumentFormat,
    plan: &OpenPlan,
) {
    if !enabled() {
        return;
    }
    let record = TraceRecord {
        schema_version: 1,
        sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
        unix_time_ms: unix_time_ms(),
        event,
        elapsed_us: 0,
        source_bytes: None,
        success: None,
        detail: None,
        document_format: Some(document_format_name(format)),
        document_backend: Some(document_backend_name(plan.backend)),
        open_reason: Some(open_reason_name(plan.reason)),
        value: Some(value),
    };
    emit_record(&record);
}

fn unix_time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis())
}

fn document_format_name(format: &DocumentFormat) -> &'static str {
    match format {
        DocumentFormat::PlainText => "plain_text",
        DocumentFormat::Markdown => "markdown",
        DocumentFormat::Json => "json",
        DocumentFormat::JsonLines => "json_lines",
        DocumentFormat::Delimited { delimiter: b'\t' } => "tsv",
        DocumentFormat::Delimited { .. } => "csv",
    }
}

fn document_backend_name(backend: DocumentBackendKind) -> &'static str {
    match backend {
        DocumentBackendKind::Resident => "resident",
        DocumentBackendKind::Paged => "paged",
    }
}

fn open_reason_name(reason: OpenReason) -> &'static str {
    match reason {
        OpenReason::WithinResidentLimits => "within_resident_limits",
        OpenReason::ForcedSafeSource => "forced_safe_source",
        OpenReason::ByteLimitExceeded => "byte_limit_exceeded",
    }
}

fn emit_record(record: &TraceRecord<'_>) {
    if let Ok(json) = serde_json::to_string(&record) {
        eprintln!("gmark_perf {json}");
    }
}
