// @author kongweiguang

//! 有界资源调度与缓存账本。
//!
//! 设计原因：
//! - 图片、SVG、公式、Mermaid 与代码高亮共享同一套请求去重、并发/排队上限、
//!   反向索引（资源键 → 目标块槽位）、可见行优先、世代/版本校验与离屏 LRU 释放规则，
//!   不再让每种资源各自维护无界任务表或整树回写。
//! - 本模块保持纯 `std`，不依赖 GPUI 或解码器：payload 仍由调用方保管（图片在
//!   `RenderAssetManager`，SVG/高亮在视图缓存），调度器只维护生命周期与预算账本，
//!   因此取消、超时、迟到结果与淘汰可以在无窗口环境下确定性测试。
//! - 目标身份必须来自稳定的块 UUID 加槽位，而不是行序号或内容哈希；任务完成只按
//!   反向索引通知实际绑定目标，重试也只重新排队目标自己的失败键，不触发整树刷新。

use std::collections::{BTreeSet, HashMap};
use std::fmt;

/// 与 `RenderAssetManager::default()` 保持一致的进程级缓存预算。
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// 离屏可保留的缓存字节上限；超出后按最近使用顺序释放。
pub const DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// 单类资源的默认任务超时；超时后结束占位并释放并发槽位。
pub const DEFAULT_TASK_TIMEOUT_MS: u64 = 30_000;

/// 需要统一调度的资源类型。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ResourceKind {
    Image,
    Svg,
    Math,
    Mermaid,
    CodeHighlight,
}

impl ResourceKind {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Image,
        Self::Svg,
        Self::Math,
        Self::Mermaid,
        Self::CodeHighlight,
    ];

    /// 返回稳定下标，用于按资源类型独立计算并发上限。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Image => 0,
            Self::Svg => 1,
            Self::Math => 2,
            Self::Mermaid => 3,
            Self::CodeHighlight => 4,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Svg => "svg",
            Self::Math => "math",
            Self::Mermaid => "mermaid",
            Self::CodeHighlight => "code-highlight",
        }
    }
}

/// 资源键包含类型、规范身份、内容/参数版本与目标像素桶。
///
/// 版本必须进入相等比较，避免同一路径 mtime/大小变化或主题/字号/宽度变化时复用旧结果。
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceKey {
    pub kind: ResourceKind,
    pub identity: String,
    pub version: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl ResourceKey {
    #[must_use]
    pub fn new(
        kind: ResourceKind,
        identity: impl Into<String>,
        version: impl Into<String>,
        pixel_width: u32,
        pixel_height: u32,
    ) -> Self {
        Self {
            kind,
            identity: identity.into(),
            version: version.into(),
            pixel_width,
            pixel_height,
        }
    }

    /// 仅用于日志/缓存文件追踪的短标签，不参与身份比较。
    #[must_use]
    pub fn cache_label(&self) -> String {
        format!(
            "{}:{}:{}x{}@{}",
            self.kind.label(),
            self.identity,
            self.pixel_width,
            self.pixel_height,
            self.version
        )
    }
}

/// 资源消费者目标身份：稳定块 UUID 字节 + 块内资源槽位。
///
/// 槽位区分同一块内的独立图、安全 HTML 节点图、行内图、公式、Mermaid 与代码高亮，
/// 不能使用可见行号，否则折叠、虚拟化或插入前序块后回写会落到错误目标。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResourceTargetId {
    pub block_id: [u8; 16],
    pub slot: u64,
}

impl ResourceTargetId {
    #[must_use]
    pub const fn new(block_id: [u8; 16], slot: u64) -> Self {
        Self { block_id, slot }
    }

    #[must_use]
    pub fn from_uuid_bytes(bytes: [u8; 16], slot: u64) -> Self {
        Self::new(bytes, slot)
    }
}

/// 资源访问来源；权限默认沿用现有边界：本地文件与内存生成允许，远程不主动拉取。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceAccess {
    LocalFile,
    RemoteUrl,
    InlineMemory,
}

/// 调度、排队、缓存与访问策略。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourcePolicy {
    pub max_concurrent: usize,
    pub max_queued: usize,
    pub max_entries: usize,
    pub cache_budget_bytes: usize,
    pub offscreen_cache_budget_bytes: usize,
    pub task_timeout_ms: u64,
    pub per_kind_concurrency: [usize; ResourceKind::COUNT],
    pub allow_local_file: bool,
    pub allow_remote_network: bool,
    pub allow_inline_memory: bool,
}

impl Default for ResourcePolicy {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            max_queued: 64,
            max_entries: 256,
            cache_budget_bytes: DEFAULT_CACHE_BUDGET_BYTES,
            offscreen_cache_budget_bytes: DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES,
            task_timeout_ms: DEFAULT_TASK_TIMEOUT_MS,
            per_kind_concurrency: [4, 4, 2, 2, 2],
            allow_local_file: true,
            allow_remote_network: false,
            allow_inline_memory: true,
        }
    }
}

impl ResourcePolicy {
    /// 限制策略字段下界，避免非法零预算造成永远不执行或账本除法错误。
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.max_concurrent = self.max_concurrent.max(1);
        self.max_entries = self.max_entries.max(1);
        self.cache_budget_bytes = self.cache_budget_bytes.max(1);
        self.offscreen_cache_budget_bytes = self
            .offscreen_cache_budget_bytes
            .min(self.cache_budget_bytes);
        for limit in &mut self.per_kind_concurrency {
            *limit = (*limit).max(1);
        }
        self
    }
}

/// 文档作用域：同一编辑器实例内切换文档（epoch 变化）时旧任务与缓存必须全部失效。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ResourceScope {
    pub editor_scope: u64,
    pub document_epoch: u64,
}

impl ResourceScope {
    #[must_use]
    pub const fn new(editor_scope: u64, document_epoch: u64) -> Self {
        Self {
            editor_scope,
            document_epoch,
        }
    }
}

/// 单次资源请求的消费者描述。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceDemand {
    pub key: ResourceKey,
    pub target: ResourceTargetId,
    pub access: ResourceAccess,
    pub row: usize,
    /// `Some(order)` 表示当前处于视口内，数值越小越靠前；`None` 表示离屏排队。
    pub visible_order: Option<u32>,
    /// 仅显式重试目标时为 `true`；普通每帧重建需求不能自动重跑失败任务。
    pub retry: bool,
}

/// 调度器返回给可见渲染器的状态投影。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceVisibleState {
    Queued,
    Loading,
    Ready { bytes: usize },
    Failed { error: String },
}

/// 请求绑定结果。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemandOutcome {
    Cached { bytes: usize },
    Loading { newly_queued: bool },
    Queued { newly_queued: bool },
    Failed { error: String },
    Blocked { reason: &'static str },
}

/// 后台任务令牌；作用域、代次与版本共同组成迟到结果门禁。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ResourceTaskToken {
    pub generation: u64,
    pub scope: ResourceScope,
}

/// 调度器放行的后台任务。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledTask {
    pub key: ResourceKey,
    pub token: ResourceTaskToken,
}

/// 任务结束/缓存变化事件，只携带反向索引命中的目标，供视图按目标回写与重测。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceEventKind {
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Evicted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceEvent {
    pub key: ResourceKey,
    pub kind: ResourceEventKind,
    pub targets: Vec<ResourceTargetId>,
    pub error: Option<String>,
}

