// @author kongweiguang

use super::*;

/// New M13 mixed-document-start comparison probe: real mixed document line-3 H2 heading and line-5 plain paragraph,
/// one keystroke each in outline-uninitialized and outline-initialized states, verifying on-demand outline, folding keys, duplicate numbering, and display-cache invariants.
#[gpui::test]
fn internal_performance_probe_mixed_heading_vs_paragraph_typing(cx: &mut TestAppContext) {
    cx.update(init_probe_globals);
    let target_lines = 220_000;
    let (content, _paragraph_lines, expected_outline_entries) =
        build_mixed_rich_fixture(target_lines);
    let bytes = content.len();
    let (_dir, view, vcx) = open_probe_view("mixed_220k_heading_paragraph.md", &content, cx);
    render_frames(vcx, &view, 3);
    let initial = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    assert_eq!(initial.doc_lines as usize, target_lines);
    assert_eq!(initial.doc_len as usize, bytes);
    assert_eq!(initial.prepared_revision, Some(initial.revision));
    println!(
        "M13PROBE_FIXTURE fixture=mixed_220k_lines lines={} bytes={bytes} virtual={} \
         logical_roots={} materialized={} rows={} expected_outline_entries={expected_outline_entries} \
         outline_rebuilds={} visible_cache_rebuilds={}",
        initial.doc_lines,
        initial.virtual_enabled,
        initial.logical_roots,
        initial.materialized.len(),
        initial.rows,
        initial.derived.outline_rebuilds,
        initial.cache_rebuilds,
    );
    let mut failures = Vec::new();
    for (mode, target, line, kind) in [
        (
            "uninitialized",
            "paragraph_line5",
            4usize,
            BlockKind::Paragraph,
        ),
        (
            "uninitialized",
            "heading_line3",
            2usize,
            BlockKind::Heading { level: 2 },
        ),
    ] {
        run_m13_probe_edit(&view, vcx, mode, target, line, kind, &mut failures);
    }
    let before_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    let demand_started = Instant::now();
    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let demand_wall_us = u64::try_from(demand_started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    let line3_title = outline
        .entries
        .iter()
        .find(|entry| entry.source_line == 3)
        .map(|entry| entry.title.to_string());
    if outline.entries.len() != expected_outline_entries {
        failures.push(format!(
            "demand: outline entries {} != {expected_outline_entries}",
            outline.entries.len()
        ));
    }
    if line3_title.as_deref() != Some("小节 1x") {
        failures.push(format!(
            "demand: heading title changed before outline demand: {line3_title:?}"
        ));
    }
    if after_demand.outline_rebuilds != before_demand.outline_rebuilds + 1 {
        failures.push(format!(
            "demand: outline must build once, delta={}",
            after_demand.outline_rebuilds - before_demand.outline_rebuilds
        ));
    }
    println!(
        "M13PROBE_DEMAND entries={} wall_us={demand_wall_us} \
         outline_rebuilds_delta={} line3_title={:?}",
        outline.entries.len(),
        after_demand.outline_rebuilds - before_demand.outline_rebuilds,
        line3_title,
    );
    for (mode, target, line, kind) in [
        (
            "initialized",
            "paragraph_line5",
            4usize,
            BlockKind::Paragraph,
        ),
        (
            "initialized",
            "heading_line3",
            2usize,
            BlockKind::Heading { level: 2 },
        ),
    ] {
        run_m13_probe_edit(&view, vcx, mode, target, line, kind, &mut failures);
    }
    let before_final = vcx.read(|cx| view.read(cx).derived_info_metrics());
    let final_outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let final_line3_title = final_outline
        .entries
        .iter()
        .find(|entry| entry.source_line == 3)
        .map(|entry| entry.title.to_string());
    let final_metrics = vcx.read(|cx| view.read(cx).derived_info_metrics());
    if final_line3_title.as_deref() != Some("小节 1xx") {
        failures.push(format!(
            "final: outline did not track heading title: {final_line3_title:?}"
        ));
    }
    if final_outline.entries.len() != expected_outline_entries {
        failures.push(format!(
            "final: outline entries {} != {expected_outline_entries}",
            final_outline.entries.len()
        ));
    }
    if final_metrics.outline_rebuilds != before_final.outline_rebuilds {
        failures.push(format!(
            "final: repeated outline read/rebuilds changed: {} -> {}",
            before_final.outline_rebuilds, final_metrics.outline_rebuilds
        ));
    }
    println!(
        "M13PROBE_FINAL entries={} final_line3_title={:?} outline_rebuilds={} \
         outline_shift_updates={} outline_rebuilds_unchanged={}",
        final_outline.entries.len(),
        final_line3_title,
        final_metrics.outline_rebuilds,
        final_metrics.outline_shift_updates,
        final_metrics.outline_rebuilds == before_final.outline_rebuilds,
    );
    if !failures.is_empty() {
        panic!("M13 probe invariant failures: {failures:#?}");
    }
}

/// In a non-virtual document (<=256 roots, <=512KB), typing continuously at the end of a heading while the outline is uninitialized,
/// observe whether heading-key refresh degenerates into copying all non-heading block text per keystroke; timing prints only, no thresholds.
#[gpui::test]
fn internal_performance_probe_nonvirtual_uninitialized_heading_typing(cx: &mut TestAppContext) {
    cx.update(init_probe_globals);
    let mut source = String::from("## 标题\n\n");
    for index in 0..220usize {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Paragraph {index} {}", "x".repeat(1800)));
    }
    source.push('\n');
    let (_dir, view, vcx) = open_probe_view("nonvirtual-heading.md", &source, cx);
    render_frames(vcx, &view, 3);
    let initial = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    assert!(!initial.virtual_enabled);
    assert_eq!(initial.derived.outline_rebuilds, 0);
    let heading = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| matches!(visible.entity.read(cx).kind(), BlockKind::Heading { .. }))
            .expect("nonvirtual probe heading")
            .entity
            .clone()
    });
    let mut handler_walls = Vec::new();
    for ch in ["a", "b", "c"] {
        let ch = ch.to_owned();
        let started = Instant::now();
        vcx.update(|window, cx| {
            heading.update(cx, |block, cx| {
                let caret = block.display_text().len();
                block.selected_range = caret..caret;
                block.replace_text_in_range(None, &ch, window, cx);
            });
        });
        handler_walls.push(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    render_frames(vcx, &view, 2);
    vcx.run_until_parked();
    let after = vcx.read(|cx| collect_snapshot(view.read(cx), cx));
    assert_eq!(after.revision, initial.revision + 3);
    assert_eq!(after.derived.outline_rebuilds, 0);
    let demand_started = Instant::now();
    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let demand_wall_us = u64::try_from(demand_started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(outline.entries.len(), 1);
    assert_eq!(outline.entries[0].title.as_ref(), "标题abc");
    assert_eq!(after_demand.outline_rebuilds, 1);
    println!(
        "M13BPROBE_NONVIRTUAL lines={} bytes={} roots={} virtual={} title_handler_wall_us={:?} \
         outline_rebuilds_delta={} visible_cache_rebuilds_delta={} \
         demand_wall_us={demand_wall_us} demand_entries={} final_title={}",
        initial.doc_lines,
        initial.doc_len,
        initial.logical_roots,
        initial.virtual_enabled,
        handler_walls,
        after.derived.outline_rebuilds - initial.derived.outline_rebuilds,
        after.cache_rebuilds - initial.cache_rebuilds,
        outline.entries.len(),
        outline.entries[0].title,
    );
}

/// Internal performance probe entry: covers single-character input at the start/middle/end of long/short mixed plain paragraphs in 1k-line and 100k-line documents,
/// plus the stale-result rejection scenario; all assertions target stable invariants only, time fields print for human and evidence-document reference.
#[gpui::test]
fn internal_performance_probe_paragraph_typing_reports_existing_counters(cx: &mut TestAppContext) {
    cx.update(init_probe_globals);
    let policy = ResourcePolicy::default();
    let limits = format!(
        "M9PROBE_LIMITS projection_sync_budget_ms={} layout_cache_default={:?} \
         layout_deferred_blocks_per_frame={} resource_max_concurrent={} resource_max_queued={} \
         resource_max_entries={} resource_cache_budget_bytes={} resource_offscreen_budget_bytes={} \
         resource_task_timeout_ms={} resource_per_kind={:?} render_asset_default_budget_bytes={} \
         layout_cache_defaults={:?}",
        MarkdownView::PROJECTION_SYNC_BUDGET_MS,
        LayoutCacheBudget::default(),
        DEFAULT_DEFERRED_BLOCKS_PER_FRAME,
        policy.max_concurrent,
        policy.max_queued,
        policy.max_entries,
        policy.cache_budget_bytes,
        policy.offscreen_cache_budget_bytes,
        policy.task_timeout_ms,
        policy.per_kind_concurrency,
        DEFAULT_CACHE_BUDGET_BYTES,
        (
            DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES,
            DEFAULT_TASK_TIMEOUT_MS,
            LayoutCacheBudget::default()
        ),
    );
    println!("{limits}");

    let plain_1k = build_mixed_paragraph_fixture(500);
    run_fixture_probe(
        cx,
        "1k_lines",
        &plain_1k,
        1_000,
        &[("head", 0), ("mid", 500), ("end", 998)],
        0,
    );
    let plain_100k = build_mixed_paragraph_fixture(50_000);
    run_fixture_probe(
        cx,
        "100k_lines",
        &plain_100k,
        100_000,
        &[("head", 0), ("mid", 50_000), ("end", 99_998)],
        0,
    );
    let (rich_1k, rich_1k_lines, rich_1k_outline) = build_mixed_rich_fixture(1_000);
    let rich_1k_positions = [
        ("head", rich_1k_lines[0]),
        ("mid", rich_1k_lines[rich_1k_lines.len() / 2]),
        ("end", *rich_1k_lines.last().expect("mixed end paragraph")),
    ];
    run_fixture_probe(
        cx,
        "mixed_1k_lines",
        &rich_1k,
        1_000,
        &rich_1k_positions,
        rich_1k_outline,
    );
    let (rich_100k, rich_100k_lines, rich_100k_outline) = build_mixed_rich_fixture(100_000);
    let rich_100k_positions = [
        ("head", rich_100k_lines[0]),
        ("mid", rich_100k_lines[rich_100k_lines.len() / 2]),
        ("end", *rich_100k_lines.last().expect("mixed end paragraph")),
    ];
    run_fixture_probe(
        cx,
        "mixed_100k_lines",
        &rich_100k,
        100_000,
        &rich_100k_positions,
        rich_100k_outline,
    );
    run_stale_rejection_probe(cx);
}
