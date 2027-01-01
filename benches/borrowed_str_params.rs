// @author kongweiguang
//! Real production benchmark for `gmark-source-tools` language detection and JSON formatting.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_source_tools::{detect_language_with_content, format_json, format_json_lines};
use std::hint::black_box;
use std::path::Path;

fn bench_language_and_format(c: &mut Criterion) {
    let rust = common::rust_source(400);
    let json = common::json_document(500);
    let mut jsonl = String::with_capacity(500 * 80);
    for i in 0..500 {
        jsonl.push_str(&format!(
            "{{\"id\":{i},\"name\":\"row-{i}\",\"ok\":true}}\n"
        ));
    }

    let mut group = c.benchmark_group("source_detect_and_format");
    group.sample_size(20);

    group.bench_function("detect_language_matrix", |b| {
        let cases = [
            (Path::new("src/main.rs"), rust.as_str()),
            (Path::new("data/payload.json"), json.as_str()),
            (Path::new("notes/readme.md"), "# Title\n\nBody text"),
            (Path::new("scripts/tool"), "#!/usr/bin/env bash\necho hi"),
        ];
        b.iter(|| {
            let mut acc = 0usize;
            for (path, sample) in cases {
                let lang = detect_language_with_content(black_box(path), black_box(Some(sample)));
                acc = acc.wrapping_add(format!("{lang:?}").len());
            }
            black_box(acc);
        });
    });

    group.throughput(Throughput::Bytes(json.len() as u64));
    group.bench_function("format_json_500", |b| {
        b.iter(|| {
            let res = format_json(black_box(&json)).expect("format json");
            black_box(res.len());
        });
    });

    group.throughput(Throughput::Bytes(jsonl.len() as u64));
    group.bench_function("format_json_lines_500", |b| {
        b.iter(|| {
            let res = format_json_lines(black_box(&jsonl)).expect("format jsonl");
            black_box(res.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_language_and_format);
criterion_main!(benches);
