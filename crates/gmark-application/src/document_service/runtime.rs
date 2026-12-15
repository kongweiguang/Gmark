// @author kongweiguang

//! 运行时控制器构造、路径规范化与错误映射辅助函数。

use std::path::{Path, PathBuf};

use gmark_document_core::{
    DocumentBackendKind, DocumentFormat, DocumentProfile, LoadingLimits, LoadingPolicy, OpenPlan,
    OpenPolicyResolver, TextEncoding,
};
use gmark_document_runtime::{
    ControllerError, DocumentController, DocumentId, DocumentRegistryKey, DocumentSession,
    DocumentStore, FileIdentity, ResidentDocument,
};
use gmark_paged_document::{LineIndex, OpenProbe, OpenStrategy, PagedDocument, PreparedUtf8Source};

use crate::ports::{DocumentEncoding, OpenedMarkdown};

use super::source::ResidentMarkdownSource;
use super::types::DocumentServiceError;

pub(super) fn build_host_controller(
    document_id: DocumentId,
    probe: OpenProbe,
    _policy: LoadingPolicy,
    prepared: PreparedUtf8Source,
) -> Result<DocumentController, String> {
    let session = build_host_session(probe, prepared)?;
    Ok(DocumentController::new(document_id, session))
}

/// 用通过 `DocumentReaderPort` 解码的常驻文本构造宿主控制器，避免结构化或 SVG 文件被读取两次。
pub(super) fn build_resident_text_host_controller(
    document_id: DocumentId,
    probe: OpenProbe,
    opened: OpenedMarkdown,
) -> Result<DocumentController, String> {
    let source_identity = opened
        .file_identity
        .unwrap_or_else(|| probe.identity.clone());
    if source_identity != probe.identity {
        return Err("source changed while preparing the shared document".to_owned());
    }
    let profile = probe.profile();
    let plan = host_plan(&profile, &probe);
    let file_identity = FileIdentity::from(&source_identity);
    let store = DocumentStore::Resident(Box::new(ResidentDocument::new(
        &opened.text,
        opened.text_encoding,
        source_identity,
    )));
    let session = DocumentSession::new(profile, store, plan, file_identity)
        .map_err(|error| error.to_string())?;
    Ok(DocumentController::new(document_id, session))
}

pub(super) fn build_host_session(
    probe: OpenProbe,
    prepared: PreparedUtf8Source,
) -> Result<DocumentSession, String> {
    let source_identity = prepared_original_identity(&prepared)?;
    if source_identity != probe.identity {
        return Err("source changed while preparing the shared document".to_owned());
    }
    let profile = probe.profile();
    let plan = host_plan(&profile, &probe);
    let file_identity = FileIdentity::from(&source_identity);
    let store = if probe.strategy == OpenStrategy::Paged {
        let index =
            LineIndex::build(prepared.source()).map_err(|error| format_error_chain(&error))?;
        let document = PagedDocument::from_prepared(prepared, index)
            .map_err(|error| format_error_chain(&error))?;
        DocumentStore::Paged(Box::new(document))
    } else {
        let source = prepared.source();
        let len = source
            .identity()
            .map_err(|error| format_error_chain(&error))?
            .len;
        let bytes = source
            .read_range(0, len)
            .map_err(|error| format_error_chain(&error))?;
        let text =
            std::str::from_utf8(&bytes).map_err(|_| "prepared source is not UTF-8".to_owned())?;
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            text,
            probe.encoding.clone(),
            source_identity.clone(),
        )))
    };
    DocumentSession::new(profile, store, plan, file_identity).map_err(|error| error.to_string())
}

pub(super) fn prepared_original_identity(
    prepared: &PreparedUtf8Source,
) -> Result<gmark_paged_document::FileIdentity, String> {
    if let Some(plan) = prepared.save_plan() {
        return Ok(plan.original_identity().clone());
    }
    prepared
        .source()
        .identity()
        .map_err(|error| format_error_chain(&error))
}

pub(super) fn host_plan(profile: &DocumentProfile, probe: &OpenProbe) -> OpenPlan {
    let mut policy = LoadingPolicy {
        max_resident_bytes: Some(probe.options.max_resident_bytes),
        force_safe_source: probe.force_safe_source,
    };
    if probe.strategy == OpenStrategy::Paged
        && OpenPolicyResolver.resolve(policy, profile).backend == DocumentBackendKind::Resident
    {
        policy.force_safe_source = true;
    }
    OpenPolicyResolver.resolve(policy, profile)
}

