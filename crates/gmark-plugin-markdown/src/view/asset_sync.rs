// @author kongweiguang

//! `MarkdownView` 本地资源的有界调度、反向索引与按目标回写。
//!
//! 设计约束：
//! - 图片/SVG 解码、显示公式、Mermaid 生成与代码高亮共享 [`ResourceScheduler`]：
//!   相同键去重、可见行优先、并发/排队与缓存字节有界、离屏按 LRU 释放；
//! - 目标身份来自稳定块 UUID 与块内槽位，完成/失败/取消/超时只通过反向索引回写
//!   实际绑定目标，不再在完成回调里遍历整棵树；
//! - 资源身份不使用文档修订号，避免普通输入让所有图片缓存失效；内容版本由本地文件
//!   mtime/长度、公式参数、Mermaid 主题/宽度或代码语言/正文指纹提供；
//! - 远程图片继续交由既有 GPUI URL 加载器，调度器默认不主动联网；本地文件解码沿用
//!   原有权限边界，权限拒绝作为可见失败而不是可无限重试的占位。
//!
//! 2.2 虚拟化契约：消费 H 已物化/保活行及可见表格切片单元格；完成事件只通过
//! 反向索引回写目标并以稳定块重测行，不遍历整棵树。进入 Source 等不渲染 Block
//! 的模式时由视图挂起路径取消任务、清理目标与缓存，避免迟到写回。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gmark_ui::theme::{Theme, ThemeManager};
use gpui::{AppContext as _, Context, Task, WeakEntity, Window};

use crate::assets::{
    AssetKey, AssetState, AssetValue, DemandOutcome, ResourceAccess, ResourceDemand, ResourceEvent,
    ResourceEventKind, ResourceKey, ResourceKind, ResourceScheduler, ResourceScope,
    ResourceTargetId, ResourceTaskToken, SharedRenderAssetManager, decode_local_image,
    decode_local_svg, target_pixel_size,
};
use crate::blocks::runtime::{CodeHighlightFingerprint, ImageRetryTarget};
use crate::blocks::{
    Block, BlockKind, CodeHighlightResult, ImageResolvedSource, MermaidViewMode,
    highlight_code_block,
};
use crate::render::latex::{
    LatexSvgRender, display_math_font_size_scaled, parse_display_math_source,
    render_display_math_svg,
};
use crate::render::mermaid::{
    MermaidSvgRender, MermaidThemePalette, parse_mermaid_fence_source,
    quantize_mermaid_display_width, render_mermaid_svg_for_display_with_palette,
};

use super::MarkdownView;

const INLINE_IMAGE_ASSET_SUFFIX: &str = "#inline-image";
const INLINE_IMAGE_DECODE_LOGICAL_WIDTH: f32 = 384.0;
const INLINE_IMAGE_DECODE_LOGICAL_HEIGHT: f32 = 128.0;

/// 槽位固定值保证同一稳定块内不同资源不会互相覆盖回写。
const SLOT_STANDALONE_IMAGE: u64 = 0;
const SLOT_HTML_IMAGE_BASE: u64 = 1 << 32;
const SLOT_INLINE_IMAGE_BASE: u64 = 2 << 32;
const SLOT_MATH: u64 = 3 << 32;
const SLOT_MERMAID: u64 = 4 << 32;
const SLOT_CODE_HIGHLIGHT: u64 = 5 << 32;

const LOCAL_ASSET_META_TTL: Duration = Duration::from_millis(1500);
const LOCAL_ASSET_META_MAX_ENTRIES: usize = 512;

/// 缓存本地图片路径的规范化结果与 mtime/长度版本，避免每帧在 UI 线程重复调用
/// `dunce::canonicalize` 与 `fs::metadata` 系统调用。
struct CachedLocalAssetMeta {
    canonical: PathBuf,
    version: String,
    checked_at: Instant,
}

/// 单次视图同步持有的调度/缓存状态；关闭视图时随 `MarkdownView` 一起释放。
#[derive(Default)]
pub(crate) struct AssetSyncState {
    scheduler: ResourceScheduler,
    manager: Option<SharedRenderAssetManager>,
    targets: HashMap<ResourceTargetId, AssetTargetBinding>,
    tasks: HashMap<ResourceKey, AssetTaskEntry>,
    cached_renders: HashMap<ResourceKey, CachedRenderValue>,
    local_meta_cache: HashMap<PathBuf, CachedLocalAssetMeta>,
    started_at: Option<Instant>,
    /// 资源结果改变了这些实体，视图同步后据此只重测目标所在行。
    pending_remeasure: Vec<gpui::EntityId>,
}

