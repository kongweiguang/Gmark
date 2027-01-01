// @author kongweiguang

use super::*;

#[test]
fn invalidate_from_line_preserves_earlier_checkpoints_and_prunes_tail() {
    let mut state = SourceHighlightState::new();
    state.merge_checkpoints(
        vec![
            (0, LexicalLineState::Normal),
            (64, LexicalLineState::BlockComment),
            (128, LexicalLineState::BlockComment),
            (192, LexicalLineState::Normal),
        ],
        128,
    );
    state.invalidate_from_line(128);
    assert_eq!(
        state.nearest_valid_checkpoint(99, 128),
        Some((128, LexicalLineState::BlockComment))
    );
    assert_eq!(
        state.nearest_valid_checkpoint(99, 250),
        Some((128, LexicalLineState::BlockComment))
    );
    state.invalidate_window();
    assert_eq!(
        state.nearest_valid_checkpoint(99, 128),
        Some((128, LexicalLineState::BlockComment))
    );
    state.invalidate();
    assert_eq!(state.nearest_valid_checkpoint(99, 128), None);
}
