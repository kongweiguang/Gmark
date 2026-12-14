// @author kongweiguang

//! 本地离线拼写检查防抖调度：当 `MarkdownEditorSettings::spell_check` 开启时，
//! 对可见正文块异步调用 `gmark_infrastructure::spellcheck` 并回写 `Block::spelling_diagnostics`；
//! 关闭或切换至纯源码模式时即时清空全部拼写波浪线。

use std::sync::Arc;
use std::time::Duration;

use gmark_application::SpellingDiagnostic as AppSpellingDiagnostic;
use gmark_infrastructure::spellcheck::check_spelling;
use gpui::{Context, Entity, EntityId, WeakEntity};

use crate::blocks::Block;
use crate::settings::MarkdownEditorSettings;

use super::{MarkdownView, MarkdownViewMode};

const SPELLCHECK_IDLE_DELAY: Duration = Duration::from_millis(200);
const MAX_VISIBLE_SPELLCHECK_BLOCKS: usize = 64;

fn convert_diagnostics(
    raw: Vec<gmark_infrastructure::spellcheck::SpellingDiagnostic>,
) -> Vec<AppSpellingDiagnostic> {
    raw.into_iter()
        .map(|item| AppSpellingDiagnostic {
            range: item.range,
            original: item.original,
            message: item.message,
            replacements: item.replacements,
        })
        .collect()
}

/// 过滤掉与行内代码、图片、公式、脚注、自动链接及展开语法定界符/链接目标重叠的诊断，
/// 避免路径、URL、LaTeX 与代码标识符被误标红波浪线或被右键纠错破坏。
pub(crate) fn filter_spelling_diagnostics(
    block: &Block,
    diagnostics: Vec<AppSpellingDiagnostic>,
) -> Arc<[AppSpellingDiagnostic]> {
    if !is_block_spellcheck_eligible(block) || diagnostics.is_empty() {
        return Arc::default();
    }
    let display_text = block.display_text();
    let excluded = block.spellcheck_excluded_ranges();
    diagnostics
        .into_iter()
        .filter(|diagnostic| {
            let range = &diagnostic.range;
            range.start < range.end
                && range.end <= display_text.len()
                && display_text.is_char_boundary(range.start)
                && display_text.is_char_boundary(range.end)
                && !excluded
                    .iter()
                    .any(|skip| range.start < skip.end && skip.start < range.end)
        })
        .collect::<Vec<_>>()
        .into()
}

fn is_block_spellcheck_eligible(block: &Block) -> bool {
    !block.is_source_raw_mode()
        && !block.kind().is_atomic_structural()
        && !block.kind().is_code_block()
        && !block.renders_as_standalone_image()
        && !block.display_text().trim().is_empty()
}

enum SpellcheckScan<'a> {
    Full,
    ActiveOnly,
    Roots {
        changed_roots: &'a [Entity<Block>],
        removed_entities: &'a [EntityId],
    },
}

impl MarkdownView {
    /// 外部或测试主动触发一次拼写检查状态同步（遵循防抖与开关状态）。
    pub fn refresh_spellcheck(&mut self, cx: &mut Context<Self>) {
        self.sync_spellcheck_state(cx);
    }

    /// 依据当前 `MarkdownEditorSettings::spell_check` 与视图模式按块文本依赖增量调度拼写。
    pub(super) fn sync_spellcheck_state(&mut self, cx: &mut Context<Self>) {
        self.sync_spellcheck_state_impl(SpellcheckScan::Full, cx);
    }

    /// 普通键入/提交只检查当前编辑块，避免每个字符都扫描全部可见块与表格单元格。
    pub(super) fn sync_spellcheck_after_block_change(&mut self, cx: &mut Context<Self>) {
        self.sync_spellcheck_state_impl(SpellcheckScan::ActiveOnly, cx);
    }

    /// 投影安装只检查本轮新增/替换根及其表格单元格，并移除卸载实体缓存，
    /// 避免大文档尾帧仍按可见块全量扫描。
    pub(super) fn sync_spellcheck_after_roots_change(
        &mut self,
        changed_roots: &[Entity<Block>],
        removed_entities: &[EntityId],
        cx: &mut Context<Self>,
    ) {
        self.sync_spellcheck_state_impl(
            SpellcheckScan::Roots {
                changed_roots,
                removed_entities,
            },
            cx,
        );
    }

