// @author kongweiguang

use super::*;

/// Performs real input-handler single-character input at the start/middle/end of a fixture, verifying content, revision,
/// projection consistency, and stable entity reuse invariants; timing prints only as observations and is not asserted.
pub(super) fn run_fixture_probe(
    cx: &mut TestAppContext,
    fixture: &str,
    content: &str,
    expected_lines: usize,
    positions: &[(&str, usize)],
    expected_outline_entries: usize,
) {
    let (_dir, view, vcx) = open_probe_view(&format!("{fixture}.md"), content, cx);
    let open_bytes = content.len();
    render_frames(vcx, &view, 3);
    let open_snapshot = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    println!(
        "M9PROBE_FIXTURE fixture={fixture} expected_lines={expected_lines} \
         actual_lines={} bytes={open_bytes} virtual={} logical_roots={} materialized={} rows={} \
         subscriptions={} creations={} releases={} layout_budget={:?} layout={:?} assets_resident={}",
        open_snapshot.doc_lines,
        open_snapshot.virtual_enabled,
        open_snapshot.logical_roots,
        open_snapshot.materialized.len(),
        open_snapshot.rows,
        open_snapshot.subscriptions,
        open_snapshot.creations,
        open_snapshot.releases,
        open_snapshot.layout_budget,
        open_snapshot.layout,
        open_snapshot.assets_resident,
    );
    assert_eq!(
        open_snapshot.doc_lines as usize, expected_lines,
        "{fixture}: fixture line count must stay exact"
    );
    assert_eq!(
        open_snapshot.doc_len as usize, open_bytes,
        "{fixture}: fixture byte length must stay exact"
    );
    assert_eq!(
        open_snapshot.prepared_revision,
        Some(open_snapshot.revision),
        "{fixture}: initial projection must match document revision"
    );

    let mut final_lines: Vec<(usize, String)> = Vec::new();
    for &(position, target_line) in positions {
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                view.jump_to_source_line(target_line, None, cx);
            });
        });
        render_frames(vcx, &view, 6);

        let (block, record_id, block_kind, before_text) = vcx.read(|cx| {
            let view_ref = view.read(cx);
            let entity_id = view_ref
                .block_entity_for_source_line(target_line, cx)
                .expect("target block entity for source line");
            let block = view_ref
                .tree()
                .block_entity_by_id(entity_id)
                .expect("materialized target block");
            let block_ref = block.read(cx);
            (
                block.clone(),
                block_ref.record.id.as_u128(),
                block_ref.kind(),
                block_ref.display_text().to_owned(),
            )
        });
        assert_eq!(
            block_kind,
            BlockKind::Paragraph,
            "{fixture}/{position}: target must be an ordinary paragraph"
        );
        let source_before = vcx.read(|cx| document_line_text(view.read(cx), target_line));
        assert_eq!(
            source_before, before_text,
            "{fixture}/{position}: plain paragraph display must match source line"
        );
        let before = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
        assert!(
            !before.pending_recovery,
            "{fixture}/{position}: clean baseline"
        );
        let before_map = vcx.read(|cx| visible_entity_identity_map(view.read(cx), cx));
        assert!(
            !before_map.is_empty(),
            "{fixture}/{position}: jump must materialize target window"
        );

        let handler_started = Instant::now();
        vcx.update(|window, cx| {
            block.update(cx, |block, cx| {
                let caret = block.display_text().len();
                block.selected_range = caret..caret;
                block.replace_text_in_range(None, "x", window, cx);
            });
        });
        let handler_wall_us =
            u64::try_from(handler_started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let immediate = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
        assert!(
            settle_projection(vcx, &view),
            "{fixture}/{position}: projection did not settle to latest revision"
        );
        render_frames(vcx, &view, 2);
        vcx.run_until_parked();
        let after = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
        let after_map = vcx.read(|cx| visible_entity_identity_map(view.read(cx), cx));
        let reused_entities = before_map
            .iter()
            .filter(|(record_id, entity_id)| after_map.get(record_id) == Some(entity_id))
            .count();
        let expected_text = format!("{before_text}x");
        let after_block = vcx.read(|cx| {
            let view_ref = view.read(cx);
            view_ref
                .tree()
                .block_entity_by_record_id(uuid::Uuid::from_u128(record_id))
                .map(|block| {
                    let block_ref = block.read(cx);
                    (block.entity_id(), block_ref.display_text().to_owned())
                })
        });
        let (after_entity_id, after_text) = after_block.unwrap_or_else(|| {
            panic!("{fixture}/{position}: edited block identity must stay materialized")
        });
        assert_eq!(
            after_text, expected_text,
            "{fixture}/{position}: edited block text must append exactly one char"
        );
        let after_entity_ids = vcx.read(|cx| {
            view.read(cx)
                .tree()
                .block_entity_by_record_id(uuid::Uuid::from_u128(record_id))
                .map(|block| block.entity_id())
        });
        assert_eq!(
            after_entity_ids,
            Some(
                before_map
                    .get(&record_id)
                    .copied()
                    .unwrap_or(after_entity_id)
            ),
            "{fixture}/{position}: edited root entity id must be reused"
        );
        let source_after = vcx.read(|cx| document_line_text(view.read(cx), target_line));
        assert_eq!(
            source_after, expected_text,
            "{fixture}/{position}: authoritative target line must contain the single char"
        );
        assert_eq!(
            after.revision,
            before.revision + 1,
            "{fixture}/{position}: one keypress must advance exactly one revision"
        );
        assert_eq!(
            after.doc_len,
            before.doc_len + 1,
            "{fixture}/{position}: one ASCII keypress must add exactly one byte"
        );
        assert_eq!(
            after.doc_lines, before.doc_lines,
            "{fixture}/{position}: ordinary paragraph typing must not change line count"
        );
        assert_eq!(
            after.prepared_revision,
            Some(after.revision),
            "{fixture}/{position}: installed projection must match latest revision"
        );
        assert!(
            !after.pending_recovery,
            "{fixture}/{position}: no lost input"
        );
        assert_eq!(
            after.active_jobs, 0,
            "{fixture}/{position}: single job idle"
        );
        assert_eq!(
            after.pending_jobs, 0,
            "{fixture}/{position}: no pending job left"
        );
        assert!(
            !after.staged_pending,
            "{fixture}/{position}: staged install must finish"
        );
        assert_eq!(
            after.results_rejected, before.results_rejected,
            "{fixture}/{position}: clean sequential keypress must not reject results"
        );
        assert!(
            after.installs > before.installs,
            "{fixture}/{position}: keypress must publish a new projection install"
        );
        assert_eq!(
            after.derived.full_char_recomputes, before.derived.full_char_recomputes,
            "{fixture}/{position}: ordinary typing must not full-recompute chars on UI thread; before={:?} after={:?}",
            before.derived, after.derived
        );
        assert_eq!(
            after.derived.background_char_recomputes, before.derived.background_char_recomputes,
            "{fixture}/{position}: ordinary typing must keep derived updates incremental; before={:?} after={:?}",
            before.derived, after.derived
        );
        assert_eq!(
            after.derived.mutation_fallbacks, before.derived.mutation_fallbacks,
            "{fixture}/{position}: ordinary typing must not take derived fallback; before={:?} after={:?}",
            before.derived, after.derived
        );
        assert!(
            after.derived.mutation_batches > before.derived.mutation_batches,
            "{fixture}/{position}: derived mutation batch must advance"
        );
        assert!(
            after.derived.incremental_char_updates > before.derived.incremental_char_updates,
            "{fixture}/{position}: derived char count must update incrementally"
        );
        assert_eq!(
            after.derived.outline_rebuilds, before.derived.outline_rebuilds,
            "{fixture}/{position}: ordinary paragraph keypress must not rebuild an unrequested outline"
        );
        assert_eq!(
            after.rows, before.rows,
            "{fixture}/{position}: ordinary single-line edit must keep row plan count stable"
        );
        assert_eq!(
            after.creations, before.creations,
            "{fixture}/{position}: ordinary keypress must not create root entities"
        );
        assert!(
            reused_entities > 0 && reused_entities == before_map.len(),
            "{fixture}/{position}: all materialized visible roots must keep stable entity ids: reused={reused_entities} before={}",
            before_map.len()
        );
        assert_eq!(
            after.subscriptions, before.subscriptions,
            "{fixture}/{position}: subscription count must stay bounded on ordinary keypress"
        );
        assert_eq!(
            after.assets_resident, before.assets_resident,
            "{fixture}/{position}: plain text keypress must not grow render asset cache"
        );
        assert!(
            after.materialized.len() < 200,
            "{fixture}/{position}: virtual materialization window must stay bounded: {}",
            after.materialized.len()
        );

        print_position_report(&PositionReport {
            fixture,
            position,
            target_line,
            before_text: &before_text,
            after_text: &after_text,
            handler_wall_us,
            before: &before,
            immediate: &immediate,
            after: &after,
            reused_entities,
            visible_before: before_map.len(),
            visible_after: after_map.len(),
        });
        final_lines.push((target_line, expected_text));
    }

    vcx.read(|cx| {
        let view_ref = view.read(cx);
        for (line, expected) in &final_lines {
            assert_eq!(
                document_line_text(view_ref, *line),
                *expected,
                "{fixture}: earlier edits must remain intact at line {line}"
            );
        }
        assert_eq!(
            view_ref.document().len() as usize,
            open_bytes + final_lines.len(),
            "{fixture}: total byte growth must equal keypress count"
        );
        assert_eq!(
            view_ref.document().line_count() as usize,
            expected_lines,
            "{fixture}: total physical line count must stay unchanged"
        );
        assert!(!view_ref.has_pending_recovery_input());
    });

    let before_outline = vcx.read(|cx| view.read(cx).derived_info_metrics());
    let outline_started = Instant::now();
    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let outline_wall_us = u64::try_from(outline_started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let after_outline = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(
        outline.entries.len(),
        expected_outline_entries,
        "{fixture}: outline must reflect actual mixed document content"
    );
    assert_eq!(
        after_outline.outline_rebuilds,
        before_outline.outline_rebuilds + 1,
        "{fixture}: outline builds once only when explicitly requested"
    );
    let _ = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).derived_info_metrics().outline_rebuilds,
            after_outline.outline_rebuilds,
            "{fixture}: subsequent outline reads reuse the cache"
        );
    });
    println!(
        "M10PROBE_OUTLINE fixture={fixture} entries={} outline_rebuilds_before={} outline_rebuilds_after={} wall_us={outline_wall_us} boundary=on_demand_informational_not_asserted",
        outline.entries.len(),
        before_outline.outline_rebuilds,
        after_outline.outline_rebuilds,
    );
}

