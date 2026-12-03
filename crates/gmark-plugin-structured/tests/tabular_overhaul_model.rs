// @author kongweiguang

//! Phase 2 model, horizontal-virtualization, session persistence, and atomic row/column mutation
//! tests for CSV/TSV tables.

use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_source::SharedSourceDocument;
use gmark_plugin_structured::tabular::{
    AUTO_FIT_MAX_COLUMN_WIDTH, MAX_COLUMN_WIDTH, MIN_COLUMN_WIDTH, SortDirection,
    TABULAR_CELL_WIDTH, TabularModel, compute_horizontal_slice, prepare_delete_column,
    prepare_delete_row, prepare_insert_column, prepare_insert_row,
};
use tempfile::TempDir;

fn open_temp_csv(dir: &TempDir, name: &str, bytes: &[u8]) -> SharedSourceDocument {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("write temp csv");
    let (doc, _) = SharedSourceDocument::open_path(&path, FormatId::CSV, Default::default(), None)
        .expect("open csv");
    doc
}

/// Opens a CSV through the disk-backed Paged backend so raw UTF-8 BOM and CRLF bytes remain intact
/// in the document byte stream (exercising raw `bom_offset` and CRLF terminator preservation).
fn open_temp_paged_csv(dir: &TempDir, name: &str, bytes: &[u8]) -> SharedSourceDocument {
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).expect("write temp paged csv");
    let policy = LoadingPolicy {
        max_resident_bytes: Some(0),
        ..LoadingPolicy::default()
    };
    let (doc, _) = SharedSourceDocument::open_path(&path, FormatId::CSV, policy, None)
        .expect("open paged csv");
    doc
}

fn read_all_bytes(doc: &SharedSourceDocument) -> Vec<u8> {
    doc.read_range(0..doc.len()).expect("read doc bytes")
}

#[test]
fn column_widths_clamp_autofit_and_backward_compatible_session_roundtrip() {
    let mut model = TabularModel::new(b',');
    let csv = concat!(
        "id,description,notes\n",
        "1,short,ok\n",
        "2,A fairly long description that should expand column width,你好世界中文内容测试\n",
        "3,\"line one\nthis is an even longer second line inside a quoted cell\",x\n",
    );
    model
        .rebuild_from_bytes(csv.as_bytes().into())
        .expect("rebuild csv");

    assert_eq!(model.column_width(0, 16.0), TABULAR_CELL_WIDTH);
    assert!(model.set_column_width(0, 20.0));
    assert_eq!(model.column_width(0, 16.0), MIN_COLUMN_WIDTH);
    assert!(model.set_column_width(1, 9999.0));
    assert_eq!(model.column_width(1, 16.0), MAX_COLUMN_WIDTH);
    assert!(!model.set_column_width(99, 200.0));

    let fitted_desc = model
        .auto_fit_column_width(1, 16.0)
        .expect("auto-fit description");
    assert!(
        (MIN_COLUMN_WIDTH..=AUTO_FIT_MAX_COLUMN_WIDTH).contains(&fitted_desc)
            && fitted_desc > TABULAR_CELL_WIDTH,
        "long multiline column should auto-fit wider than default: {fitted_desc}"
    );
    let fitted_id = model.auto_fit_column_width(0, 16.0).expect("auto-fit id");
    assert!(
        fitted_id < fitted_desc && fitted_id >= MIN_COLUMN_WIDTH,
        "short id column ({fitted_id}) should auto-fit narrower than long description ({fitted_desc})"
    );

    assert!(model.reset_column_width(0));
    assert_eq!(model.column_width(0, 16.0), TABULAR_CELL_WIDTH);

    assert!(model.toggle_pin_first_column());
    assert_eq!(model.effective_pinned_columns(), 1);
    model.horizontal_scroll_px = 142.5;
    let saved = model.serialize_layout();

    let mut restored = TabularModel::new(b',');
    restored
        .rebuild_from_bytes(csv.as_bytes().into())
        .expect("rebuild restored");
    restored.restore_layout(&saved);
    assert_eq!(restored.column_width(1, 16.0), fitted_desc);
    assert_eq!(restored.effective_pinned_columns(), 1);
    assert!((restored.horizontal_scroll_px - 142.5).abs() < 0.01);

    // Backward-compatibility: legacy session JSON lacking new fields deserializes cleanly.
    let legacy = serde_json::json!({
        "column_window_start": 1,
        "filter_column": null,
        "sort": { "column": 0, "direction": "ascending" },
        "has_headers": false
    });
    let mut legacy_model = TabularModel::new(b',');
    legacy_model
        .rebuild_from_bytes(csv.as_bytes().into())
        .expect("rebuild legacy");
    legacy_model.restore_layout(&legacy);
    assert_eq!(legacy_model.column_window_start, 1);
    assert!(!legacy_model.has_headers);
    assert!(legacy_model.column_widths.is_empty());
    assert_eq!(legacy_model.pinned_columns, 0);
    assert_eq!(legacy_model.horizontal_scroll_px, 0.0);
}

