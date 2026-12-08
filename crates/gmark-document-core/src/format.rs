// @author kongweiguang

//! 开放文档格式标识、能力模型与可扩展格式注册表。

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::path::Path;

use thiserror::Error;

use crate::{DocumentFormat, DocumentViewId, ViewDescriptor};

/// 开放的文档格式标识；内置格式零分配借用静态字符串，未来动态外部插件可携带自有字符串。
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct FormatId(pub Cow<'static, str>);

impl FormatId {
    pub const PLAIN_TEXT: Self = Self::new("plain_text");
    pub const MARKDOWN: Self = Self::new("markdown");
    pub const JSON: Self = Self::new("json");
    pub const JSON_LINES: Self = Self::new("json_lines");
    pub const CSV: Self = Self::new("csv");
    pub const TSV: Self = Self::new("tsv");
    pub const SVG: Self = Self::new("svg");
    pub const TYPST: Self = Self::new("typst");
    pub const IMAGE: Self = Self::new("image");
    pub const PDF: Self = Self::new("pdf");
    pub const OPEN_FAILURE: Self = Self::new("open_failure");
    pub const SETTINGS: Self = Self::new("settings");

    /// 构造内置零分配格式标识；调用方应使用稳定小写蛇形命名以便跨会话持久化。
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }

    /// 构造由动态外部插件持有的开放格式标识。
    #[must_use]
    pub fn from_owned(id: String) -> Self {
        Self(Cow::Owned(id))
    }

    /// 返回底层稳定字符串标识切片。
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    /// 桥接回既有 `DocumentFormat`；非文本媒体、失败占位、设置工具与未来扩展格式返回 `None`。
    #[must_use]
    pub fn to_legacy_document_format(&self) -> Option<DocumentFormat> {
        match self.as_str() {
            "plain_text" => Some(DocumentFormat::PlainText),
            "markdown" => Some(DocumentFormat::Markdown),
            "json" => Some(DocumentFormat::Json),
            "json_lines" => Some(DocumentFormat::JsonLines),
            "csv" => Some(DocumentFormat::Delimited { delimiter: b',' }),
            "tsv" => Some(DocumentFormat::Delimited { delimiter: b'\t' }),
            _ => None,
        }
    }
}

impl fmt::Display for FormatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for FormatId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for FormatId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<&DocumentFormat> for FormatId {
    fn from(value: &DocumentFormat) -> Self {
        value.format_id()
    }
}

impl From<&'static str> for FormatId {
    fn from(value: &'static str) -> Self {
        Self::new(value)
    }
}

impl From<String> for FormatId {
    fn from(value: String) -> Self {
        Self::from_owned(value)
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

/// 整文档导出目标能力集合；将 Markdown 与 Typst 等格式的导出目标解耦，避免命令/菜单碰撞。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportTargetSet {
    pub html: bool,
    pub pdf: bool,
    pub image: bool,
    pub typst: bool,
    pub svg: bool,
    pub markdown: bool,
}

impl ExportTargetSet {
    /// 无整文档导出目标。
    #[must_use]
    pub const fn none() -> Self {
        Self {
            html: false,
            pdf: false,
            image: false,
            typst: false,
            svg: false,
            markdown: false,
        }
    }

    /// Markdown 整文档导出目标：HTML / PDF / PNG 图片 / Typst (.typ)。
    #[must_use]
    pub const fn markdown() -> Self {
        Self {
            html: true,
            pdf: true,
            image: true,
            typst: true,
            svg: false,
            markdown: false,
        }
    }

    /// Typst 整文档导出目标：PDF / PNG 图片 / SVG / Markdown (.md)。
    #[must_use]
    pub const fn typst() -> Self {
        Self {
            html: false,
            pdf: true,
            image: true,
            typst: false,
            svg: true,
            markdown: true,
        }
    }

