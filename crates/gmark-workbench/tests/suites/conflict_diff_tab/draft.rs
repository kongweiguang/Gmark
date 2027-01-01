// @author kongweiguang

use super::*;

/// The overwritten changes must be rechecked against subsequent block actions and expiration
/// conditions. Draft files will not be cleared, and overwritten changes will not be silently
/// preserved. After rechecking, a prompt indicating that the draft files have been preserved or the
/// block actions have been paused will be displayed. However, the overwritten changes can still be
/// saved using the latest binding settings.
#[gpui::test]
fn manual_draft_survives_block_attempt_and_stale_recompare(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("preserve.md");
    let doc = MockDocData::new("preserve.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    port.push_save_result(Ok(ConflictSaveOutcome {
        saved_revision: DocumentRevision(4),
    }));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, _origin_pane, _origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    // After opening, the focus defaults to the result editor. Pressing Enter will prevent accidental saving or block actions from occurring.
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "default focus must not activate save"
    );

    // After directly modifying the draft, try using "Use Disk". Please note that this automatic action must be disabled, and any changes made during this process cannot be undone.
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-status-line").is_some(),
        "manual edit must immediately explain why block actions paused"
    );
    click_selector(visual, "conflict-diff-use-disk");
    visual.run_until_parked();
    visual.update(|_window, cx| {
        let entry = workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff tab")
            .item
            .clone();
        assert!(
            has_unsaved_draft(&entry, cx),
            "hand edit must keep draft dirty"
        );
    });

    // After expiration, recompare: The new snapshot remains the original local text. The draft has been manually modified. It is necessary to retain the draft and pause the block action.
    visual.update(|_window, cx| {
        workbench.update(cx, |workbench, cx| {
            mark_conflict_diff_stale(workbench, document_id, cx);
        });
    });
    click_selector(visual, "conflict-diff-recompare");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-status-line").is_some(),
        "preserved-draft hint must be visible after recompare"
    );
    // Try the block action again, but it still won't overwrite the changes made by hand.
    click_selector(visual, "conflict-diff-use-disk");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let request = port.last_save_request().expect("save request");
    assert!(
        request.resolved_text.contains('X'),
        "hand edit must survive block action attempt and recompare: {:?}",
        request.resolved_text
    );
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
    });
}

/// When the hand-written version overlaps with the original manuscript, pressing Ctrl+S, canceling, or attempting to capture will not result in the draft being lost. After confirmation, only the new manuscript needs to be used to reconstruct the document.
#[gpui::test]
fn recompare_conflict_requires_confirmed_discard_and_preserves_on_failure(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("rebase.md");
    let doc = MockDocData::new("rebase.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin, _, _) = open_origin(&workbench, visual, &doc);
    let request = ConflictDiffRequest::new(document_id, path);
    let (diff_pane, diff_tab) = open_diff_and_pump(&workbench, visual, request.clone());
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("X");
    visual.run_until_parked();

    let mut changed = port.build_capture(&request).expect("new capture");
    let new_revision = DocumentRevision(2);
    let identity = changed.old.identity.clone().expect("local identity");
    changed.old = DiffSnapshot::shared(document_id, new_revision, identity, "THE NEW ORIGINAL\n");
    changed.target.as_mut().expect("target").base_revision = new_revision;
    port.push_capture_result(Ok(changed.clone()));
    visual.update(|_window, cx| {
        workbench.update(cx, |wb, cx| mark_conflict_diff_stale(wb, document_id, cx))
    });
    click_selector(visual, "conflict-diff-recompare");
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "shortcut must not save old draft"
    );
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("draft tab")
            .item;
        assert!(has_unsaved_draft(item, cx));
    });

    // For the first time, it is chosen to only display confirmation. The default focus is cancel. Both Enter and Esc keys retain their draft status.
    click_selector(visual, "conflict-diff-discard-draft");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-discard-draft");
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(port.capture_calls.load(Ordering::Acquire), 2);
    assert_eq!(port.save_calls.load(Ordering::Acquire), 0);
    // After closing the window, confirm by pressing "Don't save the draft". If you choose to continue editing, the preliminary version will be retained.
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let _ = wb.request_close_tab(diff_pane, diff_tab, window, cx);
        });
    });
    click_selector(visual, "wb-conflict-draft-keep");
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("draft after close cancel")
            .item;
        assert!(has_unsaved_draft(item, cx));
    });

    // After confirmation, the capture failed. The dirty state remains as it was during the draft stage and when the process was stopped. It is still possible to cancel or try again.
    port.push_capture_result(Err("capture failed".to_owned()));
    click_selector(visual, "conflict-diff-discard-draft");
    click_selector(visual, "conflict-diff-confirm-discard");
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("draft tab")
            .item;
        assert!(has_unsaved_draft(item, cx));
    });
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    assert_eq!(port.save_calls.load(Ordering::Acquire), 0);

    port.push_capture_result(Ok(changed));
    click_selector(visual, "conflict-diff-discard-draft");
    click_selector(visual, "conflict-diff-confirm-discard");
    visual.update(|_window, cx| {
        let item = &workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("fresh tab")
            .item;
        assert!(!has_unsaved_draft(item, cx));
    });
    click_selector(visual, "conflict-diff-save");
    let saved = port.last_save_request().expect("fresh save");
    assert_eq!(saved.target.base_revision, new_revision);
    assert_eq!(saved.resolved_text, "THE NEW ORIGINAL\n");
}

