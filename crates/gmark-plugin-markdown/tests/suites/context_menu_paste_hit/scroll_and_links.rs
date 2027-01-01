// @author kongweiguang

use super::*;

/// After verification, right-click on the current frame to check if the block geometry is hit and whether the offset is pasteable. Do not write the first block or the old target that is out of screen.
#[gpui::test]
fn right_click_after_scroll_hits_current_visible_block(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..60 {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Entry {index:02} tail"));
    }
    let (_dir, workbench, view, vcx) = open_markdown_in_workbench("context-scroll.md", &source, cx);
    render_frames(vcx, &view, 3);
    vcx.update(|_window, cx| {
        view.read(cx)
            .rendered_scroll_handle()
            .set_offset(point(px(0.0), px(-900.0)));
    });
    render_frames(vcx, &view, 4);

    let (target_block, target_text) = vcx
        .read(|cx| {
            let view = view.read(cx);
            let viewport = view.rendered_viewport_bounds();
            view.rendered_viewport_root_ids(cx)
                .into_iter()
                .filter_map(|record_id| {
                    let entity = view.tree().block_entity_by_record_id(record_id)?;
                    let block = entity.read(cx);
                    let bounds = block.visual_bounds()?;
                    let text = block.selectable_clean_text();
                    if text.starts_with("Entry ")
                        && bounds.top() >= viewport.top() + px(20.0)
                        && bounds.bottom() <= viewport.bottom() - px(20.0)
                    {
                        Some((entity, text.to_owned()))
                    } else {
                        None
                    }
                })
                .find(|(_, text)| text != "Entry 00 tail")
        })
        .expect("visible block after scroll");
    assert!(target_text.starts_with("Entry "));
    write_test_clipboard(vcx, "X");
    let hit = point_at_clean_offset(&target_block, 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| assert_eq!(target_block.read(cx).selection_clean_range(), 2..2));
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    let expected = format!("{}{}{}", &target_text[..2], "X", &target_text[2..]);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(
            md.contains(&expected),
            "scrolled hit offset mismatch: expected {expected}, got {md}"
        );
        assert!(
            md.contains("Entry 00 tail"),
            "first block must stay untouched: {md}"
        );
        assert_eq!(
            md.matches('X').count(),
            1,
            "only the right-clicked visible block may change: {md}"
        );
    });
}

/// It is verified that the first block of an empty document can still be pasted, allowing the ability to handle empty documents without having to blindly paste other blocks.
#[gpui::test]
fn right_click_empty_document_pastes_at_first_block(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) = open_markdown_in_workbench("context-empty.md", "", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    assert_eq!(blocks.len(), 1);
    write_test_clipboard(vcx, "Hello");
    let hit = point_at_clean_offset(&blocks[0], 0, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).markdown_source_snapshot(cx), "Hello");
    });
}

/// Verify that the original keyboard's Ctrl+V function, the focus block paste operation, and the menu commands without a right-click option can be used without regression.
#[gpui::test]
fn keyboard_paste_and_direct_context_menu_regression(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-keyboard-menu.md", "Alpha\n\nBravo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[1], 2);
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "K");
    vcx.simulate_keystrokes("ctrl-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Alpha\n\nBrKavo",
            "focused-block keyboard paste must remain on the focused block"
        );
    });

    let blocks = visible_blocks(vcx, &view);
    vcx.update(|window, cx| {
        blocks[0].update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            let range = blk.clean_to_current_range(1..3);
            blk.selected_range = range;
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "M");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AMha\n\nBrKavo",
            "direct context-menu command without a right-click must keep the legacy active-block fallback"
        );
    });
}

/// Verify that right-clicking within the selection area preserves the entire selection and replaces it entirely. After right-clicking outside the selection area to remove the cross-block selection, paste the content at the hit point.
#[gpui::test]
fn right_click_preserves_and_replaces_cross_block_selection(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-cross.md", "First\n\nSecond\n\nThird\n\nFourth", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let third_len = vcx.read(|cx| blocks[2].read(cx).selectable_clean_text().len());
    let selection = CrossBlockSelection {
        anchor_block: blocks[0].entity_id(),
        anchor_offset: 0,
        head_block: blocks[2].entity_id(),
        head_offset: third_len,
    };
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);
    write_test_clipboard(vcx, "X");
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).cross_block_selection(),
            Some(&selection),
            "right click inside cross-block selection must preserve it"
        );
    });
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(md.contains('X'), "cross-block paste missing: {md}");
        assert!(!md.contains("First"), "cross prefix must be replaced: {md}");
        assert!(!md.contains("Second"), "cross body must be replaced: {md}");
        assert!(!md.contains("Third"), "cross suffix must be replaced: {md}");
        assert!(md.contains("Fourth"), "following block must remain: {md}");
    });
    dismiss_context_menu(vcx, &view);

    let blocks = visible_blocks(vcx, &view);
    assert!(
        blocks.len() >= 2,
        "expected remaining blocks after cross paste"
    );
    let first_text = vcx.read(|cx| blocks[0].read(cx).selectable_clean_text().to_owned());
    let target_text = vcx.read(|cx| blocks[1].read(cx).selectable_clean_text().to_owned());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            let selection = CrossBlockSelection {
                anchor_block: blocks[0].entity_id(),
                anchor_offset: 0,
                head_block: blocks[1].entity_id(),
                head_offset: 1.min(target_text.len()),
            };
            view.set_cross_block_selection(Some(selection), cx);
        });
    });
    render_frames(vcx, &view, 2);
    let blocks = visible_blocks(vcx, &view);
    let hit = point_at_clean_offset(&blocks[1], 2, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert!(
            view.read(cx).cross_block_selection().is_none(),
            "right click outside cross-block selection must clear it"
        );
        assert_eq!(blocks[1].read(cx).selection_clean_range(), 2..2);
    });
    write_test_clipboard(vcx, "Z");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    let expected = format!("{}{}{}", &target_text[..2], "Z", &target_text[2..]);
    vcx.read(|cx| {
        let md = view.read(cx).markdown_source_snapshot(cx);
        assert!(md.contains(&expected), "target block paste missing: {md}");
        assert!(
            md.contains(&first_text),
            "block outside cross selection must remain: {md}"
        );
    });
}

