// @author kongweiguang

//! Regression tests for keyboard navigation of compact single-child directory chains, elided rendering boundaries, collapsed-state preservation, and hidden-file search interaction.

use super::*;

#[gpui::test]
fn keyboard_nav_and_compact_toggle_preserve_consistent_selection(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("alpha/beta/gamma")).expect("alpha chain");
    fs::write(root.join("alpha/beta/gamma/item.md"), "# item").expect("item");
    fs::write(root.join("zzz.md"), "# zzz").expect("zzz");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view
    });

    let chain_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "alpha / beta / gamma")
        .expect("compact chain");
    let beta_path = chain_row
        .compact_segments
        .iter()
        .find(|s| s.label == "beta")
        .expect("beta segment")
        .path
        .clone();

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            window.focus(&view.focus_handle(cx), cx);
            view.activate_compact_segment(&chain_row, beta_path.clone(), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .any(|r| r.label == "item.md")
    );

    // Right moves focus to `item.md`; Left returns to compact row; Left again collapses chain.
    visual_cx.simulate_keystrokes("right");
    visual_cx.read(|cx| {
        assert!(
            sidebar
                .read(cx)
                .selected_path()
                .is_some_and(|p| p.ends_with("item.md"))
        );
    });
    visual_cx.simulate_keystrokes("left left");
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .all(|r| r.label != "item.md")
    );

    // Toggling compact_folders off and back on updates rows without losing valid selection.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_compact_folders(false, cx);
            assert!(!view.compact_folders());
            let rows = view.visible_rows(cx);
            assert!(rows.iter().any(|r| r.label == "alpha" && !r.is_compact()));
            assert!(view.selected_path().is_some());

            view.set_compact_folders(true, cx);
            assert!(view.compact_folders());
            let rows_on = view.visible_rows(cx);
            assert!(rows_on.iter().any(|r| r.label == "alpha / beta / gamma"));
        });
    });
}

#[gpui::test]
fn wide_and_narrow_render_toggle_middle_ellipsis_within_sidebar_bounds(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("java/io/github/kongweiguang/ja/solon")).expect("chain");
    fs::write(
        root.join("java/io/github/kongweiguang/ja/solon/Plugin.java"),
        "class Plugin {}",
    )
    .expect("file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view.set_width(480.0, cx);
        view
    });

    let chain_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "java / io / github / kongweiguang / ja / solon")
        .expect("compact chain");
    let row_hash = stable_node_hash(&chain_row.id);
    let ellipsis_selector: &'static str =
        Box::leak(format!("wb-tree-compact-ellipsis-{row_hash}").into_boxed_str());

    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    // Wide sidebar: all segments visible, no ellipsis.
    assert!(
        visual_cx.debug_bounds(ellipsis_selector).is_none(),
        "wide sidebar should not elide segments"
    );
    for seg in &chain_row.compact_segments {
        let seg_selector: &'static str = Box::leak(
            format!("wb-tree-compact-seg-{}", stable_node_hash(&seg.id)).into_boxed_str(),
        );
        assert!(
            visual_cx.debug_bounds(seg_selector).is_some(),
            "wide sidebar should render segment {}",
            seg.label
        );
    }

    // Narrow sidebar (200px): ellipsis renders and stays inside sidebar bounds.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(200.0, cx));
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    let ellipsis_bounds = visual_cx
        .debug_bounds(ellipsis_selector)
        .expect("narrow sidebar should render ellipsis");
    assert!(
        ellipsis_bounds.right() <= sidebar_bounds.right(),
        "ellipsis must stay within narrow sidebar: ellipsis={ellipsis_bounds:?} sidebar={sidebar_bounds:?}"
    );
}

