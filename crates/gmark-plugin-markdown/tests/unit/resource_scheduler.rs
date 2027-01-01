// @author kongweiguang

use super::*;

fn target(block: u8, slot: u64) -> ResourceTargetId {
    ResourceTargetId::new([block; 16], slot)
}

fn key(kind: ResourceKind, identity: &str, version: &str) -> ResourceKey {
    ResourceKey::new(kind, identity, version, 64, 64)
}

fn demand(
    key: ResourceKey,
    target: ResourceTargetId,
    row: usize,
    visible_order: Option<u32>,
) -> ResourceDemand {
    ResourceDemand {
        key,
        target,
        access: ResourceAccess::InlineMemory,
        row,
        visible_order,
        retry: false,
    }
}

fn scheduler_with(policy: ResourcePolicy) -> ResourceScheduler {
    let mut scheduler = ResourceScheduler::with_policy(policy);
    assert!(scheduler.activate_scope(ResourceScope::new(1, 1)));
    scheduler.begin_frame();
    scheduler
}

#[test]
fn deduplicates_same_request_and_keeps_reverse_index_targets() {
    let mut scheduler = scheduler_with(ResourcePolicy::default());
    let k = key(ResourceKind::Image, "doc/a.png", "v1");
    let t1 = target(1, 0);
    let t2 = target(2, 0);

    assert_eq!(
        scheduler.bind_demand(demand(k.clone(), t1, 1, Some(1)), 0),
        DemandOutcome::Queued { newly_queued: true }
    );
    assert_eq!(
        scheduler.bind_demand(demand(k.clone(), t2, 2, Some(2)), 0),
        DemandOutcome::Queued {
            newly_queued: false
        }
    );
    assert_eq!(scheduler.queued_len(), 1);
    assert_eq!(scheduler.targets_for_key(&k), vec![t1, t2]);

    let started = scheduler.start_ready(0);
    assert_eq!(started.len(), 1);
    assert_eq!(scheduler.running_len(), 1);
    assert_eq!(
        scheduler.complete(&k, started[0].token, "v1", 128, 5),
        Ok(())
    );
    assert_eq!(
        scheduler.visible_state(&k),
        Some(ResourceVisibleState::Ready { bytes: 128 })
    );
    assert_eq!(
        scheduler.drain_events().last().map(|event| event.kind),
        Some(ResourceEventKind::Completed)
    );

    // When a new target hits the same key, reuse the cache directly without creating a second task.
    let t3 = target(3, 0);
    assert_eq!(
        scheduler.bind_demand(demand(k.clone(), t3, 3, Some(3)), 6),
        DemandOutcome::Cached { bytes: 128 }
    );
    assert_eq!(scheduler.start_ready(6).len(), 0);
}

#[test]
fn prioritizes_visible_rows_and_bounds_queue_and_concurrency() {
    let policy = ResourcePolicy {
        max_concurrent: 1,
        max_queued: 3,
        per_kind_concurrency: [1; ResourceKind::COUNT],
        ..ResourcePolicy::default()
    };
    let mut scheduler = scheduler_with(policy);
    // Occupy the single concurrency slot.
    let running_key = key(ResourceKind::Image, "busy", "v1");
    scheduler.bind_demand(demand(running_key.clone(), target(9, 0), 0, Some(0)), 0);
    let first = scheduler.start_ready(0);
    assert_eq!(first.len(), 1);

    let offscreen = key(ResourceKind::Image, "offscreen", "v1");
    let visible_far = key(ResourceKind::Image, "visible-far", "v1");
    let visible_near = key(ResourceKind::Image, "visible-near", "v1");
    scheduler.bind_demand(demand(offscreen.clone(), target(1, 0), 20, None), 1);
    scheduler.bind_demand(demand(visible_far.clone(), target(2, 0), 10, Some(5)), 1);
    scheduler.bind_demand(demand(visible_near.clone(), target(3, 0), 11, Some(2)), 1);
    // The queue is full; new off-screen requests are rejected and must not evict visible items.
    let extra = key(ResourceKind::Image, "extra", "v1");
    assert_eq!(
        scheduler.bind_demand(demand(extra.clone(), target(4, 0), 30, None), 1),
        DemandOutcome::Blocked {
            reason: "resource queue is full"
        }
    );
    assert!(scheduler.queued_len() <= 3);

    assert_eq!(
        scheduler.complete(&running_key, first[0].token, "v1", 16, 2),
        Ok(())
    );
    let second = scheduler.start_ready(2);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].key, visible_near);
    assert_eq!(
        scheduler.complete(&visible_near, second[0].token, "v1", 16, 3),
        Ok(())
    );
    let third = scheduler.start_ready(3);
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].key, visible_far);
    assert_eq!(
        scheduler.complete(&visible_far, third[0].token, "v1", 16, 4),
        Ok(())
    );
    let fourth = scheduler.start_ready(4);
    assert_eq!(fourth.len(), 1);
    assert_eq!(fourth[0].key, offscreen);
}

