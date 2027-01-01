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
