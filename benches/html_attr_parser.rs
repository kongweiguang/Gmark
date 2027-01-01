// @author kongweiguang
//! Real production benchmark for `gmark-markdown` HTML paste conversion & sanitization
//! and `gmark-plugin-markdown::parse_html_document`.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_markdown::{HtmlPasteLimits, html_fragment_to_markdown, sanitize_html_for_export};
use gmark_plugin_markdown::parse_html_document;
use std::hint::black_box;

fn bench_html_processing(c: &mut Criterion) {
    let html = common::html_fragment(120);
    let mut group = c.benchmark_group("html_processing");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(html.len() as u64));

    group.bench_function("sanitize_html_for_export", |b| {
        b.iter(|| black_box(sanitize_html_for_export(black_box(&html)).len()));
    });

    group.bench_function("html_fragment_to_markdown", |b| {
        let limits = HtmlPasteLimits::default();
        b.iter(|| {
            black_box(
                html_fragment_to_markdown(black_box(&html), limits)
                    .map(|md| md.len())
                    .unwrap_or(0),
            )
        });
    });

    group.bench_function("plugin_parse_html_document", |b| {
        b.iter(|| black_box(parse_html_document(black_box(&html))));
    });

    group.finish();
}

criterion_group!(benches, bench_html_processing);
criterion_main!(benches);
