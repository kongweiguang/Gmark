// @author kongweiguang

use std::fs;

use gmark_paged_document::{
    DelimitedIndex, DelimitedIndexOptions, FileSource, LineIndex, PagedDocument, PieceDocument,
    ProbeOptions, TextEncoding, ViewportRequest, prepare_utf8_source, probe_file,
};
use tempfile::TempDir;

#[test]
fn paged_utf8_bom_strips_bom_from_first_line_and_saves_single_bom() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("bom.txt");
    let mut initial = vec![0xEF, 0xBB, 0xBF];
    initial.extend_from_slice(b"first line\nsecond line\n");
    fs::write(&path, &initial).expect("write bom file");

    let probe = probe_file(&path, ProbeOptions::default()).expect("probe");
    assert_eq!(probe.encoding, TextEncoding::Utf8 { bom: true });

    let original = FileSource::open(&path).expect("open source");
    let prepared = prepare_utf8_source(original, probe.encoding).expect("prepare");
    let plan = prepared
        .save_plan()
        .expect("UTF-8 BOM source must strip BOM into shadow with an EncodedSavePlan");
    let source = prepared.source().clone();
    assert_eq!(
        source.base_offset(),
        3,
        "UTF-8 BOM source must use zero-copy 3..len slice instead of %TEMP% copy"
    );
    let cache_dir = dir.path().join("cache");
    let index = LineIndex::build_cached(&source, &cache_dir).expect("line index");
    // Reload cached sidecar to prove base_offset is isolated and fast-hit succeeds.
    let cached_index = LineIndex::build_cached(&source, &cache_dir).expect("cached line index");
    assert_eq!(cached_index.line_count(), index.line_count());
    let mut doc = PieceDocument::open(source, index).expect("open piece doc");

    let paged = PagedDocument::new(doc.clone());
    let viewport = paged
        .read_viewport(&ViewportRequest {
            start_line: 0,
            rows: 4,
            overscan_rows: 0,
            column_start: 0,
            column_bytes: 256,
            generation: 1,
        })
        .expect("read viewport");
    let first_line = &viewport.lines[0];
    assert_eq!(first_line.text, "first line");
    assert!(
        !first_line.text.starts_with('\u{feff}'),
        "first line must not expose raw UTF-8 BOM"
    );

    doc.replace_text(0..5, "FIRST").expect("edit");
    plan.save_atomic(&doc, &path).expect("save paged utf8 bom");

    let saved = fs::read(&path).expect("read saved bytes");
    assert!(
        saved.starts_with(&[0xEF, 0xBB, 0xBF]),
        "saved UTF-8 BOM file must retain single BOM"
    );
    assert!(
        !saved.starts_with(&[0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF]),
        "saved UTF-8 BOM file must never duplicate BOM"
    );
    assert_eq!(&saved[3..], b"FIRST line\nsecond line\n");
}

#[test]
fn delimited_index_skips_excel_utf8_bom_for_plain_and_quoted_headers() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    for (filename, payload, expected_first_header, expected_data_rows) in [
        (
            "excel_plain.csv",
            "\u{feff}id,name\n1,Alice\n2,Bob\n",
            "id",
            2u64,
        ),
        (
            "excel_quoted.csv",
            "\u{feff}\"a,b\",name\n\"1,2\",Alice\n",
            "a,b",
            1u64,
        ),
    ] {
        let path = dir.path().join(filename);
        fs::write(&path, payload.as_bytes()).expect("write csv");
        let source = FileSource::open(&path).expect("open source");
        let options = DelimitedIndexOptions::default();
        let index =
            DelimitedIndex::build_cached(&source, options, &cache_dir).expect("build cached");
        assert_eq!(
            index.headers().first().map(String::as_str),
            Some(expected_first_header),
            "{filename} header must not keep leading UTF-8 BOM"
        );
        assert_eq!(index.record_count(), expected_data_rows);

        // Reload from sidecar cache to verify checkpoint alignment with BOM offset 3.
        let reloaded =
            DelimitedIndex::build_cached(&source, options, &cache_dir).expect("reload cached");
        assert_eq!(reloaded.headers(), index.headers());
        let header = reloaded
            .read_header()
            .expect("read header")
            .expect("has header");
        assert_eq!(header.fields[0], expected_first_header);
        let rows = reloaded
            .read_records(0, expected_data_rows as usize)
            .expect("read rows");
        assert_eq!(rows.len() as u64, expected_data_rows);
    }
}

#[test]
fn utf8_bom_file_containing_nul_bytes_is_rejected_as_binary() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("bom_with_nul.txt");
    let mut payload = vec![0xEF, 0xBB, 0xBF];
    payload.extend_from_slice(b"hello\0world\n");
    fs::write(&path, &payload).expect("write bom+nul");

    assert!(
        probe_file(&path, ProbeOptions::default()).is_err(),
        "UTF-8 BOM prefix must not bypass NUL binary rejection"
    );
}
