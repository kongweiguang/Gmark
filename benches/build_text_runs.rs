// @author kongweiguang
//! Real production benchmark for `gmark-ui::text::ime` UTF-8/UTF-16 range conversion
//! and `clamp_ime_range` used on every IME composition update and keystroke.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_ui::text::ime::{clamp_ime_range, utf8_range_to_utf16, utf16_range_to_utf8};
use std::hint::black_box;

fn bench_ime_range_mapping(c: &mut Criterion) {
    let line = "fn render_block(标题: &str) -> Result<usize, &'static str> { let note = \"中文与 emoji 🚀 边界校验\"; Ok(note.len() + 标题.len()) }";
    let mut group = c.benchmark_group("ui_ime_mapping");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(line.len() as u64));

    group.bench_function("utf8_utf16_roundtrip", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for start in (0..line.len()).step_by(7) {
                let end = (start + 13).min(line.len());
                let clamped = clamp_ime_range(black_box(line), start..end);
                let utf16 = utf8_range_to_utf16(black_box(line), &clamped);
                let back = utf16_range_to_utf8(black_box(line), &utf16);
                acc = acc.wrapping_add(back.end - back.start);
            }
            black_box(acc);
        });
    });

    group.finish();
}

criterion_group!(benches, bench_ime_range_mapping);
criterion_main!(benches);