/// Independent stale-result rejection scenario: trigger background projection with a real shared document, keep revising before the first result completes,
/// verify only one latest pending is kept, stale results are rejected, and late results do not overwrite the latest body.
pub(super) fn run_stale_rejection_probe(cx: &mut TestAppContext) {
    let source = format!("{}\n", "A".repeat(70 * 1024));
    let (_dir, view, vcx) = open_probe_view("stale-rejection.md", &source, cx);
    render_frames(vcx, &view, 1);
    let before = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    let replacement = "B".repeat(65 * 1024);
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(0..65 * 1024, replacement)
            .expect("large external edit");
    });
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    let after_first = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    assert_eq!(after_first.active_jobs, 1, "stale probe: first job active");
    assert_eq!(after_first.pending_jobs, 0, "stale probe: no pending yet");
    assert_eq!(
        after_first.tasks_started,
        before.tasks_started + 1,
        "stale probe: first job starts once"
    );

    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(0..1, "C")
            .expect("second external edit");
    });
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    let after_second = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    assert_eq!(
        after_second.active_jobs, 1,
        "stale probe: active capped at 1"
    );
    assert_eq!(
        after_second.pending_jobs, 1,
        "stale probe: pending capped at 1"
    );
    assert_eq!(
        after_second.tasks_started, after_first.tasks_started,
        "stale probe: second revision must coalesce into single pending slot"
    );
    let pending_revision = vcx.read(|cx| view.read(cx).projection_pending_revision());
    assert_eq!(pending_revision, Some(after_second.revision));

    assert!(
        settle_projection(vcx, &view),
        "stale probe: latest revision must settle"
    );
    let after = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    assert!(
        after.results_rejected > before.results_rejected,
        "stale probe: stale result must be rejected"
    );
    assert!(
        after.tasks_started >= before.tasks_started + 2,
        "stale probe: latest pending revision must start a follow-up job"
    );
    assert_eq!(after.prepared_revision, Some(after.revision));
    assert_eq!(after.active_jobs, 0);
    assert_eq!(after.pending_jobs, 0);
    assert!(!after.pending_recovery);
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            text.starts_with('C'),
            "stale probe: late result must not overwrite latest edit"
        );
    });
    println!(
        "M9PROBE_STALE fixture=70kb active_jobs_first={} pending_jobs_first={} active_jobs_second={} \
         pending_jobs_second={} tasks_started_delta={} results_rejected_delta={} \
         fallbacks_delta={} installs_delta={} tasks_cancelled_delta={} \
         final_prepared_revision={:?} final_revision={} final_active_jobs={} final_pending_jobs={} \
         pending_revision_observed={:?} pending_cap_observed=1 active_cap_observed=1",
        after_first.active_jobs,
        after_first.pending_jobs,
        after_second.active_jobs,
        after_second.pending_jobs,
        after.tasks_started - before.tasks_started,
        after.results_rejected - before.results_rejected,
        after.fallbacks - before.fallbacks,
        after.installs - before.installs,
        after.tasks_cancelled - before.tasks_cancelled,
        after.prepared_revision,
        after.revision,
        after.active_jobs,
        after.pending_jobs,
        pending_revision,
    );
}

