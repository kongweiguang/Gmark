// @author kongweiguang
//! Real production macro-benchmark for `gmark-paged-document::DelimitedIndex` and
//! `gmark-plugin-structured::tabular::TabularModel` CSV 20k-row indexing, filtering, and sorting.

mod common;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gmark_paged_document::{
    DelimitedFilterOptions, DelimitedIndex, DelimitedIndexOptions, SearchCancellation,
};
use gmark_plugin_structured::tabular::{SortDirection, TabularModel};
use std::hint::black_box;
use std::sync::Arc;

fn bench_csv_20k_indexing_filter_sort(c: &mut Criterion) {
    let csv = common::csv_document(20_000, 8);
    let csv_arc: Arc<[u8]> = Arc::from(csv.as_bytes());
    let csv_len = csv.len() as u64;
    let options = DelimitedIndexOptions {
        delimiter: b',',
        has_headers: true,
        ..DelimitedIndexOptions::default()
    };
    let cancel = SearchCancellation::default();

    let mut group = c.benchmark_group("csv_20k");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(csv_len));

    group.bench_function("delimited_index_build_snapshot", |b| {
        b.iter(|| {
            let idx =
                DelimitedIndex::build_snapshot_cancellable(Arc::clone(&csv_arc), options, &cancel)
                    .expect("build CSV index");
            black_box(idx.record_count());
        });
    });

    let index = DelimitedIndex::build_snapshot_cancellable(Arc::clone(&csv_arc), options, &cancel)
        .expect("build CSV index");
    group.throughput(Throughput::Elements(20_000));
    group.bench_function("delimited_filter_column", |b| {
        let filter = DelimitedFilterOptions {
            column: Some(1),
            case_sensitive: false,
            result_limit: 50_000,
        };
        b.iter(|| {
            let hits = index
                .filter_record_indices(black_box("group-7"), filter, &cancel)
                .expect("filter CSV rows");
            black_box(hits.len());
        });
    });

    let mut model = TabularModel::new(b',');
    model
        .rebuild_from_bytes(Arc::clone(&csv_arc))
        .expect("rebuild tabular model");
    group.bench_function("tabular_sort_numeric_col0_20k", |b| {
        b.iter(|| {
            model.set_sort(0, SortDirection::Ascending);
            black_box(model.visible_row_count());
            model.restore_sort(None);
        });
    });

    group.bench_function("tabular_sort_text_col1_20k", |b| {
        b.iter(|| {
            model.set_sort(1, SortDirection::Descending);
            black_box(model.visible_row_count());
            model.restore_sort(None);
        });
    });

    group.finish();
}

criterion_group!(benches, bench_csv_20k_indexing_filter_sort);
criterion_main!(benches);
