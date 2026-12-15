// @author kongweiguang

use super::*;

/// 图片与相对目录候选遵守类型过滤，并在接受后写入可解析的转义目标。
#[gpui::test]
fn standard_image_and_relative_directory_completion_escape_targets(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "![图](\n\n[文件](./\n\n# Current\n");
    let _image_path = write_fixture(&root, "assets/space name.png", "png");
    let _guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let _nested_path = write_fixture(&root, "sub/guide.md", "# Nested\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        index_path.clone(),
        root.join("assets/space name.png"),
        root.join("guide.md"),
        root.join("sub/guide.md"),
    ]));
    let (workbench, vcx) = build_workbench(root.clone(), snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let blocks = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    let image_block = blocks[0].clone();
    set_caret_end(&image_block, vcx);
    refresh(&view, &image_block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("image completion state");
    let image_index = state
        .standard
        .as_ref()
        .expect("image session")
        .candidates
        .iter()
        .position(|candidate| {
            candidate.kind == StandardLinkCandidateKind::Image
                && candidate.insert_text == "./assets/space%20name.png"
        })
        .expect("escaped image candidate");
    assert!(accept(&view, image_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(
        source.contains("![图](./assets/space%20name.png)"),
        "source={source}"
    );

    let relative_block = blocks[1].clone();
    set_caret_end(&relative_block, vcx);
    refresh(&view, &relative_block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("relative completion state");
    let session = state.standard.as_ref().expect("relative session");
    assert!(
        session
            .candidates
            .iter()
            .any(|candidate| candidate.insert_text == "./guide.md")
    );
    assert!(
        session
            .candidates
            .iter()
            .all(|candidate| !candidate.insert_text.contains("sub/"))
    );
    let relative_index = session
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("relative guide candidate");
    assert!(accept(&view, relative_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&view, vcx);
    assert!(source.contains("[文件](./guide.md)"), "source={source}");
}

/// 真实键盘方向键循环选择候选、OverlayStack 显示选中标记，Tab 确认且不触发缩进。
#[gpui::test]
fn standard_completion_keyboard_navigation_and_tab_use_real_key_dispatch(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let notes_path = write_fixture(&root, "notes.txt", "notes\n");
    let snapshot: FileSnapshot =
        Arc::new(Mutex::new(vec![index_path.clone(), guide_path, notes_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    refresh(&view, &block, vcx);
    flush_render(vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("completion state");
    assert!(state.candidates.len() >= 2);
    let second_destination = state
        .standard
        .as_ref()
        .expect("standard session")
        .candidates[1]
        .insert_text
        .clone();

    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    flush_render(vcx);
    assert_eq!(
        vcx.read(|cx| view.read(cx).link_completion().map(|s| s.selected)),
        Some(1)
    );
    vcx.read(|cx| {
        let transient = workbench.read(cx).overlays().transient();
        match transient {
            Some(TransientOverlayState::ContextMenu(menu)) => {
                assert!(menu.items.len() >= 2);
                assert!(gpui::SharedString::as_ref(&menu.items[1].label).starts_with("▸ "));
                assert!(!gpui::SharedString::as_ref(&menu.items[0].label).starts_with("▸ "));
            }
            other => panic!("expected completion context menu, got {other:?}"),
        }
    });

    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).link_completion().map(|s| s.selected)),
        Some(0)
    );
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("tab");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&view, vcx);
    assert!(
        source.contains(&format!("[链接]({second_destination})")),
        "source={source}"
    );
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));
}

/// 真实文本输入触发 `Changed` 后按 Enter 确认：补全会话必须绑定提交后的新 revision，
/// 标准链接与 Wiki 两条真实入口都不能因旧 revision 被拒绝。
#[gpui::test]
fn standard_and_wiki_completion_accept_after_real_typed_input(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](\n\n# Current\n");
    let wiki_path = write_fixture(&root, "wiki.md", "See [[g\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        index_path.clone(),
        wiki_path.clone(),
        guide_path,
    ]));
    let (workbench, vcx) = build_workbench(root, Arc::clone(&snapshot), cx);

    // 标准链接：通过 Block 的 EntityInputHandler 入口输入字符，再发送真实 Enter 键。
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.replace_text_in_range(None, "gu", window, cx);
        });
    });
    vcx.run_until_parked();
    flush_render(vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("typed standard completion state");
    assert_eq!(
        state.base_revision,
        vcx.read(|cx| view.read(cx).document().revision()),
        "typed completion must capture the post-commit revision"
    );
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&view, vcx);
    assert!(
        source.starts_with("[链接](./guide.md)"),
        "typed standard completion was rejected: {source}"
    );
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    // Wiki：同样通过真实文本输入产生 Changed，再以真实 Enter 确认。
    let wiki_view = open_view(&workbench, wiki_path, vcx);
    let wiki_block = first_block(&wiki_view, vcx);
    set_caret_end(&wiki_block, vcx);
    focus_block_and_render(&wiki_block, vcx);
    vcx.update(|window, cx| {
        wiki_block.update(cx, |blk, cx| {
            blk.replace_text_in_range(None, "u", window, cx);
        });
    });
    vcx.run_until_parked();
    flush_render(vcx);
    let state = vcx
        .read(|cx| wiki_view.read(cx).link_completion().cloned())
        .expect("typed wiki completion state");
    assert!(
        state.standard.is_none(),
        "Wiki completion must keep legacy semantics"
    );
    assert_eq!(
        state.base_revision,
        vcx.read(|cx| wiki_view.read(cx).document().revision()),
        "typed Wiki completion must capture the post-commit revision"
    );
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&wiki_view, vcx);
    assert!(
        source.starts_with("See [guide](guide.md)"),
        "typed Wiki completion was rejected: {source}"
    );
    assert!(vcx.read(|cx| wiki_view.read(cx).link_completion().is_none()));
}

