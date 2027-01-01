// @author kongweiguang

use super::sticky_overlay::ResizableDualHost;
use super::*;

impl Render for ResizableDualHost {
    /// Lays out two independent Markdown views with the given Pane A width.
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(px(self.first_width))
                    .h_full()
                    .flex_shrink_0()
                    .child(self.first.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .child(self.second.clone()),
            )
    }
}

/// When Pane B renders afterwards, Pane A's width change must still update each table layout and visible cell geometry.
#[gpui::test]
fn p0_01_multi_pane_width_remeasure_isolation(cx: &mut TestAppContext) {
    let source = "| ID | Description | Notes |\n| --- | --- | --- |\n| 1 | A longer description that needs more width than the identifier column. | short |\n";
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("multi-pane-width.md");
    std::fs::write(&path, source).expect("write fixture");
    cx.update(init_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (view_a, view_b) = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle");
        let first = handle.markdown_view().clone();
        let second = MarkdownView::fork_from_existing(
            &first,
            gmark_plugin_markdown::MarkdownViewConfig::default(),
            cx,
        )
        .expect("fork second pane");
        (first, second)
    });
    let first_host = view_a.clone();
    let second_host = view_b.clone();
    let (host, vcx) = cx.add_window_view(move |_window, _cx| ResizableDualHost {
        first: first_host,
        second: second_host,
        first_width: 520.0,
    });
    vcx.simulate_resize(size(px(1400.0), px(620.0)));
    settle_view(vcx, &view_a);

    let (table_a, table_b) = vcx.read(|cx| {
        (
            first_table_entity(view_a.read(cx), cx),
            first_table_entity(view_b.read(cx), cx),
        )
    });
    assert_ne!(table_a.entity_id(), table_b.entity_id());
    let (a_before, b_before) = vcx.read(|cx| {
        let read_layout = |table: &Entity<Block>| {
            table
                .read(cx)
                .table_column_layout
                .as_ref()
                .expect("initial table layout")
                .fractions()
        };
        (read_layout(&table_a), read_layout(&table_b))
    });

    // Change Pane A's width first, then let Pane B render normally within the same frame.
    host.update(vcx, |host, cx| {
        host.first_width = 780.0;
        cx.notify();
    });
    settle_view(vcx, &view_a);

    let (a_after, b_after, valid_geometry) = vcx.read(|cx| {
        let table_a_state = table_a.read(cx);
        let table_b_state = table_b.read(cx);
        let a_layout = table_a_state
            .table_column_layout
            .as_ref()
            .expect("pane A converged layout")
            .fractions();
        let b_layout = table_b_state
            .table_column_layout
            .as_ref()
            .expect("pane B converged layout")
            .fractions();
        let valid = [
            table_a_state.table_runtime.as_ref().expect("runtime A"),
            table_b_state.table_runtime.as_ref().expect("runtime B"),
        ]
        .iter()
        .all(|runtime| {
            runtime.header[0]
                .read(cx)
                .last_bounds
                .is_some_and(|bounds| bounds.size.width > px(0.0) && bounds.size.height > px(0.0))
        });
        (a_layout, b_layout, valid)
    });
    assert!(
        valid_geometry,
        "both panes must finish with valid rendered cells"
    );
    assert!(
        a_before
            .iter()
            .zip(&a_after)
            .any(|(before, after)| (before - after).abs() > 0.01),
        "pane A must apply its own width remeasurement: before={a_before:?}, after={a_after:?}"
    );
    assert!(
        b_before
            .iter()
            .zip(&b_after)
            .any(|(before, after)| (before - after).abs() > 0.01),
        "pane B must also converge to its current width: before={b_before:?}, after={b_after:?}"
    );
    for fractions in [&a_after, &b_after] {
        assert!(
            fractions
                .iter()
                .all(|fraction| fraction.is_finite() && *fraction > 0.0)
        );
        assert!((fractions.iter().sum::<f32>() - 1.0).abs() < 0.01);
    }
}

