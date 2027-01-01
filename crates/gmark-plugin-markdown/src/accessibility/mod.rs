// @author kongweiguang

//! Snapshot construction with accessibility features and semantic actions for folding.
//!
//! Maintain platform independence, directly consume the `gmark_ui::accessibility` DTO and
//! `gmark_math_edit` command set. This ensures that switching between Live/Source/Preview/Split
//! modes, folding headings/callouts, and using the two-dimensional formula panel all occur with
//! complete and seamless projection capabilities.

use gmark_math_edit::{
    MATH_SYMBOL_PALETTE_KEYS, MathCursor2D, MathDelimiterPair, MathDocument, MathEditCommand,
    MathSlot, MathSlotRole,
};
use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMath, AccessibilityMathControl,
    AccessibilityMathGrid, AccessibilityMathGridCell, AccessibilityMathPage, AccessibilityMode,
    MAX_EXPOSED_LINES, PaneAccessibilitySnapshot,
};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, Entity};

use crate::blocks::{Block, MathPalettePage};
use crate::tree::DocumentTree;
use crate::view::MarkdownViewMode;

/// Constructing the immutable projection context required for `PaneAccessibilitySnapshot`.
pub struct MarkdownAccessibilityContext<'a> {
    pub title: String,
    pub mode: MarkdownViewMode,
    pub dirty: bool,
    pub status: String,
    pub error: Option<String>,
    pub busy: bool,
    pub search_visible: bool,
    pub navigation_visible: bool,
    pub caret: Option<(u64, usize)>,
    /// The Source mode only carries the source code segments truncated according to the upper-level/bytes budget. The render mode is `None`, which avoids copying the entire text.
    pub raw_source_text: Option<&'a str>,
    pub tree: &'a DocumentTree,
    pub active_block: Option<&'a Entity<Block>>,
    pub collapsed_headings: &'a std::collections::HashMap<String, bool>,
    pub collapsed_callouts: &'a std::collections::HashMap<String, bool>,
}

/// Build a bounded and accessible snapshot based on the current Markdown view mode, visible block tree, fold status, and active formula sessions.
#[must_use]
pub fn build_markdown_accessibility_snapshot(
    ctx: MarkdownAccessibilityContext<'_>,
    cx: &App,
) -> PaneAccessibilitySnapshot {
    let mode: AccessibilityMode = ctx.mode.into();
    let (lines, folds) = match ctx.mode {
        MarkdownViewMode::Source => (
            collect_source_lines(ctx.raw_source_text.unwrap_or_default()),
            Vec::new(),
        ),
        MarkdownViewMode::Live | MarkdownViewMode::Preview | MarkdownViewMode::Split => {
            collect_rendered_lines_and_folds(
                ctx.tree,
                ctx.collapsed_headings,
                ctx.collapsed_callouts,
                cx,
            )
        }
    };

    let math = ctx
        .active_block
        .and_then(|block| build_active_math_snapshot(block.read(cx), cx));

    PaneAccessibilitySnapshot {
        title: ctx.title,
        mode,
        dirty: ctx.dirty,
        status: ctx.status,
        error: ctx.error,
        busy: ctx.busy,
        search_visible: ctx.search_visible,
        navigation_visible: ctx.navigation_visible,
        caret: ctx.caret,
        lines,
        folds,
        math,
    }
    .bounded()
}

