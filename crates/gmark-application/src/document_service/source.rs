// @author kongweiguang

//! 常驻 Markdown 源码元数据封装。
//!
//! 集中管理文件打开、新建未命名与崩溃恢复的 `SourceDocument` 构造，确保所有入口共享
//! 一致的画像、编码与文件身份语义。

use std::path::{Path, PathBuf};

use gmark_document::{SourceDocument, SourceFormatSnapshot};
use gmark_document_core::{DocumentProfile, LoadingLimits, LoadingPolicy, TextEncoding};

use crate::ports::{DocumentEncoding, OpenedMarkdown};

use super::runtime::{display_encoding, markdown_profile};
use super::types::DocumentServiceError;

/// 由读取或恢复适配器交给文档服务的常驻 Markdown 载荷。
///
/// `SourceDocument` 会直接移入权威运行时会话，避免向 UI 复制第二份正文。
pub struct ResidentMarkdownSource {
    pub source: SourceDocument,
    pub profile: DocumentProfile,
    pub file_identity: gmark_paged_document::FileIdentity,
    pub loading_limits: LoadingLimits,
    pub source_encoding: DocumentEncoding,
}

impl std::fmt::Debug for ResidentMarkdownSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResidentMarkdownSource")
            .field("profile", &self.profile)
            .field("file_identity", &self.file_identity)
            .field("loading_limits", &self.loading_limits)
            .field("len", &self.source.len())
            .finish()
    }
}

impl ResidentMarkdownSource {
    /// 以默认 UTF-8 与默认常驻上限从内存文本构造源码载荷，适用于未命名与单元测试。
    pub fn new(text: impl AsRef<str>, path: impl Into<PathBuf>) -> Self {
        Self::from_text(
            text.as_ref(),
            path,
            TextEncoding::Utf8 { bom: false },
            LoadingPolicy::default().effective_limits(),
        )
    }

    /// 以显式编码与冻结加载上限从文本构造源码载荷。
    pub fn from_text(
        text: impl AsRef<str>,
        path: impl Into<PathBuf>,
        encoding: TextEncoding,
        loading_limits: LoadingLimits,
    ) -> Self {
        let source = SourceDocument::new(text.as_ref());
        Self::from_source(source, path.into(), encoding, loading_limits)
    }

    /// 从既有 `SourceDocument` 构造常驻 Markdown 载荷并生成文件画像。
    pub fn from_source(
        source: SourceDocument,
        path: impl Into<PathBuf>,
        encoding: TextEncoding,
        loading_limits: LoadingLimits,
    ) -> Self {
        let path = path.into();
        let text = source.text();
        let len = text.len() as u64;
        let profile = markdown_profile(&text, encoding.clone());
        let file_identity = gmark_paged_document::FileIdentity {
            path,
            len,
            modified_nanos: None,
            os_file_id: None,
        };
        Self {
            source,
            profile,
            file_identity,
            loading_limits,
            source_encoding: display_encoding(&encoding),
        }
    }

    /// 将端口解码结果转为服务载荷，保留探测器冻结的文件身份、编码和阈值。
    pub fn from_opened(path: &Path, opened: OpenedMarkdown) -> Self {
        let OpenedMarkdown {
            text,
            encoding,
            text_encoding,
            file_identity,
            loading_limits,
        } = opened;
        let identity = file_identity.unwrap_or_else(|| gmark_paged_document::FileIdentity {
            path: path.to_path_buf(),
            len: text.len() as u64,
            modified_nanos: None,
            os_file_id: None,
        });
        let source = SourceDocument::new(&text);
        let profile = markdown_profile(&text, text_encoding);
        Self {
            source,
            profile,
            file_identity: identity,
            loading_limits,
            source_encoding: encoding,
        }
    }

    /// 构造崩溃恢复载荷并在发布控制器前应用换行/格式快照，避免打开阶段额外产生编辑事务。
    pub fn from_recovered(
        text: impl AsRef<str>,
        path: Option<PathBuf>,
        source_format: SourceFormatSnapshot,
    ) -> Result<Self, DocumentServiceError> {
        Self::from_recovered_with_encoding(
            text,
            path,
            source_format,
            TextEncoding::Utf8 { bom: false },
            None,
        )
    }

    /// 构造带已证明原始编码的崩溃恢复载荷；调用方只能在原文件基线身份
    /// 未变化且探测结果一致时传入非 UTF-8 编码，否则应降级为另存流程。
    pub fn from_recovered_with_encoding(
        text: impl AsRef<str>,
        path: Option<PathBuf>,
        source_format: SourceFormatSnapshot,
        encoding: TextEncoding,
        identity: Option<gmark_paged_document::FileIdentity>,
    ) -> Result<Self, DocumentServiceError> {
        let mut source = SourceDocument::new(text.as_ref());
        if !source.restore_source_format(source_format) {
            return Err(DocumentServiceError::OpenFailed(
                "recovery source format does not match recovered text".to_owned(),
            ));
        }
        let mut payload = Self::from_source(
            source,
            path.unwrap_or_default(),
            encoding,
            LoadingPolicy::default().effective_limits(),
        );
        if let Some(identity) = identity {
            payload.file_identity = identity;
        }
        Ok(payload)
    }

    /// 使用显式画像与文件身份构造源码载荷。
    pub fn with_profile(
        source: SourceDocument,
        profile: DocumentProfile,
        file_identity: gmark_paged_document::FileIdentity,
        loading_limits: LoadingLimits,
    ) -> Self {
        let source_encoding = display_encoding(&profile.encoding);
        Self {
            source,
            profile,
            file_identity,
            loading_limits,
            source_encoding,
        }
    }
}
