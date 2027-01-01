// @author kongweiguang

use super::*;

/// Ordinary paragraph input in a mixed document only performs incremental character count/outline
/// shifts and does not eagerly build an unrequested outline; the dependency-driven update happens
/// only when the outline is actually read, a footnote reference is added, or a heading is modified,
/// keeping body/footnotes/outline consistent.
#[gpui::test]
fn mixed_document_derived_caches_stay_consistent_with_lazy_outline(cx: &mut TestAppContext) {
    let source = "# Heading One\n\nAlpha paragraph.\n\n## Heading Two\n\nBeta paragraph.\n\n[^n]: note body.\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let paragraph = block_entity_by_text(&view, "Alpha paragraph.", vcx);
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(
        before.outline_rebuilds, 0,
        "opening a mixed document must not eagerly build an unrequested outline"
    );
    emit_block_text_change(&paragraph, "Alpha paragraph edited.", vcx);
    let after_first = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref
                .document()
                .text()
                .contains("Alpha paragraph edited.")
        );
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(metrics.mutation_batches, before.mutation_batches + 1);
        assert_eq!(
            metrics.incremental_char_updates,
            before.incremental_char_updates + 1
        );
        assert_eq!(metrics.full_char_recomputes, before.full_char_recomputes);
        assert_eq!(
            metrics.background_char_recomputes,
            before.background_char_recomputes
        );
        assert_eq!(metrics.mutation_fallbacks, before.mutation_fallbacks);
        assert_eq!(
            metrics.footnote_dependency_refreshes,
            before.footnote_dependency_refreshes
        );
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "ordinary paragraph edit must defer an unrequested outline"
        );
        metrics
    });

    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let titles: Vec<String> = outline
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(
        titles,
        vec!["Heading One".to_owned(), "Heading Two".to_owned()]
    );
    assert_eq!(
        outline.entries[1].source_line, 5,
        "heading source line must reflect current document"
    );
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(
        after_demand.outline_rebuilds,
        after_first.outline_rebuilds + 1,
        "demand builds the lazy outline once"
    );

    let paragraph = block_entity_by_text(&view, "Alpha paragraph edited.", vcx);
    let before_second = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&paragraph, "Alpha paragraph edited2.", vcx);
    let after_second = vcx.read(|cx| {
        let metrics = view.read(cx).derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_second.outline_rebuilds,
            "initialized outline must shift instead of rebuilding"
        );
        assert!(
            metrics.outline_shift_updates > before_second.outline_shift_updates,
            "ordinary edit before a heading must shift cached outline entries"
        );
        assert_eq!(
            metrics.footnote_dependency_refreshes,
            before_second.footnote_dependency_refreshes
        );
        metrics
    });
    vcx.read(|cx| {
        let titles: Vec<String> = view
            .read(cx)
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec!["Heading One".to_owned(), "Heading Two".to_owned()]
        );
        assert_eq!(
            view.read(cx).derived_info_metrics().outline_rebuilds,
            after_second.outline_rebuilds
        );
    });

    let before_note = vcx.read(|cx| view.read(cx).derived_info_metrics());
    let insert_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        (text
            .find("Alpha paragraph edited2.")
            .expect("edited paragraph")
            + "Alpha paragraph edited2.".len()) as u64
    });
    replace_document_range(&view, insert_offset..insert_offset, " [^n]", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref
                .document()
                .text()
                .contains("Alpha paragraph edited2. [^n]")
        );
        assert!(view_ref.document().text().contains("[^n]: note body."));
        let metrics = view_ref.derived_info_metrics();
        assert!(
            metrics.footnote_dependency_refreshes > before_note.footnote_dependency_refreshes,
            "new footnote reference must refresh footnote registry"
        );
        assert_eq!(metrics.outline_rebuilds, before_note.outline_rebuilds);
        assert_eq!(view_ref.footnote_registry().ordinal("n"), Some(1));
    });

    let heading = block_entity_by_text(&view, "Heading Two", vcx);
    let before_heading = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&heading, "Heading Two Renamed", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref
                .document()
                .text()
                .contains("## Heading Two Renamed")
        );
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_heading.outline_rebuilds,
            "initialized outline must update heading title in place"
        );
        assert!(
            metrics.outline_shift_updates > before_heading.outline_shift_updates,
            "title length change must shift cached outline source ranges"
        );
        let titles: Vec<String> = view_ref
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert!(
            titles.contains(&"Heading Two Renamed".to_owned()),
            "updated outline must expose renamed heading"
        );
        let heading_key = heading
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .map(ToString::to_string)
            .expect("renamed heading fold key");
        assert!(
            heading_key.contains("heading two renamed"),
            "heading fold key must follow renamed title: {heading_key}"
        );
    });
}

