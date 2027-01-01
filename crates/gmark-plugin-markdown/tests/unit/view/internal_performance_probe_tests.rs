// @author kongweiguang

//! Internal acceptance probes: on a real `MarkdownView` / shared document, cover single-character input at the start,
//! middle, and end of ordinary long/short mixed paragraphs, reading existing internal counters and caps without asserting time thresholds.
//!
//! The `#[cfg(test)]` module under `view` is chosen because parse timing and projection runtime fields
//! are currently kept only inside `MarkdownView` with no public read-only getter; this only reads existing fields
//! without changing production logic or adding scans/instrumentation to production hot paths for counting.

use std::collections::HashMap;
use std::time::Instant;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Entity, EntityId, EntityInputHandler as _, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div,
};
use tempfile::TempDir;

use crate::assets::{
    DEFAULT_CACHE_BUDGET_BYTES, DEFAULT_OFFSCREEN_CACHE_BUDGET_BYTES, DEFAULT_TASK_TIMEOUT_MS,
    ResourcePolicy,
};
use crate::blocks::BlockKind;
use crate::projection::ProjectionUpdateStats;
use crate::render::layout_cache::{
    DEFAULT_DEFERRED_BLOCKS_PER_FRAME, LayoutCacheBudget, LayoutCacheStats,
};
use crate::view::DerivedInfoMetrics;
use crate::{
    MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory, MarkdownView,
    SharedMarkdownViewState, SharedRenderAssetManager,
};

/// Test host: GPUI executes `MarkdownView::render` only in real window views, used to sync row planning,
/// viewport materialization, and typesetting-cache statistics; no system desktop window is started.
struct ProbeHost(Entity<MarkdownView>);

