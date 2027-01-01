// @author kongweiguang

use std::path::PathBuf;

use super::super::{
    LaunchInputPlan, classify_launch_input_paths, classify_launch_input_paths_with,
    folder_window_title, resolve_folder_initial_files,
};

/// The window title is validated together with the input path route to ensure that the updated display name does not affect the actual path.
#[test]
fn launch_input_path_classification_routes_folders_mixed_inputs_and_files() {
    assert_eq!(
        classify_launch_input_paths_with(&[], |_| false),
        LaunchInputPlan::Empty
    );

    let file_a = PathBuf::from("a.md");
    let file_b = PathBuf::from("b.md");
    let dir_docs = PathBuf::from("gmark-docs");
    let dir_notes = PathBuf::from("notes");

    assert_eq!(
        classify_launch_input_paths_with(&[file_a.clone(), file_b.clone()], |_| false),
        LaunchInputPlan::FilesOnly(vec![file_a.clone(), file_b.clone()])
    );

    assert_eq!(
        classify_launch_input_paths_with(std::slice::from_ref(&dir_docs), |p| p == dir_docs),
        LaunchInputPlan::Workspace {
            primary_folder: dir_docs.clone(),
            files: Vec::new(),
            extra_folders: Vec::new(),
        }
    );

    assert_eq!(
        classify_launch_input_paths_with(
            &[
                file_a.clone(),
                dir_docs.clone(),
                file_b.clone(),
                dir_notes.clone()
            ],
            |p| p == dir_docs || p == dir_notes,
        ),
        LaunchInputPlan::Workspace {
            primary_folder: dir_docs.clone(),
            files: vec![file_a.clone(), file_b.clone()],
            extra_folders: vec![dir_notes.clone()],
        }
    );

    #[cfg(windows)]
    let sample_repo_dir = PathBuf::from(r"C:\repo\gmark-docs");
    #[cfg(not(windows))]
    let sample_repo_dir = PathBuf::from("/repo/gmark-docs");
    assert_eq!(
        folder_window_title(&sample_repo_dir).as_ref(),
        "gmark-docs — Gmark"
    );

    // Real-time directory test: If the README.md file is present, the page will open automatically; if the README.md file is not present, an empty list will be displayed (opening a clean, unnamed page).
    let with_readme = tempfile::tempdir().expect("tempdir with readme");
    let readme_path = with_readme.path().join("README.md");
    let explicit_file = with_readme.path().join("guide.md");
    std::fs::write(&readme_path, "# Docs\n").expect("write readme");
    std::fs::write(&explicit_file, "# Guide\n").expect("write guide");

    assert_eq!(
        classify_launch_input_paths(&[with_readme.path().to_path_buf(), explicit_file.clone()]),
        LaunchInputPlan::Workspace {
            primary_folder: with_readme.path().to_path_buf(),
            files: vec![explicit_file.clone()],
            extra_folders: Vec::new(),
        }
    );
    assert_eq!(
        resolve_folder_initial_files(with_readme.path(), &[]),
        vec![readme_path]
    );
    assert_eq!(
        resolve_folder_initial_files(with_readme.path(), &[])[0]
            .file_name()
            .and_then(|n| n.to_str()),
        Some("README.md")
    );
    assert_eq!(
        resolve_folder_initial_files(with_readme.path(), std::slice::from_ref(&explicit_file)),
        vec![explicit_file]
    );

    // Keep the actual case of the disk file names intact (e.g., "Readme.md" should remain in mixed case). Do not hardcode any changes to the case of these filenames.
    let mixed_case_dir = tempfile::tempdir().expect("tempdir with mixed-case readme");
    let mixed_readme = mixed_case_dir.path().join("Readme.md");
    std::fs::write(&mixed_readme, "# Mixed\n").expect("write mixed readme");
    let resolved_mixed = resolve_folder_initial_files(mixed_case_dir.path(), &[]);
    assert_eq!(resolved_mixed.len(), 1);
    assert_eq!(
        resolved_mixed[0].file_name().and_then(|n| n.to_str()),
        Some("Readme.md")
    );

    let without_readme = tempfile::tempdir().expect("tempdir without readme");
    assert!(resolve_folder_initial_files(without_readme.path(), &[]).is_empty());
}
