// @author kongweiguang
//! Real production macro-benchmark for `gmark-markdown` full document parsing,
//! canonical serialization, and visible-text projection up to 10 MiB.

mod common;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use gmark_markdown::{
    VisibleTextProjection, parse_markdown, serialize_canonical_markdown, serialize_markdown,
};
use std::hint::black_box;

fn bench_markdown_full_document(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_document");
    group.sample_size(10);

    for (label, bytes) in [
        ("128kb", 128 * 1024),
        ("1mb", 1024 * 1024),
        ("10mb", 10 * 1024 * 1024),
    ] {
        let md = common::markdown_document(bytes);
        group.throughput(Throughput::Bytes(md.len() as u64));

        group.bench_with_input(BenchmarkId::new("parse", label), &md, |b, input| {
            b.iter(|| black_box(parse_markdown(black_box(input))));
        });

        // Keep serialization & visible-text projection bounded to 1 MiB for fast baseline sweeps
        // while keeping the full 10 MiB parse macro-benchmark active.
        if bytes <= 1024 * 1024 {
            let doc = parse_markdown(&md);
            group.bench_with_input(
                BenchmarkId::new("serialize_preserve", label),
                &doc,
                |b, d| {
                    b.iter(|| black_box(serialize_markdown(black_box(d))));
                },
            );
            group.bench_with_input(
                BenchmarkId::new("serialize_canonical", label),
                &doc,
                |b, d| {
                    b.iter(|| black_box(serialize_canonical_markdown(black_box(d))));
                },
            );
            group.bench_with_input(
                BenchmarkId::new("visible_text_projection", label),
                &doc,
                |b, d| {
                    b.iter(|| black_box(VisibleTextProjection::from_document(black_box(d))));
                },
            );
        }
    }

    group.finish();
}

criterion_group!(benches, bench_markdown_full_document);
criterion_main!(benches);
