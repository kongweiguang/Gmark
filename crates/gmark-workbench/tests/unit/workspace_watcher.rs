// @author kongweiguang

//! BUG-045 regression tests: event filtering and real debounced FS auto-refresh on disk changes.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gmark_config::VisualAccessibilityPreferences;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gpui::TestAppContext;
use notify_debouncer_full::DebouncedEvent;
use notify_debouncer_full::notify::event::{
    AccessKind, CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind, RenameMode,
};
use notify_debouncer_full::notify::{Event, EventKind};
use tempfile::TempDir;

use super::super::paths::normalize_workspace_path;
use super::super::view::WorkspaceSidebarView;
use super::*;

fn event(kind: EventKind, paths: Vec<PathBuf>) -> DebouncedEvent {
    let mut inner = Event::new(kind);
    inner.paths = paths;
    DebouncedEvent::new(inner, Instant::now())
}

fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

#[test]
fn event_filter_distinguishes_structural_metadata_hidden_and_gitignore_changes() {
    let temp = TempDir::new().expect("temp dir");
    let outside = TempDir::new().expect("outside dir");
    let root = normalize_workspace_path(temp.path());

    // Structural events on normal files refresh.
    assert!(should_refresh_for_event(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![root.join("new.md")]
        ),
        true
    ));
    assert!(should_refresh_for_event(
        &root,
        &event(
            EventKind::Remove(RemoveKind::File),
            vec![root.join("old.md")]
        ),
        false
    ));
    assert!(should_refresh_for_event(
        &root,
        &event(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            vec![root.join("a.md"), root.join("b.md")]
        ),
        false
    ));

    // Excluded metadata directories and out-of-root paths never refresh.
    assert!(!should_refresh_for_event(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![root.join(".git/index.lock")]
        ),
        true
    ));
    assert!(!should_refresh_for_event(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![root.join(".worktrees/sub/file.md")]
        ),
        true
    ));
    assert!(!should_refresh_for_event(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![outside.path().join("other.md")]
        ),
        true
    ));

    // Hidden files follow show_hidden_files.
    assert!(!should_refresh_for_event(
        &root,
        &event(EventKind::Create(CreateKind::File), vec![root.join(".env")]),
        false
    ));
    assert!(should_refresh_for_event(
        &root,
        &event(EventKind::Create(CreateKind::File), vec![root.join(".env")]),
        true
    ));

    // Data/metadata/access noise is ignored, except .gitignore edits.
    assert!(!should_refresh_for_event(
        &root,
        &event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            vec![root.join("note.md")]
        ),
        true
    ));
    assert!(!should_refresh_for_event(
        &root,
        &event(
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
            vec![root.join("note.md")]
        ),
        true
    ));
    assert!(!should_refresh_for_event(
        &root,
        &event(
            EventKind::Access(AccessKind::Any),
            vec![root.join("note.md")]
        ),
        true
    ));
    assert!(should_refresh_for_event(
        &root,
        &event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            vec![root.join(".gitignore")]
        ),
        false
    ));

    // Rescan flag always triggers refresh.
    let mut rescan = Event::new(EventKind::Other);
    rescan = rescan.set_flag(notify_debouncer_full::notify::event::Flag::Rescan);
    assert!(should_refresh_for_event(
        &root,
        &DebouncedEvent::new(rescan, Instant::now()),
        false
    ));
}

fn wait_until_label(
    vcx: &mut gpui::VisualTestContext,
    sidebar: &gpui::Entity<WorkspaceSidebarView>,
    label: &str,
    expected_present: bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        vcx.update(|_window, cx| {
            sidebar.update(cx, |view, cx| view.drain_fs_watcher_for_test(cx));
        });
        vcx.run_until_parked();
        let present = vcx.update(|_window, cx| {
            sidebar.read_with(cx, |view, cx| {
                view.visible_rows(cx).iter().any(|row| row.label == label)
            })
        });
        if present == expected_present {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Real debounced watcher auto-refreshes external create, rename, and delete, and stops cleanly
/// when switching workspace root.
#[gpui::test]
fn fs_watcher_auto_refreshes_external_create_rename_delete_and_root_switch(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp_a = TempDir::new().expect("temp a");
    let temp_b = TempDir::new().expect("temp b");
    let root_a = temp_a.path().to_path_buf();
    let root_b = temp_b.path().to_path_buf();
    fs::write(root_a.join("seed.md"), "seed").expect("seed");
    fs::write(root_b.join("second.md"), "second").expect("second");

    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.set_root(root_a.clone(), cx);
        view
    });
    assert!(wait_until_label(vcx, &sidebar, "seed.md", true));

    // External create.
    let created = root_a.join("external_created.md");
    fs::write(&created, "hello").expect("create");
    assert!(
        wait_until_label(vcx, &sidebar, "external_created.md", true),
        "watcher must auto-refresh externally created file"
    );

    // External rename.
    let renamed = root_a.join("external_renamed.md");
    fs::rename(&created, &renamed).expect("rename");
    assert!(
        wait_until_label(vcx, &sidebar, "external_renamed.md", true),
        "watcher must auto-refresh renamed destination"
    );
    assert!(
        wait_until_label(vcx, &sidebar, "external_created.md", false),
        "watcher must remove renamed source"
    );

    // External delete.
    fs::remove_file(&renamed).expect("delete");
    assert!(
        wait_until_label(vcx, &sidebar, "external_renamed.md", false),
        "watcher must auto-refresh externally deleted file"
    );

    // Root switch replaces watcher and isolates old root events.
    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_root(root_b.clone(), cx);
        });
    });
    assert!(wait_until_label(vcx, &sidebar, "second.md", true));
    fs::write(root_a.join("after_switch.md"), "ignored").expect("old root write");
    std::thread::sleep(Duration::from_millis(400));
    vcx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.drain_fs_watcher_for_test(cx));
    });
    vcx.run_until_parked();
    vcx.update(|_window, cx| {
        sidebar.read_with(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(rows.iter().all(|row| row.label != "after_switch.md"));
            assert!(rows.iter().any(|row| row.label == "second.md"));
        });
    });
}

