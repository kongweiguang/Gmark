// @author kongweiguang

use super::*;

/// Must not recompute when find is closed; background results must validate the revision and accept only current-generation results.
#[gpui::test]
fn closed_find_skips_work_and_stale_background_results_are_rejected(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let mut state = MarkdownFindState::new(cx);
        state.matches.push(MarkdownFindMatch {
            byte_range: 0..1,
            line: 0,
            line_start: 0,
            line_end: 1,
        });
        let before = state.matches.clone();
        state.recompute("hello", cx);
        assert_eq!(state.matches, before, "closed find must skip recompute");

        state.open(false);
        state.options.regex = true;
        state
            .query_input
            .update(cx, |input, cx| input.set_text("abc+", cx));
        let job = state
            .begin_background_search("abc+", state.options, 7, cx)
            .expect("valid regex must create background job");
        assert!(state.background_search_pending());
        assert!(!state.complete_background_search(&job, Ok(Vec::new()), 8, cx));
        assert_eq!(state.background_search_rejections(), 1);
        assert!(!state.background_search_pending());
        assert!(state.matches.is_empty());

        let job = state
            .begin_background_search("abc+", state.options, 8, cx)
            .expect("new background job");
        let matches = vec![MarkdownFindMatch {
            byte_range: 0..3,
            line: 0,
            line_start: 0,
            line_end: 3,
        }];
        assert!(state.complete_background_search(&job, Ok(matches), 8, cx));
        assert_eq!(state.background_search_completions(), 1);
        assert_eq!(state.matches.len(), 1);
        assert!(!state.background_search_pending());
        state.close();
        assert!(!state.background_search_pending());
    });
}
