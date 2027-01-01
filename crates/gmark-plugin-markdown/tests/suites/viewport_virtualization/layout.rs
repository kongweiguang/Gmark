// @author kongweiguang

use super::*;

#[gpui::test]
fn geometry_change_schedules_generation_batches_without_visible_cache_scan(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..160 {
        source.push_str(&format!(
            "Paragraph {index} is long enough to have layout geometry cache entries.\n\n"
        ));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    let (cache_before, stats_before) = vcx.read(|cx| {
        let view = view.read(cx);
        (
            view.visible_render_cache_rebuild_count(),
            view.layout_cache_stats(cx),
        )
    });
    vcx.simulate_resize(size(px(720.0), px(520.0)));
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        let stats_after = view.layout_cache_stats(cx);
        assert!(
            stats_after.deferred_scheduled > stats_before.deferred_scheduled,
            "geometry change must mark old-generation cache entries for batched cleanup"
        );
        assert!(
            stats_after.deferred_processed > stats_before.deferred_processed,
            "deferred cleanup batches must be consumed over frames"
        );
        assert_eq!(
            view.visible_render_cache_rebuild_count(),
            cache_before,
            "width change must not rebuild/scan the full visible block cache"
        );
    });
}

#[gpui::test]
fn local_image_has_pending_asset_key_before_first_render(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let image_path = dir.path().join("local.png");
    std::fs::write(&image_path, b"placeholder").expect("write image fixture");
    let path = dir.path().join("image.md");
    std::fs::write(&path, "![alt](local.png)\n").expect("write markdown");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown")
            .markdown_view()
            .clone()
    });
    let key_identity = cx.update(|cx| {
        let view = view.read(cx);
        view.tree().visible_blocks()[0]
            .entity
            .read(cx)
            .image_runtime()
            .and_then(|runtime| runtime.asset_key.as_ref())
            .map(|key| key.identity.clone())
    });
    assert!(
        key_identity
            .as_deref()
            .is_some_and(|identity| identity.starts_with("pending-local:")),
        "local image must construct with a placeholder asset key before scheduling, got {key_identity:?}"
    );
}