/// 光标位于展开样式片段内时，标准与 Wiki 补全都必须先把 clean 范围映回显示坐标再替换。
#[gpui::test]
fn standard_and_wiki_completion_replace_clean_ranges_inside_expanded_style(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let standard_path = write_fixture(
        &root,
        "standard-expanded.md",
        "**See [x](gu**\n\n# Current\n",
    );
    let wiki_path = write_fixture(&root, "wiki-expanded.md", "**See [[gu**\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![
        standard_path.clone(),
        wiki_path.clone(),
        guide_path,
    ]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);

    let standard_view = open_view(&workbench, standard_path, vcx);
    let standard_block = first_block(&standard_view, vcx);
    focus_block_and_render(&standard_block, vcx);
    set_caret_end(&standard_block, vcx);
    refresh(&standard_view, &standard_block, vcx);
    let display = vcx.read(|cx| standard_block.read(cx).display_text().to_owned());
    assert!(
        display.starts_with("**") && display.ends_with("**"),
        "standard completion should run while bold markers are expanded: {display}"
    );
    let state = vcx
        .read(|cx| standard_view.read(cx).link_completion().cloned())
        .expect("expanded standard completion state");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("expanded standard session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("guide candidate inside expanded style");
    assert!(accept(&standard_view, candidate_index, vcx));
    vcx.run_until_parked();
    let source = document_text(&standard_view, vcx);
    assert_eq!(
        source.split("\n\n").next().unwrap_or(""),
        "**See **[**x**](./guide.md)",
        "expanded style standard completion corrupted source: {source}"
    );
    assert!(source.contains("# Current"));

    let wiki_view = open_view(&workbench, wiki_path, vcx);
    let wiki_block = first_block(&wiki_view, vcx);
    focus_block_and_render(&wiki_block, vcx);
    set_caret_end(&wiki_block, vcx);
    refresh(&wiki_view, &wiki_block, vcx);
    let wiki_display = vcx.read(|cx| wiki_block.read(cx).display_text().to_owned());
    assert!(
        wiki_display.starts_with("**") && wiki_display.ends_with("**"),
        "wiki completion should run while bold markers are expanded: {wiki_display}"
    );
    let wiki_state = vcx
        .read(|cx| wiki_view.read(cx).link_completion().cloned())
        .expect("expanded wiki completion state");
    assert!(wiki_state.standard.is_none(), "wiki keeps legacy model");
    let wiki_index = wiki_state
        .candidates
        .iter()
        .position(|candidate| candidate.title == "guide")
        .expect("wiki guide candidate inside expanded style");
    assert!(accept(&wiki_view, wiki_index, vcx));
    vcx.run_until_parked();
    let wiki_source = document_text(&wiki_view, vcx);
    assert_eq!(
        wiki_source.split("\n\n").next().unwrap_or(""),
        "**See **[**guide**](guide.md)",
        "expanded style wiki completion corrupted source: {wiki_source}"
    );
    assert!(wiki_source.contains("# Current"));
}