#[derive(Clone)]
struct AssetTargetBinding {
    entity: gpui::Entity<Block>,
    key: ResourceKey,
    slot: AssetTargetSlot,
}

#[derive(Clone)]
enum AssetTargetSlot {
    Image {
        target: BlockImageAssetTarget,
        asset_key: AssetKey,
        canonical: PathBuf,
        is_svg: bool,
        pixel_width: u32,
        pixel_height: u32,
    },
    Math {
        preview_key: u64,
    },
    Mermaid {
        preview_key: u64,
    },
    Code {
        fingerprint: CodeHighlightFingerprint,
    },
}

#[derive(Clone)]
enum CachedRenderValue {
    Math(LatexSvgRender),
    Mermaid(MermaidSvgRender),
    Code(Option<CodeHighlightResult>),
}

impl CachedRenderValue {
    fn estimated_bytes(&self) -> usize {
        match self {
            Self::Math(rendered) => {
                rendered.svg.len() + rendered.path.to_string_lossy().len() + 128
            }
            Self::Mermaid(rendered) => {
                rendered.svg.len() + rendered.path.to_string_lossy().len() + 128
            }
            Self::Code(result) => result.as_ref().map_or(0, |result| {
                result
                    .spans
                    .len()
                    .saturating_mul(std::mem::size_of::<crate::blocks::CodeHighlightSpan>())
                    .saturating_add(64)
            }),
        }
    }
}

struct PreparedDemand {
    entity: gpui::Entity<Block>,
    demand: ResourceDemand,
    slot: AssetTargetSlot,
}

struct AssetTaskEntry {
    _task: Task<()>,
    token: ResourceTaskToken,
    asset_token: Option<crate::assets::AssetLoadToken>,
    asset_key: Option<AssetKey>,
}

enum ResourcePayload {
    Image(AssetValue),
    Math(LatexSvgRender),
    Mermaid(MermaidSvgRender),
    Code(Option<CodeHighlightResult>),
}

/// 块内图片资源槽位分类；与完成回写按同一枚举分派，避免误用其他图片状态。
#[derive(Clone)]
enum BlockImageAssetTarget {
    Standalone,
    HtmlNode(gmark_markdown::HtmlNodeId),
    InlineImage(PathBuf),
}

impl BlockImageAssetTarget {
    /// 重试请求只匹配同一槽位；同一块内其他失败图片保持原终态，不被一次点击连带重排。
    fn matches_retry_target(&self, target: &ImageRetryTarget) -> bool {
        match (self, target) {
            (Self::Standalone, ImageRetryTarget::Standalone) => true,
            (Self::HtmlNode(a), ImageRetryTarget::HtmlNode(b)) => a == b,
            (Self::InlineImage(a), ImageRetryTarget::InlineImage(b)) => a == b,
            _ => false,
        }
    }
}

/// 扩展名只决定解码器分支，资源身份仍由内容版本与像素桶决定。
fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

/// 按目标类型把资产键与状态绑定到块对应的运行态槽位。
fn bind_block_asset_state(
    block: &mut Block,
    target: &BlockImageAssetTarget,
    key: AssetKey,
    state: AssetState,
) -> bool {
    match target {
        BlockImageAssetTarget::Standalone => block.bind_image_asset_state(key, state),
        BlockImageAssetTarget::HtmlNode(node_id) => {
            block.bind_html_image_asset_state(*node_id, key, state)
        }
        BlockImageAssetTarget::InlineImage(path) => {
            block.bind_inline_image_asset_state(path.clone(), key, state)
        }
    }
}

/// 异步事件回写必须按资产键守卫；块在任务运行期间改图/改源码后，旧结果不能覆盖新目标。
fn apply_event_asset_state(
    block: &mut Block,
    target: &BlockImageAssetTarget,
    key: &AssetKey,
    state: AssetState,
) -> bool {
    match target {
        BlockImageAssetTarget::Standalone => block.set_image_asset_state(key.clone(), state),
        BlockImageAssetTarget::HtmlNode(node_id) => {
            block.set_html_image_asset_state(*node_id, key, state)
        }
        BlockImageAssetTarget::InlineImage(_) => block.set_inline_image_asset_state(key, state),
    }
}

/// 目标身份只取稳定块 UUID 与块内槽位，不复用可见行号或实体生命周期序号。
fn block_target_id(block: &Block, slot: u64) -> ResourceTargetId {
    ResourceTargetId::new(*block.record.id.as_bytes(), slot)
}

/// 淘汰事件只携带资源键；图片/SVG 需要还原同字段的 `AssetKey` 才能从共享管理器移除 payload。
fn asset_key_from_resource(key: &ResourceKey) -> AssetKey {
    AssetKey::new(
        key.identity.clone(),
        key.version.clone(),
        key.pixel_width,
        key.pixel_height,
    )
}

