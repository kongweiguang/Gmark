// @author kongweiguang

//! 工作区文件系统边界回归测试：拖放目标钳制、独占复制、移动防覆盖与跨文件替换根边界。

use std::fs;

use gmark_workbench::workspace::drop_copy::copy_external_paths_to_workspace_dir;
use gmark_workbench::workspace::{
    ExternalDropCopyError, WorkspaceMovePlan, WorkspaceReplaceFileError, WorkspaceSearchOptions,
    copy_external_paths_to_dir, execute_workspace_replace, plan_workspace_move,
    plan_workspace_rename, plan_workspace_replace, resolve_drop_target_dir,
};
use tempfile::TempDir;

#[test]
fn resolve_drop_target_dir_clamps_out_of_root_directory() {
    let workspace = TempDir::new().expect("workspace");
    let outside = TempDir::new().expect("outside");
    let root = fs::canonicalize(workspace.path()).expect("canonical root");
    let outside_root = fs::canonicalize(outside.path()).expect("canonical outside");
    let outside_child = outside_root.join("nested");
    fs::create_dir_all(&outside_child).expect("outside child");
    let inside_child = root.join("inside");
    fs::create_dir_all(&inside_child).expect("inside child");

    // 根外目录行不能成为复制目标，必须回退到工作区根。
    assert_eq!(
        resolve_drop_target_dir(&root, Some(&outside_child), true),
        root
    );
    assert_eq!(
        resolve_drop_target_dir(&root, Some(&inside_child), true),
        inside_child
    );
}

