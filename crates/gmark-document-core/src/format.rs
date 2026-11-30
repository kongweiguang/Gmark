// @author kongweiguang

//! 开放文档格式标识、能力模型与可扩展格式注册表。

use std::fmt;
use std::path::Path;

use thiserror::Error;

use crate::{DocumentFormat, DocumentViewId, ViewDescriptor};

/// 开放的文档格式标识；以静态字符串表示，支持内置格式与未来插件自定义格式并序列化为字符串。
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct FormatId(pub &'static str);

impl FormatId {
    pub const PLAIN_TEXT: Self = Self("plain_text");
    pub const MARKDOWN: Self = Self("markdown");
    pub const JSON: Self = Self("json");
    pub const JSON_LINES: Self = Self("json_lines");
    pub const CSV: Self = Self("csv");
    pub const TSV: Self = Self("tsv");
    pub const SVG: Self = Self("svg");
    pub const IMAGE: Self = Self("image");
    pub const OPEN_FAILURE: Self = Self("open_failure");

    /// 构造开放格式标识；调用方应使用稳定小写蛇形命名以便跨会话持久化。
    pub const fn new(id: &'static str) -> Self {
        Self(id)
    }

    /// 返回底层稳定字符串标识。
    pub const fn as_str(self) -> &'static str {
        self.0
    }

    /// 桥接回既有 `DocumentFormat`；非文本媒体、失败占位与未来扩展格式返回 `None`。
    pub const fn to_legacy_document_format(self) -> Option<DocumentFormat> {
        match self.0.as_bytes() {
            b"plain_text" => Some(DocumentFormat::PlainText),
            b"markdown" => Some(DocumentFormat::Markdown),
            b"json" => Some(DocumentFormat::Json),
            b"json_lines" => Some(DocumentFormat::JsonLines),
            b"csv" => Some(DocumentFormat::Delimited { delimiter: b',' }),
            b"tsv" => Some(DocumentFormat::Delimited { delimiter: b'\t' }),
            _ => None,
        }
    }
}

impl fmt::Display for FormatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl AsRef<str> for FormatId {
    fn as_ref(&self) -> &str {
        self.0
    }
}

impl From<&DocumentFormat> for FormatId {
    fn from(value: &DocumentFormat) -> Self {
        value.format_id()
    }
}

/// 文档底层存储形态分类；决定打开路由、分页降级资格与未来容器格式扩展边界。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageClass {
    /// 以文本源码为真值，支持文本解码与大文件分页源码降级。
    SourceBacked,
    /// 只读二进制媒体，不进入文本探测或分页源码后端。
    BinaryReadOnly,
    /// 预留给未来多部件/归档结构化文档包，不假设单一纯文本流。
    StructuredBundle,
}

/// 声明某文档格式或活动窗格默认暴露的编辑、查询、大纲、导出与分屏能力。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentCapabilities {
    pub editable: bool,
    pub saveable: bool,
    pub searchable: bool,
    pub replaceable: bool,
    pub go_to_line: bool,
    pub outline: bool,
    pub exportable: bool,
    pub can_split_same_document: bool,
    pub supports_view_modes: bool,
    pub supports_spellcheck: bool,
    pub supports_formatting: bool,
    pub supports_folding: bool,
    pub read_only_forced: bool,
}

impl DocumentCapabilities {
    /// 只读媒体预设：禁用所有文本编辑与跳转能力，并标记强制只读。
    pub const fn read_only_media() -> Self {
        Self {
            editable: false,
            saveable: false,
            searchable: false,
            replaceable: false,
            go_to_line: false,
            outline: false,
            exportable: false,
            can_split_same_document: false,
            supports_view_modes: false,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: true,
        }
    }

    /// 纯文本源码预设：提供完整源码编辑、查找替换、行跳转与同文档分屏。
    pub const fn source_text() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: false,
            exportable: false,
            can_split_same_document: true,
            supports_view_modes: false,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }

    /// Markdown 预设：在源码能力基础上开启大纲、导出、多视图模式、拼写检查、排版与折叠。
    pub const fn markdown() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: true,
            exportable: true,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: true,
            supports_formatting: true,
            supports_folding: true,
            read_only_forced: false,
        }
    }

    /// 结构化文本预设：保留源码编辑与跳转，并开放源码/派生结构视图切换。
    pub const fn structured() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: false,
            exportable: false,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }
}

/// 单个已注册文档格式的完整元数据契约。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatDescriptor {
    pub id: FormatId,
    pub label: &'static str,
    /// 全小写且不含前导点号的扩展名集合。
    pub extensions: &'static [&'static str],
    /// 同扩展名冲突时的解析优先级，数值高者优先。
    pub priority: i32,
    pub storage_class: StorageClass,
    pub supports_paged_fallback: bool,
    pub default_view: DocumentViewId,
    pub allowed_views: Vec<ViewDescriptor>,
    pub default_capabilities: DocumentCapabilities,
    pub legacy_document_format: Option<DocumentFormat>,
}