impl Render for ProbeHost {
    /// Keeps the same minimal window subtree as the viewport virtualization regression, avoiding outer shells affecting row counts and layout input.
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// Snapshot of internal counters read before and after one edit; all come from existing public getters or existing internal
/// fields of `MarkdownView`; missing metrics are not fabricated here.
#[derive(Clone, Debug)]
struct ProbeSnapshot {
    revision: u64,
    doc_len: u64,
    doc_lines: u64,
    sync_updates: u64,
    fallbacks: u64,
    installs: u64,
    tasks_started: u64,
    tasks_cancelled: u64,
    results_rejected: u64,
    staged_batches: u64,
    staged_pending: bool,
    active_jobs: usize,
    pending_jobs: usize,
    prepared_revision: Option<u64>,
    pending_recovery: bool,
    last_parse_duration_us: u64,
    last_sync_duration_us: u64,
    last_sync_span_bytes: usize,
    sync_probe_ready: bool,
    last_stats: Option<ProjectionUpdateStats>,
    derived: DerivedInfoMetrics,
    layout: LayoutCacheStats,
    layout_budget: LayoutCacheBudget,
    assets_resident: usize,
    virtual_enabled: bool,
    materialized: Vec<usize>,
    logical_roots: usize,
    rows: usize,
    creations: u64,
    releases: u64,
    window_updates: u64,
    subscriptions: usize,
    table_cells: usize,
    remeasure_requests: u64,
    char_count_recomputes: u64,
    cache_rebuilds: u64,
}

/// Initializes GPUI test globals; consistent with existing Markdown integration tests, avoiding missing default theme/prefs causing
/// view construction or rendering input drift.
fn init_probe_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// Generates a plain-paragraph long/short mixed document: short and long paragraphs alternate, one line per paragraph with a blank line between, file ends with a newline.
/// The line count is fixed at `paragraph_count * 2` (including the trailing newline split) for stable start/middle/end positioning.
fn build_mixed_paragraph_fixture(paragraph_count: usize) -> String {
    let mut source = String::with_capacity(paragraph_count * 96);
    for index in 0..paragraph_count {
        if index > 0 {
            source.push_str("\n\n");
        }
        if index % 2 == 0 {
            source.push_str(&format!("Paragraph {index} short line."));
        } else {
            source.push_str(&format!("Paragraph {index} long line"));
            source.push_str(
                " with ordinary words and phrases for local typing checks; repeated mixed short and long paragraph text.",
            );
        }
    }
    source.push('\n');
    source
}

/// Generates a realistic mixed document (headings, long/short paragraphs, nested lists, quotes, tables, formulas, code, tasks, and footnotes):
/// periodic blocks keep headings/footnotes evenly distributed, returning the plain-paragraph target lines and expected outline entry count for same-criteria re-verification.
fn build_mixed_rich_fixture(target_lines: usize) -> (String, Vec<usize>, usize) {
    fn cycle_lines(cycle: usize) -> Vec<String> {
        let long_line = "这是一段用于测量长行折行与局部重排的基准文字，包含中文、English words、数字 0123456789 与标点符号；".repeat(4);
        vec![
            format!("# 章节 {cycle}"),
            String::new(),
            format!("## 小节 {cycle}"),
            String::new(),
            format!("Plain paragraph {cycle} for local typing checks."),
            String::new(),
            long_line,
            String::new(),
            format!("- 一级列表项 {cycle}"),
            format!("  - 二级嵌套项 {cycle}-a"),
            format!("    - 三级嵌套项 {cycle}-b"),
            format!("- 同级续项 {cycle}"),
            String::new(),
            format!("> 引用块 {cycle}：用于评估引用与段落布局。"),
            String::new(),
            "| 列 A | 列 B | 列 C |".to_owned(),
            "| --- | --- | --- |".to_owned(),
            format!("| row-{cycle} | value-{cycle} | 说明 {cycle} |"),
            format!("| row-{cycle}-b | value-{cycle}-b | 补充 {cycle} |"),
            String::new(),
            format!("行内公式 $E = mc^2 + a_{{{cycle}}}^2$ 与独立公式："),
            String::new(),
            "$$".to_owned(),
            format!("\\int_0^1 x^{{{cycle}}} \\, dx = \\frac{{1}}{{{cycle} + 1}}"),
            "$$".to_owned(),
            String::new(),
            "```rust".to_owned(),
            format!("let value_{cycle} = {cycle};"),
            "```".to_owned(),
            String::new(),
            format!("- [x] 已完成任务 {cycle}"),
            format!("- [ ] 待办任务 {cycle}"),
            String::new(),
            format!("脚注引用[^fn-{cycle}]。"),
            String::new(),
            format!("[^fn-{cycle}]: 脚注内容 {cycle}。"),
            String::new(),
            format!("> [!NOTE] 提示块 {cycle}"),
            format!("> 提示正文 {cycle}"),
            String::new(),
        ]
    }

    let cycle_len = cycle_lines(0).len();
    let target_content_lines = target_lines.saturating_sub(1);
    let max_cycles = target_content_lines / cycle_len;
    let mut lines: Vec<String> = Vec::with_capacity(target_content_lines);
    let mut paragraph_lines = Vec::with_capacity(max_cycles);
    for cycle in 1..=max_cycles {
        paragraph_lines.push(lines.len() + 4);
        lines.extend(cycle_lines(cycle));
    }
    let mut outline_entries = max_cycles * 2;
    let mut fill = 1usize;
    while lines.len() < target_content_lines {
        lines.push(format!("## 基准填充行 {fill}"));
        outline_entries += 1;
        fill += 1;
    }
    let mut source = lines.join("\n");
    source.push('\n');
    (source, paragraph_lines, outline_entries)
}

/// Opens a real on-disk Markdown view and mounts the minimal window host; the TempDir stays alive with the return value until this scenario ends.
fn open_probe_view<'a>(
    file_name: &str,
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("probe tempdir");
    let path = dir.path().join(file_name);
    std::fs::write(&path, content).expect("write probe fixture");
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
            .expect("open probe markdown view")
            .markdown_view()
            .clone()
    });
    let host = view.clone();
    let (_, vcx) = cx.add_window_view(move |_, _| ProbeHost(host));
    vcx.run_until_parked();
    (dir, view, vcx)
}

