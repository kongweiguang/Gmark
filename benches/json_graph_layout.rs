// @author kongweiguang
//! Real production benchmark for `gmark_plugin_structured::json_graph_model` JSON parsing (`JsonGraphProvider`)
//! and `gmark-plugin-structured::json_graph::layout::graph_layout`.

mod common;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use gmark_document_core::DocumentRevision;
use gmark_plugin_structured::json_graph::layout as model;
use gmark_plugin_structured::json_graph_model::{
    CancellationSignal, DEFAULT_JSON_GRAPH_ITEM_LIMIT, DocumentSnapshot, JsonGraphEdge,
    JsonGraphEdgeKind, JsonGraphItemId, JsonGraphNode, JsonGraphProjection, JsonGraphProvider,
    JsonGraphRequest, JsonValueKind, SnapshotError, SourceLocator,
};
use std::collections::{HashMap, HashSet};
use std::hint::black_box;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone)]
struct BytesSnapshot(Arc<[u8]>);

impl DocumentSnapshot for BytesSnapshot {
    fn revision(&self) -> DocumentRevision {
        DocumentRevision(1)
    }

    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, SnapshotError> {
        let start = range.start as usize;
        let end = range.end as usize;
        self.0
            .get(start..end)
            .map(|slice| slice.to_vec())
            .ok_or_else(|| SnapshotError::InvalidRange {
                start: range.start,
                end: range.end,
                len: self.0.len() as u64,
            })
    }
}

struct NeverCancel;

impl CancellationSignal for NeverCancel {
    fn is_cancelled(&self) -> bool {
        false
    }
}

fn fixture(node_count: usize, wide: bool) -> JsonGraphProjection {
    let nodes = (0..node_count)
        .map(|index| JsonGraphNode {
            id: JsonGraphItemId::new(format!("node-{index}")),
            json_path: Arc::from(format!("$/node#{index}")),
            source: SourceLocator::new(index as u64..index as u64 + 1),
            kind: JsonValueKind::Object,
            label: Arc::from(format!("node-{index}")),
            fields: Arc::from([]),
            child_count: if wide {
                usize::from(index == 0) * node_count.saturating_sub(1)
            } else {
                usize::from(index + 1 < node_count)
            },
        })
        .collect::<Vec<_>>();
    let edges = (1..node_count)
        .map(|index| {
            let parent = if wide { 0 } else { index - 1 };
            JsonGraphEdge {
                id: JsonGraphItemId::new(format!("edge-{index}")),
                from: nodes[parent].id.clone(),
                to: nodes[index].id.clone(),
                parent_port: JsonGraphItemId::new(format!("port-{index}")),
                source: SourceLocator::new(index as u64..index as u64 + 1),
                kind: JsonGraphEdgeKind::ObjectMember,
                label: Arc::from(format!("child-{index}")),
            }
        })
        .collect::<Vec<_>>();
    JsonGraphProjection {
        nodes: nodes.into(),
        edges: edges.into(),
        truncated: node_count >= DEFAULT_JSON_GRAPH_ITEM_LIMIT,
    }
}

fn json_graph_layout(c: &mut Criterion) {
    let collapsed = HashSet::<Arc<str>>::new();
    let mut group = c.benchmark_group("json_graph");
    group.sample_size(10);

    // Real JSON parse via JsonGraphProvider (both within limit and over limit to capture EOF scan cost).
    for (label, count) in [("parse_500", 500), ("parse_10000_truncated", 10_000)] {
        let json = common::json_document(count);
        let len = json.len() as u64;
        let snapshot: Arc<dyn DocumentSnapshot> =
            Arc::new(BytesSnapshot(Arc::from(json.as_bytes())));
        let request = JsonGraphRequest {
            document_epoch: 1,
            revision: 1,
            generation: 1,
            root: None,
            item_limit: DEFAULT_JSON_GRAPH_ITEM_LIMIT,
        };
        let cancel = NeverCancel;
        let provider = JsonGraphProvider;
        group.throughput(Throughput::Bytes(len));
        group.bench_function(label, |bench| {
            bench.iter(|| {
                let snapshot_out = provider
                    .build(black_box(snapshot.as_ref()), &request, &cancel)
                    .expect("build json graph projection");
                black_box(snapshot_out.projection().nodes.len());
            });
        });
    }

    for count in [100, 500, 1_500] {
        let graph = fixture(count, false);
        group.throughput(Throughput::Elements(count as u64));
        group.bench_with_input(
            BenchmarkId::new("layout_deep", count),
            &count,
            |bench, _| {
                bench.iter(|| {
                    black_box(model::graph_layout(
                        black_box(&graph),
                        black_box(&collapsed),
                        black_box(&HashMap::new()),
                    ));
                });
            },
        );
    }
    let wide = fixture(1_500, true);
    let mut row_limits = HashMap::new();
    row_limits.insert(wide.nodes[0].id.clone(), 1_500);
    group.throughput(Throughput::Elements(1_500));
    group.bench_function("layout_wide_fanout_1500", |bench| {
        bench.iter(|| {
            black_box(model::graph_layout(
                black_box(&wide),
                black_box(&collapsed),
                black_box(&row_limits),
            ));
        });
    });
    group.finish();
}

criterion_group!(benches, json_graph_layout);
criterion_main!(benches);