/// Based on the analysis of the action keys related to accessibility functions, the corresponding `MathEditCommand` values can be determined.
#[must_use]
pub fn accessibility_math_command(key: &str) -> Option<MathEditCommand> {
    Some(match key {
        "fraction" => MathEditCommand::InsertFraction,
        "sqrt" => MathEditCommand::InsertSquareRoot,
        "nth_root" => MathEditCommand::InsertNthRoot,
        "paren" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Parentheses),
        "bracket" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Brackets),
        "brace" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Braces),
        "abs" => MathEditCommand::InsertDelimiter(MathDelimiterPair::AbsoluteValue),
        "norm" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Norm),
        "angle" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Angle),
        "floor" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Floor),
        "ceil" => MathEditCommand::InsertDelimiter(MathDelimiterPair::Ceil),
        "integral" => MathEditCommand::InsertOperatorWithLimits("int".to_owned()),
        "sum" => MathEditCommand::InsertOperatorWithLimits("sum".to_owned()),
        "product" => MathEditCommand::InsertOperatorWithLimits("prod".to_owned()),
        "infinity" => MathEditCommand::InsertText(r"\infty".to_owned()),
        "pi" => MathEditCommand::InsertText(r"\pi".to_owned()),
        "theta" => MathEditCommand::InsertText(r"\theta".to_owned()),
        "alpha" => MathEditCommand::InsertText(r"\alpha".to_owned()),
        "beta" => MathEditCommand::InsertText(r"\beta".to_owned()),
        "gamma" => MathEditCommand::InsertText(r"\gamma".to_owned()),
        "delta" => MathEditCommand::InsertText(r"\delta".to_owned()),
        "lambda" => MathEditCommand::InsertText(r"\lambda".to_owned()),
        "mu" => MathEditCommand::InsertText(r"\mu".to_owned()),
        "sigma" => MathEditCommand::InsertText(r"\sigma".to_owned()),
        "phi" => MathEditCommand::InsertText(r"\phi".to_owned()),
        "omega" => MathEditCommand::InsertText(r"\omega".to_owned()),
        "uppercase_delta" => MathEditCommand::InsertText(r"\Delta".to_owned()),
        "less_or_equal" => MathEditCommand::InsertText(r"\le".to_owned()),
        "greater_or_equal" => MathEditCommand::InsertText(r"\ge".to_owned()),
        "not_equal" => MathEditCommand::InsertText(r"\ne".to_owned()),
        "approximately" => MathEditCommand::InsertText(r"\approx".to_owned()),
        "times" => MathEditCommand::InsertText(r"\times".to_owned()),
        "divide" => MathEditCommand::InsertText(r"\div".to_owned()),
        "dot" => MathEditCommand::InsertText(r"\cdot".to_owned()),
        "plus_minus" => MathEditCommand::InsertText(r"\pm".to_owned()),
        "right_arrow" => MathEditCommand::InsertText(r"\to".to_owned()),
        "partial" => MathEditCommand::InsertText(r"\partial".to_owned()),
        "nabla" => MathEditCommand::InsertText(r"\nabla".to_owned()),
        "member" => MathEditCommand::InsertText(r"\in".to_owned()),
        "matrix" => MathEditCommand::InsertMatrix {
            rows: 2,
            columns: 2,
        },
        "superscript" => MathEditCommand::InsertSuperscript,
        "subscript" => MathEditCommand::InsertSubscript,
        "cases" => MathEditCommand::InsertCases { rows: 2 },
        "aligned" => MathEditCommand::InsertAligned {
            rows: 2,
            columns: 2,
        },
        "text_mode" => MathEditCommand::InsertTextMode,
        _ => return None,
    })
}

/// Convert the enumeration of the accessibility formula tab into `MathPalettePage` within the block.
#[must_use]
pub const fn to_block_math_page(page: AccessibilityMathPage) -> MathPalettePage {
    match page {
        AccessibilityMathPage::Symbols => MathPalettePage::Symbols,
        AccessibilityMathPage::Structures => MathPalettePage::Structures,
    }
}

/// Convert the `MathPalettePage` within the block to a tabular format for easier accessibility.
#[must_use]
pub const fn from_block_math_page(page: MathPalettePage) -> AccessibilityMathPage {
    match page {
        MathPalettePage::Symbols => AccessibilityMathPage::Symbols,
        MathPalettePage::Structures => AccessibilityMathPage::Structures,
    }
}

/// Try to move the caret to the `(row, column)` table cell in the matrix/alignment environment.
pub fn focus_math_grid_cell(block: &mut Block, row: usize, column: usize) -> bool {
    let Some(session) = block.math_state_mut().edit_session.as_mut() else {
        return false;
    };
    let current = session.editor().cursor().clone();
    let slot = MathSlot::environment_cell(current.slot().path().clone(), row, column);
    let Ok(cursor) = MathCursor2D::at(session.document(), slot, current.offset()) else {
        return false;
    };
    session.editor_mut().set_cursor(cursor).is_ok()
}

