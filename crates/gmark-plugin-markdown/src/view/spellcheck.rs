// @author kongweiguang

//! 本地离线拼写检查防抖调度：当 `MarkdownEditorSettings::spell_check` 开启时，
//! 对可见正文块异步调用 `gmark_infrastructure::spellcheck` 并回写 `Block::spelling_diagnostics`；
//! 关闭或切换至纯源码模式时即时清空全部拼写波浪线。

use std::sync::Arc;
use std::time::Duration;

use gmark_application::SpellingDiagnostic as AppSpellingDiagnostic;
use gmark_infrastructure::spellcheck::check_spelling;
use gpui::{Context, Entity, WeakEntity};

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

impl MarkdownView {
    /// 外部或测试主动触发一次拼写检查状态同步（遵循防抖与开关状态）。
    pub fn refresh_spellcheck(&mut self, cx: &mut Context<Self>) {
        self.sync_spellcheck_state(cx);
    }

    /// 依据当前 `MarkdownEditorSettings::spell_check` 与视图模式调度或清空可见块拼写标记。
    pub(super) fn sync_spellcheck_state(&mut self, cx: &mut Context<Self>) {
        let enabled = MarkdownEditorSettings::spell_check(cx);
        self.last_spell_check_enabled = enabled;
        self.spellcheck_task = None;

        if !enabled || self.view_mode == MarkdownViewMode::Source {
            self.clear_all_spelling_diagnostics(cx);
            return;
        }

        let mut targets: Vec<(WeakEntity<Block>, String)> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();

        // 优先检查当前活跃块，保证编辑响应最快。
        if let Some(active) = self.active_editable_block(cx) {
            let id = active.entity_id();
            seen_ids.insert(id);
            let eligible_text = active.read_with(cx, |blk, _| {
                is_block_spellcheck_eligible(blk).then(|| blk.display_text().to_owned())
            });
            if let Some(text) = eligible_text {
                targets.push((active.downgrade(), text));
            } else {
                clear_block_spelling_diagnostics(&active, cx);
            }
        }

        for visible in self.visible_blocks_after_folds(cx) {
            if targets.len() >= MAX_VISIBLE_SPELLCHECK_BLOCKS {
                break;
            }
            let id = visible.entity.entity_id();
            if !seen_ids.insert(id) {
                continue;
            }
            let eligible_text = visible.entity.read_with(cx, |blk, _| {
                is_block_spellcheck_eligible(blk).then(|| blk.display_text().to_owned())
            });
            if let Some(text) = eligible_text {
                targets.push((visible.entity.downgrade(), text));
            } else {
                clear_block_spelling_diagnostics(&visible.entity, cx);
            }
        }

        if targets.is_empty() {
            return;
        }

        self.spellcheck_task = Some(cx.spawn(async move |weak_view, cx| {
            cx.background_executor().timer(SPELLCHECK_IDLE_DELAY).await;
            let payloads: Vec<String> = targets.iter().map(|(_, text)| text.clone()).collect();
            let results = cx
                .background_executor()
                .spawn(async move {
                    payloads
                        .into_iter()
                        .map(|text| convert_diagnostics(check_spelling(&text)))
                        .collect::<Vec<_>>()
                })
                .await;

            for ((weak_block, expected_text), diagnostics) in targets.into_iter().zip(results) {
                let _ = weak_block.update(cx, |block, cx| {
                    if !MarkdownEditorSettings::spell_check(cx) {
                        if !block.spelling_diagnostics.is_empty() {
                            block.spelling_diagnostics = Arc::default();
                            cx.notify();
                        }
                        return;
                    }
                    // 新输入可能在后台检查期间到达；仅当正文仍匹配快照时过滤并写回，避免旧字节区间错位。
                    if block.display_text() == expected_text {
                        let filtered = filter_spelling_diagnostics(block, diagnostics);
                        if block.spelling_diagnostics != filtered {
                            block.spelling_diagnostics = filtered;
                            cx.notify();
                        }
                    }
                });
            }
            let _ = weak_view.update(cx, |this, _| {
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

fn clear_block_spelling_diagnostics(block: &Entity<Block>, cx: &mut Context<MarkdownView>) {
    block.update(cx, |blk, cx| {
        if !blk.spelling_diagnostics.is_empty() {
            blk.spelling_diagnostics = Arc::default();
            cx.notify();
        }
    });
}