#[test]
fn visible_request_replaces_offscreen_queued_item_when_full() {
    let policy = ResourcePolicy {
        max_concurrent: 1,
        max_queued: 1,
        ..ResourcePolicy::default()
    };
    let mut scheduler = scheduler_with(policy);
    let running_key = key(ResourceKind::Image, "busy", "v1");
    scheduler.bind_demand(demand(running_key.clone(), target(9, 0), 0, Some(0)), 0);
    scheduler.start_ready(0);

    let offscreen = key(ResourceKind::Image, "offscreen", "v1");
    let visible = key(ResourceKind::Image, "visible", "v1");
    scheduler.bind_demand(demand(offscreen.clone(), target(1, 0), 20, None), 1);
    assert_eq!(
        scheduler.bind_demand(demand(visible.clone(), target(2, 0), 3, Some(0)), 1),
        DemandOutcome::Queued { newly_queued: true }
    );
    assert!(scheduler.is_queued(&visible));
    assert!(!scheduler.is_queued(&offscreen));
    assert_eq!(
        scheduler
            .drain_events()
            .iter()
            .filter(|event| event.key == offscreen && event.kind == ResourceEventKind::Cancelled)
            .count(),
        1
    );
}

#[test]
fn cancelled_offscreen_request_auto_retries_when_target_becomes_visible() {
    let policy = ResourcePolicy {
        max_concurrent: 1,
        max_queued: 1,
        ..ResourcePolicy::default()
    };
    let mut scheduler = scheduler_with(policy);
    let running = key(ResourceKind::Image, "busy", "v1");
    scheduler.bind_demand(demand(running.clone(), target(9, 0), 0, Some(0)), 0);
    let busy_token = scheduler.start_ready(0)[0].token;

    let offscreen = key(ResourceKind::Image, "offscreen", "v1");
    let replacement = key(ResourceKind::Image, "replacement", "v1");
    let offscreen_target = target(1, 0);
    scheduler.bind_demand(demand(offscreen.clone(), offscreen_target, 20, None), 1);
    scheduler.bind_demand(demand(replacement, target(2, 0), 2, Some(0)), 1);
    assert!(!scheduler.is_queued(&offscreen));
    assert_eq!(scheduler.complete(&running, busy_token, "v1", 8, 1), Ok(()));
    assert_eq!(scheduler.start_ready(1).len(), 1);

    // When an off-screen target re-enters the viewport, a cancellation caused by queue eviction is not a user cancellation and the target should be retried automatically.
    assert_eq!(
        scheduler.bind_demand(demand(offscreen.clone(), offscreen_target, 20, Some(1)), 2),
        DemandOutcome::Queued { newly_queued: true }
    );
    assert!(scheduler.is_queued(&offscreen));
}

