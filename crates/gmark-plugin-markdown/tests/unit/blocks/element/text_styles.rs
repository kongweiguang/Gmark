// @author kongweiguang

use std::ops::Range;

use super::build_text_runs;
use crate::blocks::{Block, BlockKind, BlockRecord};
use crate::markdown::inline::InlineTextTree;
use gmark_application::SpellingDiagnostic;
use gmark_ui::theme::Theme;
use gpui::{AppContext, TestAppContext, TextRun, px};

fn run_wavy_ranges(runs: &[TextRun]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut cursor = 0usize;
    for run in runs {
        let next = cursor + run.len;
        if run.underline.is_some_and(|style| style.wavy) {
            ranges.push(cursor..next);
        }
        cursor = next;
    }
    ranges
}

#[gpui::test]
async fn build_text_runs_suppresses_spellcheck_wavy_underlines_on_syntax_spans(
    cx: &mut TestAppContext,
) {
    let block = cx.update(|cx| {
        cx.new(|cx| {
            let mut block = Block::with_record(
                cx,
                BlockRecord::new(
                    BlockKind::Paragraph,
                    InlineTextTree::from_markdown(
                        "Plain `codeword` ![img](./bad_path.svg) $mathword$ https://example.com/badslug [^badfn] endword",
                    ),
                ),
            );
            let display = block.display_text().to_owned();
            let mut diagnostics = Vec::new();
            for needle in [
                "codeword", "bad_path", "mathword", "badslug", "badfn", "endword",
            ] {
                let start = display.find(needle).expect("needle present in display text");
                diagnostics.push(SpellingDiagnostic {
                    range: start..start + needle.len(),
                    original: needle.to_owned(),
                    message: "misspelled".to_owned(),
                    replacements: vec!["fixed".to_owned()],
                });
            }
            block.spelling_diagnostics = diagnostics.into();
            block
        })
    });

    cx.read(|cx| {
        let block = block.read(cx);
        let display = block.display_text_with_ime();
        let theme = Theme::default_theme();
        let base_run = TextRun {
            len: display.len(),
            font: gpui::font("Inter"),
            color: theme.colors.workbench.text_primary,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = build_text_runs(
            block,
            &display,
            &base_run,
            px(1.0),
            &theme.colors,
            None,
            true,
        );
        let wavy = run_wavy_ranges(&runs);
        let end_start = display.find("endword").expect("endword present");
        assert_eq!(
            wavy,
            vec![end_start..end_start + "endword".len()],
            "only plain text word should receive wavy spellcheck underline, got: {:?}",
            wavy.iter().map(|r| &display[r.clone()]).collect::<Vec<_>>()
        );
    });
}
