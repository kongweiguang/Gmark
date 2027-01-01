// @author kongweiguang

use super::{DiskPageCache, LinePage};
use std::sync::{Arc, OnceLock};

fn page(first_line: u64) -> Arc<LinePage> {
    Arc::new(LinePage {
        first_line,
        first_offset: first_line,
        line_count: 1,
        encoded_lengths: vec![1],
        decoded_ends: OnceLock::new(),
    })
}

#[test]
fn disk_page_lru_refreshes_recency_on_hit() {
    let mut cache = DiskPageCache::with_capacity(2);
    cache.insert(1, page(1));
    cache.insert(2, page(2));

    assert_eq!(cache.get(1).map(|page| page.first_line), Some(1));
    cache.insert(3, page(3));

    assert!(cache.get(2).is_none());
    assert_eq!(cache.get(1).map(|page| page.first_line), Some(1));
    assert_eq!(cache.get(3).map(|page| page.first_line), Some(3));
    assert_eq!(cache.len(), 2);
}

#[test]
fn line_for_offset_uses_first_offsets_and_matches_newline_count_across_pages() {
    use std::hash::{Hash, Hasher};

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("multi-page.txt");
    let cache = dir.path().join("cache");
    // 10,000 lines spans 3 LinePages (LINES_PER_PAGE = 4,096).
    let mut content = String::new();
    for line in 0..10_000 {
        content.push_str(&format!("line-{line:05}\n"));
    }
    std::fs::write(&path, &content).expect("write multi-page");

    let source = crate::FileSource::open(&path).expect("open source");
    let index = crate::LineIndex::build_cached(&source, &cache).expect("build cached");
    assert!(index.storage_stats().page_count >= 3);

    // Spot-check page boundaries, mid-page offsets, newline boundaries, and EOF.
    let stride = b"line-00000\n".len() as u64;
    for line in [0u64, 1, 4095, 4096, 4097, 8191, 8192, 9999] {
        let start = line * stride;
        assert_eq!(index.line_for_offset(start), Some(line));
        assert_eq!(index.line_for_offset(start + stride - 1), Some(line));
    }
    assert_eq!(index.line_for_offset(content.len() as u64), Some(10_000));

    // Verify PieceDocument::line_for_offset agrees across Base + Add pieces.
    let mut piece_doc = crate::PieceDocument::open(source, index).expect("open piece");
    piece_doc.replace_text(0..0, "X\nY\n").expect("insert");
    assert_eq!(piece_doc.line_for_offset(0), Some(0));
    assert_eq!(piece_doc.line_for_offset(2), Some(1));
    assert_eq!(piece_doc.line_for_offset(4), Some(2));
    assert_eq!(piece_doc.line_for_offset(4 + 4096 * stride), Some(4098));

    // StableHasher must be deterministic across calls.
    let mut h1 = super::StableHasher::default();
    let mut h2 = super::StableHasher::default();
    "gmark-stable-key".hash(&mut h1);
    "gmark-stable-key".hash(&mut h2);
    assert_eq!(h1.finish(), h2.finish());
    assert_eq!(h1.finish(), {
        let mut h3 = super::StableHasher::default();
        "gmark-stable-key".hash(&mut h3);
        h3.finish()
    });
}
