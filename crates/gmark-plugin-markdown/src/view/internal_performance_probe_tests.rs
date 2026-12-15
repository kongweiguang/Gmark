// @author kongweiguang

//! 内部验收探针：在真实 `MarkdownView` / 共享文档上覆盖普通长短混排段落的文首、
//! 文中、文末单字符输入，读取已有内部计数与上限，不对耗时设置断言阈值。
//!
//! 选择放在 `view` 的 `#[cfg(test)]` 模块，是因为解析耗时计时与投影运行态字段
//! 目前只在 `MarkdownView` 内部保存，尚无公开只读 getter；这里仅读取现有字段，
//! 不改变生产逻辑，也不为了计数在生产热路径增加扫描或埋点。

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

/// 测试宿主：GPUI 只在真实窗口视图中执行 `MarkdownView::render`，用于同步行计划、
/// 视口物化与排版缓存统计；不启动系统桌面窗口。
struct ProbeHost(Entity<MarkdownView>);

impl Render for ProbeHost {
    /// 与视口虚拟化回归保持同一最小窗口子树，避免外层壳层影响行数与布局输入。
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// 一次编辑前后读取到的内部计数快照；全部来自现有公开 getter 或 `MarkdownView`
/// 现有内部字段，缺失指标不会在此伪造。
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

/// 初始化 GPUI 测试全局；与现有 Markdown 集成测试一致，避免默认主题/偏好缺失导致
/// 视图构造或渲染输入漂移。
fn init_probe_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

/// 生成普通段落长短混排文档：短段与长段交替，每段一行、段间空一行，文件以换行结尾。
/// 行数固定为 `paragraph_count * 2`（含末尾换行切分），便于稳定定位文首/文中/文末。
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

/// 生成实际混排文档（标题、长短段落、嵌套列表、引用、表格、公式、代码、任务与脚注）：
/// 周期块保证标题/脚注稳定分布，返回普通段落目标行与期望大纲条目数供同口径复验。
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

/// 打开真实磁盘 Markdown 视图并挂载最小窗口宿主；TempDir 随返回值保活直到本场景结束。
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

/// 驱动真实渲染帧并等待 GPUI 任务队列清空，让行计划、视口物化、排版缓存与资源绑定
/// 按真实应用路径推进；不加入固定延时。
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

/// 有界推进后台投影/分帧安装直到当前修订就绪；每一步都让出并执行 GPUI 任务，
/// 不使用时间阈值判断完成，超界返回 false 由调用方断言并定位卡点。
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

/// 采集当前视图内部计数；使用现有 getter 与内部字段，保持只读，不触发重算或全量扫描。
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

/// 记录当前已物化可见根的 `record_id -> EntityId` 映射，用于按稳定身份核对普通输入
/// 是否真正复用实体，而非只比较数量。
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

/// 读取指定源码行的当前文本文本（去掉行尾换行）用于逐行核对，不扫描整篇正文。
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

/// 一次普通段落按键的报告载荷；集中字段避免报告函数参数继续膨胀，也便于后续复用
/// 到其他真实视图场景。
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

/// 输出一次普通段落按键前后的全部已有计数与差值；耗时字段只作为观测值打印，
/// 测试不断言任何耗时阈值。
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

/// 对一个 fixture 的文首/文中/文末执行真实输入处理器单字符输入，并核对内容、修订、
/// 投影一致性与稳定实体复用不变量；耗时只打印为观测值，不参与断言。
fn run_fixture_probe(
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

/// 独立旧结果拒绝场景：用真实共享文档先触发后台投影，在首个结果完成前继续修订，
/// 验证只保留一个最新待办、旧结果被拒绝且迟到结果不覆盖最新正文。
fn run_stale_rejection_probe(cx: &mut TestAppContext) {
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

/// 内部探针日志使用的块类型标签，避免为同一目标重复传入文本参数。
fn probe_kind_label(kind: &BlockKind) -> &'static str {
    match kind {
        BlockKind::Heading { .. } => "heading",
        BlockKind::Paragraph => "paragraph",
        _ => "other",
    }
}

/// 在混排文首第 3 行 H2 标题与第 5 行普通段落上执行真实输入处理器单字符输入，
/// 分别覆盖大纲未初始化/已初始化两种状态；耗时与计数只打印，不变量失败延后统一报告。
fn run_m13_probe_edit(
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

/// 新增 M13 混排文首对比探针：真实 mixed 文档第 3 行 H2 标题与第 5 行普通段落，
/// 在大纲未初始化与已初始化状态下各按一键，核对按需大纲、折叠键、重复编号和展示缓存不变量。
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

/// 非虚拟文档（根数≤256、大小≤512KB）在大纲未初始化时于标题末尾连续键入，
/// 观测标题键刷新是否退化为每键复制所有非标题块文本；耗时只打印，不设阈值。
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

/// 内部性能探针入口：覆盖 1k 行与 100k 行长短混排普通段落的文首/文中/文末单字符输入，
/// 并附加旧结果拒绝场景；所有断言只针对稳定不变量，耗时字段仅打印供人工与证据文档引用。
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
