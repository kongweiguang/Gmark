// @author kongweiguang

use super::{
    prepare_recovered_document, recovered_paged_base_changed_notice,
    recovered_unknown_encoding_notice,
};
use crate::app::document_service::DocumentService;
use crate::recovery::{RecoveryJournal, RecoverySelection, load_recovery_documents};
use gmark_document::SourceDocument;
use gmark_document_core::{FormatId, SourceSelection, TextEncoding};
use gmark_paged_document::ProbeOptions;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// The recovery of encoding can only be used when the baseline fingerprint of the original file is
/// consistent and the detection results are also consistent. After changes to the file, it must be
/// degraded to a new file with clear prompts. Overwriting using the default UTF-8 encoding is
/// prohibited.
#[test]
fn recovered_legacy_encoding_is_probed_and_changed_file_degrades_to_save_as() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("legacy.md");
    // GBK "Chinese\n"
    std::fs::write(&path, b"\xd6\xd0\xce\xc4\n").expect("write legacy fixture");
    let text = "中文\n";
    let format = SourceDocument::new(text).source_format();
    let recovery_dir = dir.path().join("recovery");
    let mut journal = RecoveryJournal::create_formatted(
        &recovery_dir,
        Some(path.clone()),
        "旧内容\n".to_owned(),
        format.clone(),
    )
    .expect("create recovery journal");
    journal
        .record_formatted(
            text,
            format,
            RecoverySelection::from_source_selection(SourceSelection::default()),
            "live",
        )
        .expect("record recovery journal");
    drop(journal);
    let recovered = load_recovery_documents(&recovery_dir)
        .expect("load recovery")
        .pop()
        .expect("recovered document");
    assert!(recovered.original_file_matches_base());

    let prepared = prepare_recovered_document(DocumentService::new(), recovered.clone())
        .expect("prepare legacy recovery");
    assert!(!prepared.force_save_as);
    let expected = gmark_paged_document::probe_file(&path, ProbeOptions::default())
        .expect("probe legacy file")
        .encoding;
    assert!(matches!(&expected, TextEncoding::Legacy(_)));
    assert_eq!(prepared.shared.text_encoding, expected);
    assert!(
        gmark_application::workflows::EncodingConversionGate::requires_confirmation(
            &prepared.shared.text_encoding
        )
    );

    std::fs::write(&path, b"changed\n").expect("change original file");
    let degraded = prepare_recovered_document(DocumentService::new(), recovered)
        .expect("prepare unknown encoding recovery");
    assert!(degraded.force_save_as);
    assert_eq!(
        degraded.shared.text_encoding,
        TextEncoding::Utf8 { bom: false }
    );
    let notice = recovered_unknown_encoding_notice(Some(&path), true);
    assert!(notice.contains("另存"), "notice={notice}");
    assert!(notice.contains("编码"), "notice={notice}");
}

/// After changes are made to the large file recovery baseline, it is essential to trigger an alert and retain relevant logs. It is strictly prohibited to use the current disk copy as if it were the recovered data.
#[test]
fn paged_base_changed_notice_names_retained_journal_without_fake_recovery() {
    let path = Path::new("C:/docs/large.txt");
    let journal = Path::new("C:/recovery/large.large-journal");
    let zh = recovered_paged_base_changed_notice(path, journal, true);
    assert!(zh.contains("无法安全重建"), "notice={zh}");
    assert!(zh.contains("保留"), "notice={zh}");
    assert!(zh.contains("未作为恢复内容打开"), "notice={zh}");
    assert!(zh.contains("large.large-journal"), "notice={zh}");
    let en = recovered_paged_base_changed_notice(path, journal, false);
    assert!(en.contains("preserved"), "notice={en}");
    assert!(
        en.contains("not opened as recovered content"),
        "notice={en}"
    );
    assert!(en.contains("large.large-journal"), "notice={en}");
}

#[test]
fn open_window_placeholder_snapshot_checks_every_combination() {
    for tab_count in [0, 1, 2] {
        for has_path in [false, true] {
            for dirty in [false, true] {
                for has_modal in [false, true] {
                    for has_workspace in [false, true] {
                        let expected =
                            tab_count == 1 && !has_path && !dirty && !has_modal && !has_workspace;
                        assert_eq!(
                            super::is_placeholder_snapshot_untouched(
                                tab_count,
                                has_path,
                                dirty,
                                has_modal,
                                has_workspace,
                            ),
                            expected,
                            "tab_count={tab_count}, has_path={has_path}, dirty={dirty}, has_modal={has_modal}, has_workspace={has_workspace}",
                        );
                    }
                }
            }
        }
    }
}