/// After selecting a block using the actual buttons, both the initial comparison and subsequent comparisons require that the original manuscript be entered separately and saved as an independent request.
#[gpui::test]
fn selected_block_recompare_preserves_new_original_through_ctrl_s(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("selected-rebase.md");
    let doc = MockDocData::new(
        "selected-rebase.md",
        "local-one\nkeep\nlocal-two\n",
        Some(path.clone()),
        true,
    );
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    let request = ConflictDiffRequest::new(document_id, path);
    let mut first = port.build_capture(&request).expect("first capture");
    let local_identity = first.old.identity.clone().expect("local identity");
    let disk_identity = first.new.identity.clone().expect("disk identity");
    first.old = DiffSnapshot::shared(
        document_id,
        DocumentRevision(1),
        local_identity.clone(),
        "local-one\nkeep\nlocal-two\n",
    );
    first.new = DiffSnapshot::plain("disk-one\nkeep\nlocal-two\n").with_identity(disk_identity);
    port.push_capture_result(Ok(first.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin, _, _) = open_origin(&workbench, visual, &doc);
    open_diff_and_pump(&workbench, visual, request);
    click_selector(visual, "conflict-diff-use-disk");

    let mut changed = first;
    changed.old = DiffSnapshot::shared(
        document_id,
        DocumentRevision(2),
        local_identity,
        "local-one\nkeep\nNEW ORIGINAL\n",
    );
    changed.target.as_mut().expect("target").base_revision = DocumentRevision(2);
    port.push_capture_result(Ok(changed.clone()));
    visual.update(|_window, cx| {
        workbench.update(cx, |wb, cx| mark_conflict_diff_stale(wb, document_id, cx))
    });
    click_selector(visual, "conflict-diff-recompare");
    port.push_capture_result(Ok(changed));
    click_selector(visual, "conflict-diff-recompare");
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    let saved = port.last_save_request().expect("merged save");
    assert_eq!(saved.target.base_revision, DocumentRevision(2));
    assert_eq!(saved.resolved_text, "disk-one\nkeep\nNEW ORIGINAL\n");
}

/// In true soft folding measurement, it is necessary to use the minimum height of the rows on the left side, so that the subsequent text can be aligned with the right-side baseline.
#[gpui::test]
// The addition of new lines and the adjustment of existing lines both affect the height of the subsequent text. It is verified that after the movement, the layout still remains as originally saved in the draft mode.
fn wide_long_draft_line_aligns_following_disk_context(cx: &mut TestAppContext) {
    use gmark_ui::text::{source_line_number_gutter_width, source_monospace_font_family};
    use gmark_ui::theme::ThemeManager;
    use gpui::{SharedString, TextRun, font};

    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("aligned.md");
    let original = format!(
        "标题\n\n当前{}\n新增一行\n\n本周重点\n\n备注\n原稿第二处\n",
        "长文本".repeat(75)
    );
    let disk = "标题\n\n磁盘短段落\n\n本周重点\n\n备注\n磁盘第二处\n";
    let doc = MockDocData::new("aligned.md", &original, Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    let request = ConflictDiffRequest::new(document_id, path);
    let mut capture = port.build_capture(&request).expect("capture");
    let local_identity = capture.old.identity.clone().expect("local identity");
    let disk_identity = capture.new.identity.clone().expect("disk identity");
    capture.old = DiffSnapshot::shared(
        document_id,
        DocumentRevision(1),
        local_identity,
        original.as_str(),
    );
    capture.new = DiffSnapshot::plain(disk).with_identity(disk_identity);
    port.push_capture_result(Ok(capture));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1280.0), px(900.0)));
    let (_origin, _, _) = open_origin(&workbench, visual, &doc);
    open_diff_and_pump(&workbench, visual, request);
    for width in [1280.0, 1020.0] {
        visual.simulate_resize(size(px(width), px(900.0)));
        for _ in 0..2 {
            visual.update(|window, cx| {
                let _ = window.draw(cx);
            });
            visual.run_until_parked();
        }
        let editor = visual
            .debug_bounds("conflict-diff-editor-host")
            .expect("editor host");
        let first = visual
            .debug_bounds("conflict-diff-disk-line-1")
            .expect("disk line 1");
        let changed = visual
            .debug_bounds("conflict-diff-disk-line-3")
            .expect("disk line 3");
        let after = visual
            .debug_bounds("conflict-diff-disk-line-4")
            .expect("disk line 4");
        let second = visual
            .debug_bounds("conflict-diff-disk-line-8")
            .expect("second diff line");
        let (expected_changed_height, expected_after_top, expected_second_top) =
            visual.update(|window, cx| {
                let theme = cx.global::<ThemeManager>().current_arc();
                let body_size = theme.typography.dialog_body_size.clamp(12.0, 14.0);
                let font_size = (body_size * 0.86).max(11.0);
                let line_height = px((font_size * 1.5).max(20.0));
                let gutter =
                    source_line_number_gutter_width(original.split('\n').count(), px(font_size));
                let wrap_width = (editor.size.width - gutter).max(px(1.0));
                let run = TextRun {
                    len: original.len(),
                    font: font(source_monospace_font_family()),
                    color: theme.colors.workbench.text_primary,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let lines = window
                    .text_system()
                    .shape_text(
                        SharedString::from(original.clone()),
                        px(font_size),
                        &[run],
                        Some(wrap_width),
                        None,
                    )
                    .expect("shape draft");
                let height_before = |count| {
                    lines
                        .iter()
                        .take(count)
                        .map(|line| f32::from(line.size(line_height).height))
                        .sum::<f32>()
                };
                (
                    height_before(4) - height_before(2),
                    f32::from(editor.top()) + height_before(4),
                    f32::from(editor.top()) + height_before(8),
                )
            });
        assert!((f32::from(first.top()) - f32::from(editor.top())).abs() < 1.0);
        assert!(expected_changed_height > 20.0, "fixture must really wrap");
        assert!(
            (f32::from(changed.size.height) - expected_changed_height).abs() < 1.0,
            "disk row must reserve the draft's measured height"
        );
        assert!(
            (f32::from(after.top()) - expected_after_top).abs() < 1.0,
            "following context must stay aligned"
        );
        assert!(
            (f32::from(second.top()) - expected_second_top).abs() < 1.0,
            "the second change must stay aligned after a resize"
        );
    }
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    assert_eq!(
        port.last_save_request().expect("save").resolved_text,
        original
    );
}

