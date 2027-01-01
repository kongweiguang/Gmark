// @author kongweiguang

use super::*;

/// 验证滚动后右键按当前帧可见块几何命中与偏移粘贴，不写首块或离屏旧目标。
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

/// 验证空文档首块右键仍可粘贴，保留空文档兜底能力而无需盲写其它块。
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

/// 验证原键盘 Ctrl+V 聚焦块粘贴与无右键直派菜单命令的活动块兜底不回归。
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

/// 验证跨块选区内右键保留整段选区并整体替换，区外右键清除跨块选区后按命中落点粘贴。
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

/// 验证右键仅在实际链接命中时增加本地化“打开链接”项，普通右键项目数与基线一致。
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

/// 验证右键链接复用同一命中目标与解析目标打开流程，跨块选区保留，取消/过期/旧目标不误开。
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

    // 普通单块右键目标同样复用解析目标打开流程，不依赖跨块选区。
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

/// 验证选中文本后在右缘外/左缘外紧邻处右键会折叠选区，粘贴按命中偏移插入而不是覆盖原选区。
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

    // 右缘外 0.5px 仍命中 end=3，必须按选区外折叠并插入。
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

    // 左缘外 0.5px 仍命中 start=1，同样必须折叠并原位插入。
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