/// Production adaptive strategy: large-root-count documents materialize only the viewport window on first open; scrolling/far jumps hydrate on demand without losing the full document.
#[gpui::test]
fn adaptive_virtual_materialization_bounds_entities_and_keeps_far_jump(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..600 {
        source.push_str(&format!("Paragraph {index} adaptive virtual body.\n\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(view.virtual_materialization_enabled());
        assert_eq!(view.logical_root_count(), 600);
        let materialized = view.virtual_materialized_root_indices();
        assert!(
            !materialized.is_empty() && materialized.len() < 200,
            "first frame must materialize bounded viewport window, got {}",
            materialized.len()
        );
        assert!(view.virtual_entity_creations() < 600);
        assert!(view.block_subscription_count() <= materialized.len().max(8) + 4);
        assert_eq!(view.visible_root_ids().len(), 600);
        assert!(view.rendered_virtual_row_count() >= 600);
        let full = view.tree().markdown_text(cx);
        assert!(full.contains("Paragraph 0 adaptive virtual body."));
        assert!(full.contains("Paragraph 599 adaptive virtual body."));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(599 * 2, None, cx);
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let view = view.read(cx);
        let last_root = *view.visible_root_ids().last().expect("last logical root");
        assert!(
            view.rendered_viewport_root_ids(cx).contains(&last_root),
            "far jump must materialize and render target root: last={last_root:?} rendered={:?} materialized={:?} top={} rows={} offset={}",
            view.rendered_viewport_root_ids(cx),
            view.virtual_materialized_root_indices(),
            view.rendered_list_state().logical_scroll_top().item_ix,
            view.rendered_virtual_row_count(),
            view.rendered_scroll_offset_y(),
        );
        assert!(view.rendered_scroll_offset_y() < -100.0);
        assert!(view.tree().virtual_materialized_root_indices().len() < 200);
        assert!(view.virtual_entity_releases() > 0);
        assert!(!view.has_pending_recovery_input());
    });
}

/// Under production adaptive virtual mode, I3 preview and giant-table jumps still locate the target table slice without forcing Source.
#[gpui::test]
fn adaptive_virtual_preview_and_table_jump_materializes_target_slice(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..300 {
        source.push_str(&format!("Paragraph {index} preview anchor body.\n\n"));
    }
    source.push_str("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(gmark_plugin_markdown::MarkdownViewMode::Preview, cx);
        });
    });
    render_frames(vcx, &view, 3);
    let table_record_id = vcx.read(|cx| {
        let view = view.read(cx);
        assert!(view.virtual_materialization_enabled());
        assert!(view.rendered_virtual_row_count() >= 300);
        assert!(view.tree().virtual_materialized_root_indices().len() < 200);
        view.tree()
            .virtual_visible_block_metas(None)
            .into_iter()
            .find_map(|meta| {
                (meta.kind == gmark_plugin_markdown::BlockKind::Table).then_some(meta.record_id)
            })
            .expect("logical table meta")
    });
    // 300 paragraphs total 600 lines; the table header is at line 600, and row 200 is at 602+200.
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(802, None, cx);
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.view_mode(),
            gmark_plugin_markdown::MarkdownViewMode::Preview,
            "table jump must keep Preview mode instead of forcing Source"
        );
        let viewport_roots = view.rendered_viewport_root_ids(cx);
        assert!(
            viewport_roots.contains(&table_record_id),
            "table jump target root must be rendered in preview viewport: target={table_record_id:?} rendered={viewport_roots:?} materialized={:?} top={} rows={}",
            view.virtual_materialized_root_indices(),
            view.rendered_list_state().logical_scroll_top().item_ix,
            view.rendered_virtual_row_count(),
        );
        assert!(
            view.rendered_list_state().logical_scroll_top().item_ix >= 300,
            "expected table jump to land at or after row 300, got item_ix {} roots {:?}",
            view.rendered_list_state().logical_scroll_top().item_ix,
            viewport_roots
        );
        let table = view
            .tree()
            .block_entity_by_record_id(table_record_id)
            .expect("target table root materialized on demand");
        assert_eq!(
            table.read(cx).kind(),
            gmark_plugin_markdown::BlockKind::Table
        );
        assert!(view.tree().virtual_materialized_root_indices().len() < 200);
        let cells = view.virtual_table_cell_count();
        assert!(
            cells > 0 && cells < 400,
            "giant table must lazily create only visible slice cells, got {cells}"
        );
    });
}

