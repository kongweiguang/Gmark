// @author kongweiguang

use std::fs;

use super::test_support::{piece_clone_count, reset_piece_clone_count, root_identity};
use super::*;

fn open_document(contents: &[u8]) -> (tempfile::TempDir, PieceDocument) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("piece-tree.txt");
    fs::write(&path, contents).unwrap();
    let source = FileSource::open(&path).unwrap();
    let index = LineIndex::build(&source).unwrap();
    (dir, PieceDocument::open(source, index).unwrap())
}

#[test]
/// Even after adding the input group metadata to the historical items, it is still necessary to use the exact persistent root structure. It's not possible to copy the entire tree just for the purposes of grouping.
fn undo_and_redo_keep_exact_persistent_root_snapshots() {
    let (_dir, mut document) = open_document(b"alpha\nbeta\ngamma");
    let pristine_root = root_identity(&document.pieces);

    document.replace_text(6..10, "one\ntwo").unwrap();
    let edited_root = root_identity(&document.pieces);
    assert_ne!(edited_root, pristine_root);
    assert_eq!(
        root_identity(&document.undo.last().unwrap().pieces),
        pristine_root
    );

    assert!(document.undo());
    assert_eq!(root_identity(&document.pieces), pristine_root);
    assert_eq!(
        root_identity(&document.redo.last().unwrap().pieces),
        edited_root
    );
    assert!(document.redo());
    assert_eq!(root_identity(&document.pieces), edited_root);
}

#[test]
fn fragmented_edit_clones_only_boundary_paths() {
    let bytes = vec![b'x'; 16_384];
    let (_dir, mut document) = open_document(&bytes);
    document.pieces = PieceTree {
        root: SumTree::from_iter(
            (0..document.len).map(|offset| Piece {
                source: PieceSource::Base,
                range: offset..offset + 1,
                newlines: 0,
            }),
            (),
        ),
    };
    reset_piece_clone_count();

    document
        .replace_text(document.len / 2..document.len / 2, "insert")
        .unwrap();

    let cloned_pieces = piece_clone_count();
    assert!(
        cloned_pieces < 256,
        "path-copy edit cloned {cloned_pieces} of 16,384 pieces"
    );
    // At both ends of the split, adjacent consecutive base pieces will be merged together. Additionally, an "Add piece" will be added to the resulting structure.
    assert_eq!(document.pieces.piece_count(), 16_383);
}

#[test]
fn adjacent_physical_pieces_are_coalesced() {
    let (_dir, mut document) = open_document(b"base");
    document
        .replace_text_chunks(4..4, [" one", " two", " three"])
        .unwrap();
    assert_eq!(document.pieces.piece_count(), 2);
    assert_eq!(
        document.read_range(0..document.len()).unwrap(),
        b"base one two three"
    );
}

#[test]
fn persistent_history_evicts_oldest_roots_at_the_production_limit() {
    let (_dir, mut document) = open_document(b"x");
    for _ in 0..DEFAULT_HISTORY_LIMIT + 5 {
        let end = document.len();
        document.replace_text(end..end, "a").unwrap();
    }
    assert_eq!(document.undo.len(), DEFAULT_HISTORY_LIMIT);

    for _ in 0..DEFAULT_HISTORY_LIMIT {
        assert!(document.undo());
    }
    assert!(!document.undo());
    assert_eq!(
        document.len(),
        6,
        "the five evicted edits remain in the base"
    );

    for _ in 0..DEFAULT_HISTORY_LIMIT {
        assert!(document.redo());
    }
    assert_eq!(document.len(), (DEFAULT_HISTORY_LIMIT + 6) as u64);
}
