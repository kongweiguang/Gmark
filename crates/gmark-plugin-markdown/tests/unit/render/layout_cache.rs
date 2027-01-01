// @author kongweiguang

use super::*;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

fn key(block_id: BlockLayoutId) -> LayoutKey {
    LayoutKey::new(
        block_id,
        11,
        640.0,
        0xabc,
        16.0,
        26.0,
        1.0,
        LayoutView::Live,
        7,
    )
}

fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn cache_key_covers_content_width_font_size_scale_view_and_resource() {
    let base = key(1);
    let variants = [
        LayoutKey {
            content_version: 12,
            ..base
        },
        LayoutKey {
            width_bits: 650.0_f32.to_bits(),
            ..base
        },
        LayoutKey {
            font_metrics: 0xdef,
            ..base
        },
        LayoutKey {
            font_size_bits: 18.0_f32.to_bits(),
            ..base
        },
        LayoutKey {
            line_height_bits: 30.0_f32.to_bits(),
            ..base
        },
        LayoutKey {
            scale_bits: 1.5_f32.to_bits(),
            ..base
        },
        LayoutKey {
            view: LayoutView::Preview,
            ..base
        },
        LayoutKey {
            resource_version: 8,
            ..base
        },
    ];
    for variant in variants {
        assert_ne!(variant, base, "每个排版维度都必须进入缓存键");
    }
}

#[test]
fn geometry_generation_marks_stale_and_prunes_in_batches_without_deleting_new_entries() {
    let mut cache: LayoutCache<String> = LayoutCache::default();
    let a = key(1);
    let b = key(2);
    cache.store_layout(a, 1, Arc::new("a".into()), 10);
    cache.store_layout(b, 1, Arc::new("b".into()), 10);
    let stale = cache.advance_generation();
    assert_eq!(stale, vec![1, 2]);
    assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Miss));
    // After the same block relayouts in a new generation, batch cleanup of old generations must not delete the new entries.
    cache.store_layout(a, 2, Arc::new("a2".into()), 10);
    assert_eq!(cache.prune_stale_blocks(stale), 1);
    assert!(matches!(cache.lookup(&a, 2), LayoutLookup::Hit { .. }));
    assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Miss));
    assert_eq!(cache.len(), 1);
}

#[test]
fn text_change_relayouts_only_target_block() {
    let mut cache: LayoutCache<String> = LayoutCache::default();
    let a = key(1);
    let b = key(2);
    cache.store_layout(a, 1, Arc::new("a".into()), 10);
    cache.store_layout(b, 1, Arc::new("b".into()), 10);
    cache.reset_stats();

    let next_a = LayoutKey {
        content_version: 12,
        ..a
    };
    assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Hit { .. }));
    cache.invalidate_block(a.block_id);
    assert!(matches!(cache.lookup(&next_a, 1), LayoutLookup::Miss));
    let value = match cache.lookup(&b, 1) {
        LayoutLookup::Hit { value, .. } => value,
        LayoutLookup::Miss => panic!("无关块不应失效"),
    };
    cache.store_layout(next_a, 1, value, 10);
    let stats = cache.stats();
    assert_eq!(stats.layout_computations, 1);
    assert_eq!(stats.invalidations, 1);
    assert_eq!(stats.cache_hits, 2);
}

#[test]
fn same_block_keeps_width_and_view_variants_until_invalidated_as_group() {
    let mut cache: LayoutCache<u32> = LayoutCache::default();
    let live = key(1);
    let preview = LayoutKey {
        view: LayoutView::Preview,
        ..live
    };
    let narrow = LayoutKey {
        width_bits: 480.0_f32.to_bits(),
        ..live
    };
    cache.store_layout(live, 1, Arc::new(1), 8);
    cache.store_layout(preview, 1, Arc::new(2), 8);
    cache.store_layout(narrow, 1, Arc::new(3), 8);
    assert!(matches!(cache.lookup(&live, 1), LayoutLookup::Hit { .. }));
    assert!(matches!(
        cache.lookup(&preview, 1),
        LayoutLookup::Hit { .. }
    ));
    assert!(matches!(cache.lookup(&narrow, 1), LayoutLookup::Hit { .. }));
    assert!(cache.invalidate_block(1));
    assert!(matches!(cache.lookup(&live, 1), LayoutLookup::Miss));
    assert!(matches!(cache.lookup(&preview, 1), LayoutLookup::Miss));
    assert!(matches!(cache.lookup(&narrow, 1), LayoutLookup::Miss));
}