/// Initializes the same real desktop services used by the window lifecycle tests.
fn init_open_window_test(cx: &mut gpui::App) {
    crate::i18n::I18nManager::init_with_language_id(cx, "en-US");
    crate::theme::ThemeManager::init(cx);
    gmark_ui::visual_preferences::VisualPreferencesManager::init(cx, Default::default());
    crate::preferences::EditorSettings::init_from_preferences(cx, &Default::default());
    crate::composition::DesktopComposition::init(cx);
}

/// Exercises the guard against a real assembled Workbench, not only its pure snapshot predicate.
#[gpui::test]
fn open_window_real_placeholder_retirement_preserves_touched_window(cx: &mut gpui::TestAppContext) {
    cx.update(init_open_window_test);

    let first = cx.update(|cx| {
        super::open_editor_window(cx, String::new(), None).expect("open fresh placeholder")
    });
    let first_id = first.window_id();
    let untouched = cx.update(|cx| {
        first
            .update(cx, |wb, window, cx| {
                super::is_placeholder_window_untouched(wb, window.window_handle().window_id(), cx)
            })
            .expect("inspect fresh placeholder")
    });
    assert!(untouched, "a fresh untitled placeholder must be untouched");
    assert!(cx.update(|cx| super::retire_untouched_placeholder_window(cx, Some(first))));
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    assert!(
        cx.update(
            |cx| crate::composition::DesktopComposition::window_slots(first_id, cx).is_none()
        ),
        "programmatic removal must clean the window slots registry"
    );

    let touched = cx.update(|cx| {
        super::open_editor_window(cx, String::new(), None).expect("open touched placeholder")
    });
    cx.update(|cx| {
        touched
            .update(cx, |wb, window, cx| {
                wb.open_new_untitled_tab(None, window, cx)
                    .expect("add a second tab");
            })
            .expect("touch placeholder");
    });
    assert!(!cx.update(|cx| super::retire_untouched_placeholder_window(cx, Some(touched))));
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);

    cx.update(|cx| {
        touched
            .update(cx, |_, window, _| window.remove_window())
            .expect("clean up touched test window");
    });
}

#[gpui::test]
fn open_window_placeholder_identity_mismatch_is_not_retired(cx: &mut gpui::TestAppContext) {
    cx.update(init_open_window_test);
    let handle = cx.update(|cx| {
        super::open_editor_window(cx, String::new(), None).expect("open identity placeholder")
    });
    assert!(cx.update(|cx| {
        crate::composition::DesktopComposition::capture_placeholder_identity(cx, handle).is_some()
    }));
    let (pane_id, tab_id, old_item_id) = cx.update(|cx| {
        handle
            .update(cx, |wb, _, _| {
                let (pane_id, entry) = wb
                    .pane_tree()
                    .all_tabs()
                    .first()
                    .copied()
                    .expect("single placeholder tab");
                (pane_id, entry.tab_id, entry.item.item_id())
            })
            .expect("read placeholder identity")
    });

    cx.update(|cx| {
        handle
            .update(cx, |wb, window, cx| {
                let item = wb
                    .factories()
                    .create_item(
                        gmark_workbench::DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                        window,
                        cx,
                    )
                    .expect("create clean replacement item");
                assert_ne!(item.item_id(), old_item_id);
                let _previous = wb
                    .replace_tab_item(pane_id, tab_id, item, window, cx)
                    .expect("replace placeholder item");
            })
            .expect("replace placeholder item");
    });

    assert!(!cx.update(|cx| {
        handle
            .update(cx, |wb, window, cx| {
                super::is_placeholder_window_untouched(wb, window.window_handle().window_id(), cx)
            })
            .expect("inspect replaced placeholder")
    }));
    assert!(!cx.update(|cx| super::retire_untouched_placeholder_window(cx, Some(handle))));
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    cx.update(|cx| {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .expect("clean up identity test window");
    });
}

#[gpui::test]
fn open_window_suppression_skips_install_and_retires_placeholder(cx: &mut gpui::TestAppContext) {
    cx.update(init_open_window_test);
    let handle = cx.update(|cx| {
        super::open_editor_window(cx, String::new(), None).expect("open suppressed placeholder")
    });
    let flag = Arc::new(AtomicBool::new(false));
    let suppress_if = Some(Arc::clone(&flag));
    let install_called = std::cell::Cell::new(false);

    assert!(!cx.update(|cx| super::retire_placeholder_if_suppressed(cx, handle, &suppress_if,)));
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);

    flag.store(true, Ordering::Release);
    let suppressed = cx.update(|cx| {
        if super::retire_placeholder_if_suppressed(cx, handle, &suppress_if) {
            true
        } else {
            install_called.set(true);
            false
        }
    });
    assert!(suppressed);
    assert!(!install_called.get(), "stale installation must not run");
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
}