#[test]
fn rejects_stale_generation_version_and_scope() {
    let mut scheduler = scheduler_with(ResourcePolicy::default());
    let k = key(ResourceKind::Mermaid, "diagram", "v1");
    scheduler.bind_demand(demand(k.clone(), target(1, 0), 0, Some(0)), 0);
    let started = scheduler.start_ready(0);
    let token = started[0].token;

    assert_eq!(
        scheduler.complete(&k, token, "v2", 10, 1),
        Err(ResourceSchedulerError::StaleVersion {
            expected: "v1".to_owned(),
            actual: "v2".to_owned(),
        })
    );
    assert_eq!(scheduler.complete(&k, token, "v1", 10, 1), Ok(()));

    let k2 = key(ResourceKind::Mermaid, "diagram-2", "v1");
    scheduler.begin_frame();
    scheduler.bind_demand(demand(k2.clone(), target(2, 0), 1, Some(1)), 2);
    let task = scheduler.start_ready(2)[0].clone();
    scheduler.activate_scope(ResourceScope::new(1, 2));
    assert_eq!(
        scheduler.complete(&k2, task.token, "v1", 10, 3),
        Err(ResourceSchedulerError::StaleScope {
            expected: ResourceScope::new(1, 2),
            actual: ResourceScope::new(1, 1),
        })
    );
}

#[test]
fn failure_cancel_timeout_end_placeholders_and_retry_only_target() {
    let policy = ResourcePolicy {
        task_timeout_ms: 10,
        ..ResourcePolicy::default()
    };
    let mut scheduler = scheduler_with(policy);
    let k1 = key(ResourceKind::Math, "formula-1", "v1");
    let k2 = key(ResourceKind::Math, "formula-2", "v1");
    let t1 = target(1, 0);
    let t2 = target(2, 0);

    scheduler.bind_demand(demand(k1.clone(), t1, 0, Some(0)), 0);
    scheduler.bind_demand(demand(k2.clone(), t2, 1, Some(1)), 0);
    let started = scheduler.start_ready(0);
    assert_eq!(started.len(), 2);
    assert_eq!(
        scheduler.fail(&k1, started[0].token, "latex error", 5),
        Ok(())
    );
    let failed_event = scheduler
        .drain_events()
        .into_iter()
        .find(|event| event.kind == ResourceEventKind::Failed)
        .expect("failure event");
    assert_eq!(failed_event.targets, vec![t1]);
    assert_eq!(
        scheduler.visible_state(&k1),
        Some(ResourceVisibleState::Failed {
            error: "latex error".to_owned()
        })
    );

    // Timeout ends the other occupant and releases the concurrency slot.
    assert_eq!(scheduler.expire_timeouts(10), 1);
    let timed_out = scheduler
        .drain_events()
        .into_iter()
        .find(|event| event.kind == ResourceEventKind::TimedOut)
        .expect("timeout event");
    assert_eq!(timed_out.targets, vec![t2]);
    assert_eq!(scheduler.running_len(), 0);

    // Retry only affects t1's key; k2 stays timed-out-failed and is not re-queued along with it.
    assert!(scheduler.retry_target(t1, 11));
    assert!(scheduler.is_queued(&k1));
    assert!(!scheduler.is_queued(&k2));
    assert_eq!(
        scheduler.bind_demand(demand(k2.clone(), t2, 1, Some(1)), 11),
        DemandOutcome::Failed {
            error: "resource task timed out".to_owned()
        }
    );

    let retried = scheduler.start_ready(11);
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].key, k1);
    assert!(scheduler.cancel_key(&k1, 12));
    assert_eq!(scheduler.running_len(), 0);
    assert_eq!(
        scheduler.complete(&k1, retried[0].token, "v1", 12, 13),
        Err(ResourceSchedulerError::NotLoading)
    );
}

