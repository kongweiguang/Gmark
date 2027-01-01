// @author kongweiguang
//! Real production benchmark for `gmark-source-tools` bracket matching, identifier
//! occurrences, scope header extraction, and zero-LSP local definition lookup.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_source_tools::{
    SourceLanguage, extract_scope_headers_for_source, find_identifier_occurrences,
    find_local_definitions, find_matching_bracket, fold_ranges,
};
use std::hint::black_box;

fn bench_source_navigation(c: &mut Criterion) {
    let src = common::rust_source(2_000);
    let brace_pos = src.find('{').unwrap_or(0);
    let ident_pos = src.find("score").unwrap_or(0);
    let folds = fold_ranges(SourceLanguage::Rust, &src);
    let mut group = c.benchmark_group("source_navigation_2k");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(src.len() as u64));

    group.bench_function("find_matching_bracket", |b| {
        b.iter(|| {
            black_box(find_matching_bracket(
                black_box(&src),
                black_box(brace_pos),
                SourceLanguage::Rust,
            ))
        });
    });

    group.bench_function("find_identifier_occurrences", |b| {
        b.iter(|| {
            black_box(
                find_identifier_occurrences(
                    black_box(&src),
                    black_box(ident_pos),
                    SourceLanguage::Rust,
                    500,
                )
                .len(),
            )
        });
    });

    group.bench_function("extract_scope_headers", |b| {
        b.iter(|| {
            black_box(
                extract_scope_headers_for_source(
                    SourceLanguage::Rust,
                    black_box(&src),
                    black_box(&folds),
                )
                .len(),
            )
        });
    });

    group.bench_function("find_local_definitions", |b| {
        b.iter(|| {
            black_box(
                find_local_definitions(SourceLanguage::Rust, black_box(&src), black_box("run"))
                    .len(),
            )
        });
    });

    group.finish();
}

criterion_group!(benches, bench_source_navigation);
criterion_main!(benches);
