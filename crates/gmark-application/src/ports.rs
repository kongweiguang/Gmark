// @author kongweiguang

//! Pure port traits and cross-layer DTOs exposed by the application layer to the infrastructure layer.
//!
//! The dependency direction is `gmark-infrastructure -> gmark-application`; this module introduces no
//! OS watcher, HTTP client, spellcheck engine, or windowing framework dependency, ensuring application
//! use cases can be fully unit-tested offline.

use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gmark_document_core::{
    DocumentBackendKind, LoadingLimits, LoadingPolicy, OpenPolicyResolver, TextEncoding,
};
use gmark_paged_document::{
    FileIdentity, FileSource, OpenProbe, OpenStrategy, PreparedUtf8Source, ProbeOptions,
    prepare_utf8_source, probe_file,
};

/// Text encoding label for the UI status bar and save semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEncoding {
    Utf8,
    Legacy(String),
}

impl DocumentEncoding {
    /// Determines whether the source document is native UTF-8, deciding whether encoding-conversion confirmation is needed before saving.
    pub fn is_utf8(&self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// Returns a stable encoding name for user display.
    pub fn label(&self) -> &str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Legacy(label) => label,
        }
    }

    /// Maps a core `TextEncoding` to the unified application-layer display encoding.
    pub fn from_text_encoding(encoding: &TextEncoding) -> Self {
        match encoding {
            TextEncoding::Utf8 { .. } => Self::Utf8,
            TextEncoding::Utf16Le => Self::Legacy("UTF-16LE".to_owned()),
            TextEncoding::Utf16Be => Self::Legacy("UTF-16BE".to_owned()),
            TextEncoding::Legacy(label) => Self::Legacy(label.clone()),
        }
    }
}

/// Resident text body decoded after bounded probing, plus the loading limit frozen at open time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedMarkdown {
    pub text: String,
    pub encoding: DocumentEncoding,
    pub text_encoding: TextEncoding,
    pub file_identity: Option<FileIdentity>,
    /// Effective thresholds frozen at open time; already-open sessions do not follow later global preference changes.
    pub loading_limits: LoadingLimits,
}

/// 64 KiB bounded file probe port.
///
/// Reading the entire file into memory during probing is strictly forbidden; returns an `OpenProbe`
/// with frozen policy for subsequent single-flight open consumption.
pub trait DocumentProbePort: Send + Sync {
    /// Performs a bounded probe on `path` with the given `LoadingPolicy` and produces an open plan.
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe>;
}

/// Resident text reading and readability-check port.
pub trait DocumentReaderPort: Send + Sync {
    /// Reads and decodes the resident text body based on the frozen `probe`, while verifying that the file identity was not concurrently replaced.
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown>;

    /// Verifies that a local file exists and is readable without reading its content (used for read-only image and other binary media routing).
    fn check_file_readable(&self, path: &Path) -> Result<()>;
}

/// Paged source preparation port, preparing a UTF-8 shadow source for large files (>16 MiB) or safe-source mode.
pub trait PagedSourcePort: Send + Sync {
    /// Opens the underlying file source and prepares a paged UTF-8 source using the probed encoding.
    fn prepare_paged_source(&self, path: &Path, probe: &OpenProbe) -> Result<PreparedUtf8Source>;
}

/// Discrete change signals emitted by a file watcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileWatchSignal {
    Changed,
    Error(String),
}

/// File watcher lifetime handle; implementors must stop the watcher thread non-blockingly in `Drop`.
pub trait FileWatchHandle: Send {}

/// File watcher startup port.
///
/// Decouples `DocumentService` from concrete OS notification libraries through this port,
/// completely eliminating the `app -> editor` reverse dependency.
pub trait FileWatcherPort: Send + Sync {
    /// Starts watching the target file, returning a lifetime handle and an async event receiver channel.
    fn start_watch(
        &self,
        path: PathBuf,
    ) -> Result<(Box<dyn FileWatchHandle>, UnboundedReceiver<FileWatchSignal>)>;
}

