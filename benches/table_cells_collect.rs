// @author kongweiguang
//! Real production benchmark for `gmark-markdown` GFM table parsing and canonical serialization,
//! including a 5,000 x 8 table macro-benchmark matching plan.md Section 1.2.

mod common;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use gmark_markdown::{BlockKind, parse_markdown, serialize_table_canonical};
use std::hint::black_box;

fn bench_table_parse_and_serialize(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_table");
    group.sample_size(10);

    for (rows, cols) in [(200, 8), (1_000, 8), (5_000, 8)] {
        let md = common::markdown_table(rows, cols);
        group.throughput(Throughput::Bytes(md.len() as u64));
        group.bench_with_input(
            BenchmarkId::new("parse", format!("{rows}x{cols}")),
            &md,
            |b, input| {
                b.iter(|| black_box(parse_markdown(black_box(input))));
            },
        );

        let parsed = parse_markdown(&md);
        let table = parsed
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Table(table) => Some(table),
                _ => None,
            })
            .expect("fixture contains a GFM table");
        group.bench_with_input(
            BenchmarkId::new("serialize_canonical", format!("{rows}x{cols}")),
            table,
            |b, tbl| {
                b.iter(|| black_box(serialize_table_canonical(black_box(tbl))));
            },
        );
    }

    group.finish();
}

criterion_group!(benches, bench_table_parse_and_serialize);
criterion_main!(benches);
