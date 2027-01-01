// @author kongweiguang

//! 3.3 Regression: The Source plugin is used to edit conflicts or restore cleanups after gate settings are updated and bound to the disk.

use crate::common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_paged_document::SearchCancellation;
use gmark_plugin_sdk::{DocumentOpenRequest, PaneItemHandle as _};
use gmark_plugin_source::{SourceOpenOptions, SourcePluginFactory, SourceSurfaceView};
use gpui::{Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;

/// Wait for the Source to resume working on persisting to disk, to avoid masking the recovery status with a fixed delay.
fn wait_for_journal(surface: &Entity<SourceSurfaceView>, vcx: &VisualTestContext) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let path = vcx.read(|cx| surface.read(cx).document().recovery_state().journal_path());
        if let Some(path) = path
            && path.exists()
        {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for source recovery journal"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The Source view must refuse any read-only/coding-related locks during editing. After binding to disk writing, any conflicts should be resolved, and logs should be restored.
#[gpui::test]
fn source_edit_block_and_bound_save_cleanup(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("notes.txt");
    let recovery_dir = dir.path().join("recovery");
    std::fs::write(&path, "base text\n").expect("write fixture");

    let factory = SourcePluginFactory::new(SourceOpenOptions {
        recovery_dir: Some(recovery_dir.clone()),
        ..SourceOpenOptions::default()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let handle = vcx.update(|_window, cx| {
        factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open source")
    });
    let surface = handle.surface().clone();

    vcx.update(|_window, cx| {
        assert_eq!(handle.edit_block(cx), None);
        surface.update(cx, |view, cx| {
            view.set_read_only(true, cx);
        });
        assert_eq!(
            handle.edit_block(cx),
            Some(gmark_workbench::DocumentEditBlock::ReadOnly)
        );
        surface.update(cx, |view, cx| {
            view.set_read_only(false, cx);
            assert!(view.replace_document_range(0..4, "EDIT", cx));
            view.set_external_conflict(true, cx);
        });
    });
    let journal = wait_for_journal(&surface, vcx);

    vcx.update(|_window, cx| {
        let doc = surface.read(cx).document().clone();
        let snapshot = doc
            .request_save_snapshot()
            .expect("request snapshot")
            .expect("snapshot available");
        let saved_identity = snapshot
            .save_as_atomic_cancellable(&path, &SearchCancellation::default())
            .expect("write snapshot");
        doc.complete_save(snapshot.revision, saved_identity)
            .expect("complete bound save");
        assert!(surface.read(cx).has_external_conflict());
        handle.acknowledge_bound_save(&path, snapshot.revision, cx);
        assert!(!surface.read(cx).has_external_conflict());
        assert!(!handle.is_dirty(cx));
    });
    assert!(
        !journal.exists(),
        "bound-save hook must checkpoint and remove the resident recovery journal"
    );
    let recovery_error = vcx.read(|cx| surface.read(cx).document().recovery_state().last_error());
    assert_eq!(recovery_error, None);
    assert!(
        gmark_document_runtime::load_resident_recovery_documents(&recovery_dir)
            .expect("scan recovery dir")
            .is_empty()
    );

    let gbk_path = dir.path().join("legacy_gbk.txt");
    let (encoded, _, _) = encoding_rs::GBK.encode("中文正文。\n");
    std::fs::write(&gbk_path, encoded.as_ref()).expect("write gbk fixture");
    vcx.update(|_window, cx| {
        let legacy = factory
            .create_source_handle(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    gbk_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open legacy source");
        assert_eq!(
            legacy.edit_block(cx),
            Some(gmark_workbench::DocumentEditBlock::EncodingLocked)
        );
    });
}