    /// 返回是否启用了至少一个整文档导出目标。
    #[must_use]
    pub const fn any(self) -> bool {
        self.html || self.pdf || self.image || self.typst || self.svg || self.markdown
    }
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
    /// 支持整文档导出总门禁（Markdown 与 Typst 为 `true`，分页降级等场景统一置 `false`）。
    pub exportable: bool,
    /// 格式级整文档导出目标细粒度集合（与 `exportable` 联合判定，区分 Markdown 与 Typst 导出项）。
    pub export_targets: ExportTargetSet,
    /// 支持导出当前选区（Markdown 全模式、Typst、JSON/JSONL/CSV/TSV、纯文本/源码、SVG Source/Split 为 `true`）。
    pub exportable_selection: bool,
    /// 支持右侧文档导航/检查器/文档信息侧栏（真实文档均为 `true`，设置页与空态/失败页为 `false`）。
    pub has_document_sidebar: bool,
    /// 支持正文复制与全选（文本/Markdown/Typst/结构化/SVG 源码为 `true`，图片/打开失败页/设置页为 `false`）。
    pub selectable_text: bool,
    pub can_split_same_document: bool,
    pub supports_view_modes: bool,
    pub supports_spellcheck: bool,
    pub supports_formatting: bool,
    pub supports_folding: bool,
    pub read_only_forced: bool,
}

impl DocumentCapabilities {
    /// 判断是否允许导出为 HTML（需同时满足总门禁与目标集合）。
    #[must_use]
    pub const fn can_export_html(&self) -> bool {
        self.exportable && self.export_targets.html
    }

    /// 判断是否允许导出为 PDF（需同时满足总门禁与目标集合）。
    #[must_use]
    pub const fn can_export_pdf(&self) -> bool {
        self.exportable && self.export_targets.pdf
    }

    /// 判断是否允许导出为 PNG 图片（需同时满足总门禁与目标集合）。
    #[must_use]
    pub const fn can_export_image(&self) -> bool {
        self.exportable && self.export_targets.image
    }

    /// 判断是否允许导出为 Typst `.typ` 源码（需同时满足总门禁与目标集合）。
    #[must_use]
    pub const fn can_export_typst(&self) -> bool {
        self.exportable && self.export_targets.typst
    }

    /// 判断是否允许导出为 SVG（需同时满足总门禁与目标集合）。
    #[must_use]
    pub const fn can_export_svg(&self) -> bool {
        self.exportable && self.export_targets.svg
    }

    /// 判断是否允许导出为 Markdown `.md`（需同时满足总门禁与目标集合）。
    #[must_use]
    pub const fn can_export_markdown(&self) -> bool {
        self.exportable && self.export_targets.markdown
    }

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
            export_targets: ExportTargetSet::none(),
            exportable_selection: false,
            has_document_sidebar: false,
            selectable_text: false,
            can_split_same_document: false,
            supports_view_modes: false,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: true,
        }
    }

    /// 只读 PDF 预设：在只读媒体基线上开启查找、大纲、选区导出、文档侧栏、文本选择与同文档分屏。
    pub const fn read_only_pdf() -> Self {
        Self {
            searchable: true,
            outline: true,
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            ..Self::read_only_media()
        }
    }

    /// 纯文本源码预设：提供完整源码编辑、查找替换、行跳转、选区导出与同文档分屏。
    pub const fn source_text() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: false,
            exportable: false,
            export_targets: ExportTargetSet::none(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: false,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }

    /// Markdown 预设：在源码能力基础上开启大纲、整文档与选区导出、多视图模式、拼写检查与折叠。
    ///
    /// 当前尚未实现 Markdown 文档自动格式化，`supports_formatting` 保持 `false` 避免出现死按钮。
    pub const fn markdown() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: true,
            exportable: true,
            export_targets: ExportTargetSet::markdown(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: true,
            supports_formatting: false,
            supports_folding: true,
            read_only_forced: false,
        }
    }

    /// Typst 文档预设：提供源码编辑、大纲、三模式切换与 PDF/PNG/SVG/Markdown 导出能力（不包含 HTML/Typst 导出）。
    pub const fn typst_document() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: true,
            exportable: true,
            export_targets: ExportTargetSet::typst(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
            can_split_same_document: true,
            supports_view_modes: true,
            supports_spellcheck: false,
            supports_formatting: false,
            supports_folding: false,
            read_only_forced: false,
        }
    }

    /// 结构化文本预设：保留源码编辑、跳转、文档侧栏与选区导出，并开放四模式视图切换。
    pub const fn structured() -> Self {
        Self {
            editable: true,
            saveable: true,
            searchable: true,
            replaceable: true,
            go_to_line: true,
            outline: false,
            exportable: false,
            export_targets: ExportTargetSet::none(),
            exportable_selection: true,
            has_document_sidebar: true,
            selectable_text: true,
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
///
/// `label` 与 `extensions` 统一采用 `Cow<'static, ...>`，既保持内置格式零分配，
/// 又支持未来动态外部插件在运行时注册自定义格式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatDescriptor {
    pub id: FormatId,
    pub label: Cow<'static, str>,
    /// 全小写且不含前导点号的扩展名集合。
    pub extensions: Cow<'static, [Cow<'static, str>]>,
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
    DuplicateId(Cow<'static, str>),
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

    /// 创建包含 GMark 全量内置格式的默认注册表，涵盖文本、结构化、SVG、只读图片与只读 PDF。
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
            return Err(FormatRegistryError::DuplicateId(descriptor.id.0));
        }
        self.descriptors.push(descriptor);
        Ok(())
    }

    /// 按精确 `FormatId`（或字符串切片）查询已注册格式描述。
    pub fn get(&self, id: impl AsRef<str>) -> Option<&FormatDescriptor> {
        let needle = id.as_ref();
        self.descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_str() == needle)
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
                .any(|candidate| candidate.as_ref().eq_ignore_ascii_case(normalized));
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