    fn sync_spellcheck_state_impl(&mut self, scan: SpellcheckScan<'_>, cx: &mut Context<Self>) {
        self.sync_derived_state(cx);
        let enabled = MarkdownEditorSettings::spell_check(cx);
        let was_active = self.spellcheck_diagnostics_active;
        self.last_spell_check_enabled = enabled;

        if !enabled || self.view_mode == MarkdownViewMode::Source {
            self.spellcheck_task = None;
            if was_active {
                self.clear_all_spelling_diagnostics(cx);
                self.clear_spellcheck_derived_cache();
            }
            self.spellcheck_diagnostics_active = false;
            return;
        }
        self.spellcheck_diagnostics_active = true;

        let mut targets: Vec<(WeakEntity<Block>, EntityId, String)> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        let mut visible_entity_ids = Vec::new();

        if let Some(active) = self.active_editable_block(cx) {
            collect_spellcheck_target(
                self,
                &active,
                cx,
                &mut seen_ids,
                &mut targets,
                &mut visible_entity_ids,
            );
        }
        match scan {
            SpellcheckScan::Full => {
                let visible_blocks = self
                    .visible_blocks_after_folds(cx)
                    .into_iter()
                    .map(|visible| visible.entity)
                    .collect::<Vec<_>>();
                for entity in &visible_blocks {
                    collect_spellcheck_target(
                        self,
                        entity,
                        cx,
                        &mut seen_ids,
                        &mut targets,
                        &mut visible_entity_ids,
                    );
                }
                for binding in self.table_cells.values() {
                    visible_entity_ids.push(binding.cell.entity_id());
                }
                self.retain_spellcheck_entities(&visible_entity_ids);
            }
            SpellcheckScan::ActiveOnly => {}
            SpellcheckScan::Roots {
                changed_roots,
                removed_entities,
            } => {
                let mut changed_root_ids = std::collections::HashSet::new();
                for root in changed_roots {
                    changed_root_ids.insert(root.entity_id());
                    collect_spellcheck_subtree_targets(
                        self,
                        root,
                        cx,
                        &mut seen_ids,
                        &mut targets,
                        &mut visible_entity_ids,
                    );
                }
                let changed_table_cells = self
                    .table_cells
                    .values()
                    .filter(|binding| changed_root_ids.contains(&binding.table_block.entity_id()))
                    .map(|binding| binding.cell.clone())
                    .collect::<Vec<_>>();
                for cell in &changed_table_cells {
                    collect_spellcheck_target(
                        self,
                        cell,
                        cx,
                        &mut seen_ids,
                        &mut targets,
                        &mut visible_entity_ids,
                    );
                }
                for entity_id in removed_entities {
                    self.forget_spellcheck_checked_text(*entity_id);
                }
            }
        }

        if targets.is_empty() {
            return;
        }

        self.spellcheck_task = Some(cx.spawn(async move |weak_view, cx| {
            cx.background_executor().timer(SPELLCHECK_IDLE_DELAY).await;
            let payloads: Vec<String> = targets.iter().map(|(_, _, text)| text.clone()).collect();
            let results = cx
                .background_executor()
                .spawn(async move {
                    payloads
                        .into_iter()
                        .map(|text| convert_diagnostics(check_spelling(&text)))
                        .collect::<Vec<_>>()
                })
                .await;

            let mut checked = Vec::new();
            for ((weak_block, entity_id, expected_text), diagnostics) in
                targets.into_iter().zip(results)
            {
                let matched = weak_block
                    .update(cx, |block, cx| -> bool {
                        if !MarkdownEditorSettings::spell_check(cx) {
                            if !block.spelling_diagnostics.is_empty() {
                                block.spelling_diagnostics = Arc::default();
                                cx.notify();
                            }
                            return false;
                        }
                        // 新输入可能在后台检查期间到达；仅当正文仍匹配快照时过滤并写回，避免旧字节区间错位。
                        if block.display_text() == expected_text {
                            let filtered = filter_spelling_diagnostics(block, diagnostics);
                            if block.spelling_diagnostics != filtered {
                                block.spelling_diagnostics = filtered;
                                cx.notify();
                            }
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                if matched {
                    checked.push((entity_id, expected_text));
                }
            }
            let _ = weak_view.update(cx, |this, _| {
                for (entity_id, text) in checked {
                    this.record_spellcheck_checked_text(entity_id, text);
                }
                this.spellcheck_task = None;
            });
        }));
    }

    /// 清空文档块树及表格单元格上所有已有的拼写错误标记。
    pub(super) fn clear_all_spelling_diagnostics(&mut self, cx: &mut Context<Self>) {
        for visible in self.tree.visible_blocks() {
            clear_block_spelling_diagnostics(&visible.entity, cx);
        }
        for binding in self.table_cells.values() {
            clear_block_spelling_diagnostics(&binding.cell, cx);
        }
    }
}

/// 递归收集替换/新增根子树中的块，避免投影安装为了拼写检查遍历整篇文档。
fn collect_spellcheck_subtree_targets(
    view: &mut MarkdownView,
    entity: &Entity<Block>,
    cx: &mut Context<MarkdownView>,
    seen_ids: &mut std::collections::HashSet<EntityId>,
    targets: &mut Vec<(WeakEntity<Block>, EntityId, String)>,
    visible_entity_ids: &mut Vec<EntityId>,
) {
    collect_spellcheck_target(view, entity, cx, seen_ids, targets, visible_entity_ids);
    let children = entity.read(cx).children.clone();
    for child in &children {
        collect_spellcheck_subtree_targets(view, child, cx, seen_ids, targets, visible_entity_ids);
    }
}

/// 将单个可见块按文本依赖加入拼写目标；未变块沿用既有诊断，不重复排队 Harper 检查。
fn collect_spellcheck_target(
    view: &mut MarkdownView,
    entity: &Entity<Block>,
    cx: &mut Context<MarkdownView>,
    seen_ids: &mut std::collections::HashSet<EntityId>,
    targets: &mut Vec<(WeakEntity<Block>, EntityId, String)>,
    visible_entity_ids: &mut Vec<EntityId>,
) {
    let id = entity.entity_id();
    if !seen_ids.insert(id) {
        return;
    }
    visible_entity_ids.push(id);
    if targets.len() >= MAX_VISIBLE_SPELLCHECK_BLOCKS {
        return;
    }
    let eligible_text = entity.read_with(cx, |blk, _| {
        is_block_spellcheck_eligible(blk).then(|| blk.display_text().to_owned())
    });
    if let Some(text) = eligible_text {
        if view.spellcheck_text_already_checked(id) != Some(text.as_str()) {
            targets.push((entity.downgrade(), id, text));
        }
    } else {
        clear_block_spelling_diagnostics(entity, cx);
        view.forget_spellcheck_checked_text(id);
    }
}

fn clear_block_spelling_diagnostics(block: &Entity<Block>, cx: &mut Context<MarkdownView>) {
    block.update(cx, |blk, cx| {
        if !blk.spelling_diagnostics.is_empty() {
            blk.spelling_diagnostics = Arc::default();
            cx.notify();
        }
    });
}
