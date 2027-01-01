// @author kongweiguang
//! Real production benchmark for `gmark-document::SourceDocument` edit transactions,
//! undo/redo, and source-format snapshot reads.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_document::{ResidentTransaction, SourceDocument, TextEdit};
use std::hint::black_box;

fn bench_source_document_edits(c: &mut Criterion) {
    let initial = common::markdown_document(256 * 1024);
    let mut group = c.benchmark_group("resident_document_256kb");
    group.sample_size(20);
    group.throughput(Throughput::Bytes(initial.len() as u64));

    group.bench_function("open_and_snapshot", |b| {
        b.iter(|| {
            let doc = SourceDocument::new(black_box(initial.as_str()));
            black_box(doc.snapshot().len());
        });
    });

    group.throughput(Throughput::Elements(100));
    group.bench_function("apply_100_edits_and_undo", |b| {
        b.iter(|| {
            let mut doc = SourceDocument::new(initial.as_str());
            for i in 0..100usize {
                let rev = doc.revision();
                let raw_pos = (i * 17) % 1024;
                let mut pos = raw_pos.min(initial.len());
                while pos > 0 && !initial.is_char_boundary(pos) {
                    pos -= 1;
                }
                let tx = ResidentTransaction::new(rev, vec![TextEdit::new(pos..pos, "x")]);
                doc.apply_transaction(tx).expect("apply edit");
            }
            for _ in 0..100 {
                let _ = doc.undo();
            }
            black_box(doc.snapshot().len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_source_document_edits);
criterion_main!(benches);
