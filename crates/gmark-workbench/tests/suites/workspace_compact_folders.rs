// @author kongweiguang

//! Unit and GPUI integration regression tests for compact single-child folder chains (Compact Folders).

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::workspace::tree::{
    FlattenTreeOptions, WorkspaceTreeKind, WorkspaceTreeNode, flatten_visible_rows_with_options,
    path_identity_eq, stable_node_hash,
};
use gmark_workbench::workspace::{
    VisibleTreeRow, WorkspaceOperationKind, WorkspaceSidebarView, normalize_workspace_path,
};
use gpui::{Focusable, TestAppContext, VisualTestContext, px, size};
use tempfile::TempDir;

#[path = "workspace_compact_folders/elision_and_nav.rs"]
mod elision_and_nav;

fn init_sidebar_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

fn dir_node(
    path: &str,
    ignored: bool,
    children_loaded: bool,
    children: Vec<WorkspaceTreeNode>,
) -> WorkspaceTreeNode {
    let pb = PathBuf::from(path);
    let label = pb
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    let has_children = !children.is_empty() || !children_loaded;
    WorkspaceTreeNode {
        id: format!("file:{path}"),
        label,
        kind: WorkspaceTreeKind::Directory(pb),
        children,
        ignored,
        children_loaded,
        has_children,
    }
}

fn file_node(path: &str, ignored: bool) -> WorkspaceTreeNode {
    let pb = PathBuf::from(path);
    let label = pb
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    WorkspaceTreeNode {
        id: format!("file:{path}"),
        label,
        kind: WorkspaceTreeKind::File(pb),
        children: Vec::new(),
        ignored,
        children_loaded: true,
        has_children: false,
    }
}

fn visible_rows(
    visual_cx: &mut VisualTestContext,
    sidebar: &gpui::Entity<WorkspaceSidebarView>,
) -> Vec<VisibleTreeRow> {
    visual_cx.update(|_window, cx| sidebar.read_with(cx, |view, cx| view.visible_rows(cx)))
}