#[test]
fn external_copy_is_exclusive_and_workspace_copy_requires_contained_target() {
    let workspace = TempDir::new().expect("workspace");
    let source_dir = TempDir::new().expect("source");
    let target = workspace.path().join("target");
    fs::create_dir_all(&target).expect("target");
    fs::write(target.join("note.md"), "existing").expect("existing");
    let source = source_dir.path().join("note.md");
    fs::write(&source, "incoming").expect("source");

    let report = copy_external_paths_to_dir(std::slice::from_ref(&source), &target).expect("copy");
    assert_eq!(report.copied.len(), 1);
    assert!(report.copied[0].ends_with("note (copy).md"));
    assert_eq!(
        fs::read_to_string(target.join("note.md")).expect("original"),
        "existing"
    );
    assert_eq!(
        fs::read_to_string(&report.copied[0]).expect("copy"),
        "incoming"
    );

    // 同批次重复同名复制必须继续生成互不冲突的唯一名称。
    let batch =
        copy_external_paths_to_dir(&[source.clone(), source.clone()], &target).expect("batch copy");
    assert_eq!(batch.copied.len(), 2);
    let mut names: Vec<String> = batch
        .copied
        .iter()
        .map(|path| {
            path.file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 2);
    assert_eq!(
        fs::read_to_string(target.join("note.md")).expect("original"),
        "existing"
    );

    let root = workspace.path().join("root");
    fs::create_dir_all(&root).expect("root");
    let outside = TempDir::new().expect("outside");
    let outside_target = outside.path().join("outside-target");
    fs::create_dir_all(&outside_target).expect("outside target");
    let rejected =
        copy_external_paths_to_workspace_dir(&root, std::slice::from_ref(&source), &outside_target);
    assert!(matches!(rejected, Err(ExternalDropCopyError::IoError(_))));
    assert!(!outside_target.join("note.md").exists());

    let inside_target = root.join("nested");
    fs::create_dir_all(&inside_target).expect("inside target");
    let contained = copy_external_paths_to_workspace_dir(&root, &[source], &inside_target)
        .expect("contained copy");
    assert_eq!(contained.copied.len(), 1);
    assert_eq!(
        fs::read_to_string(inside_target.join("note.md")).expect("contained content"),
        "incoming"
    );
}

#[test]
fn move_plan_rejects_escape_and_overwrite_but_allows_valid_moves() {
    let workspace = TempDir::new().expect("workspace");
    let outside = TempDir::new().expect("outside");
    let root = workspace.path();
    let source = root.join("source.md");
    fs::write(&source, "source").expect("source");

    // 绕过规划期校验手工构造越界计划，执行瞬间必须再次被拒绝。
    let escaped_destination = outside.path().join("escaped.md");
    let escaped_plan = WorkspaceMovePlan {
        root: root.to_path_buf(),
        source: source.clone(),
        destination: escaped_destination.clone(),
    };
    assert!(escaped_plan.execute().is_err());
    assert!(!escaped_destination.exists());
    assert!(source.is_file());

    // 规划后目标被并发抢占：执行必须拒绝且不覆盖已有文件。
    let blocking_destination = root.join("taken.md");
    let overwrite_plan =
        plan_workspace_move(root, &source, &blocking_destination).expect("plan move");
    fs::write(&blocking_destination, "occupied").expect("concurrent destination");
    assert!(overwrite_plan.execute().is_err());
    assert_eq!(
        fs::read_to_string(&source).expect("source preserved"),
        "source"
    );
    assert_eq!(
        fs::read_to_string(&blocking_destination).expect("destination preserved"),
        "occupied"
    );

    // 合法文件移动。
    let renamed = root.join("renamed.md");
    let file_plan = plan_workspace_move(root, &source, &renamed).expect("valid file plan");
    file_plan.execute().expect("valid file move");
    assert!(!source.exists());
    assert_eq!(
        fs::read_to_string(&renamed).expect("renamed content"),
        "source"
    );

    // 合法目录移动（携带子树）。
    let directory = root.join("folder");
    fs::create_dir_all(directory.join("nested")).expect("directory");
    fs::write(directory.join("nested/child.txt"), "child").expect("child");
    let renamed_directory = root.join("folder-renamed");
    let directory_plan =
        plan_workspace_move(root, &directory, &renamed_directory).expect("valid directory plan");
    directory_plan.execute().expect("valid directory move");
    assert!(!directory.exists());
    assert_eq!(
        fs::read_to_string(renamed_directory.join("nested/child.txt")).expect("moved child"),
        "child"
    );
}

#[cfg(windows)]
#[test]
fn windows_case_only_rename_executes() {
    let workspace = TempDir::new().expect("workspace");
    let root = workspace.path();
    let source = root.join("CaseName.txt");
    fs::write(&source, "case content").expect("source");

    let plan = plan_workspace_rename(root, &source, "casename.txt").expect("case-only plan");
    plan.execute().expect("case-only rename");
    assert_eq!(
        fs::read_to_string(root.join("casename.txt")).expect("renamed content"),
        "case content"
    );

    let directory = root.join("CaseDir");
    fs::create_dir_all(&directory).expect("directory");
    fs::write(directory.join("inner.txt"), "inner").expect("inner");
    let directory_plan =
        plan_workspace_rename(root, &directory, "casedir").expect("case-only directory plan");
    directory_plan
        .execute()
        .expect("case-only directory rename");
    assert_eq!(
        fs::read_to_string(root.join("casedir/inner.txt")).expect("directory content"),
        "inner"
    );
}

#[test]
fn replace_plan_ignores_outside_candidates_and_execute_rejects_tampered_target() {
    let workspace = TempDir::new().expect("workspace");
    let outside = TempDir::new().expect("outside");
    let root = workspace.path();
    let inside = root.join("inside.md");
    fs::write(&inside, "legacy inside").expect("inside");
    let outside_file = outside.path().join("outside.md");
    fs::write(&outside_file, "legacy outside").expect("outside");

    let plan = plan_workspace_replace(
        root,
        &[inside, outside_file.clone()],
        "legacy",
        "modern",
        &WorkspaceSearchOptions::default(),
        &[],
    )
    .expect("plan");
    assert_eq!(plan.targets.len(), 1);
    assert!(plan.targets[0].path.ends_with("inside.md"));
    assert_eq!(plan.total_matches, 1);

    // 篡改计划目标到工作区外：执行阶段必须拒绝并保持外部文件原样。
    let mut tampered = plan;
    tampered.targets[0].path = outside_file.clone();
    let report = execute_workspace_replace(&tampered);
    assert!(report.replaced_files.is_empty());
    assert!(
        report
            .errors
            .iter()
            .any(|error| matches!(error, WorkspaceReplaceFileError::Io { .. }))
    );
    assert_eq!(
        fs::read_to_string(&outside_file).expect("outside preserved"),
        "legacy outside"
    );
}

#[cfg(unix)]
#[test]
fn unix_symlink_target_directory_is_rejected_for_workspace_copy() {
    use std::os::unix::fs::symlink;

    let workspace = TempDir::new().expect("workspace");
    let outside = TempDir::new().expect("outside");
    let source_dir = TempDir::new().expect("source");
    let root = workspace.path().join("root");
    fs::create_dir_all(&root).expect("root");
    let outside_target = outside.path().join("outside-target");
    fs::create_dir_all(&outside_target).expect("outside target");
    let link = root.join("linked-target");
    symlink(&outside_target, &link).expect("symlink");
    let source = source_dir.path().join("item.txt");
    fs::write(&source, "payload").expect("source");

    let result = copy_external_paths_to_workspace_dir(&root, &[source], &link);
    assert!(matches!(result, Err(ExternalDropCopyError::IoError(_))));
    assert!(!outside_target.join("item.txt").exists());
}