#[test]
fn event_filter_suppresses_collapsed_gitignored_dir_and_allows_root_or_expanded_ignored_dir() {
    let temp = TempDir::new().expect("temp dir");
    let root = normalize_workspace_path(temp.path());
    fs::write(root.join(".gitignore"), "target/\n").expect("gitignore");
    let mut gitignore = super::super::gitignore::GitIgnoreStack::new(&root);
    gitignore.push_dir(&root);

    let mut gitignores = WorkspaceGitIgnoreMap::new();
    gitignores.insert(path_identity_key(&root), Arc::new(gitignore));
    let mut filter = WatcherFilterState {
        gitignores,
        collapsed_ignored_dir_keys: HashSet::new(),
        expanded_dir_keys: HashSet::new(),
    };

    // Descendants of a collapsed ignored directory are suppressed (prevents cargo build rescan storms).
    assert!(!should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![root.join("target/debug/foo.o")]
        ),
        true,
        &filter
    ));
    assert!(!should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            vec![root.join("target/debug/.gitignore")]
        ),
        true,
        &filter
    ));

    // Direct events on the root-level ignored directory itself still refresh immediately.
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::Folder),
            vec![root.join("target")]
        ),
        true,
        &filter
    ));
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Remove(RemoveKind::Folder),
            vec![root.join("target")]
        ),
        true,
        &filter
    ));

    // Root .gitignore edits still trigger refresh.
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            vec![root.join(".gitignore")]
        ),
        false,
        &filter
    ));

    // Expanding target/ allows direct events inside target/ (like target/debug),
    // while keeping descendants of STILL-COLLAPSED target/debug/ suppressed!
    filter
        .expanded_dir_keys
        .insert(path_identity_key(&root.join("target")));
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::Folder),
            vec![root.join("target/debug")]
        ),
        true,
        &filter
    ));
    assert!(!should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![root.join("target/debug/deps/foo.o")]
        ),
        true,
        &filter
    ));

    // Once both target/ and target/debug/ are expanded, changes inside target/debug/deps/ refresh.
    filter
        .expanded_dir_keys
        .insert(path_identity_key(&root.join("target/debug")));
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![root.join("target/debug/foo.o")]
        ),
        true,
        &filter
    ));
}

#[test]
fn event_filter_suppresses_nested_gitignore_collapsed_dir() {
    let temp = TempDir::new().expect("temp dir");
    let root = normalize_workspace_path(temp.path());
    let subdir = root.join("repo_a");
    fs::create_dir_all(&subdir).expect("repo_a");
    fs::write(subdir.join(".gitignore"), "target/\n").expect("nested gitignore");

    let mut root_gi = super::super::gitignore::GitIgnoreStack::new_canonical(root.clone());
    root_gi.push_dir(&root);
    let mut sub_gi = root_gi.clone();
    sub_gi.push_dir(&subdir);

    let mut gitignores = WorkspaceGitIgnoreMap::new();
    gitignores.insert(path_identity_key(&root), Arc::new(root_gi));
    gitignores.insert(path_identity_key(&subdir), Arc::new(sub_gi));
    let filter = WatcherFilterState {
        gitignores,
        collapsed_ignored_dir_keys: HashSet::new(),
        expanded_dir_keys: HashSet::new(),
    };

    // Descendants of nested collapsed repo_a/target/ are suppressed.
    assert!(!should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![subdir.join("target/debug/foo.o")]
        ),
        true,
        &filter
    ));
    // Direct event on repo_a/target itself still refreshes.
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::Folder),
            vec![subdir.join("target")]
        ),
        true,
        &filter
    ));
    // Non-ignored sibling inside repo_a still refreshes.
    assert!(should_refresh_for_event_with_filter(
        &root,
        &event(
            EventKind::Create(CreateKind::File),
            vec![subdir.join("src/main.rs")]
        ),
        true,
        &filter
    ));
}

#[gpui::test]
fn set_root_returns_immediately_without_blocking_on_large_ignored_tree(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().to_path_buf();
    fs::write(root.join(".gitignore"), "target/\n").expect("gitignore");
    fs::write(root.join("README.md"), "# demo").expect("readme");
    for bucket in 0..15 {
        let dir = root.join("target").join(format!("bucket_{bucket}"));
        fs::create_dir_all(&dir).expect("target bucket");
        for idx in 0..100 {
            fs::write(dir.join(format!("artifact_{idx}.bin")), "x").expect("artifact");
        }
    }

    let start = Instant::now();
    let (sidebar, vcx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.set_root(root.clone(), cx);
        view
    });
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "set_root must return immediately without synchronously crawling ignored trees; took {elapsed:?}"
    );
    assert!(wait_until_label(vcx, &sidebar, "README.md", true));

    // After async watcher attaches, external root-level creation must still trigger refresh.
    fs::write(root.join("after_open.md"), "ok").expect("create after open");
    assert!(
        wait_until_label(vcx, &sidebar, "after_open.md", true),
        "async NoCache watcher must still catch external root file creation"
    );
}