#[gpui::test]
fn collapsed_ancestor_stays_collapsed_across_compact_toggle_and_sibling_deletion(
    cx: &mut TestAppContext,
) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let beta_dir = root.join("alpha/beta");
    fs::create_dir_all(beta_dir.join("gamma")).expect("gamma");
    fs::write(beta_dir.join("gamma/leaf.md"), "leaf").expect("leaf");
    let sibling_file = beta_dir.join("sibling.md");
    fs::write(&sibling_file, "sibling").expect("sibling");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view
    });

    // Expand `alpha / beta` and `gamma`, then collapse `alpha / beta` (leaving `gamma` expanded).
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let ab_id = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "alpha / beta")
                .expect("alpha / beta")
                .id;
            view.toggle_directory(&ab_id, cx);
            let gamma_id = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "gamma")
                .expect("gamma")
                .id;
            view.toggle_directory(&gamma_id, cx);
            view.toggle_directory(&ab_id, cx);
            assert!(
                view.visible_rows(cx)
                    .iter()
                    .all(|r| r.label != "leaf.md" && r.label != "gamma")
            );
        });
    });

    // Delete `sibling.md` so `alpha / beta / gamma` becomes a single compacted chain,
    // wait for refresh, and verify the collapsed ancestor does NOT spontaneously pop open.
    fs::remove_file(&sibling_file).expect("remove sibling");
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.scan_root_sync(root.clone(), cx).expect("rescan");
            let chain = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "alpha / beta / gamma")
                .expect("compacted chain after sibling deletion");
            assert!(!chain.expanded, "collapsed ancestor must not pop open");
            assert!(view.visible_rows(cx).iter().all(|r| r.label != "leaf.md"));

            // Toggling compact_folders off/on must preserve collapsed state.
            view.set_compact_folders(false, cx);
            assert!(view.visible_rows(cx).iter().all(|r| r.label != "leaf.md"));
            view.set_compact_folders(true, cx);
            let chain_after = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "alpha / beta / gamma")
                .expect("re-compacted chain");
            assert!(!chain_after.expanded);
            assert!(view.visible_rows(cx).iter().all(|r| r.label != "leaf.md"));
        });
    });
}

#[gpui::test]
fn two_segment_long_latin_and_cjk_paths_keep_clickable_tail_visible(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    let latin_tail = root.join("very_long_first_latin_directory_segment_name/tail_pkg");
    let cjk_tail = root.join("非常非常长的第一个中文目录名称示例/尾部目录");
    fs::create_dir_all(&latin_tail).expect("latin dir");
    fs::write(latin_tail.join("a.md"), "a").expect("latin file");
    fs::create_dir_all(&cjk_tail).expect("cjk dir");
    fs::write(cjk_tail.join("b.md"), "b").expect("cjk file");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view.set_width(180.0, cx);
        view
    });

    let rows = visible_rows(visual_cx, &sidebar);
    let latin_row = rows
        .iter()
        .find(|r| r.label == "very_long_first_latin_directory_segment_name / tail_pkg")
        .expect("latin 2-seg row");
    let cjk_row = rows
        .iter()
        .find(|r| r.label == "非常非常长的第一个中文目录名称示例 / 尾部目录")
        .expect("cjk 2-seg row");

    let latin_ellipsis: &'static str = Box::leak(
        format!(
            "wb-tree-compact-ellipsis-{}",
            stable_node_hash(&latin_row.id)
        )
        .into_boxed_str(),
    );
    let latin_tail_sel: &'static str = Box::leak(
        format!(
            "wb-tree-compact-seg-{}",
            stable_node_hash(&latin_row.compact_segments[1].id)
        )
        .into_boxed_str(),
    );
    let cjk_ellipsis: &'static str = Box::leak(
        format!("wb-tree-compact-ellipsis-{}", stable_node_hash(&cjk_row.id)).into_boxed_str(),
    );
    let cjk_tail_sel: &'static str = Box::leak(
        format!(
            "wb-tree-compact-seg-{}",
            stable_node_hash(&cjk_row.compact_segments[1].id)
        )
        .into_boxed_str(),
    );

    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    for (label, ellipsis_sel, tail_sel) in [
        ("latin", latin_ellipsis, latin_tail_sel),
        ("cjk", cjk_ellipsis, cjk_tail_sel),
    ] {
        let el_bounds = visual_cx
            .debug_bounds(ellipsis_sel)
            .unwrap_or_else(|| panic!("{label} 2-segment row should elide segment 0"));
        let tail_bounds = visual_cx
            .debug_bounds(tail_sel)
            .unwrap_or_else(|| panic!("{label} 2-segment row should keep tail visible"));
        assert!(
            tail_bounds.size.width > px(8.0),
            "{label} tail should remain wide enough to click: {tail_bounds:?}"
        );
        assert!(
            el_bounds.right() <= sidebar_bounds.right(),
            "{label} ellipsis should stay inside sidebar"
        );
    }
}

