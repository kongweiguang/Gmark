// @author kongweiguang

//! Pure port traits and cross-layer DTOs shared by `gmark-session` and its hosts.
//!
//! 本模块不引入任何 OS watcher、HTTP 客户端、拼写引擎或窗口框架依赖，确保应用用例可完全离线单测。
//! `DocumentEncoding`、`OpenedMarkdown` 与 `FileWatchSignal` 在此唯一定义并由 `document_io` / `file_watch` 复用。

use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gmark_document::{
    DocumentBackendKind, LoadingLimits, LoadingPolicy, OpenPolicyResolver, TextEncoding,
};
use gmark_paged_document::{
    FileIdentity, FileSource, OpenProbe, OpenStrategy, PreparedUtf8Source, ProbeOptions,
    prepare_utf8_source, probe_file,
};

/// 面向 UI 状态栏和保存语义的文本编码标签。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentEncoding {
    Utf8,
    Legacy(String),
}

impl DocumentEncoding {
    /// 判断源文档是否属于原生 UTF-8，决定保存前是否需要编码转换确认。
    pub fn is_utf8(&self) -> bool {
        matches!(self, Self::Utf8)
    }

    /// 返回面向用户展示的稳定编码名称。
    pub fn label(&self) -> &str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Legacy(label) => label,
        }
    }

    /// 将内核 `TextEncoding` 映射为统一的应用层展示编码。
    pub fn from_text_encoding(encoding: &TextEncoding) -> Self {
        match encoding {
            TextEncoding::Utf8 { .. } => Self::Utf8,
            TextEncoding::Utf16Le => Self::Legacy("UTF-16LE".to_owned()),
            TextEncoding::Utf16Be => Self::Legacy("UTF-16BE".to_owned()),
            TextEncoding::Legacy(label) => Self::Legacy(label.clone()),
        }
    }
}

/// 经有界探测后解码得到的常驻文本正文及打开时冻结的加载上限。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedMarkdown {
    pub text: String,
    pub encoding: DocumentEncoding,
    pub text_encoding: TextEncoding,
    pub file_identity: Option<FileIdentity>,
    /// 打开时冻结的有效阈值；已打开会话不跟随后续全局偏好变更。
    pub loading_limits: LoadingLimits,
}

/// 64 KiB 有界文件探测端口。
///
/// 探测阶段严禁整文件读入内存；返回冻结策略后的 `OpenProbe` 供后续单飞打开消费。
pub trait DocumentProbePort: Send + Sync {
    /// 按给定 `LoadingPolicy` 对 `path` 执行有界探测并生成打开计划。
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe>;
}

/// 常驻文本读取与可读性检查端口。
pub trait DocumentReaderPort: Send + Sync {
    /// 基于已冻结的 `probe` 读取并解码常驻文本正文，同时校验文件身份未发生并发替换。
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown>;

    /// 校验本地文件存在且可读，不读取其正文（用于只读图片等二进制媒体路由）。
    fn check_file_readable(&self, path: &Path) -> Result<()>;
}

/// 分页源码准备端口，用于大文件（>16 MiB）或安全源码模式准备 UTF-8 影子源。
pub trait PagedSourcePort: Send + Sync {
    /// 打开底层文件源并按探测编码准备分页 UTF-8 源。
    fn prepare_paged_source(&self, path: &Path, probe: &OpenProbe) -> Result<PreparedUtf8Source>;
}

/// 文件监视器发出的离散变更信号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileWatchSignal {
    Changed,
    Error(String),
}

/// 文件监视器生命周期句柄；实现方必须在 `Drop` 中非阻塞停止监视线程。
pub trait FileWatchHandle: Send {}

/// 文件监视器启动端口。
///
/// 通过该端口将 `DocumentService` 与具体 OS 通知库解耦，彻底消除 `app -> editor` 反向依赖。
pub trait FileWatcherPort: Send + Sync {
    /// 为目标文件启动监视，返回生命周期句柄与异步事件接收通道。
    fn start_watch(
        &self,
        path: PathBuf,
    ) -> Result<(Box<dyn FileWatchHandle>, UnboundedReceiver<FileWatchSignal>)>;
}

/// UTF-8 字节范围拼写诊断记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellingDiagnostic {
    pub range: Range<usize>,
    pub original: String,
    pub message: String,
    pub replacements: Vec<String>,
}

/// 离线拼写检查端口。
pub trait SpellcheckPort: Send + Sync {
    /// 对给定纯文本执行拼写检查，返回 UTF-8 字节偏移诊断列表。
    fn check_spelling(&self, text: &str) -> Vec<SpellingDiagnostic>;
}

/// 基于领域 crate `gmark-paged-document` 的默认有界探测端口实现。
///
/// 仅执行 64 KiB 首尾采样并调用 `OpenPolicyResolver`，不引入额外基础设施依赖。
#[derive(Clone, Copy, Debug, Default)]
pub struct BoundedFileProbePort;

/// 对已自带路径与 `#[source]` 的底层 IO 错误不再额外叠加同路径外层上下文，避免报错双层重复。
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
    /// 对本地文件执行 64 KiB 有界采样探测并应用加载策略。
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

/// 基于 `gmark-paged-document` 的默认分页源准备端口。
#[derive(Clone, Copy, Debug, Default)]
pub struct StdPagedSourcePort;

impl PagedSourcePort for StdPagedSourcePort {
    /// 打开本地 `FileSource` 并构造 `PreparedUtf8Source`。
    fn prepare_paged_source(&self, path: &Path, probe: &OpenProbe) -> Result<PreparedUtf8Source> {
        let source =
            FileSource::open(path).map_err(|error| wrap_paged_port_error("open", path, error))?;
        prepare_utf8_source(source, probe.encoding.clone())
            .with_context(|| format!("failed to prepare paged source for '{}'", path.display()))
    }
}

/// 空文件监视句柄；持有一个未使用的发送端使通道在句柄释放前保持打开，释放后自然关闭。
struct NoopFileWatchHandle {
    _sender: futures::channel::mpsc::UnboundedSender<FileWatchSignal>,
}

impl FileWatchHandle for NoopFileWatchHandle {}

/// 默认空文件监视端口，供无 OS watcher 的纯单元测试或无头服务使用。
///
/// 保持通道在句柄存活期间敞开、在句柄释放时立即结束，避免虚假监视错误污染测试状态。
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
