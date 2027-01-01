// @author kongweiguang

use super::*;

#[gpui::test]
fn smart_context_paste_replaces_cross_block_selection_with_native_table(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("smart-cross.md", "First\n\nSecond", cx);
    vcx.update(|window, cx| {
        let (first_id, last_id, last_len) = {
            let view = md_view.read(cx);
            let visible = view.tree().visible_blocks();
            let first = visible.first().expect("first block").entity.entity_id();
            let last_block = visible.last().expect("last block").entity.clone();
            let last_len = last_block.read(cx).display_text().len();
            (first, last_block.entity_id(), last_len)
        };
        md_view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: first_id,
                    anchor_offset: 0,
                    head_block: last_id,
                    head_offset: last_len,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\nAlice\t30".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view = md_view.read(cx);
        let md = view.markdown_source_snapshot(cx);
        assert!(
            md.contains("| Name | Age |"),
            "cross TSV header missing: {md}"
        );
        assert!(md.contains("| Alice | 30 |"), "cross TSV row missing: {md}");
        assert!(
            !md.contains("First"),
            "cross-block prefix must be replaced: {md}"
        );
        assert!(
            !md.contains("Second"),
            "cross-block suffix must be replaced: {md}"
        );
        assert!(
            view.tree()
                .visible_blocks()
                .iter()
                .any(|block| block.entity.read(cx).kind() == BlockKind::Table),
            "cross-block TSV paste must materialize a native table block"
        );
    });
}

#[gpui::test]
fn smart_context_paste_replaces_cross_block_selection_with_clipboard_image(
    cx: &mut TestAppContext,
) {
    let (dir, workbench, md_view, vcx) =
        open_markdown_in_workbench("smart-cross-image.md", "First\n\nSecond", cx);
    vcx.update(|window, cx| {
        let (first_id, last_id, last_len) = {
            let view = md_view.read(cx);
            let visible = view.tree().visible_blocks();
            let first = visible.first().expect("first block").entity.entity_id();
            let last_block = visible.last().expect("last block").entity.clone();
            let last_len = last_block.read(cx).display_text().len();
            (first, last_block.entity_id(), last_len)
        };
        md_view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: first_id,
                    anchor_offset: 0,
                    head_block: last_id,
                    head_offset: last_len,
                }),
                cx,
            );
        });
        MarkdownEditorSettings::set_image_paste_behavior(
            ResourceInsertBehavior::CopyToDocumentFolder,
            cx,
        );
        let item = ClipboardItem {
            entries: vec![gpui::ClipboardEntry::Image(Image::from_bytes(
                ImageFormat::Png,
                b"cross-block-png".to_vec(),
            ))],
        };
        cx.write_to_clipboard(item);
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("![image]"),
            "cross-block image link missing: {md}"
        );
        assert!(
            !md.contains("First"),
            "cross-block prefix must be replaced: {md}"
        );
        assert!(
            !md.contains("Second"),
            "cross-block suffix must be replaced: {md}"
        );
    });
    assert!(dir.path().join("pasted-image.png").is_file());
}

#[gpui::test]
fn cross_block_plain_replacement_removes_folded_hidden_roots_without_reordering(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "folded-plain.md",
        "Before\n\n# Folded\n\nhidden one\n\nhidden two\n\n# Tail\n\nafter",
        cx,
    );
    vcx.update(|window, cx| {
        let (fold_key, before_id, before_len, tail_id) = {
            let view = md_view.read(cx);
            let blocks = view.tree().visible_blocks();
            let fold_key = blocks[1]
                .entity
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .expect("folded heading key")
                .to_string();
            (
                fold_key,
                blocks[0].entity.entity_id(),
                blocks[0].entity.read(cx).selectable_clean_text().len(),
                blocks[4].entity.entity_id(),
            )
        };
        md_view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&fold_key, true, cx));
        });
        md_view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: before_id,
                    anchor_offset: before_len,
                    head_block: tail_id,
                    head_offset: 0,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("X".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert_eq!(md.trim(), "BeforeXTail\n\nafter", "source={md}");
        assert!(!md.contains("hidden one"));
        assert!(!md.contains("hidden two"));
        assert_eq!(md_view.read(cx).tree().visible_blocks().len(), 2);
    });
}

