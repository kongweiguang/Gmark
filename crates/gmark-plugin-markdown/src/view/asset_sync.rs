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

/// 单次视图同步持有的调度/缓存状态；关闭视图时随 `MarkdownView` 一起释放。
#[derive(Default)]
pub(crate) struct AssetSyncState {
    scheduler: ResourceScheduler,
    manager: Option<SharedRenderAssetManager>,
    targets: HashMap<ResourceTargetId, AssetTargetBinding>,
    tasks: HashMap<ResourceKey, AssetTaskEntry>,
    cached_renders: HashMap<ResourceKey, CachedRenderValue>,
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

/// 与块渲染器保持相同的 DefaultHasher 参数顺序；键不一致会让渲染器绕开调度器另起任务。
fn preview_key(source: &str, parameters: impl std::hash::Hash) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    parameters.hash(&mut hasher);
    hasher.finish()
}

/// 与 `blocks/render/math.rs` 相同的可见源选择：IME/二维会话只影响预览，不写正文。
fn math_raw_for_block(block: &Block) -> String {
    let ime_preview = block.math_ime_preview_session();
    let visible_session = ime_preview.as_ref().or(block.math_edit_session.as_ref());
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
        self.scheduler.clear();
        self.pending_remeasure.clear();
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

    /// 为调度器放行的任务创建后台工作；只读取当前已绑定的块，不复制整树。
    fn start_scheduled_tasks(
        &mut self,
        theme: &Theme,
        viewport_width: f32,
        manager: &SharedRenderAssetManager,
        now_ms: u64,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let scheduled = self.scheduler.start_ready(now_ms);
        let mut changed = false;
        for task in scheduled {
            let Some(binding) = self
                .targets
                .values()
                .find(|binding| binding.key == task.key)
                .cloned()
            else {
                let _ = self.scheduler.fail(
                    &task.key,
                    task.token,
                    "resource target vanished before start",
                    now_ms,
                );
                continue;
            };
            let task_key = task.key.clone();
            let token = task.token;
            let entity = binding.entity.clone();
            match binding.slot {
                AssetTargetSlot::Image {
                    target,
                    asset_key,
                    canonical,
                    is_svg,
                    pixel_width,
                    pixel_height,
                } => {
                    let asset_token = manager.begin_load(asset_key.clone());
                    // 启动真实任务后同步一次管理器 Loading 状态，保留 last-good 画面。
                    let loading_state = manager.state(&asset_key);
                    let task_entity = binding.entity.entity_id();
                    let task_changed = entity.update(cx, |block, cx| {
                        let changed = bind_block_asset_state(
                            block,
                            &target,
                            asset_key.clone(),
                            loading_state,
                        );
                        if changed {
                            cx.notify();
                        }
                        changed
                    });
                    if task_changed {
                        self.record_remeasure(task_entity);
                    }
                    changed |= task_changed;
                    let task_handle = cx.spawn(
                        async move |this: WeakEntity<MarkdownView>, cx: &mut gpui::AsyncApp| {
                            let result = cx
                                .background_executor()
                                .spawn(async move {
                                    if is_svg {
                                        decode_local_svg(&canonical, (pixel_width, pixel_height))
                                    } else {
                                        decode_local_image(&canonical, (pixel_width, pixel_height))
                                    }
                                })
                                .await
                                .map(ResourcePayload::Image)
                                .map_err(|error| error.to_string());
                            let _ = this.update(cx, |view, cx| {
                                view.finish_resource_task(task_key, token, result, cx);
                            });
                        },
                    );
                    self.tasks.insert(
                        task.key,
                        AssetTaskEntry {
                            _task: task_handle,
                            token,
                            asset_token: Some(asset_token),
                            asset_key: Some(asset_key),
                        },
                    );
                }
                AssetTargetSlot::Math { .. } => {
                    let (source, text_color, font_size) = {
                        let block = entity.read(cx);
                        (
                            math_raw_for_block(block),
                            theme.colors.text_default,
                            display_math_font_size_scaled(
                                theme.markdown_style.typography.text_size,
                                theme.markdown_style.blocks.math_font_scale,
                            ),
                        )
                    };
                    let task_handle = cx.spawn(
                        async move |this: WeakEntity<MarkdownView>, cx: &mut gpui::AsyncApp| {
                            cx.background_executor()
                                .timer(Duration::from_millis(32))
                                .await;
                            let result = cx
                                .background_spawn(async move {
                                    parse_display_math_source(&source)
                                        .ok_or_else(|| "invalid display math source".to_owned())
                                        .and_then(|parsed| {
                                            render_display_math_svg(&parsed, text_color, font_size)
                                                .map_err(|error| error.to_string())
                                        })
                                        .map(ResourcePayload::Math)
                                })
                                .await;
                            let _ = this.update(cx, |view, cx| {
                                view.finish_resource_task(task_key, token, result, cx);
                            });
                        },
                    );
                    self.tasks.insert(
                        task.key,
                        AssetTaskEntry {
                            _task: task_handle,
                            token,
                            asset_token: None,
                            asset_key: None,
                        },
                    );
                }
                AssetTargetSlot::Mermaid { .. } => {
                    let (source, quantized_width, palette) = {
                        let block = entity.read(cx);
                        let available_width =
                            crate::blocks::render::mermaid_preview_available_width(
                                block,
                                viewport_width,
                                &theme.dimensions,
                            );
                        (
                            mermaid_raw_for_block(block),
                            quantize_mermaid_display_width(available_width.max(1.0)),
                            MermaidThemePalette::from_theme(theme),
                        )
                    };
                    let task_handle = cx.spawn(
                        async move |this: WeakEntity<MarkdownView>, cx: &mut gpui::AsyncApp| {
                            cx.background_executor()
                                .timer(Duration::from_millis(250))
                                .await;
                            let result = cx
                                .background_spawn(async move {
                                    parse_mermaid_fence_source(&source)
                                        .ok_or_else(|| "invalid Mermaid fence source".to_owned())
                                        .and_then(|parsed| {
                                            render_mermaid_svg_for_display_with_palette(
                                                &parsed,
                                                quantized_width,
                                                viewport_width,
                                                palette,
                                            )
                                            .map_err(|error| error.to_string())
                                        })
                                        .map(ResourcePayload::Mermaid)
                                })
                                .await;
                            let _ = this.update(cx, |view, cx| {
                                view.finish_resource_task(task_key, token, result, cx);
                            });
                        },
                    );
                    self.tasks.insert(
                        task.key,
                        AssetTaskEntry {
                            _task: task_handle,
                            token,
                            asset_token: None,
                            asset_key: None,
                        },
                    );
                }
                AssetTargetSlot::Code { fingerprint } => {
                    let source = entity.read(cx).code_highlight_source();
                    let language = fingerprint.language.clone();
                    let task_handle = cx.spawn(
                        async move |this: WeakEntity<MarkdownView>, cx: &mut gpui::AsyncApp| {
                            let result = cx
                                .background_spawn(async move {
                                    Ok::<ResourcePayload, String>(ResourcePayload::Code(
                                        highlight_code_block(language.as_deref(), &source),
                                    ))
                                })
                                .await;
                            let _ = this.update(cx, |view, cx| {
                                view.finish_resource_task(task_key, token, result, cx);
                            });
                        },
                    );
                    self.tasks.insert(
                        task.key,
                        AssetTaskEntry {
                            _task: task_handle,
                            token,
                            asset_token: None,
                            asset_key: None,
                        },
                    );
                }
            }
        }
        changed
    }

    /// 统一消费调度事件并只在真正改变块状态时返回 `true`，减少无关重绘。
    fn drain_and_apply_events(
        &mut self,
        manager: &SharedRenderAssetManager,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let events = self.scheduler.drain_events();
        self.apply_events(events, manager, cx)
    }

    /// 事件先按资源键清理任务/payload，再按反向索引目标逐块回写；不扫描整棵树。
    fn apply_events(
        &mut self,
        events: Vec<ResourceEvent>,
        manager: &SharedRenderAssetManager,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let mut changed = false;
        for event in events {
            self.cleanup_event(&event, manager);
            let cached = self.cached_renders.get(&event.key).cloned();
            let bindings: Vec<AssetTargetBinding> = event
                .targets
                .iter()
                .filter_map(|target| {
                    self.targets
                        .get(target)
                        .filter(|binding| binding.key == event.key)
                        .cloned()
                })
                .collect();
            for binding in bindings {
                let binding_changed = match event.kind {
                    ResourceEventKind::Completed => {
                        apply_completed_to_entity(&binding, manager, cached.as_ref(), cx)
                    }
                    ResourceEventKind::Evicted => clear_target_state(&binding, cx),
                    ResourceEventKind::Failed
                    | ResourceEventKind::Cancelled
                    | ResourceEventKind::TimedOut => apply_failure_to_entity(
                        &binding,
                        event.error.as_deref().unwrap_or("resource task failed"),
                        manager,
                        cx,
                    ),
                };
                if binding_changed {
                    self.record_remeasure(binding.entity.entity_id());
                    changed = true;
                }
            }
        }
        changed
    }

    /// 取消/超时/淘汰都必须释放任务句柄与缓存引用；失败保留管理器 last-good 供视觉回退。
    fn cleanup_event(&mut self, event: &ResourceEvent, manager: &SharedRenderAssetManager) {
        match event.kind {
            ResourceEventKind::Evicted => {
                if matches!(event.key.kind, ResourceKind::Image | ResourceKind::Svg) {
                    manager.remove(&asset_key_from_resource(&event.key));
                }
                self.cached_renders.remove(&event.key);
                let _ = self.remove_task(&event.key, None);
            }
            ResourceEventKind::Cancelled => {
                if let Some(entry) = self.remove_task(&event.key, None)
                    && let (Some(asset_key), Some(asset_token)) =
                        (entry.asset_key, entry.asset_token)
                {
                    manager.cancel(&asset_key, asset_token);
                }
                self.cached_renders.remove(&event.key);
            }
            ResourceEventKind::TimedOut => {
                if let Some(entry) = self.remove_task(&event.key, None)
                    && let (Some(asset_key), Some(asset_token)) =
                        (entry.asset_key, entry.asset_token)
                {
                    let _ = manager.fail(
                        &asset_key,
                        asset_token,
                        event
                            .error
                            .clone()
                            .unwrap_or_else(|| "resource task timed out".to_owned()),
                    );
                }
                self.cached_renders.remove(&event.key);
            }
            ResourceEventKind::Failed => {
                let _ = self.remove_task(&event.key, None);
                self.cached_renders.remove(&event.key);
            }
            ResourceEventKind::Completed => {}
        }
    }
}

