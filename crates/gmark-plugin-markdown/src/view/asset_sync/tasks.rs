// @author kongweiguang

use super::*;

/// Half-open intersection check: a block boundary exactly touching the viewport edge still counts as visible, avoiding flicker at scroll edges.
impl AssetSyncState {
    /// Creates background work for tasks released by the scheduler; reads only currently bound blocks without copying the whole tree.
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
                    // Syncs the manager's Loading state once after launching the real task, keeping the last-good frame visible.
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

    /// Uniformly consumes scheduler events and returns `true` only when block state actually changed, reducing unrelated repaints.
    pub(super) fn drain_and_apply_events(
        &mut self,
        manager: &SharedRenderAssetManager,
        cx: &mut Context<MarkdownView>,
    ) -> bool {
        let events = self.scheduler.drain_events();
        self.apply_events(events, manager, cx)
    }

    /// Events first clear tasks/payloads by resource key, then write back per target via the reverse index; never scans the whole tree.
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

    /// Cancellation/timeout/eviction must release task handles and cache references; failures keep the manager's last-good payload for visual fallback.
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

/// Projects the binding result onto the target block; returns only whether it truly changed, avoiding pointless repaints every frame.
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
                    // Running tasks use the real generation from the manager, avoiding overwriting the same Loading state every frame with generation 0
                    // and triggering meaningless repaints.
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
                // Invalidate any in-flight focus-state rendering generations for the same block, preventing async races from overwriting scheduler results (BUG-033).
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

/// Success events write back guarded only by the key bound to the target; images use a setter so late results cannot overwrite a block whose image was changed.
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

/// Failure/cancellation/timeout uniformly ends the placeholder; images keep last-good, while math and diagrams show a retryable error.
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

/// Clears the payload handle held by the target on off-screen/eviction, actually freeing decoded or SVG string memory.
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
            // Keep the current key and release only the rendered result: off-screen blocks may still be mounted by the base render tree,
            // and an empty key would push generation tasks back inside Block, bypassing unified scheduling.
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
            // Same as above: off-screen release clears only the payload and keeps the preview key to suppress duplicate spawn inside Block.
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