/// Save the changes. The "Stale" tag and drafts will be retained, while expired entries will be marked as such. Old bindings will no longer be allowed to be saved. After re-checking, the process can continue.
#[gpui::test]
fn save_stale_marks_tab_stale_and_keeps_draft(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("stale.md");
    let doc = MockDocData::new("stale.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    port.push_save_result(Err(ConflictSaveError::Stale {
        message: "disk changed".to_owned(),
    }));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, _origin_pane, _origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("Y");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
    assert!(
        visual.debug_bounds("conflict-diff-stale-badge").is_some(),
        "stale badge must appear after save Stale"
    );
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        let entry = wb
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("tab remains after stale")
            .item
            .clone();
        assert!(has_unsaved_draft(&entry, cx));
        let request = port.last_save_request().expect("save request");
        assert!(request.resolved_text.contains('Y'));
    });
    // After the expiration of the validity period, the main button becomes disabled. Repeated clicks will no longer be able to reuse the previous binding for saving purposes.
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
}

/// The difference between the two lines in the narrow window should shrink with the content, while maintaining sufficient editing height. At the same time, the inline `-`/`+` layout should remain accessible.
#[gpui::test]
fn narrow_layout_shrinks_diff_area_and_preserves_editor_space(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("narrow.md");
    let doc = MockDocData::new("narrow.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    open_origin(&workbench, visual, &doc);
    open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    visual.simulate_resize(size(px(520.0), px(820.0)));
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual.debug_bounds("conflict-diff-inline-layout").is_some(),
        "narrow pane must use inline layout"
    );
    assert!(
        visual.debug_bounds("conflict-diff-inline-scroll").is_some(),
        "inline diff list must stay present and scrollable"
    );
    let inline_height = f32::from(
        visual
            .debug_bounds("conflict-diff-inline-layout")
            .expect("inline layout bounds")
            .size
            .height,
    );
    let editor_height = f32::from(
        visual
            .debug_bounds("conflict-diff-editor-pane")
            .expect("editor pane bounds")
            .size
            .height,
    );
    assert!(
        inline_height < 160.0,
        "short inline diff must shrink instead of occupying half the body: {inline_height}"
    );
    assert!(
        editor_height > inline_height * 2.0,
        "result editor must keep the remaining height: inline={inline_height}, editor={editor_height}"
    );
}