#[test]
fn enforces_cache_budget_lru_and_releases_offscreen_payloads() {
    let policy = ResourcePolicy {
        max_concurrent: 4,
        max_queued: 16,
        max_entries: 8,
        cache_budget_bytes: 100,
        offscreen_cache_budget_bytes: 50,
        ..ResourcePolicy::default()
    };
    let setup = |scheduler: &mut ResourceScheduler| {
        let a = key(ResourceKind::Image, "a", "v1");
        let b = key(ResourceKind::Image, "b", "v1");
        scheduler.bind_demand(demand(a.clone(), target(1, 0), 0, Some(0)), 0);
        scheduler.bind_demand(demand(b.clone(), target(2, 0), 1, Some(1)), 0);
        let started = scheduler.start_ready(0);
        assert_eq!(started.len(), 2);
        assert_eq!(
            scheduler.complete(&a, started[0].token, "v1", 60, 1),
            Ok(())
        );
        // Touch a so it is newer than b, then completing b evicts the older a.
        scheduler.bind_demand(demand(a.clone(), target(1, 0), 0, Some(0)), 2);
        assert_eq!(
            scheduler.complete(&b, started[1].token, "v1", 60, 3),
            Ok(())
        );
        let evicted = scheduler
            .drain_events()
            .into_iter()
            .filter(|event| event.kind == ResourceEventKind::Evicted)
            .collect::<Vec<_>>();
        assert!(evicted.iter().any(|event| event.key == a));
        assert!(scheduler.resident_bytes() <= 100);
        assert!(scheduler.visible_state(&b).is_some());
        (a, b)
    };
    let mut scheduler = scheduler_with(policy.clone());
    let (a, b) = setup(&mut scheduler);
    assert!(scheduler.visible_state(&a).is_none());

    // Off-screen budget: after both targets leave the viewport, release the no-longer-bound cache and notify the eviction event.
    scheduler.begin_frame();
    scheduler.finish_frame(4);
    assert!(scheduler.release_offscreen(5) >= 1);
    assert!(scheduler.visible_state(&b).is_none());
    assert_eq!(scheduler.resident_bytes(), 0);

    // While visible-target bindings exist, the off-screen release must not evict visible keys.
    scheduler.begin_frame();
    scheduler.bind_demand(demand(b.clone(), target(2, 0), 1, Some(1)), 6);
    let started = scheduler.start_ready(6);
    assert_eq!(started.len(), 1);
    assert_eq!(
        scheduler.complete(&b, started[0].token, "v1", 80, 7),
        Ok(())
    );
    assert_eq!(scheduler.release_offscreen(8), 0);
    assert!(scheduler.visible_state(&b).is_some());
}

#[test]
fn external_payload_eviction_rebinds_without_stale_target_event() {
    let mut scheduler = scheduler_with(ResourcePolicy::default());
    let k = key(ResourceKind::Image, "hero", "v1");
    let t = target(1, 0);
    scheduler.bind_demand(demand(k.clone(), t, 0, Some(0)), 0);
    let started = scheduler.start_ready(0);
    assert_eq!(
        scheduler.complete(&k, started[0].token, "v1", 32, 1),
        Ok(())
    );
    scheduler.drain_events();

    // The shared manager may evict the payload under other-window/budget pressure; after the scheduling ledger silently revokes,
    // re-binding in the same frame should re-queue instead of reusing a nonexistent Ready cache.
    assert!(scheduler.invalidate_cached_key(&k));
    assert!(scheduler.drain_events().is_empty());
    assert_eq!(
        scheduler.bind_demand(demand(k.clone(), t, 0, Some(0)), 2),
        DemandOutcome::Queued { newly_queued: true }
    );
    assert_eq!(scheduler.start_ready(2).len(), 1);
}

#[test]
fn finish_frame_removes_offscreen_targets_and_cancels_orphan_tasks() {
    let mut scheduler = scheduler_with(ResourcePolicy::default());
    let k = key(ResourceKind::Image, "a", "v1");
    let t1 = target(1, 0);
    let t2 = target(2, 0);
    scheduler.bind_demand(demand(k.clone(), t1, 0, Some(0)), 0);
    scheduler.bind_demand(demand(k.clone(), t2, 1, Some(1)), 0);
    let started = scheduler.start_ready(0);
    assert_eq!(started.len(), 1);

    scheduler.begin_frame();
    scheduler.bind_demand(demand(k.clone(), t1, 0, Some(0)), 1);
    let removed = scheduler.finish_frame(1);
    assert_eq!(removed, vec![t2]);
    assert_eq!(scheduler.targets_for_key(&k), vec![t1]);
    assert_eq!(scheduler.running_len(), 1);

    scheduler.begin_frame();
    let removed = scheduler.finish_frame(2);
    assert_eq!(removed, vec![t1]);
    assert_eq!(scheduler.running_len(), 0);
    assert!(
        scheduler
            .drain_events()
            .iter()
            .any(|event| { event.key == k && event.kind == ResourceEventKind::Cancelled })
    );
}

