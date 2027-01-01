// @author kongweiguang

use super::*;

#[test]
fn incremental_session_apply_edit_and_symbols_reuse_tree() {
    let mut session = IncrementalSyntaxSession::default();
    let initial = "fn alpha() {\n    let x = 1;\n}\n";
    let folds = session.parse(1, SourceLanguage::Rust, initial);
    assert!(!folds.is_empty());
    let symbols = session.extract_symbols(16);
    assert!(symbols.iter().any(|s| s.name == "alpha"));

    let updated = session
        .apply_edit(1, SourceLanguage::Rust, 3..8, "beta_fn")
        .expect("edit within char boundaries succeeds");
    assert!(!updated.is_empty());
    assert!(session.last_parse_was_incremental());
    let symbols_after = session.extract_symbols(16);
    assert!(symbols_after.iter().any(|s| s.name == "beta_fn"));
    assert!(!symbols_after.iter().any(|s| s.name == "alpha"));
}