#[gpui::test]
fn cross_block_structured_paste_removes_folded_hidden_roots_without_reordering(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "folded-structured.md",
        "Before\n\n# Folded\n\nhidden one\n\nhidden two\n\n# Tail\n\nafter",
        cx,
    );
    vcx.update(|window, cx| {
        let (fold_key, before_id, before_len, tail_id) = {
            let view = md_view.read(cx);
            let blocks = view.tree().visible_blocks();
            let fold_key = blocks[1]
                .entity
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .expect("folded heading key")
                .to_string();
            (
                fold_key,
                blocks[0].entity.entity_id(),
                blocks[0].entity.read(cx).selectable_clean_text().len(),
                blocks[4].entity.entity_id(),
            )
        };
        md_view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&fold_key, true, cx));
        });
        md_view.update(cx, |view, cx| {
            view.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: before_id,
                    anchor_offset: before_len,
                    head_block: tail_id,
                    head_offset: 0,
                }),
                cx,
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Name\tAge\nAlice\t30".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(!md.contains("hidden one"), "source={md}");
        assert!(!md.contains("hidden two"), "source={md}");
        assert!(!md.contains("Folded"), "source={md}");
        let before = md.find("Before").expect("prefix preserved");
        let table = md.find("| Name | Age |").expect("table inserted");
        let tail = md.find("Tail").expect("suffix preserved");
        let after = md.find("after").expect("following block preserved");
        assert!(
            before < table && table < tail && tail < after,
            "unexpected order: {md}"
        );
        assert!(md.contains("| Alice | 30 |"));
    });
}

#[gpui::test]
fn editor_font_family_and_spell_check_preferences_apply_and_clear_cleanly(cx: &mut TestAppContext) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "spell.md",
        "Ths is a mispelled sentnce for spellchecking.",
        cx,
    );

    // 1. Font family configuration reading and default fallback.
    vcx.update(|_window, cx| {
        assert_eq!(MarkdownEditorSettings::editor_font_family(cx), None);
        let next = EditorSettingsState {
            editor_font_family: "LXGW WenKai".to_owned(),
            spell_check: false,
            ..EditorSettingsState::default()
        };
        MarkdownEditorSettings::set(next, cx);
        assert_eq!(
            MarkdownEditorSettings::editor_font_family(cx).as_deref(),
            Some("LXGW WenKai")
        );
    });
    vcx.run_until_parked();

    // 2. With spell_check = false, spell diagnostics stay empty.
    vcx.background_executor
        .advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let block = md_view.read(cx).tree().visible_blocks()[0].entity.read(cx);
        assert!(
            block.spelling_diagnostics.is_empty(),
            "spell_check disabled must not produce diagnostics"
        );
    });

    // 3. Enable spell_check = true and refresh; after the debounce, the misspelled ranges are written.
    vcx.update(|_window, cx| {
        let mut next = MarkdownEditorSettings::current(cx);
        next.spell_check = true;
        MarkdownEditorSettings::set(next, cx);
        md_view.update(cx, |view, cx| view.refresh_spellcheck(cx));
    });
    vcx.background_executor
        .advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let block = md_view.read(cx).tree().visible_blocks()[0].entity.read(cx);
        assert!(
            !block.spelling_diagnostics.is_empty(),
            "spell_check enabled must populate Harper spelling diagnostics"
        );
        let display = block.display_text();
        for diag in block.spelling_diagnostics.iter() {
            assert!(display.is_char_boundary(diag.range.start));
            assert!(display.is_char_boundary(diag.range.end));
        }
    });

    // 4. Set spell_check = false; immediately after the rendered frame takes effect, all spelling markers are cleared.
    vcx.update(|window, cx| {
        let mut next = MarkdownEditorSettings::current(cx);
        next.spell_check = false;
        next.editor_font_family.clear();
        MarkdownEditorSettings::set(next, cx);
        workbench.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert_eq!(MarkdownEditorSettings::editor_font_family(cx), None);
        let block = md_view.read(cx).tree().visible_blocks()[0].entity.read(cx);
        assert!(
            block.spelling_diagnostics.is_empty(),
            "disabling spell_check must clear existing spelling diagnostics"
        );
    });
}

