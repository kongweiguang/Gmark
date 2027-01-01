// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 只为 H 已物化/保活视口块与可见表格切片单元格发现资源需求，按计划行顺序排队，
    /// 并把完成结果只回写到反向索引中的实际目标；不扫描整棵树或回写整树。
    pub(in super::super) fn sync_render_asset_lifecycle(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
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
                &mut self.asset_sync_state,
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
    pub(in super::super) fn suspend_render_assets(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn finish_resource_task(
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
// 原因：渲染或编辑回调分别借用输入和上下文，参数归入共享请求类型后移除。
#[allow(clippy::too_many_arguments)]
pub(super) fn collect_block_demands(
    prepared: &mut Vec<PreparedDemand>,
    asset_sync_state: &mut AssetSyncState,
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
        let (canonical, version) = asset_sync_state.resolve_local_asset_meta(&request.path, retry);
        let resource = request.into_demand(
            entity.read(cx),
            scope_id,
            row,
            visible_order,
            retry,
            canonical,
            version,
        );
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

pub(super) struct ImageDemandRequest {
    pub(super) target: BlockImageAssetTarget,
    pub(super) path: PathBuf,
    pub(super) slot: u64,
    pub(super) pixel_width: u32,
    pub(super) pixel_height: u32,
}

impl ImageDemandRequest {
    /// 从已缓存的路径元数据和目标像素桶生成去重键；块内槽位只用于反向索引回写。
    // 原因：资源需求组装需同时借用块、作用域、排序、重试标志与已缓存元数据，归入共享上下文结构体后移除。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn into_demand(
        self,
        block: &Block,
        scope_id: u64,
        row: usize,
        visible_order: Option<u32>,
        retry: bool,
        canonical: PathBuf,
        version: String,
    ) -> (ResourceDemand, AssetTargetSlot) {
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
pub(super) fn collect_image_requests(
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
pub(super) fn math_request(block: &Block, theme: &Theme) -> (ResourceKey, u64) {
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
pub(super) fn mermaid_request(
    block: &Block,
    theme: &Theme,
    viewport_width: f32,
) -> (ResourceKey, u64) {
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
pub(super) fn code_request(
    fingerprint: &CodeHighlightFingerprint,
) -> (ResourceKey, CodeHighlightFingerprint) {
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