#[test]
fn paint_only_change_refreshes_without_relayout() {
    let mut cache: LayoutCache<String> = LayoutCache::default();
    let k = key(1);
    cache.store_layout(k, 10, Arc::new("geometry".into()), 32);
    cache.reset_stats();

    match cache.lookup(&k, 11) {
        LayoutLookup::Hit {
            value,
            paint_changed,
        } => {
            assert!(paint_changed, "纯配色变化应只触发绘制刷新");
            cache.store_paint_refresh(k, 11, value, 32);
        }
        LayoutLookup::Miss => panic!("颜色变化不应使几何键失效"),
    }
    assert!(matches!(
        cache.lookup(&k, 11),
        LayoutLookup::Hit {
            paint_changed: false,
            ..
        }
    ));
    let stats = cache.stats();
    assert_eq!(stats.layout_computations, 0);
    assert_eq!(stats.paint_refreshes, 1);
}

#[test]
fn budget_evicts_least_recently_used_entries_and_bytes() {
    let mut cache: LayoutCache<u32> = LayoutCache::new(LayoutCacheBudget {
        max_entries: 2,
        max_bytes: 64,
    });
    let a = key(1);
    let b = key(2);
    let c = key(3);
    cache.store_layout(a, 1, Arc::new(1), 16);
    cache.store_layout(b, 1, Arc::new(2), 16);
    assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Hit { .. }));
    cache.store_layout(c, 1, Arc::new(3), 16);
    assert_eq!(cache.len(), 2);
    assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Hit { .. }));
    assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Miss));
    assert!(matches!(cache.lookup(&c, 1), LayoutLookup::Hit { .. }));
    assert!(cache.total_bytes() <= 64);
    assert_eq!(cache.stats().evictions, 1);

    let oversized = key(4);
    cache.store_layout(oversized, 1, Arc::new(4), 128);
    assert!(matches!(cache.lookup(&oversized, 1), LayoutLookup::Miss));
    assert!(cache.total_bytes() <= 64);
    cache.set_budget(LayoutCacheBudget {
        max_entries: 1,
        max_bytes: 64,
    });
    assert!(cache.len() <= 1);
}

#[test]
fn mutation_invalidates_only_overlapping_source_ranges() {
    let mut cache: LayoutCache<u32> = LayoutCache::default();
    let a = key(1);
    let b = key(2);
    let c = key(3);
    cache.store_layout(a, 1, Arc::new(1), 8);
    cache.store_layout(b, 1, Arc::new(2), 8);
    cache.store_layout(c, 1, Arc::new(3), 8);
    let ranges = [(1, 0..10), (2, 12..22), (3, 24..34)];
    let edits = [SourceEditSpan::new(5..7, 1)];
    let invalidated = cache.invalidate_for_mutation(&edits, &ranges);
    assert_eq!(invalidated, vec![1]);
    assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Hit { .. }));
    assert!(matches!(cache.lookup(&c, 1), LayoutLookup::Hit { .. }));
    assert_eq!(cache.stats().mutation_invalidations, 1);

    let insertion = [SourceEditSpan::new(22..22, 1)];
    let invalidated = cache.invalidate_for_mutation(&insertion, &ranges);
    assert_eq!(invalidated, vec![2]);
}