/// The source code that has been truncated according to the budget will be cut into at most `MAX_EXPOSED_LINES` lines; any single-line content that is too long will still need to be uniformly `bounded()` clipped.
fn collect_source_lines(raw: &str) -> Vec<(u64, String)> {
    raw.split('\n')
        .take(MAX_EXPOSED_LINES)
        .enumerate()
        .map(|(index, line)| (index as u64, line.to_owned()))
        .collect()
}

fn collect_rendered_lines_and_folds(
    tree: &DocumentTree,
    collapsed_headings: &std::collections::HashMap<String, bool>,
    collapsed_callouts: &std::collections::HashMap<String, bool>,
    cx: &App,
) -> (Vec<(u64, String)>, Vec<AccessibilityFold>) {
    if tree.is_virtual() {
        return collect_virtual_rendered_lines_and_folds(
            tree,
            collapsed_headings,
            collapsed_callouts,
        );
    }
    let mut lines = Vec::new();
    let mut folds = Vec::new();
    for (index, visible) in tree
        .visible_blocks()
        .iter()
        .take(MAX_EXPOSED_LINES)
        .enumerate()
    {
        let block = visible.entity.read(cx);
        let line_id = index as u64;
        lines.push((line_id, block.display_text().to_owned()));
        if let Some(key) = block.presentation_fold_key.as_ref() {
            let key_str = key.as_ref();
            let heading = block.presentation_fold_heading;
            let collapsed = if heading {
                collapsed_headings.get(key_str).copied().unwrap_or(false)
            } else {
                collapsed_callouts.get(key_str).copied().unwrap_or(false)
            };
            folds.push(AccessibilityFold {
                start_line: line_id,
                end_line: line_id,
                collapsed,
                target: Some(AccessibilityFoldTarget::Rendered {
                    key: key_str.to_owned(),
                    heading,
                }),
            });
        }
    }
    (lines, folds)
}

/// In virtual mode, only bounded logical records are read to generate non-obstructed lines and fold metadata, avoiding the need for full tree traversal.
fn collect_virtual_rendered_lines_and_folds(
    tree: &DocumentTree,
    collapsed_headings: &std::collections::HashMap<String, bool>,
    collapsed_callouts: &std::collections::HashMap<String, bool>,
) -> (Vec<(u64, String)>, Vec<AccessibilityFold>) {
    use std::collections::HashMap;

    use crate::blocks::BlockKind;
    use crate::view_state::{
        callout_view_key, heading_key_from_normalized, normalized_heading_title,
    };

    let blocks = tree.virtual_accessible_blocks(MAX_EXPOSED_LINES);
    let mut lines = Vec::with_capacity(blocks.len());
    let mut folds = Vec::new();
    let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
    let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
    for (index, (kind, text)) in blocks.into_iter().enumerate() {
        let line_id = index as u64;
        match kind {
            BlockKind::Heading { level } | BlockKind::HeadingListItem { level, .. } => {
                let normalized_title = normalized_heading_title(&text);
                let count = heading_counts
                    .entry((level, normalized_title.clone()))
                    .or_insert(0);
                let occurrence = *count;
                *count += 1;
                let key = heading_key_from_normalized(level, &normalized_title, occurrence);
                let collapsed = collapsed_headings.get(&key).copied().unwrap_or(false);
                folds.push(AccessibilityFold {
                    start_line: line_id,
                    end_line: line_id,
                    collapsed,
                    target: Some(AccessibilityFoldTarget::Rendered { key, heading: true }),
                });
            }
            BlockKind::Callout(variant) => {
                let variant_key = variant.marker().to_owned();
                let count = callout_counts
                    .entry((variant_key.clone(), text.clone()))
                    .or_insert(0);
                let occurrence = *count;
                *count += 1;
                let key = callout_view_key(&[], &variant_key, &text, occurrence);
                let collapsed = collapsed_callouts.get(&key).copied().unwrap_or(false);
                folds.push(AccessibilityFold {
                    start_line: line_id,
                    end_line: line_id,
                    collapsed,
                    target: Some(AccessibilityFoldTarget::Rendered {
                        key,
                        heading: false,
                    }),
                });
            }
            _ => {}
        }
        lines.push((line_id, text));
    }
    (lines, folds)
}

