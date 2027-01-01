// @author kongweiguang
//! Real production benchmark for `gmark-export` Markdown-to-HTML export pipeline.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_export::{ExportOptions, ExportTheme, render_html, render_html_fragment_with_options};
use std::hint::black_box;

fn bench_export_html(c: &mut Criterion) {
    let md = common::markdown_document(128 * 1024);
    let theme = ExportTheme::default();
    let options = ExportOptions::default();

    let mut group = c.benchmark_group("export_html_128kb");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(md.len() as u64));

    group.bench_function("render_html_full_document", |b| {
        b.iter(|| {
            let out = render_html(black_box(&md), &theme, "Benchmark Document");
            black_box(out.len());
        });
    });

    group.bench_function("render_html_fragment", |b| {
        b.iter(|| {
            let out = render_html_fragment_with_options(black_box(&md), &theme, None, &options);
            black_box(out.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_export_html);
criterion_main!(benches);