#[test]
fn retargeting_target_cancels_orphan_key_and_reuses_cached_old_key() {
    let mut scheduler = scheduler_with(ResourcePolicy::default());
    let old = key(ResourceKind::Image, "old", "v1");
    let new = key(ResourceKind::Image, "new", "v1");
    let t = target(1, 0);
    scheduler.bind_demand(demand(old.clone(), t, 0, Some(0)), 0);
    let started = scheduler.start_ready(0)[0].token;
    scheduler.begin_frame();
    scheduler.bind_demand(demand(new.clone(), t, 0, Some(0)), 1);
    assert!(scheduler.targets_for_key(&old).is_empty());
    assert_eq!(scheduler.target_key(t), Some(&new));
    assert_eq!(
        scheduler.complete(&old, started, "v1", 12, 2),
        Err(ResourceSchedulerError::NotLoading)
    );
}

#[test]
fn preserves_access_policy_for_local_remote_and_inline_resources() {
    let mut scheduler = scheduler_with(ResourcePolicy::default());
    let remote = key(ResourceKind::Image, "https://example.com/a.png", "v1");
    let local = key(ResourceKind::Svg, "assets/a.svg", "v1");
    let inline = key(ResourceKind::CodeHighlight, "code-1", "v1");
    assert_eq!(
        scheduler.bind_demand(
            ResourceDemand {
                key: remote.clone(),
                target: target(1, 0),
                access: ResourceAccess::RemoteUrl,
                row: 0,
                visible_order: Some(0),
                retry: false,
            },
            0
        ),
        DemandOutcome::Blocked {
            reason: "remote resource access is disabled"
        }
    );
    assert!(scheduler.target_key(target(1, 0)).is_none());
    assert_eq!(
        scheduler.bind_demand(
            ResourceDemand {
                key: local.clone(),
                target: target(2, 0),
                access: ResourceAccess::LocalFile,
                row: 1,
                visible_order: Some(1),
                retry: false,
            },
            0
        ),
        DemandOutcome::Queued { newly_queued: true }
    );
    assert_eq!(
        scheduler.bind_demand(
            ResourceDemand {
                key: inline.clone(),
                target: target(3, 0),
                access: ResourceAccess::InlineMemory,
                row: 2,
                visible_order: Some(2),
                retry: false,
            },
            0
        ),
        DemandOutcome::Queued { newly_queued: true }
    );

    let mut denied = scheduler_with(ResourcePolicy {
        allow_local_file: false,
        ..ResourcePolicy::default()
    });
    assert_eq!(
        denied.bind_demand(
            ResourceDemand {
                key: local,
                target: target(4, 0),
                access: ResourceAccess::LocalFile,
                row: 0,
                visible_order: Some(0),
                retry: false,
            },
            0
        ),
        DemandOutcome::Blocked {
            reason: "local file access is disabled"
        }
    );
}

#[test]
fn enforces_per_kind_concurrency_independently() {
    let policy = ResourcePolicy {
        max_concurrent: 4,
        max_queued: 16,
        per_kind_concurrency: [1, 1, 1, 1, 1],
        ..ResourcePolicy::default()
    };
    let mut scheduler = scheduler_with(policy);
    let image_one = key(ResourceKind::Image, "img-1", "v1");
    let image_two = key(ResourceKind::Image, "img-2", "v1");
    let svg = key(ResourceKind::Svg, "svg", "v1");
    scheduler.bind_demand(demand(image_one.clone(), target(1, 0), 0, Some(0)), 0);
    scheduler.bind_demand(demand(image_two.clone(), target(2, 0), 1, Some(1)), 0);
    scheduler.bind_demand(demand(svg.clone(), target(3, 0), 2, Some(2)), 0);
    let started = scheduler.start_ready(0);
    assert_eq!(started.len(), 2);
    assert!(started.iter().any(|task| task.key == image_one));
    assert!(started.iter().any(|task| task.key == svg));
    assert!(scheduler.is_queued(&image_two));
    assert_eq!(scheduler.running_for_kind(ResourceKind::Image), 1);
    assert_eq!(scheduler.running_for_kind(ResourceKind::Svg), 1);
}