fn build_active_math_snapshot(block: &Block, cx: &App) -> Option<AccessibilityMath> {
    let math = block.math_state()?;
    let session = math.edit_session.as_ref()?;
    let document = session.document();
    let cursor = session.editor().cursor();
    let slot = cursor.slot();
    let slot_value = math_slot_source(document, slot).unwrap_or_default();
    let slot_cursor = cursor.offset().min(slot_value.len());
    let fallback_i18n = I18nManager::default();
    let strings = cx
        .try_global::<I18nManager>()
        .map(I18nManager::strings)
        .unwrap_or_else(|| fallback_i18n.strings());
    let page = from_block_math_page(math.palette_page);
    Some(AccessibilityMath {
        source: document.to_latex(),
        slot_value,
        slot_cursor,
        slot_label: strings.math_palette_text("slot"),
        symbols_label: strings.math_palette_text("symbols"),
        structures_label: strings.math_palette_text("structures"),
        page,
        controls: math_accessibility_controls(strings),
        grid: math_accessibility_grid(document, slot),
    })
}

fn math_accessibility_controls(strings: &I18nStrings) -> Vec<AccessibilityMathControl> {
    const STRUCTURES: &[&str] = &[
        "fraction",
        "sqrt",
        "superscript",
        "subscript",
        "matrix",
        "cases",
        "aligned",
        "text_mode",
        "alpha",
        "sum",
    ];
    MATH_SYMBOL_PALETTE_KEYS
        .iter()
        .map(|key| AccessibilityMathControl {
            key: (*key).to_owned(),
            label: strings.math_palette_text(key),
            page: AccessibilityMathPage::Symbols,
        })
        .chain(STRUCTURES.iter().map(|key| AccessibilityMathControl {
            key: (*key).to_owned(),
            label: strings.math_palette_text(key),
            page: AccessibilityMathPage::Structures,
        }))
        .collect()
}

fn math_slot_source(document: &MathDocument, slot: &MathSlot) -> Option<String> {
    let source = document.to_latex();
    if let MathSlotRole::EnvironmentCell { row, column } = slot.role() {
        let range = document.ast()?.source_range(slot.path())?;
        let environment = source.get(range)?;
        return environment_cell_source(environment, row, column);
    }
    let range = document.ast()?.source_range(slot.path())?;
    source.get(range).map(str::to_owned)
}

fn environment_cell_source(environment: &str, row: usize, column: usize) -> Option<String> {
    let body_start = environment.find('}')?.saturating_add(1);
    let body_end = environment.rfind(r"\end")?;
    if body_end < body_start {
        return None;
    }
    let body = &environment[body_start..body_end];
    body.split(r"\\")
        .nth(row)
        .and_then(|line| line.split('&').nth(column))
        .map(str::trim)
        .map(str::to_owned)
}

fn math_accessibility_grid(
    document: &MathDocument,
    slot: &MathSlot,
) -> Option<AccessibilityMathGrid> {
    let MathSlotRole::EnvironmentCell {
        row: active_row,
        column: active_column,
    } = slot.role()
    else {
        return None;
    };
    let ast = document.ast()?;
    let slots = ast.environment_slots(slot.path());
    let mut cells = Vec::with_capacity(slots.len());
    let mut rows = 0usize;
    let mut columns = 0usize;
    for candidate in slots {
        let row = candidate.row()?;
        let column = candidate.column()?;
        rows = rows.max(row.saturating_add(1));
        columns = columns.max(column.saturating_add(1));
        cells.push(AccessibilityMathGridCell {
            row,
            column,
            value: math_slot_source(document, &candidate).unwrap_or_default(),
        });
    }
    (!cells.is_empty()).then_some(AccessibilityMathGrid {
        rows,
        columns,
        active_row,
        active_column,
        cells,
    })
}