/// It has been verified that the "Open Link" option is only added when the actual link is valid. The number of right-click options remains the same as in the baseline scenario.
#[gpui::test]
fn right_click_open_link_item_is_localized_and_requires_real_link_hit(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx, _captured) = open_markdown_in_workbench_capturing_events(
        "context-link-menu.md",
        "# Link A\n\nBefore [GoLinkB](link-b.md#target) After",
        cx,
    );
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let link_block = blocks[1].clone();
    let clean = vcx.read(|cx| link_block.read(cx).selectable_clean_text().to_owned());
    let link_offset = clean.find("GoLinkB").expect("link label") + 2;
    let plain_offset = clean.find("Before").expect("plain text") + 2;
    let baseline_items = build_editor_context_menu_items(false, false, false).len();

    vcx.update(|_window, cx| {
        cx.set_global(I18nManager::new_with_language_id("zh-CN"));
    });
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    let (label, disabled, command) = context_menu_item(vcx, &workbench, "markdown-ctx-open-link")
        .expect("link right-click must add Open Link");
    assert_eq!(label, "打开链接");
    assert!(!disabled);
    assert_eq!(
        command,
        Some(DocumentCommand::Custom(
            "markdown:context:open_link".to_owned()
        ))
    );
    dismiss_context_menu(vcx, &view);

    vcx.update(|_window, cx| {
        cx.set_global(I18nManager::new_with_language_id("en-US"));
    });
    let hit_plain = point_at_clean_offset(&link_block, plain_offset, &view, vcx);
    right_click_at(vcx, &view, hit_plain);
    assert!(
        context_menu_item(vcx, &workbench, "markdown-ctx-open-link").is_none(),
        "plain right-click must not add Open Link"
    );
    assert_eq!(context_menu_item_count(vcx, &workbench), baseline_items);
    dismiss_context_menu(vcx, &view);

    let hit_link = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit_link);
    let (label, disabled, _) = context_menu_item(vcx, &workbench, "markdown-ctx-open-link")
        .expect("English link menu item");
    assert_eq!(label, "Open Link");
    assert!(!disabled);
}

