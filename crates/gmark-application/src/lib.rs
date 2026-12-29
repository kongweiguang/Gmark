// @author kongweiguang

//! 纯 Rust 应用编排层与跨层端口定义。
//!
//! 本 crate 严格不依赖 GPUI、AccessKit、窗口平台或 `gmark-infrastructure` 具体实现：
//! - 通过 `ports` 定义探测、读取、文件监视与拼写检查端口，反转应用层到基础设施层的依赖方向；
//! - 提供进程级共享文档服务 `DocumentService`、唯一文件打开路由 `OpenRouter`、
//!   声明式插件元数据注册表 `DocumentPluginRegistry` 与显式闭环工作流状态机；
//! - 下沉纯数据 `EditorSettingsState` 与无 GPUI 性能埋点 `perf`，供上层 UI 与工作台复用。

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
