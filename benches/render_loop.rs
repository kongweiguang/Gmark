// @author kongweiguang
//! Real production macro-benchmark for `gmark-paged-document` open, `LineIndex` build,
//! `line_for_offset` lookups, viewport reads, and full-file search on disk-backed files.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_paged_document::{
    FileSource, LineIndex, PagedDocumentBackend, PieceDocument, SearchCancellation, SearchOptions,
    ViewportRequest, search_file_source,
};
use std::hint::black_box;

fn bench_paged_document_pipeline(c: &mut Criterion) {
    // 16 MiB disk-backed fixture exceeds the 4 MiB page-hash threshold so it exercises
    // the real large-file code path without blowing up local disk/runtime during baseline sweeps.
    let mut payload = String::with_capacity(16 * 1024 * 1024 + 128);
    let mut line_no = 0usize;
    while payload.len() < 16 * 1024 * 1024 {
        payload.push_str("2026-12-31T12:00:00Z INFO gmark_bench line=");
        payload.push_str(&line_no.to_string());
        payload.push_str(" payload=the_quick_brown_fox_jumps_over_the_lazy_dog needle_marker\n");
        line_no += 1;
    }
    let bytes = payload.into_bytes();
    let temp = common::write_temp_file(&bytes);
    let path = temp.path().to_path_buf();
    let file_len = bytes.len() as u64;

    let mut group = c.benchmark_group("paged_document_16mb");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(file_len));

    group.bench_function("open_and_index", |b| {
        b.iter(|| {
            let source = FileSource::open(black_box(&path)).expect("open paged fixture");
            let index = LineIndex::build(&source).expect("build line index");
            black_box(index.line_count());
        });
    });

    let source = FileSource::open(&path).expect("open paged fixture");
    let index = LineIndex::build(&source).expect("build line index");
    let offsets: Vec<u64> = (0..128)
        .map(|i| ((i * file_len) / 128).min(file_len.saturating_sub(1)))
        .collect();

    group.throughput(Throughput::Elements(offsets.len() as u64));
    group.bench_function("line_for_offset_128", |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for &offset in &offsets {
                sum = sum.wrapping_add(index.line_for_offset(black_box(offset)).unwrap_or(0));
            }
            black_box(sum);
        });
    });

    let piece_doc = PieceDocument::open(source.clone(), index.clone()).expect("open piece doc");
    let backend = PagedDocumentBackend::new(piece_doc);
    let mid_line = index.line_count() / 2;
    let request = ViewportRequest::bounded(mid_line, 80, 16, 0, 1);

    group.throughput(Throughput::Elements(80));
    group.bench_function("read_viewport_80_rows", |b| {
        b.iter(|| {
            let snap = backend
                .read_viewport(black_box(&request))
                .expect("read viewport");
            black_box(snap.lines.len());
        });
    });

    let cancel = SearchCancellation::default();
    let options = SearchOptions {
        case_sensitive: true,
        whole_word: false,
        regex: false,
        result_limit: 500,
    };
    group.throughput(Throughput::Bytes(file_len));
    group.bench_function("search_file_source_500", |b| {
        b.iter(|| {
            let hits = search_file_source(
                black_box(&source),
                black_box("needle_marker"),
                options,
                &cancel,
            )
            .expect("search file source");
            black_box(hits.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_paged_document_pipeline);
criterion_main!(benches);