#[gpui::test]
fn editor_font_spec_splits_comma_separated_stack_and_keeps_primary_family(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let raw = "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace";
        let next = EditorSettingsState {
            editor_font_family: raw.to_owned(),
            ..EditorSettingsState::default()
        };
        MarkdownEditorSettings::set(next, cx);

        assert_eq!(MarkdownEditorSettings::raw_editor_font_family(cx), raw);
        assert_eq!(
            MarkdownEditorSettings::editor_font_family(cx).as_deref(),
            Some("Liga SFMono Nerd Font")
        );
        let spec = MarkdownEditorSettings::editor_font_spec(cx);
        assert_eq!(spec.family.as_deref(), Some("Liga SFMono Nerd Font"));
        assert_eq!(
            spec.fallbacks
                .as_ref()
                .expect("expected fallback stack")
                .fallback_list(),
            &[
                "LXGW WenKai Mono Medium".to_owned(),
                gmark_ui::text::source_layout::source_monospace_font_family().to_owned(),
            ]
        );
    });
}

#[gpui::test]
fn live_markdown_view_observes_editor_font_changes_and_remeasures_rows(cx: &mut TestAppContext) {
    let (_dir, _workbench, md_view, vcx) = open_markdown_in_workbench(
        "font-live-observe.md",
        "# Heading\n\nBody text with `inline_code`\n\n```rust\nlet x = 1;\n```\n",
        cx,
    );

    vcx.update(|window, cx| {
        MarkdownEditorSettings::set(
            EditorSettingsState {
                editor_font_family: "Consolas, SimSun".to_owned(),
                ..EditorSettingsState::default()
            },
            cx,
        );
        window.refresh();
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    let (initial_spec, before_refreshes, before_remeasures) = vcx.read(|cx| {
        let view = md_view.read(cx);
        (
            MarkdownEditorSettings::editor_font_spec(cx),
            view.layout_cache_stats(cx).viewport_refreshes,
            view.rendered_remeasure_row_count(),
        )
    });
    assert_eq!(initial_spec.family.as_deref(), Some("Consolas"));
    assert_eq!(
        initial_spec
            .fallbacks
            .as_ref()
            .expect("initial fallback stack")
            .fallback_list(),
        &["SimSun".to_owned()]
    );

    // Do not manually call cx.notify() or window.refresh(); verify the observe_global subscription automatically triggers redraw and full re-measurement.
    vcx.update(|_window, cx| {
        MarkdownEditorSettings::set(
            EditorSettingsState {
                editor_font_family: "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace"
                    .to_owned(),
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    let (updated_spec, after_refreshes, after_remeasures) = vcx.read(|cx| {
        let view = md_view.read(cx);
        (
            MarkdownEditorSettings::editor_font_spec(cx),
            view.layout_cache_stats(cx).viewport_refreshes,
            view.rendered_remeasure_row_count(),
        )
    });
    assert_eq!(
        updated_spec.family.as_deref(),
        Some("Liga SFMono Nerd Font")
    );
    assert_eq!(
        updated_spec
            .fallbacks
            .as_ref()
            .expect("updated fallback stack")
            .fallback_list(),
        &[
            "LXGW WenKai Mono Medium".to_owned(),
            gmark_ui::text::source_layout::source_monospace_font_family().to_owned(),
        ]
    );
    assert!(
        after_refreshes > before_refreshes,
        "font stack change must invalidate layout cache frame inputs ({before_refreshes} -> {after_refreshes})"
    );
    assert!(
        after_remeasures > before_remeasures,
        "font stack change must trigger rendered_virtual.remeasure_all ({before_remeasures} -> {after_remeasures})"
    );

    // Changing only the fallback font should also trigger typesetting-cache invalidation and line-height re-measurement again.
    vcx.update(|_window, cx| {
        MarkdownEditorSettings::set(
            EditorSettingsState {
                editor_font_family: "Liga SFMono Nerd Font, 'Sarasa Mono SC', monospace".to_owned(),
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    let (fallback_only_refreshes, fallback_only_remeasures) = vcx.read(|cx| {
        let view = md_view.read(cx);
        (
            view.layout_cache_stats(cx).viewport_refreshes,
            view.rendered_remeasure_row_count(),
        )
    });
    assert!(
        fallback_only_refreshes > after_refreshes,
        "fallback-only change must invalidate layout cache frame inputs ({after_refreshes} -> {fallback_only_refreshes})"
    );
    assert!(
        fallback_only_remeasures > after_remeasures,
        "fallback-only change must trigger rendered_virtual.remeasure_all ({after_remeasures} -> {fallback_only_remeasures})"
    );
}

#[gpui::test]
fn selection_toolbar_receives_rendered_column_viewport_and_body_context_menu_executes(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, md_view, vcx) = open_markdown_in_workbench(
        "menu.md",
        "# Title\n\nHello **BoldWord** world\n\n| A | B |\n| --- | --- |\n| 1 | 2 |",
        cx,
    );

    // 1. Render two frames so rendered_scroll_handle.bounds() is injected into all visible blocks.
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        md_view.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    vcx.run_until_parked();

    let live_viewport = vcx.read(|cx| {
        md_view.read(cx).tree().visible_blocks()[0]
            .entity
            .read(cx)
            .selection_toolbar_viewport
    });
    let live_bounds = live_viewport.expect("Live blocks must receive selection_toolbar_viewport");
    assert!(f32::from(live_bounds.size.width) > 100.0);
    assert!(f32::from(live_bounds.size.height) > 100.0);

    // 2. Switch to Split mode: the right rendered column viewport is narrower than the full window and its origin shifts right.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("split".to_owned()),
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        md_view.update(cx, |_, cx| cx.notify());
        window.refresh();
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let split_vp = md_view.read(cx).tree().visible_blocks()[0]
            .entity
            .read(cx)
            .selection_toolbar_viewport
            .expect("Split rendered blocks must receive column viewport bounds");
        assert!(
            f32::from(split_vp.size.width) < f32::from(live_bounds.size.width),
            "Split rendered column viewport must be narrower than full Live column"
        );
    });

    // 3. Switch back to Live mode and verify the localized body context-menu items, right-click triggering, and command execution loop closure.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("live".to_owned()),
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();

    let zh_items = build_editor_context_menu_items(false, true, true);
    assert!(
        zh_items
            .iter()
            .any(|e| e.label.as_ref() == "剪切" && !e.disabled)
    );
    assert!(
        zh_items
            .iter()
            .any(|e| e.label.as_ref() == "复制为 Markdown")
    );
    let ro_items = build_editor_context_menu_items(true, false, false);
    assert!(
        ro_items
            .iter()
            .any(|e| e.label.as_ref() == "Cut" && e.disabled)
    );
    assert!(
        ro_items
            .iter()
            .any(|e| e.label.as_ref() == "Copy" && e.disabled)
    );

    // Right-clicking the rendered area triggers the OverlayStack ContextMenu.
    let click_pos = point(
        live_bounds.origin.x + px(80.0),
        live_bounds.origin.y + px(80.0),
    );
    vcx.simulate_mouse_down(click_pos, MouseButton::Right, Modifiers::none());
    vcx.run_until_parked();
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => {
            assert!(
                menu.items.len() >= 10,
                "body context menu must include full edit/format/insert items"
            );
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "markdown-ctx-copy-markdown")
            );
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "markdown-ctx-insert-resource")
            );
        }
        other => panic!("expected body context menu in OverlayStack, got: {other:?}"),
    });

    // Select "BoldWord" and execute "Copy as Markdown" -> the clipboard should keep **BoldWord**.
    let para_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[1].entity.clone());
    vcx.update(|_window, cx| {
        para_block.update(cx, |blk, cx| {
            // In "Hello BoldWord world", "BoldWord" is at 6..14.
            blk.selected_range = 6..14;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:copy_markdown".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        let clip = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("clipboard text after copy_markdown");
        assert_eq!(clip, "**BoldWord**");
    });

    // Execute context cut and paste.
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:cut".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
        cx.write_to_clipboard(ClipboardItem::new_string("Replaced".to_owned()));
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::Custom("markdown:context:paste".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        let md = md_view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains("Replaced"),
            "context paste must update document: {md}"
        );
    });

    // Table-axis right-click still uses the independent table-axis menu, conflicting with neither body right-click.
    let table_block = vcx.read(|cx| md_view.read(cx).tree().visible_blocks()[2].entity.clone());
    vcx.update(|_window, cx| {
        table_block.update(cx, |_, cx| {
            cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                kind: TableAxisKind::Column,
                index: 0,
                position: point(px(120.0), px(160.0)),
            });
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| match workbench.read(cx).overlays().transient() {
        Some(TransientOverlayState::ContextMenu(menu)) => {
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "table-col-align-center")
            );
        }
        other => panic!("expected table axis context menu, got: {other:?}"),
    });
}