/// Verify the process of reusing the same hit target and resolving targets with right-clicking. Keep the cross-block selection intact. Cancel/expire/old targets should not be opened incorrectly.
#[gpui::test]
fn right_click_open_link_preserves_cross_selection_and_rejects_stale_or_cancelled_target(
    cx: &mut TestAppContext,
) {
    let (dir, workbench, view, vcx, captured) = open_markdown_in_workbench_capturing_events(
        "context-link-open.md",
        "First [GoLinkB](link-b.md#target) tail\n\nSecond",
        cx,
    );
    let target_path = dir.path().join("link-b.md");
    std::fs::write(&target_path, "# Target\n").expect("write target file");
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let link_block = blocks[0].clone();
    let second_block = blocks[1].clone();
    focus_and_caret(vcx, &link_block, 0);
    render_frames(vcx, &view, 2);
    let clean = vcx.read(|cx| link_block.read(cx).selectable_clean_text().to_owned());
    let link_offset = clean.find("GoLinkB").expect("link label") + 2;
    let plain_offset = clean.find("First").expect("plain prefix") + 2;
    let second_len = vcx.read(|cx| second_block.read(cx).selectable_clean_text().len());
    let selection = CrossBlockSelection {
        anchor_block: link_block.entity_id(),
        anchor_offset: 0,
        head_block: second_block.entity_id(),
        head_offset: second_len,
    };
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);
    clear_captured_events(&captured);

    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    let (_, disabled, command) = context_menu_item(vcx, &workbench, "markdown-ctx-open-link")
        .expect("link right-click item in cross selection");
    assert!(!disabled);
    assert_eq!(
        command,
        Some(DocumentCommand::Custom(
            "markdown:context:open_link".to_owned()
        ))
    );
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).cross_block_selection(),
            Some(&selection),
            "link right-click inside cross selection must preserve it"
        );
    });
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.run_until_parked();
    let expected_path = dunce::canonicalize(&target_path).unwrap_or(target_path.clone());
    assert_eq!(
        take_open_local_links(&captured),
        vec![(expected_path.clone(), Some("target".to_owned()))],
        "right-click open link must reuse parsed local target routing"
    );
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "First [GoLinkB](link-b.md#target) tail\n\nSecond"
        );
        assert_eq!(view.read(cx).cross_block_selection(), Some(&selection));
    });
    dismiss_context_menu(vcx, &view);
    vcx.update(|window, cx| {
        assert!(
            link_block.read(cx).focus_handle.is_focused(window),
            "closing the menu must return focus to the original block"
        );
    });

    // The process of opening targets by right-clicking on ordinary single blocks is also reusable, and it does not depend on cross-block selections.
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(None, cx);
        });
    });
    render_frames(vcx, &view, 2);
    clear_captured_events(&captured);
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    assert!(context_menu_item(vcx, &workbench, "markdown-ctx-open-link").is_some());
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.run_until_parked();
    assert_eq!(
        take_open_local_links(&captured),
        vec![(expected_path, Some("target".to_owned()))]
    );
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "First [GoLinkB](link-b.md#target) tail\n\nSecond"
        );
    });
    dismiss_context_menu(vcx, &view);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);

    clear_captured_events(&captured);
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    vcx.simulate_keystrokes("escape");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert!(
            workbench.read(cx).overlays().transient().is_none(),
            "escape must dismiss the context menu"
        );
        assert_eq!(
            view.read(cx).cross_block_selection(),
            Some(&selection),
            "cancel must preserve cross-block selection"
        );
    });
    assert!(take_open_local_links(&captured).is_empty());
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Ignored,
        "cancelled menu target must not open stale link"
    );
    assert!(take_open_local_links(&captured).is_empty());

    let hit_plain = point_at_clean_offset(&link_block, plain_offset, &view, vcx);
    right_click_at(vcx, &view, hit_plain);
    assert!(
        context_menu_item(vcx, &workbench, "markdown-ctx-open-link").is_none(),
        "non-link right-click must overwrite and hide old link item"
    );
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Ignored,
        "non-link right-click target must not open previous link"
    );
    assert!(take_open_local_links(&captured).is_empty());
    dismiss_context_menu(vcx, &view);

    clear_captured_events(&captured);
    let hit = point_at_clean_offset(&link_block, link_offset, &view, vcx);
    right_click_at(vcx, &view, hit);
    vcx.update(|_window, cx| {
        view.update(cx, |view, _cx| {
            view.document()
                .commit_minimal_text_change("First [GoLinkB](link-b.md#target) tail!\n\nSecond")
                .expect("mutate after menu opened");
        });
    });
    assert_eq!(
        dispatch_context_command(vcx, &workbench, "open_link"),
        CommandDispatchResult::Ignored,
        "stale link target must be rejected after revision changes"
    );
    assert!(take_open_local_links(&captured).is_empty());
}

/// After verifying the selected text, right-clicking on the edge outside the selected area will fold the selection. When pasting, it will insert based on the offset instead of overwriting the original selection.
#[gpui::test]
fn right_click_just_outside_selection_edges_inserts_instead_of_replacing(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-selection-edges.md", "Alpha\n\nBravo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let select_block = |blocks: &[Entity<Block>], vcx: &mut VisualTestContext| {
        vcx.update(|window, cx| {
            blocks[0].update(cx, |blk, cx| {
                blk.focus_handle.focus(window, cx);
                let range = blk.clean_to_current_range(1..3);
                blk.selected_range = range;
                blk.selection_reversed = false;
                cx.emit(BlockEvent::SelectionChanged);
            });
        });
    };
    select_block(&blocks, vcx);
    render_frames(vcx, &view, 2);
    assert_eq!(
        vcx.read(|cx| view.read(cx).selected_text_snapshot(cx)),
        Some("lp".to_owned())
    );

    // The area outside the right edge by 0.5px still falls within the range of end=3. It must be folded out of the selection and inserted accordingly.
    let hit_right = point_at_clean_offset_with_dx(&blocks[0], 3, px(0.5), &view, vcx);
    right_click_at(vcx, &view, hit_right);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).selected_text_snapshot(cx), None);
        assert_eq!(blocks[0].read(cx).selection_clean_range(), 3..3);
    });
    write_test_clipboard(vcx, "X");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AlpXha\n\nBravo"
        );
    });
    dismiss_context_menu(vcx, &view);

    // The area outside the left edge by 0.5px still hits the condition of start=1. It must also be folded and inserted back into its original position.
    let blocks = visible_blocks(vcx, &view);
    select_block(&blocks, vcx);
    render_frames(vcx, &view, 2);
    let hit_left = point_at_clean_offset_with_dx(&blocks[0], 1, px(-0.5), &view, vcx);
    right_click_at(vcx, &view, hit_left);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert_eq!(view.read(cx).selected_text_snapshot(cx), None);
        assert_eq!(blocks[0].read(cx).selection_clean_range(), 1..1);
    });
    write_test_clipboard(vcx, "Y");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AYlpXha\n\nBravo"
        );
    });
}