/// Automatic column-width changes at a fixed host width must form a new width signature and update the heights of previously off-screen table rows.
#[gpui::test]
fn p0_03_auto_redistribution_triggers_width_remeasure_key_change(cx: &mut TestAppContext) {
    let mut source = String::from("| ID | Description | Notes |\n| --- | --- | --- |\n");
    for row in 1..=120 {
        let description = if row == 110 {
            "A distant virtual row contains enough words to wrap differently after the first column grows. ".repeat(8)
        } else {
            format!("Description for row {row}")
        };
        source.push_str(&format!("| {row} | stable-key-{row} | {description} |\n"));
    }
    let target_line = source
        .lines()
        .position(|line| line.starts_with("| 110 |"))
        .expect("distant row line");
    let edit_line = source
        .lines()
        .position(|line| line.starts_with("| 1 |"))
        .expect("first body row line");
    let (_dir, view, vcx) = open_markdown_in_mode(&source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(900.0), px(620.0)));
    settle_view(vcx, &view);
    let table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let host_width = f32::from(
        vcx.debug_bounds("table-horizontal-scroll")
            .expect("table host")
            .size
            .width,
    );
    let layout_before = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("automatic layout before edit")
            .clone()
    });
    let key_before = visible_width_signature(&layout_before, host_width);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let distant_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[109][2]
            .clone()
    });
    let distant_height_before = vcx.read(|cx| {
        f32::from(
            distant_cell
                .read(cx)
                .last_bounds
                .expect("distant row bounds before edit")
                .size
                .height,
        )
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.jump_to_source_line(edit_line, None, cx));
    });
    settle_view(vcx, &view);
    let edited_cell = vcx.read(|cx| {
        table
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime")
            .rows[0][0]
            .clone()
    });
    edited_cell.update(vcx, |cell, cx| {
        let current_len = cell.display_text().len();
        let long_identifier = "identifier-with-a-much-larger-preferred-width-".repeat(5);
        cell.replace_text_in_visible_range(0..current_len, &long_identifier, None, false, cx);
    });
    settle_view(vcx, &view);

    let layout_after = vcx.read(|cx| {
        table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("automatic layout after edit")
            .clone()
    });
    let key_after = visible_width_signature(&layout_after, host_width);
    assert_ne!(
        key_after, key_before,
        "redistributed column pixels need a new width key"
    );
    assert!(
        (layout_after.fraction(0) - layout_before.fraction(0)).abs() > 0.05,
        "the edited cell must redistribute automatic column fractions: before={:?}, after={:?}",
        layout_before.fractions(),
        layout_after.fractions()
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let distant_height_after = vcx.read(|cx| {
        f32::from(
            distant_cell
                .read(cx)
                .last_bounds
                .expect("distant row bounds after edit")
                .size
                .height,
        )
    });
    assert!(
        distant_height_after > distant_height_before + 8.0,
        "distant virtual row must use its newly narrowed column: before={distant_height_before}, after={distant_height_after}"
    );
    let host_width_after = f32::from(
        vcx.debug_bounds("table-horizontal-scroll")
            .expect("table host after edit")
            .size
            .width,
    );
    assert!((host_width_after - host_width).abs() < 0.5);
}

/// Normalized duplicate headers must receive independent ordinals, and when renamed, both tables' column-width preferences still migrate individually.

#[gpui::test]
fn p1_06_duplicate_normalized_header_keys_do_not_collide(cx: &mut TestAppContext) {
    let source = concat!(
        "| ID | Description |\n| --- | --- |\n| 1 | First table body |\n\n",
        "| id | description |\n| --- | --- |\n| 2 | Second table body |\n"
    );
    let (_dir, view, vcx) = open_markdown_in_mode(source, MarkdownViewMode::Live, cx);
    vcx.simulate_resize(size(px(1000.0), px(620.0)));
    settle_view(vcx, &view);
    let tables = vcx.read(|cx| table_entities(view.read(cx), cx));
    assert_eq!(tables.len(), 2, "both duplicate-header tables must render");
    let keys_before = vcx.read(|cx| {
        tables
            .iter()
            .map(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .expect("table presentation key")
                    .to_string()
            })
            .collect::<Vec<_>>()
    });
    assert!(
        keys_before[0].ends_with("#0"),
        "first duplicate ordinal: {keys_before:?}"
    );
    assert!(
        keys_before[1].ends_with("#1"),
        "second duplicate ordinal: {keys_before:?}"
    );
    assert_ne!(keys_before[0], keys_before[1]);

    let first_custom = TableColumnLayout::from_fractions(&[0.25, 0.75]).expect("first layout");
    let second_custom = TableColumnLayout::from_fractions(&[0.70, 0.30]).expect("second layout");
    for (table, key, layout) in [
        (&tables[0], &keys_before[0], &first_custom),
        (&tables[1], &keys_before[1], &second_custom),
    ] {
        table.update(vcx, |block, cx| {
            block.set_table_column_layout(Some(layout.clone()));
            cx.emit(BlockEvent::TableColumnLayoutChanged {
                key: key.clone(),
                fractions: layout.fractions(),
            });
        });
    }
    settle_view(vcx, &view);

    let first_header = vcx.read(|cx| {
        tables[0]
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("first runtime")
            .header[0]
            .clone()
    });
    first_header.update(vcx, |cell, cx| {
        let len = cell.display_text().len();
        cell.replace_text_in_visible_range(0..len, "Identifier", None, false, cx);
    });
    settle_view(vcx, &view);

    let (keys_after, layouts_after, saved) = vcx.read(|cx| {
        let keys = tables
            .iter()
            .map(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .expect("table key after rename")
                    .to_string()
            })
            .collect::<Vec<_>>();
        let layouts = tables
            .iter()
            .map(|table| table.read(cx).user_table_column_layout.clone())
            .collect::<Vec<_>>();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("persisted table layouts after rename");
        (keys, layouts, saved)
    });
    assert_ne!(keys_after[0], keys_after[1]);
    assert_eq!(
        layouts_after,
        vec![Some(first_custom.clone()), Some(second_custom.clone())]
    );
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved[&keys_after[0]].clone())
            .expect("first table persisted fractions"),
        first_custom.fractions()
    );
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved[&keys_after[1]].clone())
            .expect("second table persisted fractions"),
        second_custom.fractions()
    );
}