/// 视图代次取窗格实例与共享文档身份；同一文档内普通编辑不会让作用域失效。
fn resource_scope_for_view(view: &MarkdownView) -> ResourceScope {
    let editor_scope = view.item_id.as_uuid().as_u128() as u64;
    let document_epoch = view
        .document
        .document_id()
        .map(|id| id.uuid().as_u128() as u64)
        .unwrap_or(0);
    ResourceScope::new(editor_scope, document_epoch)
}

/// 本地内容版本使用 mtime 纳秒与长度；权限/缺失错误仍由真正解码步骤暴露。
fn local_asset_version(path: &Path) -> String {
    std::fs::metadata(path)
        .ok()
        .and_then(|metadata| {
            let modified = metadata
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            Some(format!("{}:{}", modified.as_nanos(), metadata.len()))
        })
        .unwrap_or_else(|| "missing".to_owned())
}

/// 图片缓存身份不再包含文档 revision：普通输入不会让所有图片重解码；
/// 目标槽位后缀只在同一路径的不同呈现方式间隔离状态。
fn image_asset_key(
    scope_id: u64,
    canonical: &Path,
    target_suffix: &str,
    version: &str,
    pixel_width: u32,
    pixel_height: u32,
) -> AssetKey {
    AssetKey::new(
        format!("doc/{scope_id}/{}{target_suffix}", canonical.display()),
        version.to_owned(),
        pixel_width,
        pixel_height,
    )
}

/// 把管理器键提升为调度键，保留类型、版本与像素桶供迟到结果校验。
fn image_resource_key(asset_key: &AssetKey, is_svg: bool) -> ResourceKey {
    ResourceKey::new(
        if is_svg {
            ResourceKind::Svg
        } else {
            ResourceKind::Image
        },
        asset_key.identity.clone(),
        asset_key.version.clone(),
        asset_key.pixel_width,
        asset_key.pixel_height,
    )
}

/// 与块渲染器保持相同的稳定 128-bit FNV-1a 哈希顺序；键不一致会让渲染器绕开调度器另起任务。
fn preview_key(source: &str, parameters: impl std::hash::Hash) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = crate::render::StableHasher::new();
    source.hash(&mut hasher);
    parameters.hash(&mut hasher);
    hasher.finish()
}

/// 与 `blocks/render/math.rs` 相同的可见源选择：IME/二维会话只影响预览，不写正文。
fn math_raw_for_block(block: &Block) -> String {
    let ime_preview = block.math_ime_preview_session();
    let visible_session = ime_preview.as_ref().or_else(|| {
        block
            .math_state()
            .and_then(|math| math.edit_session.as_ref())
    });
    visible_session
        .map(crate::math_edit::MathEditSession::visual_preview_raw)
        .unwrap_or_else(|| block.current_math_raw())
}

/// Mermaid 唯一真值是围栏原文；缺失时回退到可见文本以保持旧块可预览。
fn mermaid_raw_for_block(block: &Block) -> String {
    block
        .record
        .raw_fallback
        .as_deref()
        .unwrap_or_else(|| block.display_text())
        .to_string()
}

/// 半开相交判断：块边界恰好贴住视口边缘时仍算可见，避免滚动边缘闪烁。
impl AssetSyncState {
    /// 记录改变的目标实体；同一帧只保留一次，避免同一个块重复重测。
    fn record_remeasure(&mut self, entity_id: gpui::EntityId) {
        if !self.pending_remeasure.contains(&entity_id) {
            self.pending_remeasure.push(entity_id);
        }
    }

    /// 视图安全结束调度账本借用后取出本帧需要重测的目标实体。
    fn take_pending_remeasure(&mut self) -> Vec<gpui::EntityId> {
        std::mem::take(&mut self.pending_remeasure)
    }

    /// Source 等不渲染 Block 的模式挂起任务与缓存；令牌取消避免迟到结果写回隐藏视图。
    pub(crate) fn suspend(&mut self, manager: &SharedRenderAssetManager) {
        let tasks = std::mem::take(&mut self.tasks);
        for (_, entry) in tasks {
            if let (Some(asset_key), Some(asset_token)) = (entry.asset_key, entry.asset_token) {
                manager.cancel(&asset_key, asset_token);
            }
        }
        self.targets.clear();
        self.cached_renders.clear();
        self.local_meta_cache.clear();
        self.scheduler.clear();
        self.pending_remeasure.clear();
    }