/// Spelling diagnostic record expressed as a UTF-8 byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellingDiagnostic {
    pub range: Range<usize>,
    pub original: String,
    pub message: String,
    pub replacements: Vec<String>,
}

/// Offline spellcheck port.
pub trait SpellcheckPort: Send + Sync {
    /// Spellchecks the given plain text and returns a list of diagnostics with UTF-8 byte offsets.
    fn check_spelling(&self, text: &str) -> Vec<SpellingDiagnostic>;
}

/// Default bounded probe port implementation based on the domain crate `gmark-paged-document`.
///
/// Only samples the first and last 64 KiB and calls `OpenPolicyResolver`, introducing no extra infrastructure dependency.
#[derive(Clone, Copy, Debug, Default)]
pub struct BoundedFileProbePort;

/// For underlying IO errors that already carry the path and `#[source]`, do not add another outer context with the same path, avoiding duplicated error layers.
fn wrap_paged_port_error(
    action: &str,
    path: &Path,
    error: gmark_paged_document::PagedDocumentError,
) -> anyhow::Error {
    match error {
        gmark_paged_document::PagedDocumentError::Io { .. }
        | gmark_paged_document::PagedDocumentError::Persist { .. } => anyhow::Error::new(error),
        other => {
            anyhow::Error::new(other).context(format!("failed to {action} '{}'", path.display()))
        }
    }
}

impl DocumentProbePort for BoundedFileProbePort {
    /// Performs a 64 KiB bounded sampling probe on a local file and applies the loading policy.
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
        let limits = policy.effective_limits();
        let mut probe = probe_file(
            path,
            ProbeOptions {
                max_resident_bytes: limits.max_resident_bytes,
                ..ProbeOptions::default()
            },
        )
        .map_err(|error| wrap_paged_port_error("inspect", path, error))?;
        let profile = probe.profile();
        let plan = OpenPolicyResolver.resolve(policy, &profile);
        probe.force_safe_source = policy.force_safe_source;
        probe.strategy = match plan.backend {
            DocumentBackendKind::Resident => OpenStrategy::Resident,
            DocumentBackendKind::Paged => OpenStrategy::Paged,
        };
        Ok(probe)
    }
}

/// Default paged source preparation port based on `gmark-paged-document`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdPagedSourcePort;

impl PagedSourcePort for StdPagedSourcePort {
    /// Opens a local `FileSource` and constructs a `PreparedUtf8Source`.
    fn prepare_paged_source(&self, path: &Path, probe: &OpenProbe) -> Result<PreparedUtf8Source> {
        let source =
            FileSource::open(path).map_err(|error| wrap_paged_port_error("open", path, error))?;
        prepare_utf8_source(source, probe.encoding.clone())
            .with_context(|| format!("failed to prepare paged source for '{}'", path.display()))
    }
}

/// No-op file watch handle; holds an unused sender so the channel stays open until the handle is dropped, then closes naturally.
struct NoopFileWatchHandle {
    _sender: futures::channel::mpsc::UnboundedSender<FileWatchSignal>,
}

impl FileWatchHandle for NoopFileWatchHandle {}

/// Default no-op file watcher port, for pure unit tests or headless services without an OS watcher.
///
/// Keeps the channel open while the handle is alive and ends immediately when the handle is dropped, avoiding spurious watcher errors that pollute test state.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopFileWatcherPort;

impl FileWatcherPort for NoopFileWatcherPort {
    fn start_watch(
        &self,
        _path: PathBuf,
    ) -> Result<(Box<dyn FileWatchHandle>, UnboundedReceiver<FileWatchSignal>)> {
        let (sender, receiver) = unbounded();
        Ok((Box::new(NoopFileWatchHandle { _sender: sender }), receiver))
    }
}