/// Verifies off-screen duplicate-table key migration and column-width restoration in both Live editing and Split source editing.
fn assert_unmounted_duplicate_table_migrates_custom_widths(
    mode: MarkdownViewMode,
    edit_from_source: bool,
    cx: &mut TestAppContext,
) {
    let filler_root_count = 320;
    let mut source =
        String::from("| ID | Description |\n| --- | --- |\n| 1 | First table body |\n\n");
    for index in 0..filler_root_count {
        source.push_str(&format!(
            "Virtualized filler paragraph {index} keeps the distant duplicate table outside the initial materialized window.\n\n"
        ));
    }
    let second_table_line = source.lines().count();
    let second_table_root = filler_root_count + 1;
    source.push_str("| ID | Description |\n| --- | --- |\n| 2 | Second table body |\n");

    let (_dir, view, vcx) = open_markdown_in_mode(&source, mode, cx);
    vcx.simulate_resize(size(px(1000.0), px(620.0)));
    settle_view(vcx, &view);
    let (is_virtual, materialized_roots, root_count) = vcx.read(|cx| {
        let tree = view.read(cx).tree();
        (
            tree.is_virtual(),
            tree.virtual_materialized_root_indices(),
            tree.root_count(),
        )
    });
    assert!(
        is_virtual,
        "320 filler paragraphs must activate virtualization"
    );
    assert!(root_count > second_table_root);
    assert!(
        !materialized_roots.contains(&second_table_root),
        "the distant duplicate table root must initially be unmaterialized"
    );

    let first_table = vcx.read(|cx| first_table_entity(view.read(cx), cx));
    let first_key = vcx.read(|cx| {
        first_table
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("first table key")
            .to_string()
    });
    assert!(
        first_key.ends_with("#0"),
        "first duplicate key: {first_key}"
    );
    let first_custom = TableColumnLayout::from_fractions(&[0.28, 0.72]).expect("first layout");
    first_table.update(vcx, |block, cx| {
        block.set_table_column_layout(Some(first_custom.clone()));
        cx.emit(BlockEvent::TableColumnLayoutChanged {
            key: first_key.clone(),
            fractions: first_custom.fractions(),
        });
    });
    settle_view(vcx, &view);

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(second_table_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let second_table = vcx.read(|cx| {
        table_entities(view.read(cx), cx)
            .into_iter()
            .find(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .is_some_and(|key| key.as_ref().ends_with("#1"))
            })
            .expect("distant duplicate table should be materialized")
    });
    let second_key = vcx.read(|cx| {
        second_table
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("second table key")
            .to_string()
    });
    assert!(
        second_key.ends_with("#1"),
        "second duplicate key: {second_key}"
    );
    let second_custom = TableColumnLayout::from_fractions(&[0.73, 0.27]).expect("second layout");
    second_table.update(vcx, |block, cx| {
        block.set_table_column_layout(Some(second_custom.clone()));
        cx.emit(BlockEvent::TableColumnLayoutChanged {
            key: second_key.clone(),
            fractions: second_custom.fractions(),
        });
    });
    settle_view(vcx, &view);

    if edit_from_source {
        let body_text = "Second table body";
        let body_start = source
            .find(body_text)
            .and_then(|offset| u64::try_from(offset).ok())
            .expect("second table body source range");
        let body_end =
            body_start + u64::try_from(body_text.len()).expect("second table body source length");
        let source_surface = vcx.read(|cx| view.read(cx).source_surface().clone());
        assert!(
            source_surface.update(vcx, |surface, cx| {
                surface.replace_document_range(body_start..body_end, "Edited second table body", cx)
            }),
            "Split source-pane second table body edit must commit"
        );
        settle_view(vcx, &view);
        let second_is_materialized = vcx.read(|cx| {
            view.read(cx)
                .tree()
                .virtual_materialized_root_indices()
                .contains(&second_table_root)
        });
        assert!(
            second_is_materialized,
            "the second table must stay mounted while its body is edited in Split"
        );
    }

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.jump_to_source_line(0, None, cx));
    });
    settle_view(vcx, &view);
    let second_is_materialized = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .virtual_materialized_root_indices()
            .contains(&second_table_root)
    });
    assert!(
        !second_is_materialized,
        "the second table must be evicted before its duplicate key changes"
    );
    let first_table = vcx.read(|cx| first_table_entity(view.read(cx), cx));

    if edit_from_source {
        let source_surface = vcx.read(|cx| view.read(cx).source_surface().clone());
        assert!(
            source_surface.update(vcx, |surface, cx| {
                surface.replace_document_range(2..4, "Identifier", cx)
            }),
            "Split source-pane header edit must commit"
        );
    } else {
        let first_header = vcx.read(|cx| {
            first_table
                .read(cx)
                .table_runtime
                .as_ref()
                .expect("first table runtime")
                .header[0]
                .clone()
        });
        first_header.update(vcx, |cell, cx| {
            let len = cell.display_text().len();
            cell.replace_text_in_visible_range(0..len, "Identifier", None, false, cx);
        });
    }
    settle_view(vcx, &view);

    let (renamed_first_key, saved_after_rename) = vcx.read(|cx| {
        let renamed_first = first_table_entity(view.read(cx), cx);
        let key = renamed_first
            .read(cx)
            .table_view_key
            .as_ref()
            .expect("renamed first table key")
            .to_string();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("saved layouts after first rename");
        (key, saved)
    });
    assert_ne!(renamed_first_key, first_key);
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after_rename[&renamed_first_key].clone())
            .expect("first layout after rename"),
        first_custom.fractions()
    );
    assert!(
        saved_after_rename.get(&second_key).is_none(),
        "the old unmounted duplicate key must be removed during migration"
    );
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after_rename[&first_key].clone())
            .expect("second layout migrated to duplicate #0"),
        second_custom.fractions()
    );

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(second_table_line, None, cx)
        });
    });
    settle_view(vcx, &view);
    let migrated_second = vcx.read(|cx| {
        table_entities(view.read(cx), cx)
            .into_iter()
            .find(|table| {
                table
                    .read(cx)
                    .table_view_key
                    .as_ref()
                    .is_some_and(|key| key.as_ref() == first_key.as_str())
            })
            .expect("migrated second table should be materialized")
    });
    let (migrated_second_key, migrated_second_layout, saved_after_materialize) = vcx.read(|cx| {
        let block = migrated_second.read(cx);
        let key = block
            .table_view_key
            .as_ref()
            .expect("migrated second table key")
            .to_string();
        let layout = block.user_table_column_layout.clone();
        let saved = view
            .read(cx)
            .serialize_view_state(cx)
            .table_layout
            .expect("saved layouts after second table materializes");
        (key, layout, saved)
    });
    assert_eq!(migrated_second_key, first_key);
    assert_eq!(migrated_second_layout, Some(second_custom.clone()));
    assert_eq!(
        serde_json::from_value::<Vec<f32>>(saved_after_materialize[&migrated_second_key].clone())
            .expect("migrated second custom layout"),
        second_custom.fractions()
    );
}

/// Both projection replacement paths must migrate the column widths of truly off-screen duplicate tables.
#[gpui::test]
fn p1_06_unmounted_duplicate_table_migrates_custom_widths_on_first_rename(cx: &mut TestAppContext) {
    for (mode, edit_from_source) in [
        (MarkdownViewMode::Live, false),
        (MarkdownViewMode::Split, true),
    ] {
        assert_unmounted_duplicate_table_migrates_custom_widths(mode, edit_from_source, cx);
    }
}