    /// 复用 TTL 内的规范化路径与文件版本，消除每帧 UI 线程 `canonicalize` + `metadata` 抖动。
    /// 显式重试时跳过缓存并立即刷新，保证断图重试能立刻观测到最新文件状态。
    pub(super) fn resolve_local_asset_meta(
        &mut self,
        path: &Path,
        force_refresh: bool,
    ) -> (PathBuf, String) {
        let now = Instant::now();
        if !force_refresh
            && let Some(cached) = self.local_meta_cache.get(path)
            && now.duration_since(cached.checked_at) < LOCAL_ASSET_META_TTL
        {
            return (cached.canonical.clone(), cached.version.clone());
        }
        let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let version = local_asset_version(&canonical);
        if self.local_meta_cache.len() >= LOCAL_ASSET_META_MAX_ENTRIES
            && !self.local_meta_cache.contains_key(path)
        {
            self.local_meta_cache
                .retain(|_, entry| now.duration_since(entry.checked_at) < LOCAL_ASSET_META_TTL);
            if self.local_meta_cache.len() >= LOCAL_ASSET_META_MAX_ENTRIES {
                self.local_meta_cache.clear();
            }
        }
        self.local_meta_cache.insert(
            path.to_path_buf(),
            CachedLocalAssetMeta {
                canonical: canonical.clone(),
                version: version.clone(),
                checked_at: now,
            },
        );
        (canonical, version)
    }

    /// 所有调度时间只来自本视图单调时钟，避免系统时间回拨影响超时判断。
    fn now_ms(&mut self) -> u64 {
        let started = *self.started_at.get_or_insert_with(Instant::now);
        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// 后台回调使用最近一次同步确定的管理器；未同步时退回视图自有管理器。
    fn manager_or(&self, fallback: &SharedRenderAssetManager) -> SharedRenderAssetManager {
        self.manager.clone().unwrap_or_else(|| fallback.clone())
    }

    /// 视图销毁时释放任务句柄、调度账本与共享管理器中的文档缓存，避免反复开关累积。
    pub(crate) fn shutdown(&mut self, fallback: &SharedRenderAssetManager, scope_id: u64) {
        self.tasks.clear();
        self.targets.clear();
        self.cached_renders.clear();
        self.local_meta_cache.clear();
        self.scheduler.clear();
        let prefix = format!("doc/{scope_id}/");
        if let Some(manager) = self.manager.as_ref() {
            manager.close_document(&prefix);
        }
        fallback.close_document(&prefix);
    }

    /// 只移除匹配代次的任务句柄；旧任务迟到回调不能误删同键的新任务。
    fn remove_task(
        &mut self,
        key: &ResourceKey,
        token: Option<ResourceTaskToken>,
    ) -> Option<AssetTaskEntry> {
        let matches = match (self.tasks.get(key), token) {
            (Some(entry), Some(token)) => entry.token == token,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if matches {
            self.tasks.remove(key)
        } else {
            None
        }
    }

    /// 区分“调度账本 Ready”和“payload 仍在”：共享管理器或本视图缓存可能先淘汰。
    fn cached_payload_available(
        &self,
        slot: &AssetTargetSlot,
        key: &ResourceKey,
        manager: &SharedRenderAssetManager,
    ) -> bool {
        match slot {
            AssetTargetSlot::Image { asset_key, .. } => {
                matches!(manager.state(asset_key), AssetState::Ready(_))
            }
            AssetTargetSlot::Math { .. }
            | AssetTargetSlot::Mermaid { .. }
            | AssetTargetSlot::Code { .. } => self.cached_renders.contains_key(key),
        }
    }

    /// 绑定一帧需求并把状态投影回目标块；若共享管理器已淘汰该 payload，
    /// 立即静默撤销调度缓存并重新排队，而不是让目标永久停在 Ready 占位。
    fn bind_prepared(
        &mut self,
        prepared: PreparedDemand,
        manager: &SharedRenderAssetManager,
        now_ms: u64,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let key = prepared.demand.key.clone();
        let target = prepared.demand.target;
        let mut outcome = self.scheduler.bind_demand(prepared.demand.clone(), now_ms);
        if matches!(&outcome, DemandOutcome::Cached { .. })
            && !self.cached_payload_available(&prepared.slot, &key, manager)
        {
            self.scheduler.invalidate_cached_key(&key);
            outcome = self.scheduler.bind_demand(prepared.demand, now_ms);
        }
        let changed = apply_outcome_to_entity(
            &prepared.entity,
            &prepared.slot,
            &key,
            &outcome,
            manager,
            &self.cached_renders,
            cx,
        );
        self.targets.insert(
            target,
            AssetTargetBinding {
                entity: prepared.entity.clone(),
                key,
                slot: prepared.slot,
            },
        );
        if changed {
            self.record_remeasure(prepared.entity.entity_id());
        }
        changed
    }
}

mod tasks;
use tasks::*;
mod lifecycle;
