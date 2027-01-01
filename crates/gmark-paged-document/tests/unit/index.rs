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

#[test]
fn decode_varint_rejects_overflow_bits_in_final_byte() {
    let mut cursor = 0;
    let valid_max = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
    assert_eq!(
        super::decode_varint(&valid_max, &mut cursor),
        Some(u64::MAX)
    );
    assert_eq!(cursor, valid_max.len());

    let mut overflow_cursor = 0;
    let overflow = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02];
    assert_eq!(super::decode_varint(&overflow, &mut overflow_cursor), None);
}

#[test]
fn parse_sidecar_rejects_short_file_and_invalid_flag_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source_path = dir.path().join("source.txt");
    let sidecar_path = dir.path().join("cache.gmark-lines-v6");
    std::fs::write(&source_path, "hello\n").expect("write source");
    let source = crate::FileSource::open(&source_path).expect("open source");
    let cancellation = crate::SearchCancellation::default();

    // File shorter than the 4-byte trailing checksum must return Ok(None).
    std::fs::write(&sidecar_path, b"ab").expect("write short sidecar");
    let short_file = std::fs::File::open(&sidecar_path).expect("open short sidecar");
    assert!(
        super::parse_sidecar_stream(&source, short_file, 2, &sidecar_path, &cancellation)
            .expect("parse short sidecar")
            .is_none()
    );

    // Invalid non-boolean flag byte (`has_change_marker = 2`) must return Ok(None).
    let identity = source.identity().expect("source identity");
    let mut buf = Vec::new();
    buf.extend_from_slice(super::SIDECAR_MAGIC);
    buf.extend_from_slice(&super::SIDECAR_VERSION.to_le_bytes());
    buf.extend_from_slice(&identity.len.to_le_bytes());
    buf.extend_from_slice(&source.base_offset().to_le_bytes());
    buf.extend_from_slice(&identity.modified_nanos.unwrap_or_default().to_le_bytes());
    buf.push(2); // invalid has_change_marker
    buf.extend_from_slice(&0u128.to_le_bytes());
    buf.push(0); // has_os_file_id
    buf.extend_from_slice(&0u64.to_le_bytes());
    buf.extend_from_slice(&[0u8; 32]);
    let checksum = crc32fast::hash(&buf);
    buf.extend_from_slice(&checksum.to_le_bytes());
    std::fs::write(&sidecar_path, &buf).expect("write bad-flag sidecar");
    let bad_flag_file = std::fs::File::open(&sidecar_path).expect("open bad-flag sidecar");
    assert!(
        super::parse_sidecar_stream(
            &source,
            bad_flag_file,
            buf.len() as u64,
            &sidecar_path,
            &cancellation,
        )
        .expect("parse bad-flag sidecar")
        .is_none()
    );
}
