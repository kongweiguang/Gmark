// @author kongweiguang

use super::*;

/// Pure-text heading changes with an uninitialized outline must also keep construction on demand:
/// only collapse keys/duplicate numbering and collapse state are migrated, and when the outline is
/// actually requested later it is built once, exposing the updated headings.
#[gpui::test]
fn uninitialized_outline_heading_title_edit_preserves_fold_state_until_demand(
    cx: &mut TestAppContext,
) {
    let source = "# Top\n\n## Same\n\nChild A\n\n## same\n\nChild B\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (first, second, first_key, second_key) = vcx.read(|cx| {
        let headings: Vec<Entity<crate::Block>> = view
            .read(cx)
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
        assert_eq!(headings.len(), 2);
        let keys: Vec<String> = headings
            .iter()
            .map(|heading| {
                heading
                    .read(cx)
                    .presentation_fold_key
                    .as_ref()
                    .expect("heading fold key")
                    .to_string()
            })
            .collect();
        (
            headings[0].clone(),
            headings[1].clone(),
            keys[0].clone(),
            keys[1].clone(),
        )
    });
    assert_eq!(
        vcx.read(|cx| view.read(cx).derived_info_metrics().outline_rebuilds),
        0,
        "opening with headings must still defer outline construction"
    );
    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&first_key, true, cx)
        })
    }));
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&first, "First Renamed", vcx);
    let (renamed_key, second_key_now) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().text().contains("## First Renamed"));
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "title-only edit must not initialize an unrequested outline"
        );
        assert_eq!(metrics.outline_shift_updates, before.outline_shift_updates);
        let renamed_key = first
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("renamed heading key")
            .to_string();
        let second_key_now = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second heading key")
            .to_string();
        assert!(renamed_key.contains("first renamed#0"));
        assert!(second_key_now.contains("same#0"));
        assert_ne!(second_key_now, second_key);
        assert!(first.read(cx).presentation_collapsed);
        assert!(!second.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&second_key_now)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child A".to_owned()));
        assert!(visible.contains(&"Child B".to_owned()));
        (renamed_key, second_key_now)
    });
    let after_edit = vcx.read(|cx| view.read(cx).derived_info_metrics());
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
            vec!["Top", "First Renamed", "same"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[1], renamed_key);
        assert_eq!(ids[2], second_key_now);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            after_edit.outline_rebuilds + 1,
            "first explicit outline demand builds once"
        );
    });
}

