// @author kongweiguang

use super::*;

/// In a cross-pane shared document, when one pane has the outline open and the other has not
/// requested it, consecutive edits of duplicate headings must converge the collapse keys/collapse
/// state/outline ids on both sides; history synchronization is also verified via cross-pane undo.
#[gpui::test]
fn duplicate_heading_title_edits_sync_across_forked_views_with_outline_open_or_closed(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shared-headings.md");
    let source = "# Top\n\n## Same\n\nChild A\n\n## same\n\nChild B\n\n## End\n\nTail\n";
    std::fs::write(&path, source).expect("write shared markdown");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let pane_a = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open pane_a")
    });
    let view_a = pane_a.markdown_view().clone();
    let second_key = vcx.read(|cx| {
        let _ = view_a.read(cx).outline_contribution(cx);
        let view_ref = view_a.read(cx);
        let headings: Vec<Entity<crate::Block>> = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .filter(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    BlockKind::Heading { level: 2 }
                )
            })
            .map(|visible| visible.entity.clone())
            .collect();
        assert_eq!(headings.len(), 3);
        headings[1]
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second heading key")
            .to_string()
    });
    assert_eq!(second_key, "heading/h2/same#1");
    assert!(vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&second_key, true, cx)
        })
    }));
    let pane_b = vcx.update(|window, cx| pane_a.fork_view(window, cx).expect("fork pane_b"));
    let view_b = pane_b
        .view()
        .downcast::<MarkdownView>()
        .expect("markdown b");
    vcx.read(|cx| {
        assert!(!view_b.read(cx).tree().is_virtual());
        assert_eq!(view_b.read(cx).derived_info_metrics().outline_rebuilds, 0);
        let second_b = view_b
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "same")
            .expect("pane B second heading")
            .entity
            .clone();
        assert_eq!(
            second_b.read(cx).presentation_fold_key.as_deref(),
            Some("heading/h2/same#1")
        );
        assert!(second_b.read(cx).presentation_collapsed);
    });

    // Currently a small non-virtual document: A has the outline open, B has not requested it, yet the heading keys and collapse state are consistent on both sides.
    let before_a = vcx.read(|cx| view_a.read(cx).derived_info_metrics());
    let first_a = block_entity_by_text(&view_a, "Same", vcx);
    emit_block_text_change(&first_a, "Other", vcx);
    vcx.read(|cx| {
        let view_ref = view_a.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_a.outline_rebuilds
        );
        let outline = view_ref.outline_contribution(cx);
        assert_eq!(outline.entries[1].id.as_ref(), "heading/h2/other#0");
        assert_eq!(outline.entries[2].id.as_ref(), "heading/h2/same#0");
    });
    assert!(vcx.update(|_window, cx| {
        view_b.update(cx, |view, cx| view.sync_from_shared_document(cx))
    }));
    vcx.read(|cx| {
        let view_b_ref = view_b.read(cx);
        assert_eq!(
            view_b_ref.derived_info_metrics().outline_rebuilds,
            0,
            "syncing title edit into closed-outline pane must stay lazy"
        );
        let outline = view_b_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(titles, vec!["Top", "Other", "same", "End"]);
        assert_eq!(ids[1], "heading/h2/other#0");
        assert_eq!(ids[2], "heading/h2/same#0");
        let second_b = view_b_ref
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "same")
            .expect("synced second heading")
            .entity
            .clone();
        assert_eq!(
            second_b.read(cx).presentation_fold_key.as_deref(),
            Some("heading/h2/same#0")
        );
        assert!(second_b.read(cx).presentation_collapsed);
        let visible: Vec<String> = view_b_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"End".to_owned()));
    });

    // Reverse direction: B makes a case-only change and syncs A, keeping the heading keys and collapse state on both sides; then a cross-pane undo.
    let second_b = block_entity_by_text(&view_b, "same", vcx);
    let before_b = vcx.read(|cx| view_b.read(cx).derived_info_metrics());
    emit_block_text_change(&second_b, "SAME", vcx);
    assert!(vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| view.sync_from_shared_document(cx))
    }));
    vcx.read(|cx| {
        let view_a_ref = view_a.read(cx);
        let view_b_ref = view_b.read(cx);
        assert_eq!(
            view_b_ref.derived_info_metrics().outline_rebuilds,
            before_b.outline_rebuilds
        );
        let outline_a = view_a_ref.outline_contribution(cx);
        let outline_b = view_b_ref.outline_contribution(cx);
        assert_eq!(outline_a.entries[2].title.as_ref(), "SAME");
        assert_eq!(outline_b.entries[2].title.as_ref(), "SAME");
        assert_eq!(outline_a.entries[2].id, outline_b.entries[2].id);
        assert_eq!(outline_a.entries[2].id.as_ref(), "heading/h2/same#0");
        assert!(
            view_a_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).display_text() == "SAME")
                .expect("pane A second heading")
                .entity
                .read(cx)
                .presentation_collapsed
        );
        assert!(second_b.read(cx).presentation_collapsed);
    });
    let before_undo_a = vcx.read(|cx| view_a.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view_a.read(cx).document().undo().expect("undo cross-pane"));
        assert!(view_a.update(cx, |view, cx| view.sync_from_shared_document(cx)));
        assert!(view_b.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_a_ref = view_a.read(cx);
        let view_b_ref = view_b.read(cx);
        assert_eq!(
            view_a_ref.derived_info_metrics().outline_rebuilds,
            before_undo_a.outline_rebuilds
        );
        let outline_a = view_a_ref.outline_contribution(cx);
        let outline_b = view_b_ref.outline_contribution(cx);
        assert_eq!(outline_a.entries[2].title.as_ref(), "same");
        assert_eq!(outline_b.entries[2].title.as_ref(), "same");
        assert_eq!(outline_a.entries[2].id.as_ref(), "heading/h2/same#0");
        assert_eq!(outline_b.entries[2].id.as_ref(), "heading/h2/same#0");
        assert!(
            view_a_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).display_text() == "same")
                .expect("pane A restored heading")
                .entity
                .read(cx)
                .presentation_collapsed
        );
        assert!(
            view_b_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).display_text() == "same")
                .expect("pane B restored heading")
                .entity
                .read(cx)
                .presentation_collapsed
        );
    });
}

