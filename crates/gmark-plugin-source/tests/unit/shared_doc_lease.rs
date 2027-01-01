// @author kongweiguang

use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::*;

#[test]
fn release_replaced_lease_is_atomic_with_concurrent_bare_lease_drop() {
    // 反复竞态：一方持有 SharedSourceDocument 调用 release_replaced_lease，
    // 另一方模拟跨 crate 持有裸 DocumentLease 并发 drop；任何一轮都必须保留恰好 1 份存活租约，
    // 绝不能双双归零提前触发 last_lease_callback（BUG-012）。
    for _ in 0..64 {
        let (mut doc, _) =
            SharedSourceDocument::new_untitled(FormatId::PLAIN_TEXT, "hello\n").expect("untitled");
        let handle = doc.handle();
        let last_lease_fires = Arc::new(AtomicUsize::new(0));
        let fires_cb = Arc::clone(&last_lease_fires);
        handle
            .register_last_lease_callback(Arc::new(move || {
                fires_cb.fetch_add(1, Ordering::SeqCst);
            }))
            .expect("register last lease callback");
        let bare_lease = handle.lease();
        assert_eq!(handle.lease_count(), 2);

        let barrier = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let t1 = thread::spawn(move || {
            b1.wait();
            drop(bare_lease);
        });
        barrier.wait();
        let released_by_doc = doc.release_replaced_lease();
        t1.join().expect("join bare lease dropper");

        // 无论谁先胜出，另一方都必须保留最后一份租约，回调次数严格为 0。
        assert_eq!(last_lease_fires.load(Ordering::SeqCst), 0);
        assert_eq!(handle.lease_count(), 1);
        assert_eq!(doc.owns_lease(), !released_by_doc);

        // 对唯一所有者再次调用 release_replaced_lease 必须拒绝释放并保留所有权。
        if doc.owns_lease() {
            assert!(!doc.release_replaced_lease());
            assert!(doc.owns_lease());
            assert_eq!(handle.lease_count(), 1);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 0);
            drop(doc);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 1);
        } else {
            drop(doc);
            assert_eq!(last_lease_fires.load(Ordering::SeqCst), 0);
        }
    }
}
