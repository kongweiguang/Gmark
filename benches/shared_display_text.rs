// @author kongweiguang
//! Real production benchmark for `gmark-markdown` inline parsing, canonical inline
//! serialization, and slug generation.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_markdown::{parse_markdown, serialize_inlines_canonical, slugify};
use std::hint::black_box;

fn bench_markdown_inlines(c: &mut Criterion) {
    let sample = common::markdown_document(64 * 1024);
    let doc = parse_markdown(&sample);
    let mut group = c.benchmark_group("markdown_inlines");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(sample.len() as u64));

    group.bench_function("serialize_all_block_inlines", |b| {
        b.iter(|| {
            let mut total = 0usize;
            for block in &doc.blocks {
                if !block.inlines.is_empty() {
                    total = total
                        .wrapping_add(serialize_inlines_canonical(black_box(&block.inlines)).len());
                }
            }
            black_box(total);
        });
    });

    let headings: Vec<&str> = (0..200)
        .map(|i| match i % 3 {
            0 => "GMark v2 Architecture & Performance Targets (100x)",
            1 => "中文标题：增量语法树与表格虚拟化",
            _ => "API Reference: `DocumentLease::acquire`",
        })
        .collect();
    group.throughput(Throughput::Elements(headings.len() as u64));
    group.bench_function("slugify_200_headings", |b| {
        b.iter(|| {
            let mut total = 0usize;
            for h in &headings {
                total = total.wrapping_add(slugify(black_box(h)).len());
            }
            black_box(total);
        });
    });

    group.finish();
}

criterion_group!(benches, bench_markdown_inlines);
criterion_main!(benches);
