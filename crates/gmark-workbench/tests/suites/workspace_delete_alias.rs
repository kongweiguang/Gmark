// @author kongweiguang

//! Pin the real paths of directory aliases at deletion time while preserving workspace and leaf-link boundaries.

use std::fs;
use std::path::Path;

use gmark_workbench::workspace::{
    DirectoryTrashPort, GitIgnoreStack, normalize_workspace_path, path_is_within, paths_match,
    plan_workspace_delete,
};
use tempfile::TempDir;

/// After deletion the source file can no longer be canonicalized, so the plan must pin the real path corresponding to the directory alias before execution.
#[test]
fn deleting_through_a_parent_alias_keeps_the_tab_path_identifiable() {
    let temp = TempDir::new().expect("workspace fixture");
    let trash = TempDir::new().expect("isolated trash");
    let trash_port = DirectoryTrashPort::new(trash.path().to_path_buf());
    let real_root = temp.path().join("real");
    let alias_root = temp.path().join("alias");
    fs::create_dir(&real_root).expect("create workspace");
    create_directory_alias(&real_root, &alias_root);
    let real_file = real_root.join("document.md");
    let alias_file = alias_root.join("document.md");
    fs::write(&real_file, "content").expect("create document");
    let opened_path = normalize_workspace_path(&real_file);

    let plan = plan_workspace_delete(&alias_root, &alias_file).expect("plan deletion");
    plan.execute(&trash_port).expect("move to trash");

    assert!(!real_file.exists());
    assert!(
        paths_match(&plan.workspace_path, &opened_path),
        "the deleted path must still identify the previously opened document"
    );

    let real_directory = real_root.join("folder");
    fs::create_dir(&real_directory).expect("create folder");
    let child = real_directory.join("child.md");
    fs::write(&child, "child").expect("create child");
    let opened_child = normalize_workspace_path(&child);
    let directory_plan =
        plan_workspace_delete(&alias_root, &alias_root.join("folder")).expect("plan folder");
    directory_plan.execute(&trash_port).expect("trash folder");
    assert!(!real_directory.exists());
    assert!(
        path_is_within(&opened_child, &directory_plan.workspace_path),
        "a removed folder must still identify its previously opened descendants"
    );

    let outside = TempDir::new().expect("outside workspace");
    let outside_file = outside.path().join("outside.md");
    fs::write(&outside_file, "outside").expect("create outside file");
    create_directory_alias(outside.path(), &real_root.join("outside-dir"));
    assert!(
        plan_workspace_delete(&alias_root, &alias_root.join("outside-dir/outside.md")).is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_file, real_root.join("outside-file.md"))
            .expect("link outside file");
        assert!(plan_workspace_delete(&alias_root, &alias_root.join("outside-file.md")).is_err());
    }
    assert_eq!(fs::read_to_string(outside_file).unwrap(), "outside");

    let inside_target = real_root.join("inside-target");
    fs::create_dir(&inside_target).expect("create inside target");
    let inside_link = real_root.join("inside-link");
    create_directory_alias(&inside_target, &inside_link);
    assert!(plan_workspace_delete(&alias_root, &inside_link).is_err());

    let replacement = real_root.join("replacement");
    fs::create_dir(&replacement).expect("create deletion target");
    let replacement_plan = plan_workspace_delete(&alias_root, &replacement).expect("plan target");
    fs::remove_dir(&replacement).expect("remove planned target");
    create_directory_alias(&inside_target, &replacement);
    assert!(replacement_plan.execute(&trash_port).is_err());
}

/// Nonexistent files must still inherit the real path of an existing ancestor, otherwise aliases would defeat ignore rules.
#[test]
fn missing_paths_use_the_resolved_existing_ancestor() {
    let temp = TempDir::new().expect("workspace fixture");
    let real_root = temp.path().join("real");
    let alias_root = temp.path().join("alias");
    fs::create_dir_all(real_root.join("sub")).expect("create workspace");
    fs::create_dir(real_root.join(".git")).expect("create metadata directory");
    fs::write(real_root.join(".gitignore"), "*.log\nbuild/\n").expect("write ignore rules");
    create_directory_alias(&real_root, &alias_root);

    let real_sub = normalize_workspace_path(&real_root.join("sub"));
    assert_eq!(
        normalize_workspace_path(&alias_root.join("sub/missing/deep.md")),
        real_sub.join("missing/deep.md")
    );
    assert_eq!(
        normalize_workspace_path(&alias_root.join("sub/../missing.md")),
        normalize_workspace_path(&real_root).join("missing.md")
    );
    #[cfg(windows)]
    {
        let alternate_case = std::path::PathBuf::from(alias_root.to_string_lossy().to_uppercase());
        assert_eq!(
            normalize_workspace_path(&alternate_case.join("sub/missing.md")),
            real_sub.join("missing.md")
        );
    }

    let stack = GitIgnoreStack::for_root(&alias_root);
    assert!(stack.is_ignored(&alias_root.join(".git/HEAD"), false));
    assert!(stack.is_ignored(&alias_root.join("missing.log"), false));
    assert!(stack.is_ignored(&alias_root.join("build/nested/output"), false));
    assert!(!stack.is_ignored(&alias_root.join("sub/missing.md"), false));

    let outside = TempDir::new().expect("outside workspace");
    create_directory_alias(outside.path(), &real_root.join("outside"));
    let missing_outside = alias_root.join("outside/missing.md");
    assert_eq!(
        normalize_workspace_path(&missing_outside),
        normalize_workspace_path(outside.path()).join("missing.md")
    );
    assert!(!path_is_within(&missing_outside, &real_root));
}

/// Windows uses directory junctions (no admin rights needed) and Unix uses symlinks, pinning the same path-alias scenario.
fn create_directory_alias(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("create directory alias");

    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("create directory junction");
        assert!(
            output.status.success(),
            "directory junction creation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