/// Drives real render frames and waits for the GPUI task queue to drain, letting row planning, viewport materialization, typesetting cache, and resource binding
/// advance along the real application path; no fixed delays are added.
fn render_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, frames: usize) {
    for _ in 0..frames {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// Advances background projection/chunked installation in a bounded loop until the current revision is ready; each step yields and runs GPUI tasks,
/// never using time thresholds to judge completion; exceeding the bound returns false for the caller to assert and locate the stall.
fn settle_projection(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) -> bool {
    for _ in 0..96 {
        vcx.run_until_parked();
        let done = vcx.read(|cx| {
            let view_ref = view.read(cx);
            !view_ref.projection_staged_install_pending()
                && view_ref.projection_active_jobs() == 0
                && view_ref.projection_pending_jobs() == 0
                && view_ref.prepared_projection_revision() == Some(view_ref.document().revision())
        });
        if done {
            return true;
        }
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                let _ = view.poll_staged_projection_install(cx);
            });
        });
    }
    false
}

/// Collects the current view's internal counters; uses existing getters and internal fields, staying read-only without triggering recomputation or full scans.
fn collect_snapshot(view: &MarkdownView, cx: &App) -> ProbeSnapshot {
    ProbeSnapshot {
        revision: view.document().revision(),
        doc_len: view.document().len(),
        doc_lines: view.document().line_count(),
        sync_updates: view.projection_sync_updates(),
        fallbacks: view.projection_fallbacks(),
        installs: view.projection_installs(),
        tasks_started: view.projection_tasks_started(),
        tasks_cancelled: view.projection_tasks_cancelled(),
        results_rejected: view.projection_results_rejected(),
        staged_batches: view.projection_staged_install_batches(),
        staged_pending: view.projection_staged_install_pending(),
        active_jobs: view.projection_active_jobs(),
        pending_jobs: view.projection_pending_jobs(),
        prepared_revision: view.prepared_projection_revision(),
        pending_recovery: view.has_pending_recovery_input(),
        last_parse_duration_us: view.projection_runtime.last_parse_duration_us,
        last_sync_duration_us: view.projection_runtime.last_sync_incremental_duration_us,
        last_sync_span_bytes: view.projection_runtime.last_sync_incremental_span_bytes,
        sync_probe_ready: view.projection_runtime.sync_incremental_probe_ready,
        last_stats: view.projection_last_stats(),
        derived: view.derived_info_metrics(),
        layout: view.layout_cache_stats(cx),
        layout_budget: view.layout_cache_budget(cx),
        assets_resident: view.render_assets.resident_bytes(),
        virtual_enabled: view.virtual_materialization_enabled(),
        materialized: view.virtual_materialized_root_indices(),
        logical_roots: view.logical_root_count(),
        rows: view.rendered_virtual_row_count(),
        creations: view.virtual_entity_creations(),
        releases: view.virtual_entity_releases(),
        window_updates: view.virtual_window_updates(),
        subscriptions: view.block_subscription_count(),
        table_cells: view.virtual_table_cell_count(),
        remeasure_requests: view.rendered_remeasure_row_count(),
        char_count_recomputes: view.char_count_recompute_count(),
        cache_rebuilds: view.visible_render_cache_rebuild_count(),
    }
}

/// Records the `record_id -> EntityId` mapping of currently materialized visible roots, used to verify by stable identity whether plain input
/// truly reuses entities rather than only comparing counts.
fn visible_entity_identity_map(view: &MarkdownView, cx: &App) -> HashMap<u128, EntityId> {
    view.tree()
        .visible_blocks()
        .iter()
        .map(|visible| {
            (
                visible.entity.read(cx).record.id.as_u128(),
                visible.entity.entity_id(),
            )
        })
        .collect()
}

