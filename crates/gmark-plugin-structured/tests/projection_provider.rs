// @author kongweiguang

//! BUG-10 regression suite verifying that every structured `DerivedProjectionProvider`
//! (JSON Graph, JSON Lines, CSV, TSV, and Markdown Tables) emits real structured projection
//! snapshots rather than single-`SourceLocator` placeholder shells.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gmark_document_core::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, DerivedProjectionStatus,
    DocumentFormat, DocumentViewId, DocumentViewRegistry, ProjectionCancellation, ProjectionError,
    SourceLocator,
};
use gmark_json_graph::JsonGraphSnapshot;
use gmark_plugin_structured::projections::{
    DelimitedTableProjectionProvider, DelimitedTableProjectionSnapshot,
    JsonGraphProjectionProvider, JsonLinesProjectionProvider, JsonLinesProjectionSnapshot,
    JsonLinesValueKind, MarkdownTablesProjectionProvider, MarkdownTablesProjectionSnapshot,
    register_structured_projections,
};

use common::MemorySnapshot;

struct FlagCancel(AtomicBool);

impl FlagCancel {
    fn new(cancelled: bool) -> Self {
        Self(AtomicBool::new(cancelled))
    }
}

impl ProjectionCancellation for FlagCancel {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

fn base_request(revision: u64, item_limit: usize) -> DerivedProjectionRequest {
    DerivedProjectionRequest {
        document_epoch: 1,
        revision,
        generation: 1,
        root: None,
        item_limit,
    }
}

#[test]
fn json_graph_provider_emits_real_nodes_edges_and_locators() {
    let json = r#"{"service":{"name":"gmark","ports":[8080,8443]},"enabled":true}"#;
    let doc = MemorySnapshot::new(json, 3);
    let provider = JsonGraphProjectionProvider::default();

    let raw = provider
        .build(&doc, &base_request(3, 256), &FlagCancel::new(false))
        .expect("build json graph snapshot");
    assert_eq!(raw.status(), DerivedProjectionStatus::Ready);
    assert!(
        raw.source_locators().len() > 1,
        "must emit real per-node locators, not a single placeholder"
    );

    let snap = raw
        .as_any()
        .downcast_ref::<JsonGraphSnapshot>()
        .expect("downcast JsonGraphSnapshot");
    assert_eq!(snap.revision, 3);
    assert!(snap.projection().nodes.len() >= 3);
    assert!(!snap.projection().edges.is_empty());

    // Stale revision must be rejected cleanly.
    let stale = provider.build(&doc, &base_request(2, 256), &FlagCancel::new(false));
    assert!(matches!(stale, Err(ProjectionError::SourceChanged)));

    // Cooperative cancellation must abort.
    let cancelled = provider.build(&doc, &base_request(3, 256), &FlagCancel::new(true));
    assert!(matches!(cancelled, Err(ProjectionError::Cancelled)));
}

#[test]
fn json_lines_provider_streams_and_validates_records() {
    let jsonl = concat!(
        "{\"id\":1,\"name\":\"alpha\"}\n",
        "[10,20,30]\n",
        "{broken json\n",
        "\"plain-string\"\n",
    );
    let doc = MemorySnapshot::new(jsonl, 5);
    let provider = JsonLinesProjectionProvider::new();

    let raw = provider
        .build(&doc, &base_request(5, 100), &FlagCancel::new(false))
        .expect("build jsonl snapshot");
    assert_eq!(raw.status(), DerivedProjectionStatus::Ready);
    assert_eq!(raw.source_locators().len(), 4);

    let snap = raw
        .as_any()
        .downcast_ref::<JsonLinesProjectionSnapshot>()
        .expect("downcast JsonLinesProjectionSnapshot");
    assert_eq!(snap.total_records, 4);
    assert_eq!(snap.valid_records, 3);
    assert_eq!(snap.invalid_records, 1);
    assert_eq!(snap.records()[0].kind, JsonLinesValueKind::Object);
    assert!(
        snap.records()[0]
            .top_keys
            .iter()
            .any(|k| k.as_ref() == "name")
    );
    assert_eq!(snap.records()[1].kind, JsonLinesValueKind::Array);
    assert_eq!(snap.records()[2].kind, JsonLinesValueKind::Invalid);
    assert!(snap.records()[2].validation_error.is_some());
    assert_eq!(snap.records()[3].kind, JsonLinesValueKind::String);

    // Limit enforcement sets LimitExceeded instead of dropping status.
    let bounded = provider
        .build(&doc, &base_request(5, 2), &FlagCancel::new(false))
        .expect("build bounded jsonl snapshot");
    assert_eq!(bounded.status(), DerivedProjectionStatus::LimitExceeded);
    let bounded_snap = bounded
        .as_any()
        .downcast_ref::<JsonLinesProjectionSnapshot>()
        .expect("downcast bounded");
    assert_eq!(bounded_snap.records().len(), 2);
    assert_eq!(bounded_snap.total_records, 4);
}

#[test]
fn delimited_table_provider_produces_real_csv_and_tsv_windows() {
    let csv_text = "id,name,score\n1,Alice,95\n2,\"Bob, Jr.\",88\n";
    let csv_doc = MemorySnapshot::new(csv_text, 7);
    let csv_provider = DelimitedTableProjectionProvider::csv();

    let raw = csv_provider
        .build(&csv_doc, &base_request(7, 256), &FlagCancel::new(false))
        .expect("build csv snapshot");
    assert_eq!(raw.status(), DerivedProjectionStatus::Ready);
    assert_eq!(raw.source_locators().len(), 3, "header + 2 data records");

    let snap = raw
        .as_any()
        .downcast_ref::<DelimitedTableProjectionSnapshot>()
        .expect("downcast DelimitedTableProjectionSnapshot");
    assert_eq!(snap.delimiter, b',');
    assert_eq!(snap.record_count, 2);
    assert_eq!(snap.column_count, 3);
    assert_eq!(snap.headers().len(), 3);
    assert_eq!(snap.headers()[1].as_ref(), "name");
    assert_eq!(snap.window().cells.len(), 6);
    assert_eq!(snap.window().cells[4].display_value.as_ref(), "Bob, Jr.");

    // TSV variant with tab delimiter.
    let tsv_text = "k\tv\nalpha\t100\nbeta\t200\n";
    let tsv_doc = MemorySnapshot::new(tsv_text, 1);
    let tsv_raw = DelimitedTableProjectionProvider::tsv()
        .build(&tsv_doc, &base_request(1, 64), &FlagCancel::new(false))
        .expect("build tsv snapshot");
    let tsv_snap = tsv_raw
        .as_any()
        .downcast_ref::<DelimitedTableProjectionSnapshot>()
        .expect("downcast tsv");
    assert_eq!(tsv_snap.delimiter, b'\t');
    assert_eq!(tsv_snap.window().cells.len(), 4);
    assert_eq!(tsv_snap.window().cells[3].display_value.as_ref(), "200");

    // Out-of-bounds root range returns InvalidSourceRange.
    let mut invalid_req = base_request(7, 64);
    invalid_req.root = Some(SourceLocator::new(0..9_999));
    let invalid = csv_provider.build(&csv_doc, &invalid_req, &FlagCancel::new(false));
    assert!(matches!(
        invalid,
        Err(ProjectionError::InvalidSourceRange { .. })
    ));
}

#[test]
fn markdown_tables_provider_discovers_multiple_gfm_tables_and_skips_fences() {
    let md = concat!(
        "# Report\n\n",
        "| Metric | Value |\n",
        "| --- | ---: |\n",
        "| Latency | 12ms |\n",
        "| Memory | 48MB |\n\n",
        "```markdown\n",
        "| Fake | InsideFence |\n",
        "| --- | --- |\n",
        "| Ignore | Me |\n",
        "```\n\n",
        "| Region | Status | Owner |\n",
        "| :--- | :---: | ---: |\n",
        "| us-east | OK | Ops |\n",
    );
    let doc = MemorySnapshot::new(md, 9);
    let provider = MarkdownTablesProjectionProvider::new();

    let raw = provider
        .build(&doc, &base_request(9, 256), &FlagCancel::new(false))
        .expect("build markdown tables snapshot");
    assert_eq!(raw.status(), DerivedProjectionStatus::Ready);
    assert!(
        raw.source_locators().len() >= 5,
        "must emit real row and table locators"
    );

    let snap = raw
        .as_any()
        .downcast_ref::<MarkdownTablesProjectionSnapshot>()
        .expect("downcast MarkdownTablesProjectionSnapshot");
    assert_eq!(snap.tables().len(), 2, "fenced code table must be ignored");
    assert_eq!(snap.tables()[0].headers.len(), 2);
    assert_eq!(snap.tables()[0].row_count, 2);
    assert_eq!(snap.tables()[0].rows[0].cells[0].as_ref(), "Latency");
    assert_eq!(snap.tables()[0].rows[1].cells[1].as_ref(), "48MB");
    assert_eq!(snap.tables()[1].headers.len(), 3);
    assert_eq!(snap.tables()[1].rows[0].cells[2].as_ref(), "Ops");
}

#[test]
fn document_view_registry_registers_and_routes_all_structured_providers() {
    let mut registry = DocumentViewRegistry::default();
    let focused_roots = Arc::new(Mutex::new(HashMap::new()));
    register_structured_projections(&mut registry, focused_roots, b',');

    assert!(
        registry
            .available_provider(&DocumentViewId::json_graph(), &DocumentFormat::Json)
            .is_some()
    );
    assert!(
        registry
            .available_provider(
                &DocumentViewId::json_structure(),
                &DocumentFormat::JsonLines
            )
            .is_some()
    );
    assert!(
        registry
            .available_provider(
                &DocumentViewId::delimited_table(),
                &DocumentFormat::Delimited { delimiter: b',' }
            )
            .is_some()
    );
    assert!(
        registry
            .available_provider(
                &DocumentViewId::markdown_tables(),
                &DocumentFormat::Markdown
            )
            .is_some()
    );
}