/// A 100k-line mixed document on first open materializes only a bounded viewport of entities and table slices; the full text remains losslessly readable and far jumps do not upgrade to full materialization.
#[gpui::test]
fn hundred_thousand_line_mixed_document_first_open_materializes_bounded_window(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..6000 {
        source.push_str(&format!(
            "## 标题 {index}\n\n混合正文 {index} 保留 **粗体** 与中文。\n\n- 列表项 {index}\n\n> 引用 {index}\n\n"
        ));
    }
    source.push_str("```rust\n");
    for line in 0..30_000 {
        source.push_str(&format!("let value_{line} = {line};\n"));
    }
    source.push_str("```\n\n");
    source.push_str("| A | B |\n| --- | --- |\n");
    for row in 0..22_000 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    assert!(source.lines().count() >= 100_000);
    let source_for_open = source.clone();
    let (_dir, view, vcx) = open_markdown(&source_for_open, cx);
    render_frames(vcx, &view, 2);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        let logical = view_ref.logical_root_count();
        assert!(logical > 1000, "mixed doc must have many logical roots: {logical}");
        let materialized = view_ref.virtual_materialized_root_indices();
        assert!(
            !materialized.is_empty() && materialized.len() < 200,
            "first open must stay bounded: {}",
            materialized.len()
        );
        assert!(view_ref.virtual_entity_creations() < (logical as u64) / 4);
        assert!(view_ref.virtual_table_cell_count() < 400);
        let actual = view_ref.tree().markdown_text(cx);
        if actual.as_bytes() != source.as_bytes() {
            let actual_bytes = actual.as_bytes();
            let source_bytes = source.as_bytes();
            let min_len = actual_bytes.len().min(source_bytes.len());
            let first_diff = actual_bytes
                .iter()
                .zip(source_bytes.iter())
                .position(|(left, right)| left != right)
                .unwrap_or(min_len);
            let start = first_diff.saturating_sub(24);
            let actual_end = (first_diff + 24).min(source_bytes.len());
            let actual_snippet =
                String::from_utf8_lossy(&actual_bytes[start.min(actual_end)..actual_end]);
            let source_snippet =
                String::from_utf8_lossy(&source_bytes[start.min(source_bytes.len())..actual_end]);
            panic!(
                "virtual markdown text differs: actual_len={} source_len={} first_diff={} actual_snippet={:?} source_snippet={:?}",
                actual_bytes.len(),
                source_bytes.len(),
                first_diff,
                actual_snippet,
                source_snippet,
            );
        }
        assert!(actual.as_bytes() == source.as_bytes());
    });
    // Far jump to the giant table tail: materialize only the target root and its slice cells, without upgrading the full text into a complete entity tree.
    let target_line = source.lines().count().saturating_sub(3);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx);
        });
    });
    render_frames(vcx, &view, 4);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 200);
        let cells = view_ref.virtual_table_cell_count();
        assert!(
            cells > 0 && cells < 400,
            "target table slice cells: {cells}"
        );
    });
}

/// The first paragraph's active root staying pinned is independent of the real viewport window; after far scrolling, intermediate ranges are not materialized.
#[gpui::test]
fn virtual_scroll_with_pinned_head_keeps_intermediate_roots_unloaded(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..600 {
        source.push_str(&format!("Paragraph {index} scroll anchor body.\n\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    let first_id = vcx.read(|cx| {
        let view = view.read(cx);
        let first = view
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .entity_id();
        assert!(view.tree().virtual_materialized_root_indices().contains(&0));
        first
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_active_block_id(Some(first_id), cx);
            view.rendered_list_state().scroll_to(ListOffset {
                item_ix: 590,
                offset_in_item: px(0.0),
            });
            cx.notify();
        });
    });
    render_frames(vcx, &view, 6);
    vcx.read(|cx| {
        let view = view.read(cx);
        let materialized = view.tree().virtual_materialized_root_indices();
        assert!(view.tree().is_virtual());
        assert!(materialized.contains(&0), "pinned active head root kept");
        assert!(
            materialized.iter().any(|&ordinal| ordinal >= 550),
            "tail viewport roots materialized: {materialized:?}"
        );
        assert!(
            !materialized
                .iter()
                .any(|&ordinal| (50..500).contains(&ordinal)),
            "intermediate roots must stay unloaded: {materialized:?}"
        );
        assert!(materialized.len() < 200);
    });
}

#[gpui::test]
fn callout_variant_menu_change_rebuilds_plan_without_focus_change(cx: &mut TestAppContext) {
    let source = "> [!NOTE] 提示\n> Callout 正文\n";
    let (_dir, view, vcx) = open_markdown(source, cx);
    render_frames(vcx, &view, 2);
    let (target, block) = vcx.read(|cx| {
        let view = view.read(cx);
        let block = view
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    gmark_plugin_markdown::BlockKind::Callout(_)
                )
            })
            .expect("callout block")
            .entity
            .clone();
        let target = block.read(cx).record.id;
        assert_eq!(view.rendered_callout_variant_tag(target), Some(0));
        (target, block)
    });
    vcx.update(|_window, cx| {
        block.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestChangeCalloutVariant {
                variant: CalloutVariant::Warning,
            });
        });
    });
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).rendered_callout_variant_tag(target),
            Some(3),
            "callout variant menu change must invalidate and rebuild the row plan"
        );
    });
}