#[test]
fn flatten_compacts_single_child_chain_and_keeps_root_and_boundaries_separate() {
    let solon_dir = dir_node(
        "/root/src/main/java/io/github/kongweiguang/ja/solon",
        false,
        true,
        vec![file_node(
            "/root/src/main/java/io/github/kongweiguang/ja/solon/Plugin.java",
            false,
        )],
    );
    let java_chain = dir_node(
        "/root/src/main/java",
        false,
        true,
        vec![dir_node(
            "/root/src/main/java/io",
            false,
            true,
            vec![dir_node(
                "/root/src/main/java/io/github",
                false,
                true,
                vec![dir_node(
                    "/root/src/main/java/io/github/kongweiguang",
                    false,
                    true,
                    vec![dir_node(
                        "/root/src/main/java/io/github/kongweiguang/ja",
                        false,
                        true,
                        vec![solon_dir],
                    )],
                )],
            )],
        )],
    );
    let resources_chain = dir_node(
        "/root/src/main/resources",
        false,
        true,
        vec![dir_node(
            "/root/src/main/resources/META-INF",
            false,
            true,
            vec![dir_node(
                "/root/src/main/resources/META-INF/solon",
                false,
                true,
                vec![file_node(
                    "/root/src/main/resources/META-INF/solon/app.properties",
                    false,
                )],
            )],
        )],
    );
    let only_file_dir = dir_node(
        "/root/src/single_file",
        false,
        true,
        vec![file_node("/root/src/single_file/only.txt", false)],
    );
    let ignored_boundary = dir_node(
        "/root/src/outer_visible",
        false,
        true,
        vec![dir_node(
            "/root/src/outer_visible/inner_ignored",
            true,
            true,
            vec![file_node(
                "/root/src/outer_visible/inner_ignored/a.txt",
                true,
            )],
        )],
    );
    let unloaded_child = dir_node(
        "/root/src/loaded_parent",
        false,
        true,
        vec![dir_node(
            "/root/src/loaded_parent/lazy_child",
            false,
            false,
            vec![],
        )],
    );
    let truncated_parent = dir_node(
        "/root/src/truncated_parent",
        false,
        true,
        vec![dir_node(
            "/root/src/truncated_parent/only_visible",
            false,
            true,
            vec![],
        )],
    );

    let root = dir_node(
        "/root",
        false,
        true,
        vec![dir_node(
            "/root/src",
            false,
            true,
            vec![
                dir_node(
                    "/root/src/main",
                    false,
                    true,
                    vec![java_chain, resources_chain],
                ),
                only_file_dir,
                ignored_boundary,
                unloaded_child,
                truncated_parent,
            ],
        )],
    );

    let mut expanded = HashSet::new();
    expanded.insert("file:/root".to_owned());
    expanded.insert("file:/root/src".to_owned());
    expanded.insert("file:/root/src/main".to_owned());
    let mut truncated = HashSet::new();
    truncated.insert("file:/root/src/truncated_parent".to_owned());

    let options = FlattenTreeOptions {
        compact_folders: true,
        truncated_dir_ids: Some(&truncated),
    };
    let rows =
        flatten_visible_rows_with_options(std::slice::from_ref(&root), &expanded, false, &options);

    // Root never compacts even when it has only one child (`src`).
    assert_eq!(rows[0].label, "root");
    assert!(!rows[0].is_compact());
    assert_eq!(rows[1].label, "src");
    assert!(!rows[1].is_compact());
    assert_eq!(rows[2].label, "main");
    assert!(!rows[2].is_compact());

    // Multi-level single-child chains compact cleanly.
    let java_row = rows
        .iter()
        .find(|r| r.label == "java / io / github / kongweiguang / ja / solon")
        .expect("compacted java chain");
    assert_eq!(java_row.compact_segments.len(), 6);
    assert_eq!(java_row.depth, 3);
    assert!(!java_row.expanded);

    let res_row = rows
        .iter()
        .find(|r| r.label == "resources / META-INF / solon")
        .expect("compacted resources chain");
    assert_eq!(res_row.compact_segments.len(), 3);

    // Single file child, ignored boundary, unloaded child, and truncated parent do NOT compact.
    assert!(
        rows.iter()
            .any(|r| r.label == "single_file" && !r.is_compact())
    );
    assert!(
        rows.iter()
            .any(|r| r.label == "outer_visible" && !r.is_compact())
    );
    assert!(
        rows.iter()
            .any(|r| r.label == "loaded_parent" && !r.is_compact())
    );
    assert!(
        rows.iter()
            .any(|r| r.label == "truncated_parent" && !r.is_compact())
    );

    // Expanding the compacted java tail requires the whole chain to be expanded.
    expanded.insert(java_row.id.clone());
    let rows_partial =
        flatten_visible_rows_with_options(std::slice::from_ref(&root), &expanded, false, &options);
    assert!(
        rows_partial.iter().all(|r| r.label != "Plugin.java"),
        "tail-only expansion must not pop open collapsed ancestors"
    );
    for seg in &java_row.compact_segments {
        expanded.insert(seg.id.clone());
    }
    let rows_after =
        flatten_visible_rows_with_options(std::slice::from_ref(&root), &expanded, false, &options);
    let plugin_row = rows_after
        .iter()
        .find(|r| r.label == "Plugin.java")
        .expect("Plugin.java visible after whole-chain expand");
    assert_eq!(plugin_row.parent_id.as_deref(), Some(java_row.id.as_str()));
}