/// 完成/失败/取消/淘汰的统一拒绝原因。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceSchedulerError {
    StaleScope {
        expected: ResourceScope,
        actual: ResourceScope,
    },
    StaleGeneration {
        expected: u64,
        actual: u64,
    },
    StaleVersion {
        expected: String,
        actual: String,
    },
    UnknownKey,
    NotLoading,
    EmptyFailure,
}

impl fmt::Display for ResourceSchedulerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleScope { expected, actual } => write!(
                formatter,
                "stale resource scope {}:{}; expected {}:{}",
                actual.editor_scope,
                actual.document_epoch,
                expected.editor_scope,
                expected.document_epoch
            ),
            Self::StaleGeneration { expected, actual } => {
                write!(
                    formatter,
                    "stale resource generation {actual}; expected {expected}"
                )
            }
            Self::StaleVersion { expected, actual } => {
                write!(
                    formatter,
                    "stale resource version {actual}; expected {expected}"
                )
            }
            Self::UnknownKey => formatter.write_str("resource key is not scheduled"),
            Self::NotLoading => formatter.write_str("resource task is not loading"),
            Self::EmptyFailure => formatter.write_str("resource failure message is empty"),
        }
    }
}

impl std::error::Error for ResourceSchedulerError {}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EntryState {
    Queued,
    Loading { started_at_ms: u64 },
    Ready,
    Failed { error: String },
    TimedOut,
    Cancelled,
}

#[derive(Clone, Debug)]
struct Entry {
    state: EntryState,
    generation: u64,
    /// 当前计入常驻预算的字节数（Ready 为结果，Loading/Failed 为 last-good）。
    bytes: usize,
    last_good_bytes: usize,
    last_used_ms: u64,
}

impl Entry {
    fn is_active(&self) -> bool {
        matches!(self.state, EntryState::Queued | EntryState::Loading { .. })
    }
}

#[derive(Clone, Debug)]
struct QueuedItem {
    key: ResourceKey,
    sequence: u64,
    row: usize,
    visible_order: Option<u32>,
    queued_at_ms: u64,
}

impl QueuedItem {
    /// 可视行永远优先于离屏请求；可视行按视口顺序，离屏按行号与入队顺序。
    fn priority(&self) -> (u8, u32, u64) {
        match self.visible_order {
            Some(order) => (0, order, self.sequence),
            None => (1, self.row.min(u32::MAX as usize) as u32, self.sequence),
        }
    }
}

#[derive(Clone, Debug)]
struct Binding {
    key: ResourceKey,
    access: ResourceAccess,
    row: usize,
    visible_order: Option<u32>,
    last_seen_frame: u64,
}

#[derive(Clone, Debug)]
struct RunningTask {
    token: ResourceTaskToken,
    started_at_ms: u64,
}

/// 有界资源调度器；由每个 `MarkdownView` 持有并在 UI 线程驱动。
pub struct ResourceScheduler {
    policy: ResourcePolicy,
    scope: Option<ResourceScope>,
    entries: HashMap<ResourceKey, Entry>,
    queued: Vec<QueuedItem>,
    running: HashMap<ResourceKey, RunningTask>,
    running_kinds: [usize; ResourceKind::COUNT],
    bindings: HashMap<ResourceTargetId, Binding>,
    key_targets: HashMap<ResourceKey, BTreeSet<ResourceTargetId>>,
    resident_bytes: usize,
    next_generation: u64,
    next_sequence: u64,
    frame_epoch: u64,
    events: Vec<ResourceEvent>,
}

impl Default for ResourceScheduler {
    fn default() -> Self {
        Self::with_policy(ResourcePolicy::default())
    }
}

impl ResourceScheduler {
    #[must_use]
    pub fn with_policy(policy: ResourcePolicy) -> Self {
        Self {
            policy: policy.sanitized(),
            scope: None,
            entries: HashMap::new(),
            queued: Vec::new(),
            running: HashMap::new(),
            running_kinds: [0; ResourceKind::COUNT],
            bindings: HashMap::new(),
            key_targets: HashMap::new(),
            resident_bytes: 0,
            next_generation: 0,
            next_sequence: 0,
            frame_epoch: 0,
            events: Vec::new(),
        }
    }

    #[must_use]
    pub fn policy(&self) -> &ResourcePolicy {
        &self.policy
    }

    #[must_use]
    pub fn scope(&self) -> Option<ResourceScope> {
        self.scope
    }

    /// 切换文档作用域；跨文档时清空全部任务、绑定与缓存并生成清理事件，
    /// 让视图释放旧目标占位与迟到任务，而不是让旧文档结果污染新文档。
    pub fn activate_scope(&mut self, scope: ResourceScope) -> bool {
        if self.scope == Some(scope) {
            return false;
        }
        let keys: Vec<ResourceKey> = self.entries.keys().cloned().collect();
        for key in &keys {
            let kind = if key.kind == ResourceKind::Image || key.kind == ResourceKind::Svg {
                ResourceEventKind::Cancelled
            } else {
                ResourceEventKind::Evicted
            };
            self.push_event(key, kind, None);
        }
        self.entries.clear();
        self.queued.clear();
        self.running.clear();
        self.running_kinds = [0; ResourceKind::COUNT];
        self.bindings.clear();
        self.key_targets.clear();
        self.resident_bytes = 0;
        self.scope = Some(scope);
        true
    }