#[test]
fn resource_change_invalidates_only_referrers() {
    let mut cache: LayoutCache<u32> = LayoutCache::default();
    let a = key(1);
    let b = key(2);
    cache.store_layout(a, 1, Arc::new(1), 8);
    cache.store_layout(b, 1, Arc::new(2), 8);
    cache.register_resource_refs(1, [100]);
    cache.register_resource_refs(2, [200]);

    assert!(cache.invalidate_resource(999).is_empty());
    assert_eq!(cache.invalidate_resource(100), vec![1]);
    assert!(matches!(cache.lookup(&b, 1), LayoutLookup::Hit { .. }));
    assert!(matches!(cache.lookup(&a, 1), LayoutLookup::Miss));
    assert_eq!(cache.stats().resource_invalidations, 1);
}

#[test]
fn width_change_plans_viewport_first_and_defers_offscreen_in_batches() {
    let ordered = [1, 2, 3, 4, 5, 6];
    let viewport = [2, 3];
    let plan = plan_global_layout_refresh(9, &ordered, &viewport, Some(5));
    assert_eq!(plan.generation, 9);
    assert_eq!(plan.immediate, vec![2, 3, 5]);
    assert_eq!(plan.deferred, vec![1, 4, 6]);

    let mut queue = DeferredLayoutQueue::new();
    assert_eq!(queue.install(&plan), 0);
    assert_eq!(queue.generation(), 9);
    assert_eq!(queue.take_batch(2), vec![1, 4]);
    assert_eq!(queue.take_batch(2), vec![6]);
    assert!(queue.take_batch(2).is_empty());

    let next = plan_global_layout_refresh(10, &ordered, &[1], None);
    queue.install(&next);
    assert!(queue.contains(2));
    assert!(!queue.contains(1));
    let dropped = queue.install(&LayoutRefreshPlan {
        generation: 11,
        immediate: vec![1],
        deferred: vec![],
    });
    assert_eq!(dropped, 5);
    assert!(queue.is_empty());
    assert_eq!(queue.generation(), 11);
}

#[test]
fn hard_line_run_slices_match_shape_text_newline_handling() {
    let lines = slice_run_pieces_by_hard_line("ab\ncd\nef", &[3, 5]);
    assert_eq!(lines, vec![vec![(0, 2)], vec![(1, 2)], vec![(1, 2)]]);

    let crossing = slice_run_pieces_by_hard_line("ab\ncd", &[3, 2]);
    assert_eq!(crossing, vec![vec![(0, 2)], vec![(1, 2)]]);

    let split_inside_line = slice_run_pieces_by_hard_line("abcd", &[1, 2, 1]);
    assert_eq!(split_inside_line, vec![vec![(0, 1), (1, 2), (2, 1)]]);

    let empty = slice_run_pieces_by_hard_line("", &[]);
    assert_eq!(empty, vec![Vec::new()]);
}

#[test]
fn frame_inputs_ignore_equivalent_zero_and_preserve_geometry_changes() {
    let base = LayoutFrameInputs::new(
        700.0,
        hash_text("Inter:16"),
        16.0,
        1.25,
        LayoutView::Live,
        3,
    );
    let same = LayoutFrameInputs {
        width: 700.0,
        ..base
    };
    assert!(base.geometry_matches(&same));
    let zero = LayoutFrameInputs::new(0.0, 0, 16.0, 1.0, LayoutView::Live, 0);
    let negative_zero = LayoutFrameInputs::new(-0.0, 0, 16.0, 1.0, LayoutView::Live, 0);
    assert!(zero.geometry_matches(&negative_zero));
    let mut color_only = base;
    color_only.geometry_tokens = 3;
    color_only.font_metrics = base.font_metrics;
    assert!(base.geometry_matches(&color_only));
    let width_scaled = LayoutFrameInputs {
        width: 701.0,
        ..base
    };
    assert!(!base.geometry_matches(&width_scaled));
    let view_changed = LayoutFrameInputs {
        view: LayoutView::Preview,
        ..base
    };
    assert!(!base.geometry_matches(&view_changed));
}