/// 把绑定结果投影到目标块；只返回是否真实改变，避免每帧无意义重绘。
fn apply_outcome_to_entity(
    entity: &gpui::Entity<Block>,
    slot: &AssetTargetSlot,
    key: &ResourceKey,
    outcome: &DemandOutcome,
    manager: &SharedRenderAssetManager,
    cached: &HashMap<ResourceKey, CachedRenderValue>,
    cx: &mut Context<MarkdownView>,
) -> bool {
    match slot {
        AssetTargetSlot::Image {
            target, asset_key, ..
        } => {
            let next_state = match outcome {
                DemandOutcome::Cached { .. } => manager.state(asset_key),
                DemandOutcome::Loading { .. } => {
                    // 运行中的任务使用管理器里的真实代次，避免每帧用 generation 0
                    // 覆盖同一 Loading 状态而触发无意义重绘。
                    let current = manager.state(asset_key);
                    if matches!(&current, AssetState::Loading { .. }) {
                        current
                    } else {
                        AssetState::Loading {
                            generation: 0,
                            last_good: current.last_good().cloned(),
                        }
                    }
                }
                DemandOutcome::Queued { .. } => {
                    let last_good = manager.state(asset_key).last_good().cloned();
                    AssetState::Loading {
                        generation: 0,
                        last_good,
                    }
                }
                DemandOutcome::Failed { error } => AssetState::Failed {
                    generation: 0,
                    error: error.clone(),
                    last_good: manager.state(asset_key).last_good().cloned(),
                },
                DemandOutcome::Blocked { reason } => AssetState::Failed {
                    generation: 0,
                    error: (*reason).to_owned(),
                    last_good: manager.state(asset_key).last_good().cloned(),
                },
            };
            entity.update(cx, |block, cx| {
                let changed = bind_block_asset_state(block, target, asset_key.clone(), next_state);
                if changed {
                    cx.notify();
                }
                changed
            })
        }
        AssetTargetSlot::Math { preview_key } => {
            let cached_render = match outcome {
                DemandOutcome::Cached { .. } => match cached.get(key) {
                    Some(CachedRenderValue::Math(rendered)) => Some(rendered.clone()),
                    _ => None,
                },
                _ => None,
            };
            let error = match outcome {
                DemandOutcome::Failed { error } => Some(error.clone()),
                DemandOutcome::Blocked { reason } => Some((*reason).to_owned()),
                _ => None,
            };
            entity.update(cx, |block, cx| {
                let mut changed = false;
                if block.math_preview_key != Some(*preview_key) {
                    block.math_preview_key = Some(*preview_key);
                    changed = true;
                }
                if let Some(rendered) = cached_render
                    && block.last_successful_math_render.as_ref() != Some(&rendered)
                {
                    block.last_successful_math_render = Some(rendered);
                    changed = true;
                }
                if block.math_render_error != error {
                    block.math_render_error = error;
                    changed = true;
                }
                if block.math_preview_task.is_some() {
                    block.math_preview_task = None;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
                changed
            })
        }
        AssetTargetSlot::Mermaid { preview_key } => {
            let cached_render = match outcome {
                DemandOutcome::Cached { .. } => match cached.get(key) {
                    Some(CachedRenderValue::Mermaid(rendered)) => Some(rendered.clone()),
                    _ => None,
                },
                _ => None,
            };
            let error = match outcome {
                DemandOutcome::Failed { error } => Some(error.clone()),
                DemandOutcome::Blocked { reason } => Some((*reason).to_owned()),
                _ => None,
            };
            let successful_key =
                matches!(outcome, DemandOutcome::Cached { .. }).then_some(*preview_key);
            entity.update(cx, |block, cx| {
                let mut changed = false;
                if block.mermaid_preview_key != Some(*preview_key) {
                    block.mermaid_preview_key = Some(*preview_key);
                    changed = true;
                }
                if let Some(rendered) = cached_render
                    && block.last_successful_mermaid_render.as_ref() != Some(&rendered)
                {
                    block.last_successful_mermaid_render = Some(rendered);
                    changed = true;
                }
                if block.mermaid_successful_preview_key != successful_key {
                    block.mermaid_successful_preview_key = successful_key;
                    changed = true;
                }
                if block.mermaid_render_error != error {
                    block.mermaid_render_error = error;
                    changed = true;
                }
                if block.mermaid_preview_task.is_some() {
                    block.mermaid_preview_task = None;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
                changed
            })
        }
        AssetTargetSlot::Code { fingerprint } => entity.update(cx, |block, cx| {
            let changed = match outcome {
                DemandOutcome::Cached { .. } => match cached.get(key) {
                    Some(CachedRenderValue::Code(result)) => {
                        block.apply_scheduled_code_highlight(fingerprint, result.clone())
                    }
                    _ => false,
                },
                DemandOutcome::Failed { .. } | DemandOutcome::Blocked { .. } => {
                    block.clear_scheduled_code_highlight(fingerprint)
                }
                DemandOutcome::Loading { .. } | DemandOutcome::Queued { .. } => false,
            };
            if changed {
                cx.notify();
            }
            changed
        }),
    }
}

/// 成功事件只按目标绑定的键守卫回写；图片用 setter 防止迟到结果覆盖已改图块。
fn apply_completed_to_entity(
    binding: &AssetTargetBinding,
    manager: &SharedRenderAssetManager,
    cached: Option<&CachedRenderValue>,
    cx: &mut Context<MarkdownView>,
) -> bool {
    if let AssetTargetSlot::Image {
        target, asset_key, ..
    } = &binding.slot
    {
        let state = manager.state(asset_key);
        return binding.entity.update(cx, |block, cx| {
            let changed = apply_event_asset_state(block, target, asset_key, state);
            if changed {
                cx.notify();
            }
            changed
        });
    }
    match (&binding.slot, cached) {
        (AssetTargetSlot::Math { .. }, Some(CachedRenderValue::Math(_)))
        | (AssetTargetSlot::Mermaid { .. }, Some(CachedRenderValue::Mermaid(_)))
        | (AssetTargetSlot::Code { .. }, Some(CachedRenderValue::Code(_))) => {
            let cached_map = cached.map(|value| {
                let mut map = HashMap::new();
                map.insert(binding.key.clone(), value.clone());
                map
            });
            cached_map.is_some_and(|map| {
                apply_outcome_to_entity(
                    &binding.entity,
                    &binding.slot,
                    &binding.key,
                    &DemandOutcome::Cached { bytes: 0 },
                    manager,
                    &map,
                    cx,
                )
            })
        }
        _ => apply_outcome_to_entity(
            &binding.entity,
            &binding.slot,
            &binding.key,
            &DemandOutcome::Cached { bytes: 0 },
            manager,
            &HashMap::new(),
            cx,
        ),
    }
}

/// 失败/取消/超时统一结束占位；图片保留 last-good，公式与图表显示可重试错误。
fn apply_failure_to_entity(
    binding: &AssetTargetBinding,
    error: &str,
    manager: &SharedRenderAssetManager,
    cx: &mut Context<MarkdownView>,
) -> bool {
    if let AssetTargetSlot::Image {
        target, asset_key, ..
    } = &binding.slot
    {
        let state = AssetState::Failed {
            generation: 0,
            error: error.to_owned(),
            last_good: manager.state(asset_key).last_good().cloned(),
        };
        return binding.entity.update(cx, |block, cx| {
            let changed = apply_event_asset_state(block, target, asset_key, state);
            if changed {
                cx.notify();
            }
            changed
        });
    }
    apply_outcome_to_entity(
        &binding.entity,
        &binding.slot,
        &binding.key,
        &DemandOutcome::Failed {
            error: error.to_owned(),
        },
        manager,
        &HashMap::new(),
        cx,
    )
}

/// 离屏/淘汰时清空目标持有的 payload 句柄，真正释放解码或 SVG 字符串内存。
fn clear_target_state(binding: &AssetTargetBinding, cx: &mut Context<MarkdownView>) -> bool {
    match &binding.slot {
        AssetTargetSlot::Image {
            target, asset_key, ..
        } => binding.entity.update(cx, |block, cx| {
            let changed = apply_event_asset_state(block, target, asset_key, AssetState::Idle);
            if changed {
                cx.notify();
            }
            changed
        }),
        AssetTargetSlot::Math { preview_key } => binding.entity.update(cx, |block, cx| {
            let changed = block.math_preview_key == Some(*preview_key)
                && (block.last_successful_math_render.is_some()
                    || block.math_render_error.is_some());
            // 保留当前键而只释放渲染结果：离屏块仍可能被基础渲染树挂载，
            // 键为空会把生成任务重新推回 Block 内部，绕过统一调度。
            block.math_preview_key = Some(*preview_key);
            block.last_successful_math_render = None;
            block.math_render_error = None;
            block.math_preview_task = None;
            if changed {
                cx.notify();
            }
            changed
        }),
        AssetTargetSlot::Mermaid { preview_key } => binding.entity.update(cx, |block, cx| {
            let changed = block.mermaid_preview_key == Some(*preview_key)
                && (block.last_successful_mermaid_render.is_some()
                    || block.mermaid_render_error.is_some());
            // 同上：离屏释放只清 payload，保留预览键以抑制 Block 内部重复 spawn。
            block.mermaid_preview_key = Some(*preview_key);
            block.mermaid_successful_preview_key = None;
            block.last_successful_mermaid_render = None;
            block.mermaid_render_error = None;
            block.mermaid_preview_task = None;
            if changed {
                cx.notify();
            }
            changed
        }),
        AssetTargetSlot::Code { fingerprint } => binding.entity.update(cx, |block, cx| {
            let changed = block.clear_scheduled_code_highlight(fingerprint);
            if changed {
                cx.notify();
            }
            changed
        }),
    }
}

impl MarkdownView {
    /// 只为 H 已物化/保活视口块与可见表格切片单元格发现资源需求，按计划行顺序排队，
    /// 并把完成结果只回写到反向索引中的实际目标；不扫描整棵树或回写整树。
    pub(super) fn sync_render_asset_lifecycle(&mut self, window: &Window, cx: &mut Context<Self>) {
        let theme = cx.global::<ThemeManager>().current_arc();
        let scale_factor = window.scale_factor();
        // 与 `render_mermaid_workbench` 使用同一窗口视口宽度：右侧渲染列在 Split 下
        // 宽度不同于窗格，若调度与渲染各算一套键会每帧互相覆盖并重复起任务。
        let viewport_width = f32::from(window.viewport_size().width.max(gpui::px(1.0)));
        let manager = cx
            .try_global::<SharedRenderAssetManager>()
            .cloned()
            .unwrap_or_else(|| self.render_assets.clone());
        let scope = resource_scope_for_view(self);
        let scope_id = scope.editor_scope;

        let now_ms = self.asset_sync_state.now_ms();
        self.asset_sync_state.manager = Some(manager.clone());
        if self.asset_sync_state.scheduler.activate_scope(scope) {
            let changed = self.asset_sync_state.drain_and_apply_events(&manager, cx);
            self.asset_sync_state.targets.clear();
            self.asset_sync_state.tasks.clear();
            self.asset_sync_state.cached_renders.clear();
            manager.close_document(&format!("doc/{scope_id}/"));
            if changed {
                cx.notify();
            }
        }
        self.asset_sync_state.scheduler.begin_frame();
        self.asset_sync_state.scheduler.expire_timeouts(now_ms);

        // 先收集需求，再统一绑定调度器；仅遍历 H 视口实际物化/保活的块与可见表格切片单元格，
        // 不再扫描完整树或回写整树。
        let mut prepared = Vec::new();
        let mut logical_row = 0usize;
        let mut visible_rank = 0u32;
        let materialized_entities = self.rendered_asset_entities(cx);
        for entity in materialized_entities {
            let visible_order = {
                let order = visible_rank;
                visible_rank = visible_rank.saturating_add(1);
                Some(order)
            };
            let row = logical_row;
            logical_row = logical_row.saturating_add(1);
            collect_block_demands(
                &mut prepared,
                &entity,
                row,
                visible_order,
                scope_id,
                &theme,
                scale_factor,
                viewport_width,
                window,
                cx,
            );
        }

        let mut changed = false;
        for prepared in prepared {
            changed |= self
                .asset_sync_state
                .bind_prepared(prepared, &manager, now_ms, cx);
        }

        changed |= self.asset_sync_state.start_scheduled_tasks(
            &theme,
            viewport_width,
            &manager,
            now_ms,
            cx,
        );

        let removed = self.asset_sync_state.scheduler.finish_frame(now_ms);
        for target in removed {
            if let Some(binding) = self.asset_sync_state.targets.remove(&target) {
                let changed_target = clear_target_state(&binding, cx);
                if changed_target {
                    self.asset_sync_state
                        .record_remeasure(binding.entity.entity_id());
                }
                changed |= changed_target;
            }
        }
        self.asset_sync_state.scheduler.release_offscreen(now_ms);
        changed |= self.asset_sync_state.drain_and_apply_events(&manager, cx);
        let remeasure = self.asset_sync_state.take_pending_remeasure();
        for entity_id in remeasure {
            self.invalidate_layout_block_entity(entity_id, cx);
            self.remeasure_rendered_entity(entity_id, cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// 进入 Source 等不渲染 Block 的模式时挂起后台资源任务与视图缓存。
    pub(super) fn suspend_render_assets(&mut self, cx: &mut Context<Self>) {
        if self.asset_sync_state.tasks.is_empty()
            && self.asset_sync_state.targets.is_empty()
            && self.asset_sync_state.scheduler.entry_count() == 0
        {
            return;
        }
        let manager = self
            .asset_sync_state
            .manager
            .clone()
            .unwrap_or_else(|| self.render_assets.clone());
        self.asset_sync_state.suspend(&manager);
        cx.notify();
    }

    /// 后台任务完成入口：按令牌/版本写入调度缓存，再只回写反向索引命中的目标。
    fn finish_resource_task(
        &mut self,
        key: ResourceKey,
        token: ResourceTaskToken,
        result: Result<ResourcePayload, String>,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.asset_sync_state.now_ms();
        let manager = self.asset_sync_state.manager_or(&self.render_assets);
        let task_entry = self.asset_sync_state.remove_task(&key, Some(token));
        let (asset_key, asset_token) = task_entry
            .map(|entry| (entry.asset_key, entry.asset_token))
            .unwrap_or((None, None));

        match result {
            Ok(payload) => match payload {
                ResourcePayload::Image(value) => {
                    let bytes = value.resident_bytes;
                    if self
                        .asset_sync_state
                        .scheduler
                        .complete(&key, token, &key.version, bytes, now_ms)
                        .is_ok()
                        && let (Some(asset_key), Some(asset_token)) = (asset_key, asset_token)
                    {
                        let _ = manager.complete(&asset_key, asset_token, value);
                    }
                }
                ResourcePayload::Math(rendered) => {
                    let bytes = rendered.svg.len() + rendered.path.to_string_lossy().len() + 128;
                    if self
                        .asset_sync_state
                        .scheduler
                        .complete(&key, token, &key.version, bytes, now_ms)
                        .is_ok()
                    {
                        self.asset_sync_state
                            .cached_renders
                            .insert(key.clone(), CachedRenderValue::Math(rendered));
                    }
                }
                ResourcePayload::Mermaid(rendered) => {
                    let bytes = rendered.svg.len() + rendered.path.to_string_lossy().len() + 128;
                    if self
                        .asset_sync_state
                        .scheduler
                        .complete(&key, token, &key.version, bytes, now_ms)
                        .is_ok()
                    {
                        self.asset_sync_state
                            .cached_renders
                            .insert(key.clone(), CachedRenderValue::Mermaid(rendered));
                    }
                }
                ResourcePayload::Code(result) => {
                    let cached = CachedRenderValue::Code(result);
                    let bytes = cached.estimated_bytes();
                    if self
                        .asset_sync_state
                        .scheduler
                        .complete(&key, token, &key.version, bytes, now_ms)
                        .is_ok()
                    {
                        self.asset_sync_state
                            .cached_renders
                            .insert(key.clone(), cached);
                    }
                }
            },
            Err(error) => {
                if let (Some(asset_key), Some(asset_token)) = (asset_key, asset_token) {
                    let _ = manager.fail(&asset_key, asset_token, error.clone());
                }
                let _ = self
                    .asset_sync_state
                    .scheduler
                    .fail(&key, token, error, now_ms);
            }
        }

        let changed = self.asset_sync_state.drain_and_apply_events(&manager, cx);
        let remeasure = self.asset_sync_state.take_pending_remeasure();
        for entity_id in remeasure {
            self.invalidate_layout_block_entity(entity_id, cx);
            self.remeasure_rendered_entity(entity_id, cx);
        }
        if changed {
            cx.notify();
        }
    }
}

/// 为一个块及其图片槽位、公式、Mermaid、代码高亮生成需求；不在此处修改块状态。
/// 参数覆盖视图作用域、视口排序、主题与窗口环境，保留集中收集避免逐类分支重复遍历。
#[allow(clippy::too_many_arguments)]
fn collect_block_demands(
    prepared: &mut Vec<PreparedDemand>,
    entity: &gpui::Entity<Block>,
    row: usize,
    visible_order: Option<u32>,
    scope_id: u64,
    theme: &Theme,
    scale_factor: f32,
    viewport_width: f32,
    window: &Window,
    cx: &mut Context<MarkdownView>,
) {
    let (retry_pending, image_requests, math_demand, mermaid_demand, code_demand) = {
        let block = entity.read(cx);
        let kind = block.kind();
        let requests = collect_image_requests(block, scale_factor, theme);
        let math_demand = (kind == BlockKind::MathBlock && !block.focus_handle.is_focused(window))
            .then(|| math_request(block, theme));
        let mermaid_demand = (kind == BlockKind::MermaidBlock
            && (block.is_read_only() || block.mermaid_view_mode() != MermaidViewMode::Source))
            .then(|| mermaid_request(block, theme, viewport_width));
        let code_demand = (kind.is_code_block())
            .then(|| block.code_highlight_fingerprint().cloned())
            .flatten()
            .map(|fingerprint| code_request(&fingerprint));
        (
            block.has_pending_image_retry(),
            requests,
            math_demand,
            mermaid_demand,
            code_demand,
        )
    };
    let (retry_all, retry_targets) = if retry_pending {
        entity.update(cx, |block, _| {
            (
                block.take_image_retry_request(),
                block.take_image_retry_targets(),
            )
        })
    } else {
        (false, Vec::new())
    };
    if image_requests.is_empty()
        && math_demand.is_none()
        && mermaid_demand.is_none()
        && code_demand.is_none()
    {
        return;
    }

    for request in image_requests {
        let retry = retry_all
            || retry_targets
                .iter()
                .any(|target| request.target.matches_retry_target(target));
        let resource = request.into_demand(entity.read(cx), scope_id, row, visible_order, retry);
        prepared.push(PreparedDemand {
            entity: entity.clone(),
            demand: resource.0,
            slot: resource.1,
        });
    }
    if let Some((key, preview_key)) = math_demand {
        let target = block_target_id(entity.read(cx), SLOT_MATH);
        prepared.push(PreparedDemand {
            entity: entity.clone(),
            demand: ResourceDemand {
                key,
                target,
                access: ResourceAccess::InlineMemory,
                row,
                visible_order,
                retry: false,
            },
            slot: AssetTargetSlot::Math { preview_key },
        });
    }
    if let Some((key, preview_key)) = mermaid_demand {
        let target = block_target_id(entity.read(cx), SLOT_MERMAID);
        prepared.push(PreparedDemand {
            entity: entity.clone(),
            demand: ResourceDemand {
                key,
                target,
                access: ResourceAccess::InlineMemory,
                row,
                visible_order,
                retry: false,
            },
            slot: AssetTargetSlot::Mermaid { preview_key },
        });
    }
    if let Some((key, fingerprint)) = code_demand {
        let target = block_target_id(entity.read(cx), SLOT_CODE_HIGHLIGHT);
        prepared.push(PreparedDemand {
            entity: entity.clone(),
            demand: ResourceDemand {
                key,
                target,
                access: ResourceAccess::InlineMemory,
                row,
                visible_order,
                retry: false,
            },
            slot: AssetTargetSlot::Code { fingerprint },
        });
    }
}

struct ImageDemandRequest {
    target: BlockImageAssetTarget,
    path: PathBuf,
    slot: u64,
    pixel_width: u32,
    pixel_height: u32,
}

impl ImageDemandRequest {
    /// 从路径元数据和目标像素桶生成去重键；块内槽位只用于反向索引回写。
    fn into_demand(
        self,
        block: &Block,
        scope_id: u64,
        row: usize,
        visible_order: Option<u32>,
        retry: bool,
    ) -> (ResourceDemand, AssetTargetSlot) {
        let canonical = dunce::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let version = local_asset_version(&canonical);
        let pixel_width = self.pixel_width;
        let pixel_height = self.pixel_height;
        let target_suffix = match &self.target {
            BlockImageAssetTarget::Standalone => String::new(),
            BlockImageAssetTarget::HtmlNode(node_id) => format!("#html-node-{}", node_id.0),
            BlockImageAssetTarget::InlineImage(_) => INLINE_IMAGE_ASSET_SUFFIX.to_owned(),
        };
        let asset_key = image_asset_key(
            scope_id,
            &canonical,
            &target_suffix,
            &version,
            pixel_width,
            pixel_height,
        );
        let is_svg = is_svg_path(&canonical);
        let key = image_resource_key(&asset_key, is_svg);
        let target = block_target_id(block, self.slot);
        (
            ResourceDemand {
                key,
                target,
                access: ResourceAccess::LocalFile,
                row,
                visible_order,
                retry,
            },
            AssetTargetSlot::Image {
                target: self.target,
                asset_key,
                canonical,
                is_svg,
                pixel_width,
                pixel_height,
            },
        )
    }
}

/// 收集独立图、安全 HTML 图与行内图；远程 URL 不进入本地调度，沿用原加载器权限。
fn collect_image_requests(
    block: &Block,
    scale_factor: f32,
    theme: &Theme,
) -> Vec<ImageDemandRequest> {
    let mut requests = Vec::new();
    let inline_pixels = target_pixel_size(
        INLINE_IMAGE_DECODE_LOGICAL_WIDTH,
        INLINE_IMAGE_DECODE_LOGICAL_HEIGHT,
        scale_factor,
    );
    let logical_width = if theme.dimensions.content_width_unlimited {
        2400.0
    } else {
        theme.dimensions.centered_max_width.clamp(768.0, 2400.0)
    };
    let block_pixels = target_pixel_size(
        logical_width,
        theme.dimensions.image_root_max_height.max(512.0),
        scale_factor,
    );
    if let Some(path) = block
        .image_runtime()
        .and_then(|runtime| match &runtime.resolved_source {
            ImageResolvedSource::Local(path) => Some(path.clone()),
            ImageResolvedSource::Remote(_) => None,
        })
    {
        requests.push(ImageDemandRequest {
            target: BlockImageAssetTarget::Standalone,
            path,
            slot: SLOT_STANDALONE_IMAGE,
            pixel_width: block_pixels.0,
            pixel_height: block_pixels.1,
        });
    }
    for request in block.local_html_image_requests() {
        requests.push(ImageDemandRequest {
            target: BlockImageAssetTarget::HtmlNode(request.node_id),
            path: request.path,
            slot: SLOT_HTML_IMAGE_BASE.saturating_add(request.node_id.0),
            pixel_width: block_pixels.0,
            pixel_height: block_pixels.1,
        });
    }
    for (index, request) in block.local_inline_image_requests().into_iter().enumerate() {
        requests.push(ImageDemandRequest {
            target: BlockImageAssetTarget::InlineImage(request.path.clone()),
            path: request.path,
            slot: SLOT_INLINE_IMAGE_BASE.saturating_add(index as u64),
            pixel_width: inline_pixels.0,
            pixel_height: inline_pixels.1,
        });
    }
    requests
}

/// 公式键包含源码、文字色与字号；主题或缩放变化必须产生新任务而不是复用旧 SVG。
fn math_request(block: &Block, theme: &Theme) -> (ResourceKey, u64) {
    let raw = math_raw_for_block(block);
    let text_color = theme.colors.text_default;
    let font_size = display_math_font_size_scaled(
        theme.markdown_style.typography.text_size,
        theme.markdown_style.blocks.math_font_scale,
    );
    let preview_key = preview_key(&raw, (format!("{text_color:?}"), font_size.to_bits()));
    let version = format!("{preview_key:016x}");
    let key = ResourceKey::new(
        ResourceKind::Math,
        format!("math/{preview_key:016x}"),
        version,
        0,
        0,
    );
    (key, preview_key)
}

/// Mermaid 键包含量化后的可用宽度与主题色板，宽度步进才重算，避免拖拽写满缓存。
fn mermaid_request(block: &Block, theme: &Theme, viewport_width: f32) -> (ResourceKey, u64) {
    let raw = mermaid_raw_for_block(block);
    let palette = MermaidThemePalette::from_theme(theme);
    let available_width = crate::blocks::render::mermaid_preview_available_width(
        block,
        viewport_width,
        &theme.dimensions,
    );
    let quantized_width = quantize_mermaid_display_width(available_width.max(1.0));
    let preview_key = preview_key(&raw, (quantized_width.to_bits(), palette));
    let version = format!("{preview_key:016x}");
    let key = ResourceKey::new(
        ResourceKind::Mermaid,
        format!("mermaid/{preview_key:016x}"),
        version,
        0,
        0,
    );
    (key, preview_key)
}

/// 代码高亮按语言/正文指纹共享结果；同一内容在多个块中只执行一次。
fn code_request(fingerprint: &CodeHighlightFingerprint) -> (ResourceKey, CodeHighlightFingerprint) {
    let version = fingerprint.key_version();
    let key = ResourceKey::new(
        ResourceKind::CodeHighlight,
        format!("code/{version}"),
        version,
        0,
        0,
    );
    (key, fingerprint.clone())
}
