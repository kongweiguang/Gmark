// @author kongweiguang

use super::*;

#[test]
fn read_frame_rejects_declared_payload_exceeding_file_length() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("truncated.large-journal");
    let mut header = [0u8; HEADER_LEN];
    header[0..4].copy_from_slice(b"GMRJ");
    header[4..6].copy_from_slice(&1_u16.to_le_bytes());
    header[6] = RecordKind::Base as u8;
    header[7] = 0;
    let max_len = gmark_document_core::recovery_codec::MAX_RECORD_BYTES as u64;
    header[8..16].copy_from_slice(&max_len.to_le_bytes());
    header[16..20].copy_from_slice(&0_u32.to_le_bytes());
    std::fs::write(&path, header).expect("write header-only journal");

    let file = File::open(&path).expect("open header-only journal");
    let mut reader = BufReader::new(file);
    assert!(matches!(read_frame(&mut reader), Ok(FrameRead::Truncated)));
}