const MD_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("md"), Cow::Borrowed("markdown")];
const JSON_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("json")];
const JSONL_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("jsonl"), Cow::Borrowed("ndjson")];
const CSV_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("csv")];
const TSV_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("tsv"), Cow::Borrowed("tab")];
const SVG_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("svg")];
const TYPST_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("typ")];
const IMAGE_EXTS: &[Cow<'static, str>] = &[
    Cow::Borrowed("png"),
    Cow::Borrowed("jpg"),
    Cow::Borrowed("jpeg"),
    Cow::Borrowed("gif"),
    Cow::Borrowed("webp"),
    Cow::Borrowed("bmp"),
    Cow::Borrowed("ico"),
];
const PDF_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("pdf")];
const TXT_EXTS: &[Cow<'static, str>] = &[Cow::Borrowed("txt")];

/// 构造 GMark 内置格式描述集合；专业格式统一使用高优先级，纯文本使用低优先级便于扩展覆写。
fn builtin_format_descriptors() -> Vec<FormatDescriptor> {
    const BUILTIN_PRIORITY: i32 = 100;
    const FALLBACK_TEXT_PRIORITY: i32 = 0;

    vec![
        FormatDescriptor {
            id: FormatId::MARKDOWN,
            label: Cow::Borrowed("Markdown"),
            extensions: Cow::Borrowed(MD_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::markdown_live(),
            allowed_views: ViewDescriptor::regular_views_for(&DocumentFormat::Markdown),
            default_capabilities: DocumentCapabilities::markdown(),
            legacy_document_format: Some(DocumentFormat::Markdown),
        },
        FormatDescriptor {
            id: FormatId::TYPST,
            label: Cow::Borrowed("Typst"),
            extensions: Cow::Borrowed(TYPST_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::split(),
            allowed_views: vec![
                ViewDescriptor::source(),
                ViewDescriptor::split(),
                ViewDescriptor::typst_preview(),
            ],
            default_capabilities: DocumentCapabilities::typst_document(),
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::JSON,
            label: Cow::Borrowed("JSON"),
            extensions: Cow::Borrowed(JSON_EXTS),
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
            label: Cow::Borrowed("JSON Lines"),
            extensions: Cow::Borrowed(JSONL_EXTS),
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
            label: Cow::Borrowed("CSV"),
            extensions: Cow::Borrowed(CSV_EXTS),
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
            label: Cow::Borrowed("TSV"),
            extensions: Cow::Borrowed(TSV_EXTS),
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
            label: Cow::Borrowed("SVG"),
            extensions: Cow::Borrowed(SVG_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::SourceBacked,
            supports_paged_fallback: true,
            default_view: DocumentViewId::svg_preview(),
            allowed_views: vec![
                ViewDescriptor::source(),
                ViewDescriptor::svg_preview(),
                ViewDescriptor::split(),
            ],
            default_capabilities: DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::source_text()
            },
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::IMAGE,
            label: Cow::Borrowed("Image"),
            extensions: Cow::Borrowed(IMAGE_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::BinaryReadOnly,
            supports_paged_fallback: false,
            default_view: DocumentViewId::image_preview(),
            allowed_views: vec![ViewDescriptor::image_preview()],
            default_capabilities: DocumentCapabilities {
                has_document_sidebar: true,
                ..DocumentCapabilities::read_only_media()
            },
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::PDF,
            label: Cow::Borrowed("PDF"),
            extensions: Cow::Borrowed(PDF_EXTS),
            priority: BUILTIN_PRIORITY,
            storage_class: StorageClass::BinaryReadOnly,
            supports_paged_fallback: false,
            default_view: DocumentViewId::pdf_preview(),
            allowed_views: vec![ViewDescriptor::pdf_preview()],
            default_capabilities: DocumentCapabilities::read_only_pdf(),
            legacy_document_format: None,
        },
        FormatDescriptor {
            id: FormatId::PLAIN_TEXT,
            label: Cow::Borrowed("Plain Text"),
            extensions: Cow::Borrowed(TXT_EXTS),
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
