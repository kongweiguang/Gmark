// @author kongweiguang

//! Integration tests for `SourceSnippetProvider` and `SourceSurfaceView` snippet expansion:
//! - `$SELECTION` wrapping and `${1:placeholder}` selection restoration
//! - UTF-8 byte-offset safety for Chinese and Emoji content
//! - Single-transaction Undo reverting the entire expansion
//! - Read-only and unknown-snippet error handling
//! - Dynamic provider and lookup callback support

use crate::common;

use std::sync::Arc;

use gmark_config::{SnippetEntry, SnippetScope, SnippetSpec};
use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand};
use gmark_plugin_source::{
    SOURCE_INSERT_SNIPPET_COMMAND_PREFIX, SourceSnippetProvider, SourceSurfaceConfig,
    SourceSurfaceView, TYPST_INSERT_SNIPPET_COMMAND_PREFIX,
};
use gpui::TestAppContext;
use tempfile::TempDir;

use common::init_test_app;

fn make_snippet(id: &str, title: &str, scopes: Vec<SnippetScope>, body: &str) -> SnippetEntry {
    SnippetEntry {
        pack_id: "user".to_owned(),
        pack_name: "User Pack".to_owned(),
        qualified_id: format!("user/{id}"),
        spec: Arc::new(SnippetSpec {
            id: id.to_owned(),
            title: title.to_owned(),
            description: None,
            aliases: Vec::new(),
            scopes,
            languages: Vec::new(),
            body: body.to_owned(),
            icon: None,
        }),
    }
}

fn read_all_text(view: &SourceSurfaceView) -> String {
    let bytes = view
        .document()
        .read_range(0..view.document().len())
        .expect("read document range");
    String::from_utf8(bytes).expect("utf8 document")
}

#[gpui::test]
fn snippet_wraps_selection_and_undoes_in_single_step(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("wrap.txt");
    let initial = "alpha beta gamma\n";
    std::fs::write(&path, initial).expect("write initial");

    let wrap = make_snippet(
        "wrap_callout",
        "Wrap Callout",
        vec![SnippetScope::Source],
        "::note[$SELECTION]::",
    );
    let (handle, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open source file")
    });

    visual_cx.update(|window, cx| {
        SourceSnippetProvider::set_entries(vec![wrap], cx);
        let beta_start = initial.find("beta").expect("beta") as u64;
        let beta_end = beta_start + "beta".len() as u64;

        handle.update(cx, |view, cx| {
            view.document()
                .set_selection(SourceSelection::from_range(beta_start..beta_end, false))
                .expect("select beta");
            let cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}user/wrap_callout");
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::Custom(cmd), window, cx),
                CommandDispatchResult::Handled
            );
            assert_eq!(read_all_text(view), "alpha ::note[beta]:: gamma\n");

            assert!(view.perform_undo(cx), "single undo should revert snippet");
            assert_eq!(read_all_text(view), initial);
        });
    });
}

#[gpui::test]
fn snippet_selects_placeholder_with_chinese_and_emoji_offsets(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("unicode.typ");
    let initial = "前言 🚀 你好世界\n";
    std::fs::write(&path, initial).expect("write unicode file");

    let placeholder = "标题✨内容";
    let body = format!("= ${{1:{placeholder}}} ($SELECTION)");
    let entry = make_snippet(
        "unicode_heading",
        "Unicode Heading",
        vec![SnippetScope::Typst],
        &body,
    );

    let (handle, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open unicode file")
    });

    visual_cx.update(|window, cx| {
        SourceSnippetProvider::set_entries(vec![entry], cx);
        let sel_text = "你好";
        let sel_start = initial.find(sel_text).expect("find chinese") as u64;
        let sel_end = sel_start + sel_text.len() as u64;

        handle.update(cx, |view, cx| {
            view.document()
                .set_selection(SourceSelection::from_range(sel_start..sel_end, false))
                .expect("select chinese");

            let cmd = format!("{TYPST_INSERT_SNIPPET_COMMAND_PREFIX}user/unicode_heading");
            assert_eq!(
                view.dispatch_document_command(DocumentCommand::Custom(cmd), window, cx),
                CommandDispatchResult::Handled
            );

            let updated = read_all_text(view);
            assert_eq!(updated, "前言 🚀 = 标题✨内容 (你好)世界\n");

            let selected_after = view
                .selected_text_snapshot(cx)
                .expect("placeholder should remain selected");
            assert_eq!(selected_after, placeholder);

            let sel_range = view.document().selection().range();
            assert!(updated.is_char_boundary(sel_range.start as usize));
            assert!(updated.is_char_boundary(sel_range.end as usize));

            assert!(
                view.perform_undo(cx),
                "single undo should revert unicode snippet"
            );
            assert_eq!(read_all_text(view), initial);
        });
    });
}