/// A pure-text heading change with an initialized outline, duplicate headings, and collapsed state
/// updates only that heading and the necessary duplicate numbering, preserving collapse
/// keys/collapse state and the navigation enumeration; Undo/Redo and level changes still follow the
/// correct incremental/structural paths.
#[gpui::test]
fn heading_title_edits_preserve_outline_fold_keys_duplicates_and_history(cx: &mut TestAppContext) {
    let source = "# Top\n\n## Same\n\nChild A\n\n## Same\n\nChild B\n\n## Same\n\nChild C\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let outline0 = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let ids0: Vec<String> = outline0
        .entries
        .iter()
        .map(|entry| entry.id.to_string())
        .collect();
    let lines0: Vec<usize> = outline0
        .entries
        .iter()
        .map(|entry| entry.source_line)
        .collect();
    let titles0: Vec<String> = outline0
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(
        titles0,
        vec!["Top", "Same", "Same", "Same"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    assert_eq!(lines0, vec![1, 3, 7, 11]);
    assert_eq!(
        ids0.iter().collect::<std::collections::HashSet<_>>().len(),
        4,
        "duplicate heading keys must include distinct ordinals"
    );

    let (first, second, third, first_key, second_key, third_key) = vcx.read(|cx| {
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
    assert_eq!(first_key, ids0[1]);
    assert_eq!(second_key, ids0[2]);
    assert_eq!(third_key, ids0[3]);

    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&second_key, true, cx)
        })
    }));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(second.read(cx).presentation_collapsed);
        assert!(!first.read(cx).presentation_collapsed);
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"Child C".to_owned()));
    });

    let before_rename = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&second, "Same Renamed", vcx);
    let (renamed_key, renamed_ids, third_key_after_rename) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().text().contains("## Same Renamed"));
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_rename.outline_rebuilds,
            "initialized outline must update a title-only heading edit in place"
        );
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec!["Top", "Same", "Same Renamed", "Same"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
        let lines: Vec<usize> = outline
            .entries
            .iter()
            .map(|entry| entry.source_line)
            .collect();
        assert_eq!(lines, lines0);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[0], ids0[0]);
        assert_eq!(ids[1], ids0[1]);
        assert_ne!(ids[2], ids0[2]);
        assert_ne!(ids[3], ids0[3]);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            4
        );
        let renamed_key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("renamed heading key")
            .to_string();
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third heading key")
            .to_string();
        assert!(renamed_key.contains("same renamed#0"));
        assert!(third_key_now.contains("same#1"));
        assert_eq!(ids[2], renamed_key, "outline id must match block fold key");
        assert_eq!(ids[3], third_key_now, "duplicate ordinal must update");
        assert!(second.read(cx).presentation_collapsed);
        assert!(!third.read(cx).presentation_collapsed);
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
                .get(&third_key_now)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"Child C".to_owned()));
        (renamed_key, ids, third_key_now)
    });

    let before_undo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().undo().expect("undo title edit"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), source);
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_undo.outline_rebuilds,
            "undo title-only edit must keep initialized outline incremental"
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids, ids0, "undo must restore duplicate outline ids");
        let key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("restored heading key")
            .to_string();
        assert_eq!(key, second_key);
        assert!(second.read(cx).presentation_collapsed);
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third restored key")
            .to_string();
        assert_eq!(third_key_now, third_key);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&second_key)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
    });

    let before_redo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().redo().expect("redo title edit"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_redo.outline_rebuilds,
            "redo title-only edit must keep initialized outline incremental"
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids, renamed_ids);
        let key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("redo heading key")
            .to_string();
        assert_eq!(key, renamed_key);
        assert!(second.read(cx).presentation_collapsed);
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third redo key")
            .to_string();
        assert_eq!(third_key_now, third_key_after_rename);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied(),
            Some(true)
        );
    });

    let before_level = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.execute_editing_command(
                second.entity_id(),
                &second,
                crate::blocks::EditingCommandId::Heading3,
                cx,
            );
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(second.read(cx).kind(), BlockKind::Heading { level: 3 });
        assert!(view_ref.document().text().contains("### Same Renamed"));
        let metrics = view_ref.derived_info_metrics();
        assert!(
            metrics.outline_rebuilds > before_level.outline_rebuilds,
            "heading level change remains a structural outline rebuild"
        );
        let outline = view_ref.outline_contribution(cx);
        let levels: Vec<u8> = outline.entries.iter().map(|entry| entry.level).collect();
        assert_eq!(levels, vec![1, 2, 3, 2]);
        let key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("level-changed heading key")
            .to_string();
        assert!(key.contains("heading/h3/same renamed#0"), "{key}");
        assert!(
            second.read(cx).presentation_collapsed,
            "heading level change must preserve folded state"
        );
        assert_eq!(
            view_ref.view_state.collapsed_headings.get(&key).copied(),
            Some(true)
        );
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third key after level change")
            .to_string();
        assert_eq!(third_key_now, third_key_after_rename);
    });
}
