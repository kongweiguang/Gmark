// @author kongweiguang

//! Pure Rust application orchestration layer and cross-layer port definitions.
//!
//! This crate strictly does not depend on GPUI, AccessKit, windowing platforms, or concrete `gmark-infrastructure` implementations:
//! - defines probe, read, file-watch, and spellcheck ports via `ports`, inverting the dependency direction from application to infrastructure;
//! - provides the process-wide shared document service `DocumentService`, the single file-open router `OpenRouter`,
//!   the declarative plugin metadata registry `DocumentPluginRegistry`, and explicit closed-loop workflow state machines;
//! - sinks the pure-data `EditorSettingsState` and the GPUI-free performance instrumentation `perf` for reuse by upper UI and workbench layers.

pub mod document_service;
pub mod open_router;
pub mod perf;
pub mod plugins;
pub mod ports;
pub mod settings;
pub mod workflows;

pub use document_service::{
    DocumentSaveAsReservation, DocumentService, DocumentServiceError, OPEN_WAIT_DEADLINE,
    ResidentMarkdownSource, SaveAsTargetReservation, SharedDocumentHostOpen, SharedExistingOpen,
    SharedResidentOpen, SharedSaveAsTarget, dispatch_external_conflict, process_external_change,
};
pub use open_router::{
    OpenEntryPoint, OpenPolicySnapshot, OpenRouteOutcome, OpenRouter, OpenedHostRoute,
    OpenedImageRoute, OpenedMarkdownRoute, OpenedPdfRoute, OpenedSvgRoute, UnsupportedReason,
    is_known_unsupported_binary_extension,
};
pub use plugins::{
    DocumentPluginDescriptor, DocumentPluginRegistry, OPEN_FAILURE_PLUGIN_ID, PluginRegistryError,
    is_core_plugin, is_optional_plugin,
};
pub use ports::{
    BoundedFileProbePort, DocumentEncoding, DocumentProbePort, DocumentReaderPort, FileWatchHandle,
    FileWatchSignal, FileWatcherPort, NoopFileWatcherPort, OpenedMarkdown, PagedSourcePort,
    SpellcheckPort, SpellingDiagnostic, StdPagedSourcePort,
};
pub use settings::{
    DEFAULT_EDITOR_CONTENT_WIDTH, DEFAULT_EDITOR_FONT_SIZE, DEFAULT_EDITOR_LINE_HEIGHT_PERCENT,
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_FONT_SIZE_STEP, EDITOR_LINE_HEIGHT_STEP, EditorFontStack,
    EditorSettingsState, MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_FAMILY_CHARS,
    MAX_EDITOR_FONT_SIZE, MAX_EDITOR_LINE_HEIGHT_PERCENT, MIN_EDITOR_CONTENT_WIDTH,
    MIN_EDITOR_FONT_SIZE, MIN_EDITOR_LINE_HEIGHT_PERCENT, ResolvedFontSpec, StatusBarSettingsState,
    normalize_editor_content_width, normalize_editor_font_family, normalize_editor_font_size,
    normalize_editor_line_height_percent,
};
pub use workflows::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput,
    CloseTargetScope, CloseWorkflowPhase, CloseWorkflowState, CloseWorkflowStep,
    DirtyDocumentCandidate, DirtyDocumentTask, EncodingConversionDecision, EncodingConversionGate,
    ExternalConflictDecision, PersistencePhase, PersistenceWorkflowState, WorkflowTransitionError,
};