    /// 开始一帧需求收集；只有本帧重新绑定的目标才会在 `finish_frame` 保活。
    pub fn begin_frame(&mut self) {
        self.frame_epoch = self.frame_epoch.wrapping_add(1).max(1);
    }

    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.frame_epoch
    }

    /// 绑定或更新目标需求，并按资源键去重。
    ///
    /// 返回现有/新建状态供渲染层立即绘制占位；真正启动任务必须再经过
    /// `start_ready`，由统一并发上限和可见行优先顺序放行。
    pub fn bind_demand(&mut self, demand: ResourceDemand, now_ms: u64) -> DemandOutcome {
        if !self.access_allowed(demand.access) {
            self.detach_target(&demand.target, now_ms);
            return DemandOutcome::Blocked {
                reason: match demand.access {
                    ResourceAccess::LocalFile => "local file access is disabled",
                    ResourceAccess::RemoteUrl => "remote resource access is disabled",
                    ResourceAccess::InlineMemory => "inline resource generation is disabled",
                },
            };
        }

        let key = demand.key.clone();
        let target = demand.target;
        let frame = self.frame_epoch.max(1);
        let previous_visible_order = self
            .bindings
            .get(&target)
            .and_then(|binding| binding.visible_order);

        if let Some(previous) = self.bindings.get(&target).cloned()
            && previous.key != key
        {
            self.detach_binding(target, now_ms);
        }

        self.bindings.insert(
            target,
            Binding {
                key: key.clone(),
                access: demand.access,
                row: demand.row,
                visible_order: demand.visible_order,
                last_seen_frame: frame,
            },
        );
        self.key_targets
            .entry(key.clone())
            .or_default()
            .insert(target);

        // 更新已在排队项的优先级（滚动或虚拟化使离屏项变为可见）。
        if let Some(item) = self.queued.iter_mut().find(|item| item.key == key) {
            item.row = demand.row;
            item.visible_order = demand.visible_order;
        }

        let Some(state) = self.entries.get(&key).map(|entry| entry.state.clone()) else {
            return match self.try_enqueue(key, demand.row, demand.visible_order, now_ms, 0) {
                Ok(()) => DemandOutcome::Queued { newly_queued: true },
                Err(outcome) => outcome,
            };
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            // 只有重新进入视口才刷新 LRU 时间；若离屏每帧都绑定就刷新，
            // “最近使用”会退化成树的遍历顺序，无法按真实阅读位置释放。
            if demand.visible_order.is_some() {
                entry.last_used_ms = now_ms;
            }
        }
        match state {
            EntryState::Ready => {
                let bytes = self.entries.get(&key).map(|entry| entry.bytes).unwrap_or(0);
                DemandOutcome::Cached { bytes }
            }
            EntryState::Queued => DemandOutcome::Queued {
                newly_queued: false,
            },
            EntryState::Loading { .. } => DemandOutcome::Loading {
                newly_queued: false,
            },
            EntryState::Failed { error } => {
                if demand.retry {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed { error }
                }
            }
            EntryState::TimedOut => {
                // 离屏排队被淘汰/超时不属于用户取消；目标重新进入视口时自动重试一次。
                let became_visible =
                    demand.visible_order.is_some() && previous_visible_order.is_none();
                if demand.retry || became_visible {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed {
                        error: "resource task timed out".to_owned(),
                    }
                }
            }
            EntryState::Cancelled => {
                let became_visible =
                    demand.visible_order.is_some() && previous_visible_order.is_none();
                if demand.retry || became_visible {
                    self.requeue_key(&key, demand.row, demand.visible_order, now_ms)
                } else {
                    DemandOutcome::Failed {
                        error: "resource task cancelled".to_owned(),
                    }
                }
            }
        }
    }

    /// 仅重新排队指定目标当前绑定的失败/取消/超时键，不触发其他资源重试。
    pub fn retry_target(&mut self, target: ResourceTargetId, now_ms: u64) -> bool {
        let Some(binding) = self.bindings.get(&target).cloned() else {
            return false;
        };
        let Some(entry) = self.entries.get(&binding.key) else {
            let _ = self.bind_demand(
                ResourceDemand {
                    key: binding.key.clone(),
                    target,
                    access: binding.access,
                    row: binding.row,
                    visible_order: binding.visible_order,
                    retry: true,
                },
                now_ms,
            );
            return true;
        };
        match &entry.state {
            EntryState::Failed { .. } | EntryState::TimedOut | EntryState::Cancelled => {
                matches!(
                    self.requeue_key(&binding.key, binding.row, binding.visible_order, now_ms),
                    DemandOutcome::Queued { .. } | DemandOutcome::Loading { .. }
                )
            }
            EntryState::Queued | EntryState::Loading { .. } => true,
            EntryState::Ready => false,
        }
    }

    /// 按可见优先与每类并发上限放行排队任务。
    pub fn start_ready(&mut self, now_ms: u64) -> Vec<ScheduledTask> {
        let Some(scope) = self.scope else {
            return Vec::new();
        };
        let mut started = Vec::new();
        loop {
            if self.running.len() >= self.policy.max_concurrent {
                break;
            }
            let Some(index) = self.pick_startable_queued_index() else {
                break;
            };
            let item = self.queued.remove(index);
            let key = item.key;
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if !matches!(entry.state, EntryState::Queued) {
                continue;
            }
            entry.state = EntryState::Loading {
                started_at_ms: now_ms,
            };
            entry.last_used_ms = now_ms;
            let token = ResourceTaskToken {
                generation: entry.generation,
                scope,
            };
            self.running.insert(
                key.clone(),
                RunningTask {
                    token,
                    started_at_ms: now_ms,
                },
            );
            self.running_kinds[key.kind.index()] += 1;
            started.push(ScheduledTask { key, token });
        }
        started
    }

    /// 发布成功结果；只有作用域、代次、加载状态与内容版本同时匹配才写入缓存。
    pub fn complete(
        &mut self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        value_version: &str,
        bytes: usize,
        now_ms: u64,
    ) -> Result<(), ResourceSchedulerError> {
        self.validate_completion(key, token, value_version)?;
        let Some(running) = self.running.remove(key) else {
            return Err(ResourceSchedulerError::NotLoading);
        };
        if running.token.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: running.token.generation,
                actual: token.generation,
            });
        }
        self.running_kinds[key.kind.index()] =
            self.running_kinds[key.kind.index()].saturating_sub(1);

        let Some(entry) = self.entries.get_mut(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        let old_bytes = entry.bytes;
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(old_bytes)
            .saturating_add(bytes);
        entry.bytes = bytes;
        entry.last_good_bytes = bytes;
        entry.last_used_ms = now_ms;
        entry.state = EntryState::Ready;
        self.push_event(key, ResourceEventKind::Completed, None);
        self.evict_to_limits(Some(key));
        Ok(())
    }

    /// 发布失败结果并保留 last-good 字节与目标占位提示。
    pub fn fail(
        &mut self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        error: impl Into<String>,
        now_ms: u64,
    ) -> Result<(), ResourceSchedulerError> {
        self.validate_completion(key, token, &key.version)?;
        let error = error.into();
        if error.trim().is_empty() {
            return Err(ResourceSchedulerError::EmptyFailure);
        }
        let Some(running) = self.running.remove(key) else {
            return Err(ResourceSchedulerError::NotLoading);
        };
        if running.token.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: running.token.generation,
                actual: token.generation,
            });
        }
        self.running_kinds[key.kind.index()] =
            self.running_kinds[key.kind.index()].saturating_sub(1);
        let Some(entry) = self.entries.get_mut(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        entry.state = EntryState::Failed {
            error: error.clone(),
        };
        entry.last_used_ms = now_ms;
        self.push_event(key, ResourceEventKind::Failed, Some(error));
        Ok(())
    }

    /// 取消排队中或运行中的请求；世代立即推进，迟到结果不能再写入。
    pub fn cancel_key(&mut self, key: &ResourceKey, now_ms: u64) -> bool {
        let Some(state) = self.entries.get(key).map(|entry| entry.state.clone()) else {
            return false;
        };
        match state {
            EntryState::Queued => {
                self.remove_queued_item(key);
                self.invalidate_active_entry(key, EntryState::Cancelled, now_ms);
                self.push_event(
                    key,
                    ResourceEventKind::Cancelled,
                    Some("resource request cancelled".to_owned()),
                );
                true
            }
            EntryState::Loading { .. } => {
                self.running.remove(key);
                self.running_kinds[key.kind.index()] =
                    self.running_kinds[key.kind.index()].saturating_sub(1);
                self.invalidate_active_entry(key, EntryState::Cancelled, now_ms);
                self.push_event(
                    key,
                    ResourceEventKind::Cancelled,
                    Some("resource task cancelled".to_owned()),
                );
                true
            }
            EntryState::Ready
            | EntryState::Failed { .. }
            | EntryState::TimedOut
            | EntryState::Cancelled => false,
        }
    }

    /// 超时同时覆盖运行中与排队中的请求；结束后释放并发槽位并通知目标结束占位。
    pub fn expire_timeouts(&mut self, now_ms: u64) -> usize {
        let timeout = self.policy.task_timeout_ms;
        if timeout == 0 {
            return 0;
        }
        let expired_running: Vec<ResourceKey> = self
            .running
            .iter()
            .filter(|(_, task)| now_ms.saturating_sub(task.started_at_ms) >= timeout)
            .map(|(key, _)| key.clone())
            .collect();
        let mut count = 0usize;
        for key in expired_running {
            if self.running.remove(&key).is_some() {
                self.running_kinds[key.kind.index()] =
                    self.running_kinds[key.kind.index()].saturating_sub(1);
            }
            self.invalidate_active_entry(&key, EntryState::TimedOut, now_ms);
            self.push_event(
                &key,
                ResourceEventKind::TimedOut,
                Some("resource task timed out".to_owned()),
            );
            count += 1;
        }

        let expired_queued: Vec<ResourceKey> = self
            .queued
            .iter()
            .filter(|item| now_ms.saturating_sub(item.queued_at_ms) >= timeout)
            .map(|item| item.key.clone())
            .collect();
        for key in expired_queued {
            self.remove_queued_item(&key);
            if let Some(entry) = self.entries.get(&key)
                && matches!(entry.state, EntryState::Queued)
            {
                self.invalidate_active_entry(&key, EntryState::TimedOut, now_ms);
                self.push_event(
                    &key,
                    ResourceEventKind::TimedOut,
                    Some("queued resource request timed out".to_owned()),
                );
                count += 1;
            }
        }
        count
    }

    /// 静默撤销已由外部 payload 管理器淘汰的缓存键；不生成事件，因为同一帧会立即按原目标重排队。
    pub fn invalidate_cached_key(&mut self, key: &ResourceKey) -> bool {
        if self.entries.get(key).is_some_and(Entry::is_active) {
            return false;
        }
        self.remove_queued_item(key);
        self.remove_entry(key);
        true
    }

    /// 释放单个缓存键（如外部管理器淘汰、目标已删除）。
    pub fn release_key(&mut self, key: &ResourceKey) -> bool {
        if !self.entries.contains_key(key) {
            return false;
        }
        self.remove_queued_item(key);
        if self.running.remove(key).is_some() {
            self.running_kinds[key.kind.index()] =
                self.running_kinds[key.kind.index()].saturating_sub(1);
        }
        self.push_event(key, ResourceEventKind::Evicted, None);
        self.remove_entry(key);
        true
    }

    /// 结束本帧并移除未再出现的离屏目标绑定，取消其孤立任务。
    ///
    /// 返回被移除的目标列表，调用方据此把离屏块持有的 payload/占位状态清空，
    /// 真正释放解码后的内存而不依赖虚拟化实体是否立即销毁。
    pub fn finish_frame(&mut self, now_ms: u64) -> Vec<ResourceTargetId> {
        let frame = self.frame_epoch;
        let removed_targets: Vec<ResourceTargetId> = self
            .bindings
            .iter()
            .filter(|(_, binding)| binding.last_seen_frame != frame)
            .map(|(target, _)| *target)
            .collect();
        let mut orphan_keys = Vec::new();
        for target in &removed_targets {
            if let Some(binding) = self.bindings.remove(target)
                && let Some(targets) = self.key_targets.get_mut(&binding.key)
            {
                targets.remove(target);
                if targets.is_empty() {
                    orphan_keys.push(binding.key);
                }
            }
        }
        for key in &orphan_keys {
            self.key_targets.remove(key);
        }
        for key in orphan_keys {
            let active = self.entries.get(&key).is_some_and(Entry::is_active);
            if !active {
                continue;
            }
            self.remove_queued_item(&key);
            if self.running.remove(&key).is_some() {
                self.running_kinds[key.kind.index()] =
                    self.running_kinds[key.kind.index()].saturating_sub(1);
            }
            let generation = self.next_generation_id();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.state = EntryState::Cancelled;
                entry.generation = generation;
                entry.last_used_ms = now_ms;
            }
            self.push_event(
                &key,
                ResourceEventKind::Cancelled,
                Some("resource target is no longer visible".to_owned()),
            );
        }
        removed_targets
    }

    /// 按离屏缓存预算与条目上限淘汰 LRU 项；视口内目标绑定优先保留。
    pub fn release_offscreen(&mut self, _now_ms: u64) -> usize {
        let mut evicted = 0usize;
        loop {
            let offscreen_bytes: usize = self
                .entries
                .iter()
                .filter(|(key, entry)| !entry.is_active() && !self.key_has_visible_target(key))
                .map(|(_, entry)| entry.bytes)
                .sum();
            if offscreen_bytes <= self.policy.offscreen_cache_budget_bytes {
                break;
            }
            let Some(candidate) = self.pick_evictable_candidate(None, true) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
            evicted += 1;
        }

        while self.entries.len() > self.policy.max_entries {
            let Some(candidate) = self.pick_evictable_candidate(None, false) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
            evicted += 1;
        }
        evicted
    }

    /// 取出并清空累计事件；视图只处理反向索引列出的目标。
    pub fn drain_events(&mut self) -> Vec<ResourceEvent> {
        std::mem::take(&mut self.events)
    }

    /// 清空全部状态（视图关闭时使用），不产生回写事件。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.queued.clear();
        self.running.clear();
        self.running_kinds = [0; ResourceKind::COUNT];
        self.bindings.clear();
        self.key_targets.clear();
        self.resident_bytes = 0;
        self.events.clear();
        self.scope = None;
    }

    #[must_use]
    pub fn queued_len(&self) -> usize {
        self.queued.len()
    }

    #[must_use]
    pub fn running_len(&self) -> usize {
        self.running.len()
    }

    #[must_use]
    pub fn running_for_kind(&self, kind: ResourceKind) -> usize {
        self.running_kinds[kind.index()]
    }

    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn binding_count(&self) -> usize {
        self.bindings.len()
    }

    #[must_use]
    pub fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    #[must_use]
    pub fn targets_for_key(&self, key: &ResourceKey) -> Vec<ResourceTargetId> {
        self.key_targets
            .get(key)
            .map(|targets| targets.iter().copied().collect())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn target_key(&self, target: ResourceTargetId) -> Option<&ResourceKey> {
        self.bindings.get(&target).map(|binding| &binding.key)
    }

    #[must_use]
    pub fn visible_state(&self, key: &ResourceKey) -> Option<ResourceVisibleState> {
        let entry = self.entries.get(key)?;
        Some(match &entry.state {
            EntryState::Queued => ResourceVisibleState::Queued,
            EntryState::Loading { .. } => ResourceVisibleState::Loading,
            EntryState::Ready => ResourceVisibleState::Ready { bytes: entry.bytes },
            EntryState::Failed { error } => ResourceVisibleState::Failed {
                error: error.clone(),
            },
            EntryState::TimedOut => ResourceVisibleState::Failed {
                error: "resource task timed out".to_owned(),
            },
            EntryState::Cancelled => ResourceVisibleState::Failed {
                error: "resource task cancelled".to_owned(),
            },
        })
    }

    #[must_use]
    pub fn is_loading(&self, key: &ResourceKey) -> bool {
        self.running.contains_key(key)
    }

    #[must_use]
    pub fn is_queued(&self, key: &ResourceKey) -> bool {
        self.queued.iter().any(|item| &item.key == key)
    }

    fn access_allowed(&self, access: ResourceAccess) -> bool {
        match access {
            ResourceAccess::LocalFile => self.policy.allow_local_file,
            ResourceAccess::RemoteUrl => self.policy.allow_remote_network,
            ResourceAccess::InlineMemory => self.policy.allow_inline_memory,
        }
    }

    fn validate_completion(
        &self,
        key: &ResourceKey,
        token: ResourceTaskToken,
        value_version: &str,
    ) -> Result<(), ResourceSchedulerError> {
        if self.scope != Some(token.scope) {
            return Err(ResourceSchedulerError::StaleScope {
                expected: self.scope.unwrap_or(token.scope),
                actual: token.scope,
            });
        }
        let Some(entry) = self.entries.get(key) else {
            return Err(ResourceSchedulerError::UnknownKey);
        };
        if !matches!(entry.state, EntryState::Loading { .. }) {
            return Err(ResourceSchedulerError::NotLoading);
        }
        if entry.generation != token.generation {
            return Err(ResourceSchedulerError::StaleGeneration {
                expected: entry.generation,
                actual: token.generation,
            });
        }
        if key.version != value_version {
            return Err(ResourceSchedulerError::StaleVersion {
                expected: key.version.clone(),
                actual: value_version.to_owned(),
            });
        }
        Ok(())
    }

    /// 入队前执行队列上限：可视请求可替换最差的离屏排队项，但离屏请求不能挤掉可视项。
    fn try_enqueue(
        &mut self,
        key: ResourceKey,
        row: usize,
        visible_order: Option<u32>,
        now_ms: u64,
        carry_bytes: usize,
    ) -> Result<(), DemandOutcome> {
        let new_priority = match visible_order {
            Some(order) => (0u8, order, self.next_sequence),
            None => (1u8, row.min(u32::MAX as usize) as u32, self.next_sequence),
        };
        if self.queued.len() >= self.policy.max_queued {
            let worst_index = self
                .queued
                .iter()
                .enumerate()
                .max_by_key(|(_, item)| item.priority())
                .map(|(index, _)| index);
            let Some(worst_index) = worst_index else {
                return Err(DemandOutcome::Blocked {
                    reason: "resource queue is full",
                });
            };
            let worst_priority = self.queued[worst_index].priority();
            let worst_visible = self.queued[worst_index].visible_order.is_some();
            // 只允许可视请求替换离屏排队项，避免不可见请求挤掉当前视口资源。
            if !worst_visible && new_priority < worst_priority {
                let evicted = self.queued.remove(worst_index);
                self.remove_queued_item(&evicted.key);
                let generation = self.next_generation_id();
                if let Some(entry) = self.entries.get_mut(&evicted.key) {
                    entry.state = EntryState::Cancelled;
                    entry.generation = generation;
                    entry.last_used_ms = now_ms;
                }
                self.push_event(
                    &evicted.key,
                    ResourceEventKind::Cancelled,
                    Some("resource queue replaced offscreen request".to_owned()),
                );
            } else {
                return Err(DemandOutcome::Blocked {
                    reason: "resource queue is full",
                });
            }
        }
        let sequence = self.next_sequence_id();
        let generation = self.next_generation_id();
        self.entries.insert(
            key.clone(),
            Entry {
                state: EntryState::Queued,
                generation,
                bytes: carry_bytes,
                last_good_bytes: carry_bytes,
                last_used_ms: now_ms,
            },
        );
        self.resident_bytes = self.resident_bytes.saturating_add(carry_bytes);
        self.queued.push(QueuedItem {
            key,
            sequence,
            row,
            visible_order,
            queued_at_ms: now_ms,
        });
        Ok(())
    }

    /// 重试只重新入队目标键；队列拒绝时完整恢复原失败/取消状态与 last-good。
    fn requeue_key(
        &mut self,
        key: &ResourceKey,
        row: usize,
        visible_order: Option<u32>,
        now_ms: u64,
    ) -> DemandOutcome {
        let previous = self.entries.remove(key);
        let previous_bytes = previous.as_ref().map(|entry| entry.bytes).unwrap_or(0);
        let carry_bytes = previous
            .as_ref()
            .map(|entry| entry.last_good_bytes)
            .unwrap_or(0);
        self.resident_bytes = self.resident_bytes.saturating_sub(previous_bytes);
        let result = self.try_enqueue(key.clone(), row, visible_order, now_ms, carry_bytes);
        if result.is_err() {
            // 恢复原失败/取消条目，避免一次队列拒绝意外丢失原失败信息与 last-good。
            let bytes = previous.as_ref().map(|entry| entry.bytes).unwrap_or(0);
            if let Some(previous) = previous {
                self.entries.insert(key.clone(), previous);
                self.resident_bytes = self.resident_bytes.saturating_add(bytes);
            }
            return DemandOutcome::Blocked {
                reason: "resource queue is full",
            };
        }
        DemandOutcome::Queued { newly_queued: true }
    }

    /// 在全局和单类并发上限内挑选优先级最高的排队项。
    fn pick_startable_queued_index(&self) -> Option<usize> {
        self.queued
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.running_kinds[item.key.kind.index()]
                    < self.policy.per_kind_concurrency[item.key.kind.index()]
            })
            .min_by_key(|(_, item)| item.priority())
            .map(|(index, _)| index)
    }

    fn detach_target(&mut self, target: &ResourceTargetId, now_ms: u64) {
        self.detach_binding(*target, now_ms);
    }

    /// 目标改绑或离屏时移除反向索引；最后一个目标消失则取消孤立活动任务。
    fn detach_binding(&mut self, target: ResourceTargetId, now_ms: u64) {
        let Some(binding) = self.bindings.remove(&target) else {
            return;
        };
        let became_empty = if let Some(targets) = self.key_targets.get_mut(&binding.key) {
            targets.remove(&target);
            targets.is_empty()
        } else {
            false
        };
        if !became_empty {
            return;
        }
        self.key_targets.remove(&binding.key);
        let active = self.entries.get(&binding.key).is_some_and(Entry::is_active);
        if !active {
            return;
        }
        self.remove_queued_item(&binding.key);
        if self.running.remove(&binding.key).is_some() {
            self.running_kinds[binding.key.kind.index()] =
                self.running_kinds[binding.key.kind.index()].saturating_sub(1);
        }
        let generation = self.next_generation_id();
        if let Some(entry) = self.entries.get_mut(&binding.key) {
            entry.state = EntryState::Cancelled;
            entry.generation = generation;
            entry.last_used_ms = now_ms;
        }
        self.push_event(
            &binding.key,
            ResourceEventKind::Cancelled,
            Some("resource target changed".to_owned()),
        );
    }

    fn invalidate_active_entry(&mut self, key: &ResourceKey, state: EntryState, now_ms: u64) {
        let generation = self.next_generation_id();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.state = state;
            entry.generation = generation;
            entry.last_used_ms = now_ms;
        }
    }

    fn remove_queued_item(&mut self, key: &ResourceKey) {
        self.queued.retain(|item| &item.key != key);
    }

    /// 选最久未用且当前无可见绑定的非活动条目；活动任务绝不在此处释放。
    fn pick_evictable_candidate(
        &self,
        protected: Option<&ResourceKey>,
        offscreen_only: bool,
    ) -> Option<ResourceKey> {
        self.entries
            .iter()
            .filter(|(key, entry)| {
                if protected.is_some_and(|protected| protected == *key) {
                    return false;
                }
                if entry.is_active() {
                    return false;
                }
                if offscreen_only && self.key_has_visible_target(key) {
                    return false;
                }
                true
            })
            .min_by_key(|(key, entry)| {
                (
                    self.key_has_visible_target(key),
                    entry.last_used_ms,
                    (*key).clone(),
                )
            })
            .map(|(key, _)| key.clone())
    }

    fn key_has_visible_target(&self, key: &ResourceKey) -> bool {
        self.key_targets.get(key).is_some_and(|targets| {
            targets.iter().any(|target| {
                self.bindings
                    .get(target)
                    .is_some_and(|binding| binding.visible_order.is_some())
            })
        })
    }

    /// 完成新结果后严格执行总字节与条目上限，并保护刚完成的键至少可被当前帧读取。
    fn evict_to_limits(&mut self, protected: Option<&ResourceKey>) {
        while self.resident_bytes > self.policy.cache_budget_bytes {
            let Some(candidate) = self.pick_evictable_candidate(protected, false) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
        }
        while self.entries.len() > self.policy.max_entries {
            let Some(candidate) = self.pick_evictable_candidate(protected, false) else {
                break;
            };
            self.remove_entry_with_event(&candidate);
        }
    }

    fn remove_entry(&mut self, key: &ResourceKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.resident_bytes = self.resident_bytes.saturating_sub(entry.bytes);
        }
    }

    fn remove_entry_with_event(&mut self, key: &ResourceKey) {
        self.push_event(key, ResourceEventKind::Evicted, None);
        self.remove_entry(key);
    }

    /// 事件在状态变更瞬间快照反向索引目标，避免后续目标改绑让旧结果落到新槽位。
    fn push_event(&mut self, key: &ResourceKey, kind: ResourceEventKind, error: Option<String>) {
        let targets = self
            .key_targets
            .get(key)
            .map(|targets| targets.iter().copied().collect())
            .unwrap_or_default();
        self.events.push(ResourceEvent {
            key: key.clone(),
            kind,
            targets,
            error,
        });
    }

    /// 代次单调推进；取消/超时/重排都推进，使旧令牌永久失效。
    fn next_generation_id(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.next_generation
    }

    fn next_sequence_id(&mut self) -> u64 {
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.next_sequence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(block: u8, slot: u64) -> ResourceTargetId {
        ResourceTargetId::new([block; 16], slot)
    }

    fn key(kind: ResourceKind, identity: &str, version: &str) -> ResourceKey {
        ResourceKey::new(kind, identity, version, 64, 64)
    }

    fn demand(
        key: ResourceKey,
        target: ResourceTargetId,
        row: usize,
        visible_order: Option<u32>,
    ) -> ResourceDemand {
        ResourceDemand {
            key,
            target,
            access: ResourceAccess::InlineMemory,
            row,
            visible_order,
            retry: false,
        }
    }

    fn scheduler_with(policy: ResourcePolicy) -> ResourceScheduler {
        let mut scheduler = ResourceScheduler::with_policy(policy);
        assert!(scheduler.activate_scope(ResourceScope::new(1, 1)));
        scheduler.begin_frame();
        scheduler
    }

    #[test]
    fn deduplicates_same_request_and_keeps_reverse_index_targets() {
        let mut scheduler = scheduler_with(ResourcePolicy::default());
        let k = key(ResourceKind::Image, "doc/a.png", "v1");
        let t1 = target(1, 0);
        let t2 = target(2, 0);

        assert_eq!(
            scheduler.bind_demand(demand(k.clone(), t1, 1, Some(1)), 0),
            DemandOutcome::Queued { newly_queued: true }
        );
        assert_eq!(
            scheduler.bind_demand(demand(k.clone(), t2, 2, Some(2)), 0),
            DemandOutcome::Queued {
                newly_queued: false
            }
        );
        assert_eq!(scheduler.queued_len(), 1);
        assert_eq!(scheduler.targets_for_key(&k), vec![t1, t2]);

        let started = scheduler.start_ready(0);
        assert_eq!(started.len(), 1);
        assert_eq!(scheduler.running_len(), 1);
        assert_eq!(
            scheduler.complete(&k, started[0].token, "v1", 128, 5),
            Ok(())
        );
        assert_eq!(
            scheduler.visible_state(&k),
            Some(ResourceVisibleState::Ready { bytes: 128 })
        );
        assert_eq!(
            scheduler.drain_events().last().map(|event| event.kind),
            Some(ResourceEventKind::Completed)
        );

        // 新目标命中同一键时直接复用缓存，不创建第二个任务。
        let t3 = target(3, 0);
        assert_eq!(
            scheduler.bind_demand(demand(k.clone(), t3, 3, Some(3)), 6),
            DemandOutcome::Cached { bytes: 128 }
        );
        assert_eq!(scheduler.start_ready(6).len(), 0);
    }

    #[test]
    fn prioritizes_visible_rows_and_bounds_queue_and_concurrency() {
        let policy = ResourcePolicy {
            max_concurrent: 1,
            max_queued: 3,
            per_kind_concurrency: [1; ResourceKind::COUNT],
            ..ResourcePolicy::default()
        };
        let mut scheduler = scheduler_with(policy);
        // 占住唯一并发槽位。
        let running_key = key(ResourceKind::Image, "busy", "v1");
        scheduler.bind_demand(demand(running_key.clone(), target(9, 0), 0, Some(0)), 0);
        let first = scheduler.start_ready(0);
        assert_eq!(first.len(), 1);

        let offscreen = key(ResourceKind::Image, "offscreen", "v1");
        let visible_far = key(ResourceKind::Image, "visible-far", "v1");
        let visible_near = key(ResourceKind::Image, "visible-near", "v1");
        scheduler.bind_demand(demand(offscreen.clone(), target(1, 0), 20, None), 1);
        scheduler.bind_demand(demand(visible_far.clone(), target(2, 0), 10, Some(5)), 1);
        scheduler.bind_demand(demand(visible_near.clone(), target(3, 0), 11, Some(2)), 1);
        // 队列已满，新的离屏请求被拒绝且不会挤掉可视项。
        let extra = key(ResourceKind::Image, "extra", "v1");
        assert_eq!(
            scheduler.bind_demand(demand(extra.clone(), target(4, 0), 30, None), 1),
            DemandOutcome::Blocked {
                reason: "resource queue is full"
            }
        );
        assert!(scheduler.queued_len() <= 3);

        assert_eq!(
            scheduler.complete(&running_key, first[0].token, "v1", 16, 2),
            Ok(())
        );
        let second = scheduler.start_ready(2);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].key, visible_near);
        assert_eq!(
            scheduler.complete(&visible_near, second[0].token, "v1", 16, 3),
            Ok(())
        );
        let third = scheduler.start_ready(3);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].key, visible_far);
        assert_eq!(
            scheduler.complete(&visible_far, third[0].token, "v1", 16, 4),
            Ok(())
        );
        let fourth = scheduler.start_ready(4);
        assert_eq!(fourth.len(), 1);
        assert_eq!(fourth[0].key, offscreen);
    }

    #[test]
    fn visible_request_replaces_offscreen_queued_item_when_full() {
        let policy = ResourcePolicy {
            max_concurrent: 1,
            max_queued: 1,
            ..ResourcePolicy::default()
        };
        let mut scheduler = scheduler_with(policy);
        let running_key = key(ResourceKind::Image, "busy", "v1");
        scheduler.bind_demand(demand(running_key.clone(), target(9, 0), 0, Some(0)), 0);
        scheduler.start_ready(0);

        let offscreen = key(ResourceKind::Image, "offscreen", "v1");
        let visible = key(ResourceKind::Image, "visible", "v1");
        scheduler.bind_demand(demand(offscreen.clone(), target(1, 0), 20, None), 1);
        assert_eq!(
            scheduler.bind_demand(demand(visible.clone(), target(2, 0), 3, Some(0)), 1),
            DemandOutcome::Queued { newly_queued: true }
        );
        assert!(scheduler.is_queued(&visible));
        assert!(!scheduler.is_queued(&offscreen));
        assert_eq!(
            scheduler
                .drain_events()
                .iter()
                .filter(|event| event.key == offscreen && event.kind == ResourceEventKind::Cancelled)
                .count(),
            1
        );
    }

    #[test]
    fn cancelled_offscreen_request_auto_retries_when_target_becomes_visible() {
        let policy = ResourcePolicy {
            max_concurrent: 1,
            max_queued: 1,
            ..ResourcePolicy::default()
        };
        let mut scheduler = scheduler_with(policy);
        let running = key(ResourceKind::Image, "busy", "v1");
        scheduler.bind_demand(demand(running.clone(), target(9, 0), 0, Some(0)), 0);
        let busy_token = scheduler.start_ready(0)[0].token;

        let offscreen = key(ResourceKind::Image, "offscreen", "v1");
        let replacement = key(ResourceKind::Image, "replacement", "v1");
        let offscreen_target = target(1, 0);
        scheduler.bind_demand(demand(offscreen.clone(), offscreen_target, 20, None), 1);
        scheduler.bind_demand(demand(replacement, target(2, 0), 2, Some(0)), 1);
        assert!(!scheduler.is_queued(&offscreen));
        assert_eq!(scheduler.complete(&running, busy_token, "v1", 8, 1), Ok(()));
        assert_eq!(scheduler.start_ready(1).len(), 1);

        // 离屏目标重新进入视口时，队列淘汰产生的取消不是用户取消，应自动重试该目标。
        assert_eq!(
            scheduler.bind_demand(demand(offscreen.clone(), offscreen_target, 20, Some(1)), 2),
            DemandOutcome::Queued { newly_queued: true }
        );
        assert!(scheduler.is_queued(&offscreen));
    }

    #[test]
    fn rejects_stale_generation_version_and_scope() {
        let mut scheduler = scheduler_with(ResourcePolicy::default());
        let k = key(ResourceKind::Mermaid, "diagram", "v1");
        scheduler.bind_demand(demand(k.clone(), target(1, 0), 0, Some(0)), 0);
        let started = scheduler.start_ready(0);
        let token = started[0].token;

        assert_eq!(
            scheduler.complete(&k, token, "v2", 10, 1),
            Err(ResourceSchedulerError::StaleVersion {
                expected: "v1".to_owned(),
                actual: "v2".to_owned(),
            })
        );
        assert_eq!(scheduler.complete(&k, token, "v1", 10, 1), Ok(()));

        let k2 = key(ResourceKind::Mermaid, "diagram-2", "v1");
        scheduler.begin_frame();
        scheduler.bind_demand(demand(k2.clone(), target(2, 0), 1, Some(1)), 2);
        let task = scheduler.start_ready(2)[0].clone();
        scheduler.activate_scope(ResourceScope::new(1, 2));
        assert_eq!(
            scheduler.complete(&k2, task.token, "v1", 10, 3),
            Err(ResourceSchedulerError::StaleScope {
                expected: ResourceScope::new(1, 2),
                actual: ResourceScope::new(1, 1),
            })
        );
    }

    #[test]
    fn failure_cancel_timeout_end_placeholders_and_retry_only_target() {
        let policy = ResourcePolicy {
            task_timeout_ms: 10,
            ..ResourcePolicy::default()
        };
        let mut scheduler = scheduler_with(policy);
        let k1 = key(ResourceKind::Math, "formula-1", "v1");
        let k2 = key(ResourceKind::Math, "formula-2", "v1");
        let t1 = target(1, 0);
        let t2 = target(2, 0);

        scheduler.bind_demand(demand(k1.clone(), t1, 0, Some(0)), 0);
        scheduler.bind_demand(demand(k2.clone(), t2, 1, Some(1)), 0);
        let started = scheduler.start_ready(0);
        assert_eq!(started.len(), 2);
        assert_eq!(
            scheduler.fail(&k1, started[0].token, "latex error", 5),
            Ok(())
        );
        let failed_event = scheduler
            .drain_events()
            .into_iter()
            .find(|event| event.kind == ResourceEventKind::Failed)
            .expect("failure event");
        assert_eq!(failed_event.targets, vec![t1]);
        assert_eq!(
            scheduler.visible_state(&k1),
            Some(ResourceVisibleState::Failed {
                error: "latex error".to_owned()
            })
        );

        // 超时结束另一个占位并释放并发槽位。
        assert_eq!(scheduler.expire_timeouts(10), 1);
        let timed_out = scheduler
            .drain_events()
            .into_iter()
            .find(|event| event.kind == ResourceEventKind::TimedOut)
            .expect("timeout event");
        assert_eq!(timed_out.targets, vec![t2]);
        assert_eq!(scheduler.running_len(), 0);

        // 重试只作用于 t1 的键；k2 保持超时失败，不会一起重新排队。
        assert!(scheduler.retry_target(t1, 11));
        assert!(scheduler.is_queued(&k1));
        assert!(!scheduler.is_queued(&k2));
        assert_eq!(
            scheduler.bind_demand(demand(k2.clone(), t2, 1, Some(1)), 11),
            DemandOutcome::Failed {
                error: "resource task timed out".to_owned()
            }
        );

        let retried = scheduler.start_ready(11);
        assert_eq!(retried.len(), 1);
        assert_eq!(retried[0].key, k1);
        assert!(scheduler.cancel_key(&k1, 12));
        assert_eq!(scheduler.running_len(), 0);
        assert_eq!(
            scheduler.complete(&k1, retried[0].token, "v1", 12, 13),
            Err(ResourceSchedulerError::NotLoading)
        );
    }

    #[test]
    fn enforces_cache_budget_lru_and_releases_offscreen_payloads() {
        let policy = ResourcePolicy {
            max_concurrent: 4,
            max_queued: 16,
            max_entries: 8,
            cache_budget_bytes: 100,
            offscreen_cache_budget_bytes: 50,
            ..ResourcePolicy::default()
        };
        let setup = |scheduler: &mut ResourceScheduler| {
            let a = key(ResourceKind::Image, "a", "v1");
            let b = key(ResourceKind::Image, "b", "v1");
            scheduler.bind_demand(demand(a.clone(), target(1, 0), 0, Some(0)), 0);
            scheduler.bind_demand(demand(b.clone(), target(2, 0), 1, Some(1)), 0);
            let started = scheduler.start_ready(0);
            assert_eq!(started.len(), 2);
            assert_eq!(
                scheduler.complete(&a, started[0].token, "v1", 60, 1),
                Ok(())
            );
            // 触摸 a 使其比 b 新，然后完成 b 时淘汰旧的 a。
            scheduler.bind_demand(demand(a.clone(), target(1, 0), 0, Some(0)), 2);
            assert_eq!(
                scheduler.complete(&b, started[1].token, "v1", 60, 3),
                Ok(())
            );
            let evicted = scheduler
                .drain_events()
                .into_iter()
                .filter(|event| event.kind == ResourceEventKind::Evicted)
                .collect::<Vec<_>>();
            assert!(evicted.iter().any(|event| event.key == a));
            assert!(scheduler.resident_bytes() <= 100);
            assert!(scheduler.visible_state(&b).is_some());
            (a, b)
        };
        let mut scheduler = scheduler_with(policy.clone());
        let (a, b) = setup(&mut scheduler);
        assert!(scheduler.visible_state(&a).is_none());

        // 离屏预算：两个目标离开视口后释放未再绑定的缓存，通知淘汰事件。
        scheduler.begin_frame();
        scheduler.finish_frame(4);
        assert!(scheduler.release_offscreen(5) >= 1);
        assert!(scheduler.visible_state(&b).is_none());
        assert_eq!(scheduler.resident_bytes(), 0);

        // 可见目标绑定存在时，离屏释放不会淘汰可见键。
        scheduler.begin_frame();
        scheduler.bind_demand(demand(b.clone(), target(2, 0), 1, Some(1)), 6);
        let started = scheduler.start_ready(6);
        assert_eq!(started.len(), 1);
        assert_eq!(
            scheduler.complete(&b, started[0].token, "v1", 80, 7),
            Ok(())
        );
        assert_eq!(scheduler.release_offscreen(8), 0);
        assert!(scheduler.visible_state(&b).is_some());
    }

    #[test]
    fn external_payload_eviction_rebinds_without_stale_target_event() {
        let mut scheduler = scheduler_with(ResourcePolicy::default());
        let k = key(ResourceKind::Image, "hero", "v1");
        let t = target(1, 0);
        scheduler.bind_demand(demand(k.clone(), t, 0, Some(0)), 0);
        let started = scheduler.start_ready(0);
        assert_eq!(
            scheduler.complete(&k, started[0].token, "v1", 32, 1),
            Ok(())
        );
        scheduler.drain_events();

        // 共享管理器可能在其他窗口/预算压力下淘汰 payload；调度账本静默撤销后
        // 同一帧的重新绑定应重新排队，而不是复用不存在的 Ready 缓存。
        assert!(scheduler.invalidate_cached_key(&k));
        assert!(scheduler.drain_events().is_empty());
        assert_eq!(
            scheduler.bind_demand(demand(k.clone(), t, 0, Some(0)), 2),
            DemandOutcome::Queued { newly_queued: true }
        );
        assert_eq!(scheduler.start_ready(2).len(), 1);
    }

    #[test]
    fn finish_frame_removes_offscreen_targets_and_cancels_orphan_tasks() {
        let mut scheduler = scheduler_with(ResourcePolicy::default());
        let k = key(ResourceKind::Image, "a", "v1");
        let t1 = target(1, 0);
        let t2 = target(2, 0);
        scheduler.bind_demand(demand(k.clone(), t1, 0, Some(0)), 0);
        scheduler.bind_demand(demand(k.clone(), t2, 1, Some(1)), 0);
        let started = scheduler.start_ready(0);
        assert_eq!(started.len(), 1);

        scheduler.begin_frame();
        scheduler.bind_demand(demand(k.clone(), t1, 0, Some(0)), 1);
        let removed = scheduler.finish_frame(1);
        assert_eq!(removed, vec![t2]);
        assert_eq!(scheduler.targets_for_key(&k), vec![t1]);
        assert_eq!(scheduler.running_len(), 1);

        scheduler.begin_frame();
        let removed = scheduler.finish_frame(2);
        assert_eq!(removed, vec![t1]);
        assert_eq!(scheduler.running_len(), 0);
        assert!(
            scheduler
                .drain_events()
                .iter()
                .any(|event| { event.key == k && event.kind == ResourceEventKind::Cancelled })
        );
    }

    #[test]
    fn retargeting_target_cancels_orphan_key_and_reuses_cached_old_key() {
        let mut scheduler = scheduler_with(ResourcePolicy::default());
        let old = key(ResourceKind::Image, "old", "v1");
        let new = key(ResourceKind::Image, "new", "v1");
        let t = target(1, 0);
        scheduler.bind_demand(demand(old.clone(), t, 0, Some(0)), 0);
        let started = scheduler.start_ready(0)[0].token;
        scheduler.begin_frame();
        scheduler.bind_demand(demand(new.clone(), t, 0, Some(0)), 1);
        assert!(scheduler.targets_for_key(&old).is_empty());
        assert_eq!(scheduler.target_key(t), Some(&new));
        assert_eq!(
            scheduler.complete(&old, started, "v1", 12, 2),
            Err(ResourceSchedulerError::NotLoading)
        );
    }

    #[test]
    fn preserves_access_policy_for_local_remote_and_inline_resources() {
        let mut scheduler = scheduler_with(ResourcePolicy::default());
        let remote = key(ResourceKind::Image, "https://example.com/a.png", "v1");
        let local = key(ResourceKind::Svg, "assets/a.svg", "v1");
        let inline = key(ResourceKind::CodeHighlight, "code-1", "v1");
        assert_eq!(
            scheduler.bind_demand(
                ResourceDemand {
                    key: remote.clone(),
                    target: target(1, 0),
                    access: ResourceAccess::RemoteUrl,
                    row: 0,
                    visible_order: Some(0),
                    retry: false,
                },
                0
            ),
            DemandOutcome::Blocked {
                reason: "remote resource access is disabled"
            }
        );
        assert!(scheduler.target_key(target(1, 0)).is_none());
        assert_eq!(
            scheduler.bind_demand(
                ResourceDemand {
                    key: local.clone(),
                    target: target(2, 0),
                    access: ResourceAccess::LocalFile,
                    row: 1,
                    visible_order: Some(1),
                    retry: false,
                },
                0
            ),
            DemandOutcome::Queued { newly_queued: true }
        );
        assert_eq!(
            scheduler.bind_demand(
                ResourceDemand {
                    key: inline.clone(),
                    target: target(3, 0),
                    access: ResourceAccess::InlineMemory,
                    row: 2,
                    visible_order: Some(2),
                    retry: false,
                },
                0
            ),
            DemandOutcome::Queued { newly_queued: true }
        );

        let mut denied = scheduler_with(ResourcePolicy {
            allow_local_file: false,
            ..ResourcePolicy::default()
        });
        assert_eq!(
            denied.bind_demand(
                ResourceDemand {
                    key: local,
                    target: target(4, 0),
                    access: ResourceAccess::LocalFile,
                    row: 0,
                    visible_order: Some(0),
                    retry: false,
                },
                0
            ),
            DemandOutcome::Blocked {
                reason: "local file access is disabled"
            }
        );
    }

    #[test]
    fn enforces_per_kind_concurrency_independently() {
        let policy = ResourcePolicy {
            max_concurrent: 4,
            max_queued: 16,
            per_kind_concurrency: [1, 1, 1, 1, 1],
            ..ResourcePolicy::default()
        };
        let mut scheduler = scheduler_with(policy);
        let image_one = key(ResourceKind::Image, "img-1", "v1");
        let image_two = key(ResourceKind::Image, "img-2", "v1");
        let svg = key(ResourceKind::Svg, "svg", "v1");
        scheduler.bind_demand(demand(image_one.clone(), target(1, 0), 0, Some(0)), 0);
        scheduler.bind_demand(demand(image_two.clone(), target(2, 0), 1, Some(1)), 0);
        scheduler.bind_demand(demand(svg.clone(), target(3, 0), 2, Some(2)), 0);
        let started = scheduler.start_ready(0);
        assert_eq!(started.len(), 2);
        assert!(started.iter().any(|task| task.key == image_one));
        assert!(started.iter().any(|task| task.key == svg));
        assert!(scheduler.is_queued(&image_two));
        assert_eq!(scheduler.running_for_kind(ResourceKind::Image), 1);
        assert_eq!(scheduler.running_for_kind(ResourceKind::Svg), 1);
    }
}