/// Block-type labels used by internal probe logs, avoiding repeated text parameters for the same target.
fn probe_kind_label(kind: &BlockKind) -> &'static str {
    match kind {
        BlockKind::Heading { .. } => "heading",
        BlockKind::Paragraph => "paragraph",
        _ => "other",
    }
}

/// Performs real input-handler single-character input on the H2 heading at line 3 and the plain paragraph at line 5 at the mixed-document start,
/// covering both outline-uninitialized and outline-initialized states; timing and counters print only, invariant failures are reported together at the end.
pub(super) fn run_m13_probe_edit(
    view: &Entity<MarkdownView>,
    vcx: &mut VisualTestContext,
    mode: &'static str,
    target: &'static str,
    target_line_zero_based: usize,
    expected_kind: BlockKind,
    failures: &mut Vec<String>,
) {
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line_zero_based, None, cx);
        });
    });
    render_frames(vcx, view, 4);
    let (block, record_id, kind, before_text) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        let entity_id = view_ref
            .block_entity_for_source_line(target_line_zero_based, cx)
            .expect("M13 target block entity");
        let block = view_ref
            .tree()
            .block_entity_by_id(entity_id)
            .expect("M13 target materialized block");
        let block_ref = block.read(cx);
        (
            block.clone(),
            block_ref.record.id.as_u128(),
            block_ref.kind(),
            block_ref.display_text().to_owned(),
        )
    });
    let kind_label = probe_kind_label(&kind);
    if kind != expected_kind {
        failures.push(format!(
            "{mode}/{target}: expected target kind {kind_label}, got {kind:?}"
        ));
    }
    let source_prefix = match &kind {
        BlockKind::Heading { level } => format!("{} ", "#".repeat(*level as usize)),
        _ => String::new(),
    };
    let expected_source_before = format!("{source_prefix}{before_text}");
    let source_before = vcx.read(|cx| document_line_text(view.read(cx), target_line_zero_based));
    if source_before != expected_source_before {
        failures.push(format!(
            "{mode}/{target}: source line {source_before:?} != expected {expected_source_before:?}"
        ));
    }
    let before = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    let handler_started = Instant::now();
    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            let caret = block.display_text().len();
            block.selected_range = caret..caret;
            block.replace_text_in_range(None, "x", window, cx);
        });
    });
    let handler_wall_us = u64::try_from(handler_started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let immediate = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    let post_started = Instant::now();
    let settled = settle_projection(vcx, view);
    render_frames(vcx, view, 2);
    vcx.run_until_parked();
    let post_render_wall_us = u64::try_from(post_started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let after = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    let expected_text = format!("{before_text}x");
    let after_text = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .block_entity_by_record_id(uuid::Uuid::from_u128(record_id))
            .map(|block| block.read(cx).display_text().to_owned())
    });
    if after_text.as_deref() != Some(expected_text.as_str()) {
        failures.push(format!(
            "{mode}/{target}: edited text mismatch: {after_text:?} != {expected_text:?}"
        ));
    }
    let expected_source_after = format!("{source_prefix}{expected_text}");
    let source_after = vcx.read(|cx| document_line_text(view.read(cx), target_line_zero_based));
    if source_after != expected_source_after {
        failures.push(format!(
            "{mode}/{target}: authoritative line mismatch: {source_after:?} != {expected_source_after:?}"
        ));
    }
    if !settled {
        failures.push(format!("{mode}/{target}: projection did not settle"));
    }
    let outline_rebuilds_delta = after.derived.outline_rebuilds - before.derived.outline_rebuilds;
    if outline_rebuilds_delta != 0 {
        failures.push(format!(
            "{mode}/{target}: title/paragraph typing must not rebuild outline (delta={outline_rebuilds_delta})"
        ));
    }
    if after.cache_rebuilds != before.cache_rebuilds {
        failures.push(format!(
            "{mode}/{target}: visible cache must stay valid (delta={})",
            after.cache_rebuilds - before.cache_rebuilds
        ));
    }
    if after.revision != before.revision + 1
        || after.doc_len != before.doc_len + 1
        || after.doc_lines != before.doc_lines
        || after.prepared_revision != Some(after.revision)
        || after.pending_recovery
        || after.active_jobs != 0
        || after.pending_jobs != 0
        || after.staged_pending
        || after.results_rejected != before.results_rejected
        || after.installs <= before.installs
        || after.derived.full_char_recomputes != before.derived.full_char_recomputes
        || after.derived.background_char_recomputes != before.derived.background_char_recomputes
        || after.derived.mutation_fallbacks != before.derived.mutation_fallbacks
        || after.derived.mutation_batches <= before.derived.mutation_batches
        || after.derived.incremental_char_updates <= before.derived.incremental_char_updates
        || after.rows != before.rows
        || after.creations != before.creations
    {
        failures.push(format!(
            "{mode}/{target}: stable edit invariants failed: before={before:?} after={after:?}"
        ));
    }
    println!(
        "M13PROBE_EDIT mode={mode} target={target} line={} kind={kind_label} \
         handler_wall_us={handler_wall_us} post_render_wall_us={post_render_wall_us} \
         outline_rebuilds_delta={outline_rebuilds_delta} \
         outline_shift_delta={} incremental_char_delta={} full_char_delta={} \
         background_char_delta={} mutation_fallbacks_delta={} \
         visible_cache_rebuilds_delta={} rows_before={} rows_after={} \
         logical_roots={} materialized_before={} materialized_after={} \
         creations_delta={} releases_delta={} remeasure_requests_delta={} \
         layout_computations_delta={} sync_updates_delta={} fallbacks_delta={} \
         installs_delta={} tasks_started_delta={} immediate_sync_delta={} \
         last_sync_us={} last_sync_span_bytes={} last_parse_us={} \
         stats_scanned_bytes={:?} stats_rescanned_regions={:?} assets_resident={}",
        target_line_zero_based + 1,
        after.derived.outline_shift_updates - before.derived.outline_shift_updates,
        after.derived.incremental_char_updates - before.derived.incremental_char_updates,
        after.derived.full_char_recomputes - before.derived.full_char_recomputes,
        after.derived.background_char_recomputes - before.derived.background_char_recomputes,
        after.derived.mutation_fallbacks - before.derived.mutation_fallbacks,
        after.cache_rebuilds - before.cache_rebuilds,
        before.rows,
        after.rows,
        after.logical_roots,
        before.materialized.len(),
        after.materialized.len(),
        after.creations - before.creations,
        after.releases - before.releases,
        after.remeasure_requests - before.remeasure_requests,
        after.layout.layout_computations - before.layout.layout_computations,
        after.sync_updates - before.sync_updates,
        after.fallbacks - before.fallbacks,
        after.installs - before.installs,
        after.tasks_started - before.tasks_started,
        immediate.sync_updates - before.sync_updates,
        after.last_sync_duration_us,
        after.last_sync_span_bytes,
        after.last_parse_duration_us,
        after.last_stats.map(|stats| stats.scanned_bytes),
        after.last_stats.map(|stats| stats.rescanned_regions),
        after.assets_resident,
    );
}