/// 真实 Enter 键确认候选而非插入换行；真实 Escape 取消并收起浮层且不改写正文。
#[gpui::test]
fn standard_completion_keyboard_enter_accepts_and_escape_cancels_without_mouse(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](gu\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root.clone(), Arc::clone(&snapshot), cx);
    let view = open_view(&workbench, index_path.clone(), vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    refresh(&view, &block, vcx);
    flush_render(vcx);

    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    flush_render(vcx);
    let source = document_text(&view, vcx);
    assert!(
        source.starts_with("[链接](./guide.md)\n\n# Current"),
        "source={source}"
    );
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    let cancel_path = write_fixture(&root, "cancel.md", "[链接](gu\n\n# Current\n");
    let cancel_view = open_view(&workbench, cancel_path, vcx);
    let cancel_block = first_block(&cancel_view, vcx);
    set_caret_end(&cancel_block, vcx);
    focus_block_and_render(&cancel_block, vcx);
    refresh(&cancel_view, &cancel_block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| cancel_view.read(cx).link_completion().is_some()));

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    flush_render(vcx);
    assert!(vcx.read(|cx| cancel_view.read(cx).link_completion().is_none()));
    assert!(document_text(&cancel_view, vcx).starts_with("[链接](gu\n\n# Current"));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));
}

/// 焦点切换、模式切换或外部浮层消失后的重绘会清理过期补全且不改写正文。
#[gpui::test]
fn standard_completion_focus_and_mode_switch_cancel_stale_session(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(
        &root,
        "index.md",
        "[链接](gu\n\nSecond block\n\n# Current\n",
    );
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let blocks = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect::<Vec<_>>()
    });
    let trigger_block = blocks[0].clone();
    set_caret_end(&trigger_block, vcx);
    focus_block_and_render(&trigger_block, vcx);
    refresh(&view, &trigger_block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));

    // 焦点移到另一块后重绘：旧补全立即取消，正文保持未编辑。
    vcx.update(|window, cx| {
        let handle = blocks[1].read(cx).focus_handle.clone();
        handle.focus(window, cx);
    });
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(document_text(&view, vcx).starts_with("[链接](gu\n\nSecond block"));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));

    // 重新聚焦并切到 Preview 模式：不得保留补全或写回正文。
    focus_block_and_render(&trigger_block, vcx);
    refresh(&view, &trigger_block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_view_mode(MarkdownViewMode::Preview, cx);
        });
    });
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(document_text(&view, vcx).starts_with("[链接](gu\n\nSecond block"));
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));
}

/// 真实 IME 组合开始事件收起补全，组合结束后重新评估触发文本；组合期键盘不消费。
#[gpui::test]
fn standard_completion_ime_lifecycle_cancels_overlay_and_keyboard_defers_to_ime(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](gu\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    focus_block_and_render(&block, vcx);
    refresh(&view, &block, vcx);
    flush_render(vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));

    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.composition_started(window, cx);
            assert!(blk.has_ime_composition());
        });
    });
    vcx.run_until_parked();
    assert!(
        vcx.read(|cx| view.read(cx).link_completion().is_none()),
        "IME composition start must cancel completion overlay"
    );
    flush_render(vcx);
    assert!(vcx.read(|cx| workbench.read(cx).overlays().transient().is_none()));

    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
    vcx.run_until_parked();
    assert!(
        vcx.read(|cx| view.read(cx).link_completion().is_some()),
        "IME composition end must re-evaluate completion trigger"
    );

    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.composition_started(window, cx);
        });
    });
    flush_render(vcx);
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    assert!(
        vcx.read(|cx| view.read(cx).link_completion().is_none()),
        "IME composition keyboard priority must not reopen completion"
    );
}

/// IME 组合期（marked range）不弹出新补全，已有补全被收起，且确认被拒绝。
#[gpui::test]
fn standard_completion_respects_ime_composition_state(cx: &mut TestAppContext) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let index_path = write_fixture(&root, "index.md", "[链接](gu\n\n# Current\n");
    let guide_path = write_fixture(&root, "guide.md", "# Guide\n");
    let snapshot: FileSnapshot = Arc::new(Mutex::new(vec![index_path.clone(), guide_path]));
    let (workbench, vcx) = build_workbench(root, snapshot, cx);
    let view = open_view(&workbench, index_path, vcx);
    let block = first_block(&view, vcx);
    set_caret_end(&block, vcx);
    refresh(&view, &block, vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_some()));

    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            blk.marked_range = Some(0..0);
        });
    });
    refresh(&view, &block, vcx);
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));

    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            blk.marked_range = None;
        });
    });
    refresh(&view, &block, vcx);
    let state = vcx
        .read(|cx| view.read(cx).link_completion().cloned())
        .expect("completion after composition");
    let candidate_index = state
        .standard
        .as_ref()
        .expect("standard session")
        .candidates
        .iter()
        .position(|candidate| candidate.insert_text == "./guide.md")
        .expect("guide candidate");
    vcx.update(|_window, cx| {
        block.update(cx, |blk, _cx| {
            blk.marked_range = Some(0..0);
        });
    });
    assert!(!accept(&view, candidate_index, vcx));
    assert!(vcx.read(|cx| view.read(cx).link_completion().is_none()));
    assert!(document_text(&view, vcx).contains("[链接](gu"));
}