#[gpui::test]
fn enter_key_preserves_intermediate_compact_segment_selection(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("alpha/beta/gamma")).expect("alpha chain");
    fs::write(root.join("alpha/beta/gamma/item.md"), "# item").expect("item");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view
    });

    let chain_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "alpha / beta / gamma")
        .expect("compact chain");
    let beta_path = chain_row
        .compact_segments
        .iter()
        .find(|s| s.label == "beta")
        .expect("beta segment")
        .path
        .clone();

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            window.focus(&view.focus_handle(cx), cx);
            view.activate_compact_segment(&chain_row, beta_path.clone(), cx);
        });
        window.draw(cx).clear(cx);
    });
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .any(|r| r.label == "item.md")
    );

    // Pressing Enter collapses the chain while keeping `beta` selected.
    visual_cx.simulate_keystrokes("enter");
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .all(|r| r.label != "item.md")
    );
    visual_cx.read(|cx| {
        assert!(
            sidebar
                .read(cx)
                .selected_path()
                .is_some_and(|p| path_identity_eq(p, &beta_path)),
            "Enter collapse must preserve intermediate segment selection"
        );
    });

    // Pressing Enter again expands the chain while still keeping `beta` selected.
    visual_cx.simulate_keystrokes("enter");
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .any(|r| r.label == "item.md")
    );
    visual_cx.read(|cx| {
        assert!(
            sidebar
                .read(cx)
                .selected_path()
                .is_some_and(|p| path_identity_eq(p, &beta_path)),
            "Enter expand must preserve intermediate segment selection"
        );
    });
}

#[gpui::test]
fn hiding_dotfiles_invalidates_search_results_and_pending_replace_plan(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = normalize_workspace_path(temp.path());
    let env_path = root.join(".env");
    let note_path = root.join("note.md");
    fs::write(&env_path, "SECRET_TOKEN=old_value\n").expect("env");
    fs::write(&note_path, "doc references old_value\n").expect("note");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view
    });

    // Run search with `show_hidden_files == true` (default) and prepare replace plan containing `.env`.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.search_input().clone().update(cx, |input, cx| {
                input.set_text_silent("old_value".to_owned(), cx)
            });
            view.replace_input().clone().update(cx, |input, cx| {
                input.set_text_silent("new_value".to_owned(), cx)
            });
            view.start_search("old_value".to_owned(), cx);
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            assert!(
                view.search_groups()
                    .iter()
                    .any(|g| path_identity_eq(&g.path, &env_path)),
                "default hidden-file-visible search must include .env"
            );
            view.request_replace_all(cx);
        });
    });
    visual_cx.run_until_parked();

    visual_cx.read(|cx| {
        let plan = sidebar
            .read(cx)
            .pending_replace_plan()
            .expect("pending replace plan should exist");
        assert!(
            plan.targets
                .iter()
                .any(|t| path_identity_eq(&t.path, &env_path)),
            "pending replace plan should include .env before hiding dotfiles"
        );
    });

    // Toggle show_hidden_files to false: pending replace plan must be revoked immediately,
    // search reruns excluding `.env`, and `.env` must remain untouched on disk.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_show_hidden_files(false, cx);
            assert!(
                view.pending_replace_plan().is_none(),
                "pending replace plan must be invalidated immediately on show_hidden_files change"
            );
            view.confirm_pending_replace(window, cx);
        });
    });
    visual_cx.run_until_parked();

    visual_cx.read(|cx| {
        let view = sidebar.read(cx);
        assert!(
            view.search_groups()
                .iter()
                .all(|g| !path_identity_eq(&g.path, &env_path)),
            "rerun search must exclude .env after hiding dotfiles"
        );
        assert!(
            view.search_groups()
                .iter()
                .any(|g| path_identity_eq(&g.path, &note_path)),
            "rerun search should still include note.md"
        );
    });
    assert_eq!(
        fs::read_to_string(&env_path).expect("read .env"),
        "SECRET_TOKEN=old_value\n"
    );
}
