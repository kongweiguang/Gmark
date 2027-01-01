// @author kongweiguang

use super::*;

/// 半开相交判断：块边界恰好贴住视口边缘时仍算可见，避免滚动边缘闪烁。
impl AssetSyncState {
    /// 为调度器放行的任务创建后台工作；只读取当前已绑定的块，不复制整树。
    pub(super) fn start_scheduled_tasks(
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
    pub(super) fn drain_and_apply_events(
        &mut self,
        manager: &SharedRenderAssetManager,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let events = self.scheduler.drain_events();
        self.apply_events(events, manager, cx)
    }

    /// 事件先按资源键清理任务/payload，再按反向索引目标逐块回写；不扫描整棵树。
    pub(super) fn apply_events(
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
    pub(super) fn cleanup_event(
        &mut self,
        event: &ResourceEvent,
        manager: &SharedRenderAssetManager,
    ) {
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
pub(super) fn apply_outcome_to_entity(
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
                // 统一失效同块在途的聚焦态渲染代次，避免异步竞态覆盖调度器结果（BUG-033）。
                crate::render::latex::invalidate_math_render_target(
                    ResourceTargetId::new(*block.record.id.as_bytes(), 0),
                    Some(*preview_key),
                );
                let mut changed = false;
                if block.math_state_mut().preview_key != Some(*preview_key) {
                    block.math_state_mut().preview_key = Some(*preview_key);
                    changed = true;
                }
                if let Some(rendered) = cached_render
                    && block.math_state_mut().last_successful_render.as_ref() != Some(&rendered)
                {
                    block.math_state_mut().last_successful_render = Some(rendered);
                    changed = true;
                }
                if block.math_state_mut().render_error != error {
                    block.math_state_mut().render_error = error;
                    changed = true;
                }
                if block.math_state_mut().preview_task.is_some() {
                    block.math_state_mut().preview_task = None;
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
                let state = block.mermaid_state_mut();
                let mut changed = false;
                if state.preview_key != Some(*preview_key) {
                    state.preview_key = Some(*preview_key);
                    changed = true;
                }
                if let Some(rendered) = cached_render
                    && state.last_successful_render.as_ref() != Some(&rendered)
                {
                    state.last_successful_render = Some(rendered);
                    changed = true;
                }
                if state.successful_preview_key != successful_key {
                    state.successful_preview_key = successful_key;
                    changed = true;
                }
                if state.render_error != error {
                    state.render_error = error;
                    changed = true;
                }
                if state.preview_task.is_some() {
                    state.preview_task = None;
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
pub(super) fn apply_completed_to_entity(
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
pub(super) fn apply_failure_to_entity(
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
pub(super) fn clear_target_state(
    binding: &AssetTargetBinding,
    cx: &mut Context<MarkdownView>,
) -> bool {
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
            crate::render::latex::invalidate_math_render_target(
                ResourceTargetId::new(*block.record.id.as_bytes(), 0),
                Some(*preview_key),
            );
            let changed = block.math_state_mut().preview_key == Some(*preview_key)
                && (block.math_state_mut().last_successful_render.is_some()
                    || block.math_state_mut().render_error.is_some());
            // 保留当前键而只释放渲染结果：离屏块仍可能被基础渲染树挂载，
            // 键为空会把生成任务重新推回 Block 内部，绕过统一调度。
            block.math_state_mut().preview_key = Some(*preview_key);
            block.math_state_mut().last_successful_render = None;
            block.math_state_mut().render_error = None;
            block.math_state_mut().preview_task = None;
            if changed {
                cx.notify();
            }
            changed
        }),
        AssetTargetSlot::Mermaid { preview_key } => binding.entity.update(cx, |block, cx| {
            let state = block.mermaid_state_mut();
            let changed = state.preview_key == Some(*preview_key)
                && (state.last_successful_render.is_some() || state.render_error.is_some());
            // 同上：离屏释放只清 payload，保留预览键以抑制 Block 内部重复 spawn。
            state.preview_key = Some(*preview_key);
            state.successful_preview_key = None;
            state.last_successful_render = None;
            state.render_error = None;
            state.preview_task = None;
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
