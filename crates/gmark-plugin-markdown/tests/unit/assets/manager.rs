// @author kongweiguang

use super::*;

fn make_key(name: &str) -> AssetKey {
    AssetKey::new(name, "v1", 10, 10)
}

fn make_value(bytes: usize) -> AssetValue {
    AssetValue::new(vec![0u8; bytes]).unwrap_or_else(|_| AssetValue {
        bytes: Arc::from([]),
        resident_bytes: 0,
        render_image: None,
        pixel_size: None,
        intrinsic_logical_size: None,
        has_transparency: false,
    })
}

#[test]
fn o1_lru_evicts_least_recently_used_and_protects_current_key() {
    let mut manager = RenderAssetManager::with_budget(20);
    let k1 = make_key("a");
    let k2 = make_key("b");
    let k3 = make_key("c");

    let t1 = manager.begin_load(k1.clone());
    assert_eq!(manager.complete(&k1, t1, make_value(10)), Ok(true));
    let t2 = manager.begin_load(k2.clone());
    assert_eq!(manager.complete(&k2, t2, make_value(10)), Ok(true));
    // Touch k1 so k2 becomes the oldest entry.
    manager.touch(&k1);
    let t3 = manager.begin_load(k3.clone());
    assert_eq!(manager.complete(&k3, t3, make_value(10)), Ok(true));

    assert!(manager.entry(&k2).is_none(), "k2 should be evicted first");
    assert!(manager.entry(&k1).is_some());
    assert!(manager.entry(&k3).is_some());
    assert_eq!(manager.resident_bytes(), 20);
}

#[test]
fn reconcile_accounting_repairs_drifted_bytes_and_lru() {
    let mut manager = RenderAssetManager::with_budget(100);
    let k1 = make_key("a");
    let k2 = make_key("b");
    let t1 = manager.begin_load(k1.clone());
    assert_eq!(manager.complete(&k1, t1, make_value(12)), Ok(true));
    let t2 = manager.begin_load(k2.clone());
    assert_eq!(manager.complete(&k2, t2, make_value(18)), Ok(true));

    // Simulate a mid-mutation panic leaving drifted accounting and broken LRU.
    manager.resident_bytes = 9999;
    manager.lru_index.clear();
    manager.lru_head = None;
    manager.lru_tail = None;

    manager.reconcile_accounting();
    assert_eq!(manager.resident_bytes(), 30);
    assert_eq!(manager.lru_index.len(), 2);
    manager.remove(&k1);
    assert_eq!(manager.resident_bytes(), 18);
    manager.remove(&k2);
    assert_eq!(manager.resident_bytes(), 0);
    assert!(manager.lru_head.is_none());
    assert!(manager.lru_tail.is_none());
}

#[test]
fn poison_recovery_reconciles_resident_bytes() {
    let shared = SharedRenderAssetManager::default();
    let k1 = make_key("x");
    let tok = shared.begin_load(k1.clone());
    assert_eq!(shared.complete(&k1, tok, make_value(24)), Ok(true));

    let clone = shared.clone();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Ok(mut guard) = clone.inner.lock() {
            guard.resident_bytes = 123_456;
            panic!("simulate mid-mutation panic");
        }
    }));
    assert_eq!(shared.resident_bytes(), 24);
}
