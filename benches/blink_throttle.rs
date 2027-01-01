// @author kongweiguang
//! Real production benchmark for `gmark-source-tools::syntax_checkpoint` incremental
//! lexical line-state checkpoints across realistic source lines.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_source_tools::{
    SourceLanguage, SyntaxCheckpointCache, compute_context_window_start, scan_checkpoints_for_lines,
};
use std::hint::black_box;

fn bench_syntax_checkpoints(c: &mut Criterion) {
    let src = common::rust_source(5_000);
    let lines: Vec<&str> = src.lines().collect();
    let mut group = c.benchmark_group("syntax_checkpoints_5k");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(src.len() as u64));

    group.bench_function("scan_checkpoints", |b| {
        b.iter(|| {
            let mut cache = SyntaxCheckpointCache::default();
            let snaps = scan_checkpoints_for_lines(
                SourceLanguage::Rust,
                black_box(lines.iter().copied()),
                1,
                &mut cache,
            );
            black_box(snaps.len());
        });
    });

    let mut cache = SyntaxCheckpointCache::default();
    let _ = scan_checkpoints_for_lines(SourceLanguage::Rust, lines.iter().copied(), 1, &mut cache);
    let targets: Vec<usize> = (0..32).map(|i| (i * lines.len()) / 32).collect();
    group.throughput(Throughput::Elements(targets.len() as u64));
    group.bench_function("compute_context_window_start_32", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for &line_idx in &targets {
                let cp = cache.get_nearest(1, line_idx);
                let (origin, _) = compute_context_window_start(
                    SourceLanguage::Rust,
                    black_box(lines.iter().copied()),
                    black_box(line_idx),
                    cp,
                );
                acc = acc.wrapping_add(origin);
            }
            black_box(acc);
        });
    });

    group.finish();
}

criterion_group!(benches, bench_syntax_checkpoints);
criterion_main!(benches);