/// 格式注册表校验错误；采用领域错误替代静默覆盖或 panic。
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum FormatRegistryError {
    #[error("format id must not be empty")]
    EmptyId,
    #[error("duplicate format id: {0}")]
    DuplicateId(&'static str),
}

/// 开放文档格式注册表；按格式标识索引并按扩展名优先级解析路径。
#[derive(Clone, Debug, Default)]
pub struct FormatRegistry {
    descriptors: Vec<FormatDescriptor>,
}

impl FormatRegistry {
    /// 创建空格式注册表，供测试或定制宿主按需注册格式。
    pub fn new() -> Self {
        Self::default()
    }

    /// 创建包含 GMark 全量内置格式的默认注册表，涵盖文本、结构化、SVG 与只读图片。
    pub fn builtin_default() -> Self {
        Self {
            descriptors: builtin_format_descriptors(),
        }
    }

    /// 注册一个文档格式；拒绝空白标识与重复标识，不静默覆盖既有定义。
    pub fn register(&mut self, descriptor: FormatDescriptor) -> Result<(), FormatRegistryError> {
        if descriptor.id.as_str().trim().is_empty() {
            return Err(FormatRegistryError::EmptyId);
        }
        if self
            .descriptors
            .iter()
            .any(|existing| existing.id == descriptor.id)
        {
            return Err(FormatRegistryError::DuplicateId(descriptor.id.as_str()));
        }
        self.descriptors.push(descriptor);
        Ok(())
    }

    /// 按精确 `FormatId` 查询已注册格式描述。
    pub fn get(&self, id: FormatId) -> Option<&FormatDescriptor> {
        self.descriptors
            .iter()
            .find(|descriptor| descriptor.id == id)
    }

    /// 按扩展名忽略大小写与单个可选前导点号解析格式；多匹配时高 `priority` 胜出，同级保持先注册者。
    pub fn resolve_by_extension(&self, ext: &str) -> Option<&FormatDescriptor> {
        let trimmed = ext.trim();
        let normalized = trimmed.strip_prefix('.').unwrap_or(trimmed);
        if normalized.is_empty() {
            return None;
        }
        let mut best: Option<&FormatDescriptor> = None;
        for descriptor in &self.descriptors {
            let matched = descriptor
                .extensions
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(normalized));
            if matched && best.is_none_or(|current| descriptor.priority > current.priority) {
                best = Some(descriptor);
            }
        }
        best
    }

    /// 从文件路径提取扩展名并委托 `resolve_by_extension` 解析；无扩展名或非 UTF-8 扩展名返回 `None`。
    pub fn resolve_by_path(&self, path: &Path) -> Option<&FormatDescriptor> {
        let ext = path.extension()?.to_str()?;
        self.resolve_by_extension(ext)
    }

    /// 按注册顺序返回全部已注册格式描述切片。
    pub fn all(&self) -> &[FormatDescriptor] {
        &self.descriptors
    }
}

/// 构造 GMark 内置格式描述集合；专业格式统一使用高优先级，纯文本使用低优先级便于扩展覆写。
fn builtin_format_descriptors() -> Vec<FormatDescriptor> {
    const BUILTIN_PRIORITY: i32 = 100;
    const FALLBACK_TEXT_PRIORITY: i32 = 0;

    vec![
        FormatDescriptor {
            id: FormatId::MARKDOWN,
            label: "Markdown",
            extensions: &["md", "markdown"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::markdown_live(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Markdown),
            default_capabilities: DocumentCapabilities::markdown(),
            legacy_document_format: Some(DocumentFormat::Markdown),
        },
        FormatDescriptor {
            id: FormatId::JSON,
            label: "JSON",
            extensions: &["json"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::json_graph(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Json),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::Json),
        },
        FormatDescriptor {
            id: FormatId::JSON_LINES,
            label: "JSON Lines",
            extensions: &["jsonl", "ndjson"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::json_structure(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::JsonLines),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::JsonLines),
        },
        FormatDescriptor {
            id: FormatId::CSV,
            label: "CSV",
            extensions: &["csv"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::delimited_table(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Delimited {
                delimiter: b',',
            }),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::Delimited { delimiter: b',' }),
        },
        FormatDescriptor {
            id: FormatId::TSV,
            label: "TSV",
            extensions: &["tsv", "tab"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::delimited_table(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Delimited {
                delimiter: b'\t',
            }),
            default_capabilities: DocumentCapabilities::structured(),
            legacy_document_format: Some(DocumentFormat::Delimited { delimiter: b'\t' }),
        },
        FormatDescriptor {
            id: FormatId::SVG,
            label: "SVG",
            extensions: &["svg"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::svg_preview(),
            allowed_views: vec![ViewDescriptor::source(), ViewDescriptor::svg_preview()],
            default_capabilities: DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::source_text()
            },
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::IMAGE,
            label: "Image",
            extensions: &["png", "jpg", "jpeg", "gif", "webp", "bmp"],
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::BinaryReadOnly,
            supports_paged_fallback: false,
            default_view: DocumentViewId::image_preview(),
            allowed_views: vec![ViewDescriptor::image_preview()],
            default_capabilities: DocumentCapabilities::read_only_media(),
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::PLAIN_TEXT,
            label: "Plain Text",
            extensions: &["txt"],
            priority: FALLBACK_TEXT_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::source(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::PlainText),
            default_capabilities: DocumentCapabilities::source_text(),
            legacy_document_format: Some(DocumentFormat::PlainText),
        },
    ]
}