#[test]
fn horizontal_slice_virtualizes_5000_columns_with_custom_widths_and_pinning() {
    let cols = 5_000usize;
    let mut header = String::with_capacity(cols * 6);
    let mut row = String::with_capacity(cols * 3);
    for c in 0..cols {
        if c > 0 {
            header.push(',');
            row.push(',');
        }
        header.push_str(&format!("c{c}"));
        row.push('v');
    }
    header.push('\n');
    header.push_str(&row);
    header.push('\n');

    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(header.into_bytes().into())
        .expect("rebuild 5000-col csv");
    assert_eq!(model.column_count(), cols);

    assert!(model.set_column_width(0, 200.0));
    assert!(model.set_column_width(10, 320.0));
    assert!(model.set_column_width(2_500, 96.0));
    assert!(model.toggle_pin_first_column());

    let viewport_w = 900.0;
    let (col_2500_start, col_2500_end) = model
        .column_x_span_in_scrollable(2_500, 16.0)
        .expect("col 2500 span");
    assert_eq!(col_2500_end - col_2500_start, 96.0);

    // Scroll to 35px before column 2500 so column 2499 is partially visible with -125px left offset.
    assert!(model.set_horizontal_scroll(col_2500_start - 35.0, viewport_w, 16.0));
    let slice = compute_horizontal_slice(&model, viewport_w, 16.0);
    assert_eq!(slice.pinned_count, 1);
    assert_eq!(slice.pinned_widths, vec![200.0]);
    assert!(
        slice.visible_scrollable.len() <= 8,
        "5000-col virtualization must only materialize O(visible cols), got {:?}",
        slice.visible_scrollable
    );
    assert_eq!(slice.visible_scrollable.start, 2_499);
    assert!((slice.left_offset_px - (-125.0)).abs() < 0.5);
    assert!(slice.visible_scrollable.contains(&2_500));

    // Ensuring a far-left column scrolls back smoothly; pinned col 0 is always visible (no-op).
    let before_pin_scroll = model.horizontal_scroll_px;
    assert!(!model.ensure_column_visible_in_viewport(0, viewport_w, 16.0));
    assert_eq!(model.horizontal_scroll_px, before_pin_scroll);

    assert!(model.ensure_column_visible_in_viewport(10, viewport_w, 16.0));
    let slice_after = compute_horizontal_slice(&model, viewport_w, 16.0);
    assert!(slice_after.visible_scrollable.contains(&10));
}

#[test]
fn row_mutations_handle_lf_crlf_bom_no_trailing_newline_and_empty_tables() {
    let dir = TempDir::new().expect("tempdir");

    // 1. Paged CRLF + last row lacking trailing newline (raw `\r\n` bytes preserved in buffer;
    //    `SharedSourceDocument::open_path` tracks UTF-8 BOM in `TextEncoding` metadata for save).
    let raw_disk = b"\xEF\xBB\xBFa,b\r\n1,2\r\n3,4";
    let doc = open_temp_paged_csv(&dir, "bom_crlf.csv", raw_disk);
    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();

    // Insert below last record (no trailing CRLF -> must prepend CRLF so rows never fuse).
    let edit = prepare_insert_row(&model, &doc, Some(1), false).expect("insert below last");
    doc.replace_range(edit.document_range, edit.replacement)
        .expect("apply insert below");
    assert_eq!(read_all_bytes(&doc), b"a,b\r\n1,2\r\n3,4\r\n,");

    // Rebuild and insert above row 0.
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();
    let edit = prepare_insert_row(&model, &doc, Some(0), true).expect("insert above row 0");
    doc.replace_range(edit.document_range, edit.replacement)
        .expect("apply insert above");
    assert_eq!(read_all_bytes(&doc), b"a,b\r\n,\r\n1,2\r\n3,4\r\n,");

    // Delete middle row (row 1 = "1,2\r\n") and last row (row 3 = ",").
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();
    let del_mid = prepare_delete_row(&model, &doc, 1).expect("delete middle");
    doc.replace_range(del_mid.document_range, del_mid.replacement)
        .expect("apply delete middle");
    assert_eq!(read_all_bytes(&doc), b"a,b\r\n,\r\n3,4\r\n,");

    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();
    let del_last = prepare_delete_row(&model, &doc, 2).expect("delete last");
    doc.replace_range(del_last.document_range, del_last.replacement)
        .expect("apply delete last");
    assert_eq!(read_all_bytes(&doc), b"a,b\r\n,\r\n3,4\r\n");
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();
    assert_eq!(model.total_record_count(), 2);

    // 1b. In-buffer literal UTF-8 BOM (e.g. pasted at byte 0) preserved across row insert.
    let (bom_doc, _) =
        SharedSourceDocument::new_untitled(FormatId::CSV, "a,b\n1,2").expect("bom doc");
    bom_doc.replace_range(0..0, "\u{feff}".to_owned()).unwrap();
    let mut bom_model = TabularModel::new(b',');
    bom_model
        .rebuild_from_bytes(read_all_bytes(&bom_doc).into())
        .unwrap();
    assert_eq!(bom_model.bom_offset, 3);
    let bom_ins = prepare_insert_row(&bom_model, &bom_doc, Some(0), true).expect("bom insert");
    bom_doc
        .replace_range(bom_ins.document_range, bom_ins.replacement)
        .unwrap();
    assert_eq!(read_all_bytes(&bom_doc), b"\xEF\xBB\xBFa,b\n,\n1,2");

    // 2. Empty table with has_headers == false vs has_headers == true.
    let empty_doc = open_temp_csv(&dir, "empty.csv", b"");
    let mut no_hdr_model = TabularModel::new(b',');
    no_hdr_model.has_headers = false;
    no_hdr_model
        .rebuild_from_bytes(read_all_bytes(&empty_doc).into())
        .unwrap();
    let insert_empty = prepare_insert_row(&no_hdr_model, &empty_doc, None, false).unwrap();
    empty_doc
        .replace_range(insert_empty.document_range, insert_empty.replacement)
        .unwrap();
    assert_eq!(read_all_bytes(&empty_doc), b"\"\"\n");
    no_hdr_model
        .rebuild_from_bytes(read_all_bytes(&empty_doc).into())
        .unwrap();
    assert_eq!(no_hdr_model.total_record_count(), 1);
}