/// The keyboard focus must be able to enter the toolbar from the editor, and activate the
/// block-by-block action and the unique save button with Enter. At the same time, it should
/// automatically close after successful saving and return to the original document. The Ctrl+S key
/// combination must also use the same save entry.
#[gpui::test]
fn keyboard_tab_actions_save_and_ctrl_s_work(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("keys.md");
    let doc = MockDocData::new("keys.md", "alpha\nbeta\n", Some(path.clone()), true);
    let document_id = doc.lock().expect("doc").document_id;
    let port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    install_port(cx, &port);
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1200.0), px(800.0)));
    let (_origin_item, origin_pane, origin_tab) = open_origin(&workbench, visual, &doc);
    let (diff_pane, diff_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    // First, click to enter the result editor, and ensure that the focus has shifted from the editor to the toolbar.
    click_selector(visual, "conflict-diff-editor-host");
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let choice_selectors = [
        "conflict-diff-use-disk",
        "conflict-diff-keep-current",
        "conflict-diff-keep-both",
    ];
    let before_choice_bounds: Vec<_> = choice_selectors
        .iter()
        .map(|selector| {
            visual
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing bounds for {selector}"))
        })
        .collect();
    // If a single file is disabled, the previous or next one must also be disabled. The first tab click should always target the "disk-based" mode. Pressing Enter will only modify the draft version; the actual file will not be written to disk.
    visual.simulate_keystrokes("tab");
    visual.run_until_parked();
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "activating a block choice must not write to disk"
    );
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // In the selected state, only the checkmark in the icon slot is moved. No dirty icons are inserted, and the geometric positions of any selection buttons remain unchanged.
    for (selector, before) in choice_selectors.iter().zip(before_choice_bounds.iter()) {
        let after = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing bounds for {selector} after selection"));
        assert_eq!(after.left(), before.left(), "{selector} left shifted");
        assert_eq!(after.right(), before.right(), "{selector} width shifted");
        assert_eq!(after.top(), before.top(), "{selector} top shifted");
    }
    visual.update(|_window, cx| {
        let entry = workbench
            .read(cx)
            .pane_tree()
            .tab(diff_pane, diff_tab)
            .expect("diff still open")
            .item
            .clone();
        assert!(has_unsaved_draft(&entry, cx));
    });
    // Focus order: Use disk first → Keep the current state → Keep both states → Recompare → Merge and save.
    for _ in 0..4 {
        visual.simulate_keystrokes("tab");
        visual.run_until_parked();
    }
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
        let request = port.last_save_request().expect("save request");
        assert_eq!(request.resolved_text, "alpha\nBETA\n");
        assert!(wb.pane_tree().tab(diff_pane, diff_tab).is_none());
        assert_eq!(wb.focused_pane_id(), origin_pane);
        assert_eq!(
            wb.pane_tree().focused_tab().map(|entry| entry.tab_id),
            Some(origin_tab)
        );
    });

    // Save a new file for verification. Ctrl+S: Keep the changes and use the same save port.
    let ctrl_port = Arc::new(FakeConflictPort::new(document_id, path.clone()));
    let handle: Arc<dyn ConflictDiffPort> = ctrl_port.clone();
    visual.update(|_window, cx| {
        cx.set_global(ConflictDiffPortHandle::new(handle));
    });
    let (ctrl_pane, ctrl_tab) = open_diff_and_pump(
        &workbench,
        visual,
        ConflictDiffRequest::new(document_id, path.clone()),
    );
    click_selector(visual, "conflict-diff-editor-host");
    visual.simulate_input("Z");
    visual.run_until_parked();
    visual.simulate_keystrokes("ctrl-s");
    visual.run_until_parked();
    visual.update(|window, cx| {
        let _ = window.draw(cx);
    });
    visual.update(|_window, cx| {
        let wb = workbench.read(cx);
        assert_eq!(ctrl_port.save_calls.load(Ordering::Acquire), 1);
        let request = ctrl_port.last_save_request().expect("ctrl-s request");
        assert!(request.resolved_text.contains('Z'));
        assert!(wb.pane_tree().tab(ctrl_pane, ctrl_tab).is_none());
    });
}
