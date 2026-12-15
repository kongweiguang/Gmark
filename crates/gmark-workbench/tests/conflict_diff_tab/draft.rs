// @author kongweiguang

use super::*;

/// 手改必须被随后尝试的逐块动作和过期重新比较保留：不清空草稿、不静默覆盖手改，
/// 重新比较后显示已保留草稿/块动作暂停提示，并仍能用最新绑定保存手改内容。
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
    // 打开后默认焦点在结果编辑器，按 Enter 不会误触保存或块动作。
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    assert_eq!(
        port.save_calls.load(Ordering::Acquire),
        0,
        "default focus must not activate save"
    );

    // 直接手改草稿后尝试“采用磁盘”：触碰了当前块，自动动作必须禁用且不能抹掉手改。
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

    // 过期后重新比较：新快照仍是原本地文本，草稿已被手改，必须保留草稿并暂停块动作。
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
    // 再尝试一次块动作也不得覆盖手改。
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

/// 手改与原稿重叠时，Ctrl+S、取消和捕获失败都不得丢草稿；确认后只用新原稿重建。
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

    // 首次选择放弃仅展示确认，默认焦点为取消；Enter 和 Esc 都保留草稿。
    click_selector(visual, "conflict-diff-discard-draft");
    visual.simulate_keystrokes("enter");
    visual.run_until_parked();
    click_selector(visual, "conflict-diff-discard-draft");
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert_eq!(port.capture_calls.load(Ordering::Acquire), 2);
    assert_eq!(port.save_calls.load(Ordering::Acquire), 0);
    // 关闭仍按未保存草稿确认，选择继续编辑后保留比较稿。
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

    // 确认后捕获失败，草稿和关闭时的脏状态仍存在，仍可取消或再次尝试。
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

/// 通过实际按钮选块后，重比和再次重比都必须把原稿独立新输入带入保存请求。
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

/// 真实软折行测量必须用于左侧差异行的最小高度，后续上下文才能与右侧基线对齐。
#[gpui::test]
// 增行与折行共同影响后续上下文高度，验证移动后仍按原始草稿保存。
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

/// 保存返回 Stale 保留标签与草稿，显示过期状态并禁止旧绑定再次保存；重新比较后可继续。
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
    // 过期后主按钮禁用；再次点击不能复用旧绑定发出保存。
    click_selector(visual, "conflict-diff-save");
    visual.run_until_parked();
    assert_eq!(port.save_calls.load(Ordering::Acquire), 1);
}

/// 窄窗两行差异应随内容收缩并保留足够结果编辑高度，同时保持行内 `-`/`+` 布局可定位。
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

/// 键盘焦点必须能从编辑器进入工具栏并用 Enter 激活逐块动作与唯一保存按钮，
/// 同时验证保存成功后自动关闭并回到原稿；Ctrl+S 必须走同一合并保存入口。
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
    // 先点击进入结果编辑器，确认焦点从编辑器进入工具条。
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
    // 单块差异下上一处/下一处禁用，第一次 Tab 必须落到“采用磁盘”，Enter 只改草稿不写盘。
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
    // 选中态只移动固定图标槽里的勾号，不插入脏徽标、不改变任何选择按钮的几何位置。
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
    // 焦点顺序：采用磁盘 → 保留当前 → 两者保留 → 重新比较 → 合并并保存。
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

    // 新开一份比较验证 Ctrl+S：保留手改并走同一个保存端口。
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