/// When scrolling continuously across slice boundaries of a giant 6-column virtual table, unmaterialized slices must not collapse and must not batch-pull later slices into the materialization set.
#[gpui::test]
fn scrolling_across_giant_table_slice_boundary_keeps_cells_bounded(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..4 {
        source.push_str(&format!("Paragraph {index} before giant table.\n\n"));
    }
    source.push_str("| C0 | C1 | C2 | C3 | C4 | C5 |\n| --- | --- | --- | --- | --- | --- |\n");
    for row in 0..2_500 {
        // Pad each row to > 220 bytes so the 2,500x6 table exceeds the 512 KiB byte threshold and virtualization is enabled automatically per the production policy.
        source.push_str(&format!(
            "| r{row:04}c0 payload value alpha beta | r{row:04}c1 payload value gamma delta | r{row:04}c2 payload value epsilon zeta | r{row:04}c3 payload value eta theta | r{row:04}c4 payload value iota kappa | r{row:04}c5 payload value lambda mu |\n"
        ));
    }
    source.push('\n');
    for index in 0..4 {
        source.push_str(&format!("Paragraph {index} after giant table.\n\n"));
    }
    let (_dir, view, vcx) = open_markdown(&source, cx);
    render_frames(vcx, &view, 3);
    vcx.read(|cx| {
        let view = view.read(cx);
        assert!(
            view.tree().is_virtual(),
            "giant 2500x6 table document must stay virtualized"
        );
    });

    // 4 leading paragraphs total 8 lines, with the table header at line 8; first locate table slice 0.
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(8, None, cx);
        });
    });
    render_frames(vcx, &view, 4);
    let (start_slice_ix, start_cells) = vcx.read(|cx| {
        let view = view.read(cx);
        let top_ix = view.rendered_list_state().logical_scroll_top().item_ix;
        let cells = view.virtual_table_cell_count();
        assert!(
            cells > 0 && cells < 2000,
            "initial table slice cells must stay bounded, got {cells} at item_ix={top_ix}"
        );
        (top_ix, cells)
    });

    let mut crossed_boundary = false;
    let mut max_cells = start_cells;
    for step in 0..40 {
        vcx.update(|_window, cx| {
            view.read(cx).rendered_list_state().scroll_by(px(300.0));
        });
        render_frames(vcx, &view, 1);
        let (top_ix, cells) = vcx.read(|cx| {
            let view = view.read(cx);
            (
                view.rendered_list_state().logical_scroll_top().item_ix,
                view.virtual_table_cell_count(),
            )
        });
        assert!(
            cells > 0 && cells < 2000,
            "step {step} item_ix={top_ix}: giant table cells exploded to {cells} (start_ix={start_slice_ix}, start_cells={start_cells})"
        );
        max_cells = max_cells.max(cells);
        if top_ix > start_slice_ix {
            crossed_boundary = true;
            // After crossing into the next slice, render a few more frames and confirm the new slice is materialized and still bounded by the window.
            render_frames(vcx, &view, 2);
            let after_cells = vcx.read(|cx| {
                let cells = view.read(cx).virtual_table_cell_count();
                assert!(
                    cells > 0 && cells < 2000,
                    "after crossing slice boundary at item_ix={top_ix}: cells exploded to {cells}"
                );
                cells
            });
            max_cells = max_cells.max(after_cells);
            break;
        }
    }
    assert!(
        crossed_boundary,
        "expected gradual scroll to cross out of slice item_ix={start_slice_ix}"
    );
    assert!(
        max_cells > start_cells,
        "crossing into the next slice must materialize new cells (start={start_cells}, max={max_cells})"
    );
}