pub(super) fn build_controller(
    document_id: DocumentId,
    source: ResidentMarkdownSource,
    initially_dirty: bool,
) -> Result<DocumentController, String> {
    if source.profile.format != DocumentFormat::Markdown {
        return Err(DocumentServiceError::NonMarkdownSource.to_string());
    }
    let limits = source.loading_limits;
    let plan = resident_plan(&source.profile, limits);
    let identity = FileIdentity::from(&source.file_identity);
    let store = DocumentStore::Resident(Box::new(ResidentDocument::from_source_document(
        source.source,
        source.profile.encoding.clone(),
        source.file_identity,
    )));
    let mut session = DocumentSession::new(source.profile, store, plan, identity)
        .map_err(|error| error.to_string())?;
    session.dirty = initially_dirty;
    if initially_dirty {
        // 崩溃恢复会话的正文是未保存恢复内容，不代表磁盘持久化基线，
        // 后续外部变化不能拿它做自动三方合并。
        session.mark_baseline_untrusted();
    }
    Ok(DocumentController::new(document_id, session))
}

pub(super) fn resident_plan(profile: &DocumentProfile, limits: LoadingLimits) -> OpenPlan {
    let mut plan = LoadingPolicy {
        max_resident_bytes: Some(u64::MAX),
        force_safe_source: false,
    }
    .resolve(profile);
    // 后端固定为 Resident，但冻结的阈值仍随会话保留以支持后续超限提示。
    plan.limits = limits;
    plan
}

pub(super) fn markdown_profile(text: &str, encoding: TextEncoding) -> DocumentProfile {
    DocumentProfile {
        len: text.len() as u64,
        format: DocumentFormat::Markdown,
        encoding,
        estimated_lines: text.lines().count().max(1) as u64,
        estimated_structural_units: text
            .bytes()
            .filter(|byte| matches!(*byte, b'|' | b',' | b'\t' | b'{' | b'}' | b'[' | b']'))
            .count() as u64,
    }
}

pub(super) fn display_encoding(encoding: &TextEncoding) -> DocumentEncoding {
    DocumentEncoding::from_text_encoding(encoding)
}

/// 将输入路径规范化为稳定的绝对路径；在 Windows 下安全剥离标准驱动器 `\\?\` 前缀，
/// 兼顾可读性与单飞注册表键一致性，避免引入额外第三方路径依赖。
pub(super) fn normalize_path(path: &Path) -> Result<PathBuf, DocumentServiceError> {
    if path.as_os_str().is_empty() {
        return Err(DocumentServiceError::PathNormalization(
            "document path is empty".to_owned(),
        ));
    }
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .map_err(|error| DocumentServiceError::PathNormalization(error.to_string()))?;
    Ok(simplify_verbatim_path(resolved))
}

#[cfg(target_os = "windows")]
pub(super) fn simplify_verbatim_path(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let Some(stripped) = raw.strip_prefix(r"\\?\") else {
        return path;
    };
    // 仅对常规 `<Drive>:\...` 且长度未超 MAX_PATH 的路径剥离前缀，保留 UNC 与长路径。
    let bytes = stripped.as_bytes();
    let is_drive_path =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !is_drive_path || stripped.len() >= 260 {
        return path;
    }
    PathBuf::from(stripped)
}

#[cfg(not(target_os = "windows"))]
pub(super) fn simplify_verbatim_path(path: PathBuf) -> PathBuf {
    path
}

pub(super) fn file_key(path: &Path) -> DocumentRegistryKey {
    #[cfg(target_os = "windows")]
    {
        DocumentRegistryKey::File(PathBuf::from(
            path.as_os_str().to_string_lossy().to_lowercase(),
        ))
    }
    #[cfg(not(target_os = "windows"))]
    DocumentRegistryKey::File(path.to_path_buf())
}

pub(super) fn registry_key_path(key: &DocumentRegistryKey) -> PathBuf {
    match key {
        DocumentRegistryKey::File(path) => path.clone(),
        DocumentRegistryKey::Untitled(_) => PathBuf::new(),
    }
}

/// 剥离重复的 `"document open failed: "` 前缀，确保任何打开失败只保留单层语义包装。
pub(super) fn normalize_open_error_message(error: &impl std::fmt::Display) -> String {
    let formatted = format!("{error:#}");
    let mut trimmed = formatted.as_str();
    while let Some(stripped) = trimmed.strip_prefix("document open failed: ") {
        trimmed = stripped;
    }
    trimmed.to_owned()
}

/// 沿 `std::error::Error::source` 链拼接清晰的单次因果文本，供不经 `anyhow` 的领域错误转文案使用。
pub(super) fn format_error_chain(error: &dyn std::error::Error) -> String {
    let mut out = error.to_string();
    let mut current = error.source();
    while let Some(cause) = current {
        let segment = cause.to_string();
        if !segment.is_empty() && !out.ends_with(&segment) {
            out.push_str(": ");
            out.push_str(&segment);
        }
        current = cause.source();
    }
    out
}

pub(super) fn map_registry_error(error: ControllerError) -> DocumentServiceError {
    match error {
        ControllerError::OpenFailed(message) => {
            DocumentServiceError::OpenFailed(normalize_open_error_message(&message))
        }
        ControllerError::SharedDocumentStillLeased => {
            DocumentServiceError::SharedDocumentStillLeased
        }
        other => DocumentServiceError::Registry(other.to_string()),
    }
}
