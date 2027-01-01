// @author kongweiguang
//! Real production macro-benchmark for `gmark-source-tools` syntax highlighting,
//! code folding (full and windowed), and symbol extraction on realistic Rust source.

mod common;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use gmark_source_tools::{
    SourceLanguage, extract_symbols, fold_ranges, fold_ranges_in_window, highlight_source,
};
use std::hint::black_box;

fn bench_source_tools_pipeline(c: &mut Criterion) {
    let mut group = c.benchmark_group("source_tools_rust");
    group.sample_size(10);

    for (label, target_lines) in [
        ("1k_lines", 1_000),
        ("10k_lines", 10_000),
        ("50k_lines", 50_000),
    ] {
        let src = common::rust_source(target_lines);
        group.throughput(Throughput::Bytes(src.len() as u64));

        group.bench_with_input(BenchmarkId::new("highlight", label), &src, |b, input| {
            b.iter(|| {
                let res = highlight_source(SourceLanguage::Rust, black_box(input));
                black_box(res.spans.len());
            });
        });

        group.bench_with_input(BenchmarkId::new("fold_ranges", label), &src, |b, input| {
            b.iter(|| {
                let folds = fold_ranges(SourceLanguage::Rust, black_box(input));
                black_box(folds.len());
            });
        });

        group.bench_with_input(BenchmarkId::new("symbols", label), &src, |b, input| {
            b.iter(|| {
                let syms = extract_symbols(SourceLanguage::Rust, black_box(input), 10_000);
                black_box(syms.len());
            });
        });

        if src.len() > 16 * 1024 {
            let window_end = src
                .char_indices()
                .map(|(idx, _)| idx)
                .take_while(|&idx| idx <= 16 * 1024)
                .last()
                .unwrap_or(src.len());
            let window = &src[..window_end];
            group.bench_with_input(
                BenchmarkId::new("fold_window_16kb", label),
                window,
                |b, input| {
                    b.iter(|| {
                        let folds =
                            fold_ranges_in_window(SourceLanguage::Rust, black_box(input), 0, 0);
                        black_box(folds.len());
                    });
                },
            );
        }
    }

    group.finish();
}

criterion_group!(benches, bench_source_tools_pipeline);
criterion_main!(benches);
