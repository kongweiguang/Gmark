// @author kongweiguang

use super::*;

/// Escapes clipboard image targets for paths with `#` and unmatched parentheses
/// so the emitted Markdown still parses back to the created local file.
#[test]
fn clipboard_image_materialization_escapes_special_document_paths() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("doc#(unbalanced.md");
    std::fs::write(&doc_path, "").expect("write doc");
    let payload = materialize_clipboard_image(
        b"png-special",
        "png",
        &doc_path,
        ResourceInsertBehavior::CopyToNamedAssetsFolder,
    )
    .expect("materialize named assets image");
    let created = payload.file.as_ref().expect("created file").path.clone();
    let expected_target = markdown_target(Some(&doc_path), &created).expect("named target");
    assert_eq!(
        payload.snippet,
        format_standard_markdown_link("image", &expected_target, None, true)
    );
    assert!(
        payload.snippet.contains("<./doc#(unbalanced.assets/"),
        "snippet={}",
        payload.snippet
    );
    let parsed = gmark_markdown::parse_standard_media_link(&payload.snippet, Some(dir.path()))
        .expect("escaped image snippet should parse");
    assert_eq!(
        parsed
            .local_path()
            .expect("local path")
            .canonicalize()
            .expect("canonical parsed path"),
        created.canonicalize().expect("canonical created path")
    );

    let special_dir = dir.path().join("abs#(dir");
    std::fs::create_dir_all(&special_dir).expect("special dir");
    let absolute_doc = special_dir.join("note.md");
    std::fs::write(&absolute_doc, "").expect("write absolute doc");
    let absolute_payload = materialize_clipboard_image(
        b"png-absolute",
        "png",
        &absolute_doc,
        ResourceInsertBehavior::None,
    )
    .expect("materialize absolute image");
    let absolute_created = absolute_payload
        .file
        .as_ref()
        .expect("created absolute file")
        .path
        .clone();
    let absolute_target = markdown_target(None, &absolute_created).expect("absolute target");
    assert_eq!(
        absolute_payload.snippet,
        format_standard_markdown_link("image", &absolute_target, None, true)
    );
    let parsed_absolute =
        gmark_markdown::parse_standard_media_link(&absolute_payload.snippet, Some(dir.path()))
            .expect("absolute escaped image snippet should parse");
    assert_eq!(
        parsed_absolute
            .local_path()
            .expect("absolute local path")
            .canonicalize()
            .expect("canonical parsed absolute path"),
        absolute_created
            .canonicalize()
            .expect("canonical created absolute path")
    );
}

/// Advances a superseded target token so stale background saves cannot
/// commit and only the current token owns generation map cleanup.
#[test]
fn image_generation_cancels_superseded_tasks() {
    let entity_id = EntityId::from(0x5A17_0001u64);
    let mut tracker = ImagePasteGenerationTracker::default();
    let first = tracker.next(entity_id);
    let second = tracker.next(entity_id);
    assert!(!tracker.is_current(entity_id, first));
    assert!(tracker.is_current(entity_id, second));
    tracker.clear(entity_id, first);
    assert!(tracker.is_current(entity_id, second));
    tracker.clear(entity_id, second);
    assert!(!tracker.is_current(entity_id, second));
}

/// Creates a unique file without overwriting an existing paste and removes
/// only the task-created file when the commit guard is dropped unarmed.
#[test]
fn clipboard_image_materialization_is_atomic_and_bounded() {
    let dir = match tempfile::TempDir::new() {
        Ok(dir) => dir,
        Err(error) => panic!("temp dir: {error}"),
    };
    let doc_path = dir.path().join("doc.md");
    if let Err(error) = std::fs::write(&doc_path, "") {
        panic!("write doc: {error}");
    }
    let existing = dir.path().join("pasted-image.png");
    if let Err(error) = std::fs::write(&existing, b"original") {
        panic!("write existing: {error}");
    }
    let payload = match materialize_clipboard_image(
        b"new-bytes",
        "png",
        &doc_path,
        ResourceInsertBehavior::CopyToDocumentFolder,
    ) {
        Ok(payload) => payload,
        Err(error) => panic!("materialize image: {error}"),
    };
    let created = match payload.file.as_ref() {
        Some(file) => file.path.clone(),
        None => panic!("created path"),
    };
    assert_eq!(created, dir.path().join("pasted-image-1.png"));
    match std::fs::read(&existing) {
        Ok(original) => assert_eq!(original, b"original"),
        Err(error) => panic!("read original: {error}"),
    }
    match std::fs::read(&created) {
        Ok(new_bytes) => assert_eq!(new_bytes, b"new-bytes"),
        Err(error) => panic!("read created: {error}"),
    }
    drop(payload);
    assert!(!created.exists());
    assert!(existing.exists());
}

/// The cleanup guard must keep files while the backup or authoritative body still contains image links; unreferenced files already modified
/// by the user must also be preserved via fingerprint validation, avoiding accidental deletion of user data.
#[test]
fn clipboard_image_cleanup_respects_references_and_user_edits() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("doc.md");
    std::fs::write(&doc_path, "").expect("write doc");
    let mut referenced = materialize_clipboard_image(
        b"referenced-image",
        "png",
        &doc_path,
        ResourceInsertBehavior::CopyToDocumentFolder,
    )
    .expect("materialize referenced image");
    let snippet = referenced.snippet.clone();
    let referenced_path = referenced
        .file
        .as_ref()
        .expect("referenced guard")
        .path
        .clone();
    referenced
        .file
        .as_mut()
        .expect("referenced guard")
        .retain_if_referenced_by(&format!("before {snippet} after"));
    drop(referenced);
    assert!(referenced_path.is_file(), "referenced image must be kept");

    let modified = materialize_clipboard_image(
        b"modified-image",
        "png",
        &doc_path,
        ResourceInsertBehavior::CopyToDocumentFolder,
    )
    .expect("materialize modified image");
    let modified_path = modified.file.as_ref().expect("modified guard").path.clone();
    std::fs::write(&modified_path, b"user-edited").expect("user edit");
    drop(modified);
    assert!(modified_path.is_file(), "user-edited image must be kept");

    let mut equivalent = materialize_clipboard_image(
        b"equivalent-image",
        "png",
        &doc_path,
        ResourceInsertBehavior::CopyToDocumentFolder,
    )
    .expect("materialize equivalent image");
    let equivalent_path = equivalent
        .file
        .as_ref()
        .expect("equivalent guard")
        .path
        .clone();
    let alternate_spelling = equivalent.snippet.replace("./", "").to_ascii_uppercase();
    equivalent
        .file
        .as_mut()
        .expect("equivalent guard")
        .retain_if_referenced_by(&format!("backup {alternate_spelling}"));
    drop(equivalent);
    assert!(
        equivalent_path.is_file(),
        "equivalent relative path and case spelling must keep image"
    );

    let escaped_path = dir.path().join("a(1).png");
    std::fs::write(&escaped_path, b"escaped-image").expect("write escaped image");
    let mut escaped = PastedImageFile::track(escaped_path.clone(), true);
    escaped.set_references(
        "![image](./a\\(1\\).png)".to_owned(),
        "./a\\(1\\).png".to_owned(),
    );
    escaped.retain_if_referenced_by("backup ![image](./a(1).png)");
    drop(escaped);
    assert!(
        escaped_path.is_file(),
        "markdown escaped target spelling must keep image"
    );
}