/// Reads the current text of a given source line (without the trailing newline) for per-line verification, without scanning the whole body.
fn document_line_text(view: &MarkdownView, line: usize) -> String {
    let range = view
        .document()
        .line_range(line as u64)
        .expect("probe target line range");
    view.document()
        .read_text_range(range)
        .expect("probe target line text")
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

/// Report payload for one plain-paragraph keystroke; fields are grouped to avoid further parameter bloat in the report function and to ease reuse
/// in other real-view scenarios.
struct PositionReport<'a> {
    fixture: &'a str,
    position: &'a str,
    target_line: usize,
    before_text: &'a str,
    after_text: &'a str,
    handler_wall_us: u64,
    before: &'a ProbeSnapshot,
    immediate: &'a ProbeSnapshot,
    after: &'a ProbeSnapshot,
    reused_entities: usize,
    visible_before: usize,
    visible_after: usize,
}

/// Outputs all existing counters and their deltas before/after one plain-paragraph keystroke; time fields print only as observations,
/// and the test asserts no time thresholds.
fn print_position_report(report: &PositionReport<'_>) {
    let PositionReport {
        fixture,
        position,
        target_line,
        before_text,
        after_text,
        handler_wall_us,
        before,
        immediate,
        after,
        reused_entities,
        visible_before,
        visible_after,
    } = *report;
    let stats_text = format!("{:?}", after.last_stats);
    let derived = &after.derived;
    let layout_before = &before.layout;
    let layout_after = &after.layout;
    println!(
        "M9PROBE_POSITION fixture={fixture} position={position} target_line={target_line} \
         before_text_bytes={} after_text_bytes={} \
         doc_revision={} doc_prev_revision={} doc_lines={} doc_prev_lines={} doc_bytes={} doc_prev_bytes={} \
         sync_updates={} sync_delta={} fallbacks={} fallbacks_delta={} installs_delta={} tasks_started_delta={} \
         tasks_cancelled_delta={} results_rejected_delta={} staged_batches_delta={} staged_pending={} \
         immediate_sync_delta={} immediate_fallbacks_delta={} immediate_tasks_started_delta={} \
         immediate_installs_delta={} immediate_rejected_delta={} immediate_active_jobs={} immediate_pending_jobs={} \
         final_active_jobs={} final_pending_jobs={} prepared_revision={:?} pending_recovery={}",
        before_text.len(),
        after_text.len(),
        after.revision,
        before.revision,
        after.doc_lines,
        before.doc_lines,
        after.doc_len,
        before.doc_len,
        after.sync_updates,
        after.sync_updates - before.sync_updates,
        after.fallbacks,
        after.fallbacks - before.fallbacks,
        after.installs - before.installs,
        after.tasks_started - before.tasks_started,
        after.tasks_cancelled - before.tasks_cancelled,
        after.results_rejected - before.results_rejected,
        after.staged_batches - before.staged_batches,
        after.staged_pending,
        immediate.sync_updates - before.sync_updates,
        immediate.fallbacks - before.fallbacks,
        immediate.tasks_started - before.tasks_started,
        immediate.installs - before.installs,
        immediate.results_rejected - before.results_rejected,
        immediate.active_jobs,
        immediate.pending_jobs,
        after.active_jobs,
        after.pending_jobs,
        after.prepared_revision,
        after.pending_recovery,
    );
    println!(
        "M9PROBE_PARSE fixture={fixture} position={position} \
         last_parse_us={} last_sync_us={} last_sync_span_bytes={} probe_ready={} \
         stats={stats_text} stats_scanned_bytes={:?} stats_scanned_lines={:?} stats_rescanned_regions={:?} \
         stats_reused_prefix={:?} stats_reused_suffix={:?} stats_structural_entries={:?} stats_tree_nodes={:?}",
        after.last_parse_duration_us,
        after.last_sync_duration_us,
        after.last_sync_span_bytes,
        after.sync_probe_ready,
        after.last_stats.map(|stats| stats.scanned_bytes),
        after.last_stats.map(|stats| stats.scanned_lines),
        after.last_stats.map(|stats| stats.rescanned_regions),
        after.last_stats.map(|stats| stats.reused_prefix_regions),
        after.last_stats.map(|stats| stats.reused_suffix_regions),
        after.last_stats.map(|stats| stats.structural_entries),
        after.last_stats.map(|stats| stats.tree_nodes_allocated),
    );
    println!(
        "M9PROBE_DERIVED fixture={fixture} position={position} \
         mutation_batches_delta={} mutation_fallbacks_delta={} incremental_char_delta={} \
         full_char_delta={} background_char_delta={} outline_rebuilds_delta={} outline_shift_delta={} \
         footnote_refresh_delta={} footnote_skipped_delta={} reference_delta={} \
         after_metrics={derived:?} char_count_recomputes_delta={}",
        derived.mutation_batches - before.derived.mutation_batches,
        derived.mutation_fallbacks - before.derived.mutation_fallbacks,
        derived.incremental_char_updates - before.derived.incremental_char_updates,
        derived.full_char_recomputes - before.derived.full_char_recomputes,
        derived.background_char_recomputes - before.derived.background_char_recomputes,
        derived.outline_rebuilds - before.derived.outline_rebuilds,
        derived.outline_shift_updates - before.derived.outline_shift_updates,
        derived.footnote_dependency_refreshes - before.derived.footnote_dependency_refreshes,
        derived.footnote_skipped_updates - before.derived.footnote_skipped_updates,
        derived.reference_dependency_changes - before.derived.reference_dependency_changes,
        after.char_count_recomputes - before.char_count_recomputes,
    );
    println!(
        "M9PROBE_LAYOUT fixture={fixture} position={position} \
         rows_before={} rows_after={} materialized_before={} materialized_after={} logical_roots={} \
         virtual_enabled={} layout_budget={:?} layout_before={layout_before:?} layout_after={layout_after:?} \
         layout_computations_delta={} layout_hits_delta={} layout_misses_delta={} evictions_delta={} \
         invalidations_delta={} mutation_invalidations_delta={} resource_invalidations_delta={} \
         viewport_refreshes_delta={} deferred_scheduled_delta={} deferred_processed_delta={} \
         assets_resident={} visible_cache_rebuilds_delta={} remeasure_requests_delta={} table_cells={}",
        before.rows,
        after.rows,
        before.materialized.len(),
        after.materialized.len(),
        after.logical_roots,
        after.virtual_enabled,
        after.layout_budget,
        layout_after.layout_computations - layout_before.layout_computations,
        layout_after.cache_hits - layout_before.cache_hits,
        layout_after.misses - layout_before.misses,
        layout_after.evictions - layout_before.evictions,
        layout_after.invalidations - layout_before.invalidations,
        layout_after.mutation_invalidations - layout_before.mutation_invalidations,
        layout_after.resource_invalidations - layout_before.resource_invalidations,
        layout_after.viewport_refreshes - layout_before.viewport_refreshes,
        layout_after.deferred_scheduled - layout_before.deferred_scheduled,
        layout_after.deferred_processed - layout_before.deferred_processed,
        after.assets_resident,
        after.cache_rebuilds - before.cache_rebuilds,
        after.remeasure_requests - before.remeasure_requests,
        after.table_cells,
    );
    println!(
        "M9PROBE_ENTITIES fixture={fixture} position={position} \
         visible_before={visible_before} visible_after={visible_after} reused_entities={reused_entities} \
         creations_before={} creations_after={} creations_delta={} releases_delta={} window_updates_delta={} \
         subscriptions_before={} subscriptions_after={} \
         handler_wall_us={handler_wall_us} time_boundary=informational_not_asserted",
        before.creations,
        after.creations,
        after.creations - before.creations,
        after.releases - before.releases,
        after.window_updates - before.window_updates,
        before.subscriptions,
        after.subscriptions,
    );
}

#[path = "internal_performance_probe_tests/measurements.rs"]
mod measurements;
#[path = "internal_performance_probe_tests/probe.rs"]
mod probe;

use measurements::*;