#[test]
fn column_mutations_preserve_bom_line_endings_guard_truncated_and_shift_metadata() {
    let dir = TempDir::new().expect("tempdir");
    // 1. Paged CRLF preserves `\r\n` terminators across column insert/delete.
    let raw_crlf = b"id,name,score\r\n1,Alice,95\r\n2,Bob,80";
    let doc = open_temp_paged_csv(&dir, "cols.csv", raw_crlf);
    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();

    // Truncated guard refuses both insert and delete column cleanly.
    assert!(prepare_insert_column(&model, &doc, 1, false, "Column 4", true).is_err());
    assert!(prepare_delete_column(&model, &doc, 1, true).is_err());

    // Configure metadata on column 2 (score) so we can verify index shifting.
    model.set_column_width(2, 240.0);
    model.set_sort(2, SortDirection::Descending);
    model.set_filter(String::new(), Some(2));

    // Insert column left of col 1 ("name") -> col 2 ("score") shifts to col 3.
    let ins = prepare_insert_column(&model, &doc, 1, true, "tag", false).expect("insert col");
    assert_eq!(ins.document_range, 0..doc.len());
    doc.replace_range(ins.document_range, ins.replacement)
        .expect("apply insert col");
    model.shift_metadata_for_column_insert(1);
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();

    assert_eq!(
        read_all_bytes(&doc),
        b"id,tag,name,score\r\n1,,Alice,95\r\n2,,Bob,80"
    );
    assert_eq!(model.column_width(3, 16.0), 240.0);
    assert_eq!(model.column_width(2, 16.0), TABULAR_CELL_WIDTH);
    assert_eq!(model.sort.map(|s| s.column), Some(3));
    assert_eq!(model.filter_column, Some(3));

    // Delete col 1 ("tag") -> col 3 ("score") shifts back to col 2.
    let del = prepare_delete_column(&model, &doc, 1, false).expect("delete col");
    doc.replace_range(del.document_range, del.replacement)
        .expect("apply delete col");
    model.shift_metadata_for_column_delete(1);
    model
        .rebuild_from_bytes(read_all_bytes(&doc).into())
        .unwrap();
    assert_eq!(read_all_bytes(&doc), raw_crlf);
    assert_eq!(model.column_width(2, 16.0), 240.0);
    assert_eq!(model.sort.map(|s| s.column), Some(2));
    assert_eq!(model.filter_column, Some(2));

    // 2. Literal in-buffer UTF-8 BOM stays untouched at bytes 0..3 across column insert/delete.
    let (bom_doc, _) = SharedSourceDocument::new_untitled(FormatId::CSV, "id,name\n1,Alice\n")
        .expect("bom col doc");
    bom_doc.replace_range(0..0, "\u{feff}".to_owned()).unwrap();
    let mut bom_model = TabularModel::new(b',');
    bom_model
        .rebuild_from_bytes(read_all_bytes(&bom_doc).into())
        .unwrap();
    let bom_ins =
        prepare_insert_column(&bom_model, &bom_doc, 1, false, "tag", false).expect("bom ins col");
    assert_eq!(bom_ins.document_range, 3..bom_doc.len());
    bom_doc
        .replace_range(bom_ins.document_range, bom_ins.replacement)
        .unwrap();
    assert_eq!(
        read_all_bytes(&bom_doc),
        b"\xEF\xBB\xBFid,name,tag\n1,Alice,\n"
    );

    // Deleting the last remaining column must fail cleanly.
    let one_col_doc = open_temp_csv(&dir, "one.csv", b"only\n1\n");
    let mut one_col_model = TabularModel::new(b',');
    one_col_model
        .rebuild_from_bytes(read_all_bytes(&one_col_doc).into())
        .unwrap();
    assert!(prepare_delete_column(&one_col_model, &one_col_doc, 0, false).is_err());
}