#[gpui::test]
fn snippet_provider_callbacks_missing_and_read_only_guards(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("guard.txt");
    std::fs::write(&path, "hello\n").expect("write guard file");

    let entry = make_snippet(
        "sig",
        "Signature",
        vec![SnippetScope::Source],
        "— ${1:Author}",
    );
    let entry_for_provider = entry.clone();
    let entry_for_lookup = entry.clone();

    let (handle, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open guard file")
    });

    visual_cx.update(|window, cx| {
        SourceSnippetProvider::set_provider_with_lookup(
            Arc::new(move |scope, _lang| {
                if scope == SnippetScope::Source {
                    vec![entry_for_provider.clone()]
                } else {
                    Vec::new()
                }
            }),
            Arc::new(move |id| {
                (id == entry_for_lookup.qualified_id).then(|| entry_for_lookup.clone())
            }),
            cx,
        );
        assert_eq!(
            SourceSnippetProvider::entries_for_scope(SnippetScope::Source, None, cx).len(),
            1
        );
        assert!(SourceSnippetProvider::entries_for_scope(SnippetScope::Typst, None, cx).is_empty());

        handle.update(cx, |view, cx| {
            // Unknown snippet returns Unsupported.
            let missing_cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}user/missing");
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::Custom(missing_cmd), window, cx),
                CommandDispatchResult::Unsupported(_)
            ));

            // Read-only view refuses snippet insertion without mutating buffer.
            view.set_read_only(true, cx);
            let cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}user/sig");
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::Custom(cmd), window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
            assert_eq!(read_all_text(view), "hello\n");
        });
    });
}

#[gpui::test]
fn snippet_revalidates_scope_language_and_selection_budget(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("plain.txt");
    let payload = "x".repeat(64 * 1024);
    let initial = format!("{payload}\n");
    std::fs::write(&path, &initial).expect("write file");

    let typst_only = make_snippet(
        "typ_only",
        "Typst Only",
        vec![SnippetScope::Typst],
        "#box[]",
    );
    let rust_only = SnippetEntry {
        pack_id: "user".to_owned(),
        pack_name: "User Pack".to_owned(),
        qualified_id: "user/rust_only".to_owned(),
        spec: Arc::new(SnippetSpec {
            id: "rust_only".to_owned(),
            title: "Rust Only".to_owned(),
            description: None,
            aliases: Vec::new(),
            scopes: vec![SnippetScope::Source],
            languages: vec!["rust".to_owned()],
            body: "fn main() {}".to_owned(),
            icon: None,
        }),
    };
    // 80 * 64 KiB = 5 MiB > MAX_SNIPPET_EXPANDED_BYTES (4 MiB)
    let bomb_body = std::iter::repeat_n("$SELECTION", 80)
        .collect::<Vec<_>>()
        .join("");
    let bomb = make_snippet("bomb", "Bomb", vec![SnippetScope::Source], &bomb_body);

    let (handle, visual_cx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open plain file")
    });

    visual_cx.update(|window, cx| {
        SourceSnippetProvider::set_entries(vec![typst_only, rust_only, bomb], cx);
        let sel_end = payload.len() as u64;
        handle.update(cx, |view, cx| {
            view.document()
                .set_selection(SourceSelection::from_range(0..sel_end, false))
                .expect("select payload");

            // Typst-only snippet rejected on plain-text surface.
            let typ_cmd = format!("{TYPST_INSERT_SNIPPET_COMMAND_PREFIX}user/typ_only");
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::Custom(typ_cmd), window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
            let typ_as_source = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}user/typ_only");
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::Custom(typ_as_source), window, cx),
                CommandDispatchResult::Unsupported(_)
            ));

            // Rust-only source snippet rejected on plain-text surface.
            let rust_cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}user/rust_only");
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::Custom(rust_cmd), window, cx),
                CommandDispatchResult::Unsupported(_)
            ));

            // Repeated $SELECTION exceeding 4 MiB budget aborts without touching text or selection.
            let bomb_cmd = format!("{SOURCE_INSERT_SNIPPET_COMMAND_PREFIX}user/bomb");
            assert!(matches!(
                view.dispatch_document_command(DocumentCommand::Custom(bomb_cmd), window, cx),
                CommandDispatchResult::Unsupported(_)
            ));
            assert_eq!(read_all_text(view), initial);
            assert_eq!(view.document().selection().range(), 0..sel_end);
        });
    });
}