#[gpui::test]
fn one_click_expand_collapse_and_segment_operations(cx: &mut TestAppContext) {
    init_sidebar_test(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("src/main/java/io/github/kongweiguang/ja/solon")).expect("java");
    fs::write(
        root.join("src/main/java/io/github/kongweiguang/ja/solon/Plugin.java"),
        "class Plugin {}",
    )
    .expect("plugin");
    fs::create_dir_all(root.join("src/main/resources/META-INF/solon")).expect("resources");
    fs::write(
        root.join("src/main/resources/META-INF/solon/app.properties"),
        "k=v",
    )
    .expect("props");
    fs::create_dir_all(root.join("src/test")).expect("test");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.clone(), cx).expect("scan");
        view
    });

    // Expand src and main to expose compacted java & resources chains.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            let src_id = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "src")
                .expect("src")
                .id;
            view.toggle_directory(&src_id, cx);
            let main_id = view
                .visible_rows(cx)
                .into_iter()
                .find(|r| r.label == "main")
                .expect("main")
                .id;
            view.toggle_directory(&main_id, cx);
        });
    });

    let rows = visible_rows(visual_cx, &sidebar);
    let res_row = rows
        .iter()
        .find(|r| r.label == "resources / META-INF / solon")
        .cloned()
        .expect("resources chain");
    assert!(!res_row.expanded);

    // One click on intermediate segment expands directly to app.properties.
    let meta_inf_path = res_row
        .compact_segments
        .iter()
        .find(|s| s.label == "META-INF")
        .expect("META-INF segment")
        .path
        .clone();
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.activate_compact_segment(&res_row, meta_inf_path.clone(), cx);
        });
    });
    let rows_exp = visible_rows(visual_cx, &sidebar);
    assert!(rows_exp.iter().any(|r| r.label == "app.properties"));
    visual_cx.read(|cx| {
        assert!(
            sidebar
                .read(cx)
                .selected_path()
                .is_some_and(|p| path_identity_eq(p, &meta_inf_path))
        );
    });

    // One click again collapses the entire chain.
    let res_row_exp = rows_exp
        .iter()
        .find(|r| r.label == "resources / META-INF / solon")
        .cloned()
        .expect("expanded resources chain");
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.toggle_directory(&res_row_exp.id, cx);
        });
    });
    assert!(
        visible_rows(visual_cx, &sidebar)
            .iter()
            .all(|r| r.label != "app.properties")
    );

    // Creating a file inside intermediate segment `kongweiguang` splits the chain cleanly
    // while keeping both sides expanded/accessible.
    let java_row = visible_rows(visual_cx, &sidebar)
        .into_iter()
        .find(|r| r.label == "java / io / github / kongweiguang / ja / solon")
        .expect("java chain");
    let kwg_path = java_row
        .compact_segments
        .iter()
        .find(|s| s.label == "kongweiguang")
        .expect("kongweiguang segment")
        .path
        .clone();
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.toggle_directory(&java_row.id, cx);
        });
    });
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::NewFile,
                kwg_path.clone(),
                kwg_path.clone(),
                "README.md".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();
    let rows_split = visible_rows(visual_cx, &sidebar);
    assert!(
        rows_split
            .iter()
            .any(|r| r.label == "java / io / github / kongweiguang")
    );
    assert!(rows_split.iter().any(|r| r.label == "ja / solon"));
    assert!(rows_split.iter().any(|r| r.label == "README.md"));
    assert!(rows_split.iter().any(|r| r.label == "Plugin.java"));

    // Renaming a compacted chain remaps expansion IDs and keeps it expanded.
    let res_before_rename = rows_split
        .iter()
        .find(|r| r.label == "resources / META-INF / solon")
        .cloned()
        .expect("resources chain before rename");
    let meta_path = normalize_workspace_path(&root.join("src/main/resources/META-INF"));
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.toggle_directory(&res_before_rename.id, cx);
        });
    });
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_text_operation_dialog(
                WorkspaceOperationKind::Rename,
                meta_path.clone(),
                meta_path.parent().unwrap().to_path_buf(),
                "META-NEW".to_owned(),
                window,
                cx,
            );
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();
    let rows_renamed = visible_rows(visual_cx, &sidebar);
    let renamed_row = rows_renamed
        .iter()
        .find(|r| r.label == "resources / META-NEW / solon")
        .expect("renamed compact row");
    assert!(renamed_row.expanded);
    assert!(rows_renamed.iter().any(|r| r.label == "app.properties"));
}
