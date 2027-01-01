// @author kongweiguang
//! Real production benchmark for `gmark-plugin-markdown` image reference label
//! normalization and document-wide reference definition parsing.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_plugin_markdown::{normalize_reference_label, parse_image_reference_definitions};
use std::hint::black_box;

fn bench_reference_labels(c: &mut Criterion) {
    let labels = [
        "Hero   Image\tBanner",
        "ARCHITECTURE DIAGRAM",
        "中文图片标签   说明",
        "fig-01   overview\ncaption",
        "simple-logo",
    ];

    let mut doc = String::with_capacity(64 * 1024);
    for i in 0..400 {
        doc.push_str(&format!(
            "[ref-{i}]: ./assets/image-{i}.png \"Title for asset {i}\"\n"
        ));
    }

    let mut group = c.benchmark_group("markdown_reference_labels");
    group.sample_size(20);
    group.throughput(Throughput::Elements(labels.len() as u64));

    group.bench_function("normalize_batch", |b| {
        b.iter(|| {
            let mut total = 0usize;
            for label in labels {
                total = total.wrapping_add(
                    normalize_reference_label(black_box(label)).map_or(0, |s| s.len()),
                );
            }
            black_box(total);
        });
    });

    group.throughput(Throughput::Bytes(doc.len() as u64));
    group.bench_function("parse_400_image_reference_defs", |b| {
        b.iter(|| {
            let defs = parse_image_reference_definitions(black_box(&doc));
            black_box(defs.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_reference_labels);
criterion_main!(benches);
