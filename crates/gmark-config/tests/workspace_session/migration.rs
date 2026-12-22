// @author kongweiguang

//! 会话注册表 v1–v9 兼容性迁移与 pre-v10 备份回归测试。

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use gmark_config::{WORKSPACE_SESSION_VERSION, WorkspaceSessionAffinity};
use uuid::Uuid;

use super::{session_with_tabs, tab, temporary_store, write_registry};

#[test]
fn reads_v1_through_v8_compatibility_samples() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    write_registry(
        &store,
        r#"{"version":1,"tabs":[{"path":"v1.md","pinned":true}],"active_index":0}"#,
    )?;
    let v1 = store.read()?;
    assert_eq!(v1.len(), 1);
    let v1_pane = v1[0]
        .focused()
        .ok_or_else(|| anyhow::anyhow!("missing v1 pane"))?;
    assert_eq!(
        v1_pane.tabs[0].document.file_path(),
        Some(PathBuf::from("v1.md").as_path())
    );
    assert!(v1_pane.tabs[0].pinned);

    for version in 2..=8 {
        let id = Uuid::new_v4();
        let (tab_suffix, session_suffix) = match version {
            2 => ("", ""),
            3 => (",\"view_mode\":\"split\"", ""),
            4 => (
                "",
                ",\"window\":{\"x\":12.0,\"y\":13.0,\"width\":900.0,\"height\":700.0}",
            ),
            5 => ("", ",\"workspace_panel_width\":318.0"),
            6 => ("", ",\"split_pane_ratio\":0.62"),
            7 => ("", ",\"workspace_docked_open\":false"),
            8 => (
                "",
                ",\"document_sidebar_width\":300.0,\"document_sidebar_docked_open\":true",
            ),
            _ => unreachable!(),
        };
        let selection = if version == 7 {
            ",\"selection\":{\"start\":2,\"end\":9,\"reversed\":true}"
        } else if version == 8 {
            ",\"selection\":{\"start\":2,\"end\":9,\"reversed\":false,\"anchor_affinity\":\"after\",\"head_affinity\":\"before\"}"
        } else {
            ""
        };
        let contents = format!(
            r#"{{"version":{version},"windows":[{{"id":"{id}","tabs":[{{"path":"v{version}.md","pinned":false{tab_suffix}{selection}}}],"active_index":0{session_suffix}}}]}}"#
        );
        write_registry(&store, contents)?;
        let restored = store.read()?;
        let restored_session = &restored[0];
        assert_eq!(restored_session.id, id);
        match version {
            2 => assert!(
                restored_session.focused().unwrap().tabs[0]
                    .state
                    .view_mode
                    .is_none()
            ),
            3 => assert_eq!(
                restored_session.focused().unwrap().tabs[0]
                    .state
                    .view_mode
                    .as_deref(),
                Some("split")
            ),
            4 => assert!(restored_session.window.is_some()),
            5 => assert_eq!(restored_session.workspace_panel_width, Some(318.0)),
            6 => assert_eq!(restored_session.split_pane_ratio, Some(0.62)),
            7 => {
                assert_eq!(restored_session.workspace_docked_open, Some(false));
                let selection = restored_session.focused().unwrap().tabs[0]
                    .state
                    .selection
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("v7 selection missing"))?;
                let neutral = selection.selection_for_range(selection.start..selection.end);
                assert_eq!(neutral.anchor.byte_offset, 9);
                assert_eq!(neutral.anchor.affinity, WorkspaceSessionAffinity::After);
                assert_eq!(neutral.head.byte_offset, 2);
                assert_eq!(neutral.head.affinity, WorkspaceSessionAffinity::Before);
            }
            8 => {
                assert_eq!(restored_session.document_sidebar_width, Some(300.0));
                assert_eq!(restored_session.document_sidebar_docked_open, Some(true));
                let selection = restored_session.focused().unwrap().tabs[0]
                    .state
                    .selection
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("v8 selection missing"))?;
                let neutral = selection.selection_for_range(selection.start..selection.end);
                assert_eq!(neutral.anchor.affinity, WorkspaceSessionAffinity::After);
                assert_eq!(neutral.head.affinity, WorkspaceSessionAffinity::Before);
            }
            _ => unreachable!(),
        }
    }
    Ok(())
}

#[test]
fn writes_current_version_after_loading_a_legacy_registry() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    write_registry(
        &store,
        format!(
            r#"{{"version":2,"windows":[{{"id":"{id}","tabs":[{{"path":"old.md","pinned":false}}],"active_index":0}}]}}"#
        ),
    )?;
    let restored = store.read()?;
    store.upsert(&restored[0])?;
    let written: serde_json::Value =
        serde_json::from_slice(&fs::read(store.dirs().workspace_session_file())?)?;
    assert_eq!(
        written.get("version").and_then(serde_json::Value::as_u64),
        Some(u64::from(WORKSPACE_SESSION_VERSION))
    );
    Ok(())
}

#[test]
fn migrates_transitional_v9_without_board_data_and_rejects_board_markers() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    write_registry(
        &store,
        format!(
            r#"{{"version":9,"windows":[{{"id":"{id}","tabs":[{{"path":"ordinary.md","pinned":false,"view_mode":"live"}}],"active_index":0}}]}}"#
        ),
    )?;
    let restored = store.read()?;
    assert_eq!(
        restored[0].focused().unwrap().tabs[0].document.file_path(),
        Some(PathBuf::from("ordinary.md").as_path())
    );
    store.upsert(&restored[0])?;
    let written: serde_json::Value =
        serde_json::from_slice(&fs::read(store.dirs().workspace_session_file())?)?;
    assert_eq!(
        written.get("version").and_then(serde_json::Value::as_u64),
        Some(u64::from(WORKSPACE_SESSION_VERSION))
    );

    write_registry(
        &store,
        format!(
            r#"{{"version":9,"windows":[{{"id":"{id}","tabs":[{{"path":"board.gboard","pinned":false,"view_mode":"board","board":{{}}}}],"active_index":0}}]}}"#
        ),
    )?;
    assert!(store.read().is_err());
    Ok(())
}

#[test]
fn first_pre_v10_write_creates_non_overwriting_backup() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    let legacy = format!(
        r#"{{"version":8,"windows":[{{"id":"{id}","tabs":[{{"path":"old.md","pinned":false}}],"active_index":0}}]}}"#
    );
    write_registry(&store, &legacy)?;
    let restored = store.read()?;
    store.upsert(&restored[0])?;
    let backup = store.pre_v10_backup_path();
    assert_eq!(fs::read(&backup)?, legacy.as_bytes());
    let original_backup = fs::read(&backup)?;
    store.upsert(&session_with_tabs(id, vec![tab("new.md", false)], 0, None))?;
    assert_eq!(fs::read(backup)?, original_backup);
    Ok(())
}

#[test]
fn failed_pre_v10_backup_keeps_original_session_untouched() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    let legacy = format!(
        r#"{{"version":8,"windows":[{{"id":"{id}","tabs":[{{"path":"old.md","pinned":false}}],"active_index":0}}]}}"#
    );
    write_registry(&store, &legacy)?;
    fs::create_dir(store.pre_v10_backup_path())?;
    let restored = store.read()?;
    assert!(store.upsert(&restored[0]).is_err());
    assert_eq!(
        fs::read(store.dirs().workspace_session_file())?,
        legacy.as_bytes()
    );
    Ok(())
}