/// On-demand outline construction for a virtual mixed document must use persistent region-tree
/// candidate pruning, covering ordinary paragraph shifts and incremental candidate-set updates
/// after a paragraph becomes a heading, ensuring it never falls back to a full logical-root
/// metadata scan.
#[gpui::test]
fn virtual_mixed_document_lazy_outline_tracks_edits_and_new_headings(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..320usize {
        if index % 80 == 0 {
            source.push_str(&format!("## Heading {index}\n\n"));
        } else {
            source.push_str(&format!("Paragraph {index}\n\n"));
        }
    }
    let heading_lines: Vec<usize> = source
        .split('\n')
        .enumerate()
        .filter_map(|(line, text)| text.starts_with("## Heading ").then_some(line))
        .collect();
    let (_dir, view, vcx) = open_view(&source, cx);
    assert!(vcx.read(|cx| view.read(cx).tree().is_virtual()));
    let paragraph = block_entity_by_text(&view, "Paragraph 1", vcx);
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&paragraph, "Paragraph 1 edited", vcx);
    let after = vcx.read(|cx| {
        let metrics = view.read(cx).derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "virtual ordinary edit must defer unrequested outline"
        );
        assert_eq!(
            metrics.incremental_char_updates,
            before.incremental_char_updates + 1
        );
        metrics
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec![
                "Heading 0".to_owned(),
                "Heading 80".to_owned(),
                "Heading 160".to_owned(),
                "Heading 240".to_owned(),
            ]
        );
        let lines: Vec<usize> = outline
            .entries
            .iter()
            .map(|entry| entry.source_line)
            .collect();
        let expected_lines: Vec<usize> = heading_lines.iter().map(|line| line + 1).collect();
        assert_eq!(lines, expected_lines);
    });
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(after_demand.outline_rebuilds, after.outline_rebuilds + 1);

    let target_offset = vcx.read(|cx| {
        view.read(cx)
            .document()
            .text()
            .find("Paragraph 319")
            .expect("tail paragraph") as u64
    });
    replace_document_range(
        &view,
        target_offset..target_offset + "Paragraph 319".len() as u64,
        "## Added Heading 319",
        vcx,
    );
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    // Debug builds on loaded CI runners can exceed the 4ms UI sync budget and defer projection to the background executor.
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let titles: Vec<String> = view_ref
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert!(
            titles.contains(&"Added Heading 319".to_owned()),
            "incremental projection update must refresh outline candidate set: {titles:?}"
        );
    });
}

/// A slow single-character sample still goes to the background first under the 4ms budget, but
/// after the background completes, incremental probing of tiny edits must resume; subsequent
/// single characters must not be permanently pushed into full-text parsing.
#[gpui::test]
fn slow_single_char_history_recovers_incremental_probe_without_breaking_budget(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..40 {
        source.push_str(&format!("Paragraph {index} {}\n\n", "x".repeat(1800)));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    // Simulate a single-character incremental history exceeding 4ms, where this slow sample has already consumed its probe opportunity.
    vcx.update(|_window, cx| {
        view.update(cx, |view, _| {
            view.projection_runtime.last_sync_incremental_duration_us = 20_000;
            view.projection_runtime.last_sync_incremental_span_bytes = 1;
            view.projection_runtime.sync_incremental_probe_ready = false;
        });
    });
    let sync_before = vcx.read(|cx| view.read(cx).projection_sync_updates());
    let first_offset =
        source.find("Paragraph 5 ").expect("paragraph") as u64 + "Paragraph 5 ".len() as u64;
    replace_document_range(&view, first_offset..first_offset, "!", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.projection_sync_updates(),
            sync_before,
            "超预算单字符不得在 UI 同步重试"
        );
        assert!(view_ref.projection_tasks_started() >= 1);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
    });

    let second_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        text.find("Paragraph 7 ").expect("second paragraph") as u64 + "Paragraph 7 ".len() as u64
    });
    let sync_before_second = vcx.read(|cx| view.read(cx).projection_sync_updates());
    replace_document_range(&view, second_offset..second_offset, "?", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref.projection_sync_updates() > sync_before_second,
            "后台完成后单字符必须恢复同步增量探测"
        );
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
    });
}
