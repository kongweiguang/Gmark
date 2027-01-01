// @author kongweiguang
//! Real production benchmark for `gmark-plugin-markdown::link_completion` fuzzy ranking
//! and heading anchor extraction.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_plugin_markdown::{compute_heading_anchors, rank_workspace_link_candidates};
use std::hint::black_box;
use std::path::{Path, PathBuf};

fn bench_link_completion(c: &mut Criterion) {
    let root = Path::new("/workspace");
    let current = Path::new("/workspace/docs/index.md");
    let paths: Vec<PathBuf> = (0..1_000)
        .map(|i| PathBuf::from(format!("/workspace/docs/section-{}/note-{i}.md", i % 12)))
        .collect();
    let headings: Vec<(u8, String)> = (0..200)
        .map(|i| {
            let level = (i % 6 + 1) as u8;
            (level, format!("Heading Section {i} 中文标题"))
        })
        .collect();

    let mut group = c.benchmark_group("markdown_link_completion");
    group.sample_size(20);
    group.throughput(Throughput::Elements(paths.len() as u64));

    group.bench_function("rank_1000_candidates", |b| {
        b.iter(|| {
            let ranked = rank_workspace_link_candidates(
                black_box(root),
                paths.clone(),
                black_box(current),
                black_box("note-42"),
            );
            black_box(ranked.len());
        });
    });

    group.throughput(Throughput::Elements(headings.len() as u64));
    group.bench_function("compute_heading_anchors_200", |b| {
        b.iter(|| {
            let anchors = compute_heading_anchors(headings.iter().cloned());
            black_box(anchors.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_link_completion);
criterion_main!(benches);