/// When the end-of-document heading line has no trailing newline, a trailing character insertion
/// is still a zero-length range at end of document; with the outline initialized, it must hit the
/// original cache entry and update the heading/keys incrementally, rather than falling back to a
/// full outline rebuild because of the empty-range boundary decision.
#[gpui::test]
fn last_line_heading_without_newline_typing_keeps_incremental_outline(cx: &mut TestAppContext) {
    let source = "# Top\n\n## Last Heading";
    let (_dir, view, vcx) = open_view(source, cx);
    let outline0 = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let titles0: Vec<String> = outline0
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(
        titles0,
        vec!["Top", "Last Heading"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    let lines0: Vec<usize> = outline0
        .entries
        .iter()
        .map(|entry| entry.source_line)
        .collect();
    assert_eq!(lines0, vec![1, 3]);
    let heading = block_entity_by_text(&view, "Last Heading", vcx);
    for (ch, expected_title) in [("x", "Last Headingx"), ("y", "Last Headingxy")] {
        let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
        type_at_block_end(&heading, ch, vcx);
        vcx.read(|cx| {
            let view_ref = view.read(cx);
            assert_eq!(
                view_ref.document().text(),
                format!("# Top\n\n## {expected_title}")
            );
            let metrics = view_ref.derived_info_metrics();
            assert_eq!(
                metrics.outline_rebuilds, before.outline_rebuilds,
                "EOF heading insertion must reuse the initialized outline cache"
            );
            let outline = view_ref.outline_contribution(cx);
            let titles: Vec<String> = outline
                .entries
                .iter()
                .map(|entry| entry.title.to_string())
                .collect();
            assert_eq!(titles, vec!["Top".to_owned(), expected_title.to_owned()]);
            let lines: Vec<usize> = outline
                .entries
                .iter()
                .map(|entry| entry.source_line)
                .collect();
            assert_eq!(lines, vec![1, 3]);
            let key = heading
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .expect("EOF heading fold key")
                .to_string();
            assert_eq!(outline.entries[1].id.as_ref(), key);
        });
    }
}

/// Same-level duplicate headings must still have distinct ordinal keys after case/whitespace
/// normalization; consecutive heading edits, collapse migration, outline jumps, and Undo/Redo must
/// all keep block keys and outline ids consistent without triggering a full outline rebuild.
#[gpui::test]
fn duplicate_headings_case_and_whitespace_keep_distinct_keys_folds_and_jump(
    cx: &mut TestAppContext,
) {
    let source =
        "# Top\n\n## Same Title\n\nChild A\n\n## same   title\n\nChild B\n\n## End\n\nTail\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (first, second, _third, first_key, second_key, third_key) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.derived_info_metrics().outline_rebuilds, 0);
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
        let keys: Vec<String> = headings
            .iter()
            .map(|heading| {
                heading
                    .read(cx)
                    .presentation_fold_key
                    .as_ref()
                    .expect("heading fold key")
                    .to_string()
            })
            .collect();
        (
            headings[0].clone(),
            headings[1].clone(),
            headings[2].clone(),
            keys[0].clone(),
            keys[1].clone(),
            keys[2].clone(),
        )
    });
    assert_eq!(first_key, "heading/h2/same title#0");
    assert_eq!(second_key, "heading/h2/same title#1");
    assert_eq!(third_key, "heading/h2/end#0");

    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let ids: Vec<String> = outline
        .entries
        .iter()
        .map(|entry| entry.id.to_string())
        .collect();
    let lines: Vec<usize> = outline
        .entries
        .iter()
        .map(|entry| entry.source_line)
        .collect();
    let titles: Vec<String> = outline
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(titles, vec!["Top", "Same Title", "same   title", "End"]);
    assert_eq!(lines, vec![1, 3, 7, 11]);
    assert_eq!(ids[1], first_key);
    assert_eq!(ids[2], second_key);
    assert_eq!(ids[3], third_key);

    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&second_key, true, cx)
        })
    }));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(visible.contains(&"Child A".to_owned()));
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"End".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.jump_to_heading_block(second.entity_id(), cx));
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.pending_rendered_scroll_source_line, Some(6));
        assert_eq!(view_ref.active_block_id, Some(second.entity_id()));
    });

    let before_rename = vcx.read(|cx| view.read(cx).derived_info_metrics());
    prepare_non_coalescible_undo(&first, vcx);
    emit_block_text_change(&first, "Other", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_rename.outline_rebuilds,
            "duplicate rename must update initialized outline in place"
        );
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(titles, vec!["Top", "Other", "same   title", "End"]);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        let lines: Vec<usize> = outline
            .entries
            .iter()
            .map(|entry| entry.source_line)
            .collect();
        assert_eq!(lines, vec![1, 3, 7, 11]);
        assert_eq!(ids[1], "heading/h2/other#0");
        assert_eq!(ids[2], "heading/h2/same title#0");
        assert_eq!(ids[3], "heading/h2/end#0");
        let first_key_now = first
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("first key")
            .to_string();
        let second_key_now = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second key")
            .to_string();
        assert_eq!(first_key_now, ids[1]);
        assert_eq!(second_key_now, ids[2]);
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&second_key_now)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&second_key)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"End".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.jump_to_heading_block(second.entity_id(), cx));
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).pending_rendered_scroll_source_line,
            Some(6),
            "jump to renamed duplicate must resolve the second outline id"
        );
    });

    // Changing only the case/whitespace of the normalized text does not change heading keys or collapse selection.
    let before_case = vcx.read(|cx| view.read(cx).derived_info_metrics());
    prepare_non_coalescible_undo(&first, vcx);
    emit_block_text_change(&first, "other", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_case.outline_rebuilds
        );
        assert_eq!(
            first
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/other#0".to_owned())
        );
        assert_eq!(
            second
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/same title#0".to_owned())
        );
        assert!(second.read(cx).presentation_collapsed);
    });

    // When consecutive edits return headings to the same normalization group as duplicates, the two heading keys and collapse states must still correspond one-to-one.
    let before_merge = vcx.read(|cx| view.read(cx).derived_info_metrics());
    prepare_non_coalescible_undo(&first, vcx);
    emit_block_text_change(&first, "same title", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_merge.outline_rebuilds
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[1], "heading/h2/same title#0");
        assert_eq!(ids[2], "heading/h2/same title#1");
        let first_key_now = first
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("first key")
            .to_string();
        let second_key_now = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second key")
            .to_string();
        assert_eq!(first_key_now, ids[1]);
        assert_eq!(second_key_now, ids[2]);
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&second_key_now)
                .copied(),
            Some(true)
        );
    });

    let before_undo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().undo().expect("undo last title"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_undo.outline_rebuilds
        );
        assert_eq!(
            first
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/other#0".to_owned())
        );
        assert_eq!(
            second
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/same title#0".to_owned())
        );
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
    });
    let before_redo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().redo().expect("redo last title"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_redo.outline_rebuilds
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[1], "heading/h2/same title#0");
        assert_eq!(ids[2], "heading/h2/same title#1");
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
    });
}
