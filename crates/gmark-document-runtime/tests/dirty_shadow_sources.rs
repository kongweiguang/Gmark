// @author kongweiguang

//! Tests for `DocumentRegistry::dirty_resident_sources_with_extension` used by Typst
//! cross-tab in-memory shadow overlays (`#include` / `#import` live preview).

use std::fs;
use std::path::Path;

use gmark_document_core::{
    DocumentFormat, DocumentProfile, LoadingPolicy, SourceEdit, TextEncoding, Transaction,
};
use gmark_document_runtime::{
    DocumentController, DocumentId, DocumentRegistry, DocumentRegistryKey, DocumentSession,
    DocumentStore, FileIdentity, ResidentDocument,
};
use gmark_paged_document::FileSource;

#[allow(clippy::result_large_err)]
fn open_resident_in_registry(
    registry: &DocumentRegistry,
    path: &Path,
    format: DocumentFormat,
) -> (
    gmark_document_runtime::DocumentHandle,
    gmark_document_runtime::DocumentLease,
) {
    let source = FileSource::open(path).expect("open source");
    let identity = FileIdentity::from(&source.identity().expect("identity"));
    let text = fs::read_to_string(path).expect("read text");
    let key = DocumentRegistryKey::for_file(&identity);
    let (handle, lease, _) = registry
        .open_or_insert_leased(key, || {
            let profile = DocumentProfile {
                len: text.len() as u64,
                format,
                encoding: TextEncoding::Utf8 { bom: false },
                estimated_lines: text.lines().count().max(1) as u64,
                estimated_structural_units: 0,
            };
            let session = DocumentSession::new(
                profile.clone(),
                DocumentStore::Resident(Box::new(ResidentDocument::new(
                    &text,
                    profile.encoding.clone(),
                    source.identity().expect("file identity"),
                ))),
                LoadingPolicy::default().resolve(&profile),
                identity.clone(),
            )
            .expect("session");
            Ok(DocumentController::new(DocumentId::new(), session))
        })
        .expect("register document");
    (handle, lease)
}

#[test]
fn dirty_resident_sources_filters_by_extension_and_avoids_deadlock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let clean_typ = dir.path().join("clean.typ");
    let dirty_typ = dir.path().join("helper.typ");
    let dirty_md = dir.path().join("notes.md");

    fs::write(&clean_typ, "= Clean\n").expect("write clean.typ");
    fs::write(&dirty_typ, "= Disk Helper\n").expect("write helper.typ");
    fs::write(&dirty_md, "# Disk Notes\n").expect("write notes.md");

    let registry = DocumentRegistry::default();
    let (_h_clean, _l_clean) =
        open_resident_in_registry(&registry, &clean_typ, DocumentFormat::PlainText);
    let (h_dirty_typ, _l_dirty_typ) =
        open_resident_in_registry(&registry, &dirty_typ, DocumentFormat::PlainText);
    let (h_dirty_md, _l_dirty_md) =
        open_resident_in_registry(&registry, &dirty_md, DocumentFormat::Markdown);

    // Before edits, nothing is dirty.
    assert!(
        registry
            .dirty_resident_sources_with_extension("typ")
            .is_empty()
    );

    // Edit helper.typ and notes.md in memory without saving to disk.
    {
        let mut ctrl = h_dirty_typ.lock().expect("lock helper.typ");
        let rev = ctrl.session().store.revision();
        ctrl.session_mut()
            .apply_transaction(&Transaction::new(
                rev,
                vec![SourceEdit::new(0..14, "= Shadow Helper\n")],
            ))
            .expect("edit helper.typ");
    }
    {
        let mut ctrl = h_dirty_md.lock().expect("lock notes.md");
        let rev = ctrl.session().store.revision();
        ctrl.session_mut()
            .apply_transaction(&Transaction::new(
                rev,
                vec![SourceEdit::new(0..13, "# Shadow Notes\n")],
            ))
            .expect("edit notes.md");
    }

    let shadows = registry.dirty_resident_sources_with_extension("typ");
    assert_eq!(shadows.len(), 1);
    let (path, content) = shadows.into_iter().next().expect("shadow entry");
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("helper.typ")
    );
    assert_eq!(content, "= Shadow Helper\n");

    // Holding a controller lock on helper.typ must never deadlock the registry scan.
    let _guard = h_dirty_typ.lock().expect("hold lock");
    assert!(
        registry
            .dirty_resident_sources_with_extension("typ")
            .is_empty()
    );
}
