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

#[path = "internal_performance_probe_tests/measurements.rs"]
mod measurements;
#[path = "internal_performance_probe_tests/probe.rs"]
mod probe;

use measurements::*;
