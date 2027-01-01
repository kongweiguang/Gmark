// @author kongweiguang

use super::*;

fn row_window(line: u64) -> Arc<BoundedLineWindow> {
    Arc::new(BoundedLineWindow {
        content_range: line..line + 1,
        replace_range: line..line + 1,
        text: format!("line-{line}").into(),
        ending: "\n".into(),
        leading_truncated: false,
        trailing_truncated: false,
    })
}

#[test]
fn upward_scroll_does_not_evict_recently_used_low_lines() {
    let mut cache = RowWindowCache::new(3);
    cache.insert(10, row_window(10));
    cache.insert(11, row_window(11));
    cache.insert(12, row_window(12));
    // 向上滚入第 9 行并命中第 10 行，应淘汰最久未用的 11 或 12，而不是刚读入的 9。
    cache.insert(9, row_window(9));
    assert_eq!(cache.len(), 3);
    assert!(cache.get(&9).is_some());
    assert!(cache.get(&10).is_none());
    assert!(cache.get_touch(11).is_some());
    cache.insert(8, row_window(8));
    assert!(cache.get(&11).is_some());
    assert!(cache.get(&12).is_none());
    assert!(cache.get(&8).is_some());
    assert!(cache.get(&9).is_some());
}
