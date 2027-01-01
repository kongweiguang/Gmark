// @author kongweiguang
//! Real production benchmark for `gmark-paged-document` `probe_file`, UTF-8 BOM handling via
//! `prepare_utf8_source`, and repeated `FileSource::read_range` caching behavior.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_paged_document::{FileSource, ProbeOptions, prepare_utf8_source, probe_file};
use std::hint::black_box;

fn bench_paged_bom_and_cache(c: &mut Criterion) {
    let body = common::markdown_document(2 * 1024 * 1024);
    let bom_bytes = common::utf8_with_bom(&body);
    let bom_file = common::write_temp_file(&bom_bytes);
    let bom_path = bom_file.path().to_path_buf();
    let len = bom_bytes.len() as u64;

    let mut group = c.benchmark_group("paged_bom_and_cache");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(len));

    group.bench_function("probe_utf8_bom_2mb", |b| {
        b.iter(|| {
            let probe =
                probe_file(black_box(&bom_path), ProbeOptions::default()).expect("probe BOM file");
            black_box(probe.encoding);
        });
    });

    let probe = probe_file(&bom_path, ProbeOptions::default()).expect("probe BOM file");
    group.bench_function("prepare_utf8_bom_2mb", |b| {
        b.iter(|| {
            let source = FileSource::open(black_box(&bom_path)).expect("open BOM source");
            let prepared =
                prepare_utf8_source(source, probe.encoding.clone()).expect("prepare utf8 BOM");
            black_box(prepared.encoding());
        });
    });

    let source = FileSource::open(&bom_path).expect("open cached source");
    // Read the same 64 KiB page repeatedly to expose whether `FileSource` hits LRU or re-hashes.
    group.throughput(Throughput::Bytes(64 * 1024));
    group.bench_function("file_source_hot_read_64kb", |b| {
        b.iter(|| {
            let bytes = source
                .read_range(black_box(0), black_box(64 * 1024))
                .expect("read hot range");
            black_box(bytes.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_paged_bom_and_cache);
criterion_main!(benches);
