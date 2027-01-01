// @author kongweiguang

//! Tests for session state normalization, atomic updates, path identity, v10 recursive panes, and corrupted-data rejection.

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use gmark_config::{
    SessionSelection, WorkspaceSessionDocumentRef, WorkspaceSessionPane, WorkspaceSessionPaneId,
    WorkspaceSessionPaneNode, WorkspaceSessionPaneViewState, WorkspaceSessionReadingAnchor,
    WorkspaceSessionReadingPosition, WorkspaceSessionSelection, WorkspaceSessionSplitAxis,
    WorkspaceSessionTab, WorkspaceSessionWindow, WorkspaceSessionWindowState,
};
use uuid::Uuid;

use super::{session, session_with_tabs, tab, temporary_store, write_registry};

#[test]
fn normalizes_session_state_and_uses_neutral_selection_types() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    let mut regular = tab("regular.md", false);
    regular.state.view_mode = Some("unsupported".into());
    regular.state.selection = Some(WorkspaceSessionSelection {
        start: 9,
        end: 2,
        reversed: true,
        anchor_affinity: None,
        head_affinity: None,
    });
    regular.state.scroll_x = Some(50_000_000.0);
    regular.state.scroll_y = Some(-50_000_000.0);
    let mut value = session_with_tabs(
        id,
        vec![
            tab("   ", false),
            regular,
            tab("pinned.md", true),
            tab("regular.md", true),
        ],
        1,
        Some(PathBuf::from(" ")),
    );
    value.window = Some(WorkspaceSessionWindow {
        x: 9_000_000.0,
        y: -9_000_000.0,
        width: 100.0,
        height: 100_000.0,
        state: WorkspaceSessionWindowState::Maximized,
        display_uuid: None,
    });
    value.workspace_panel_width = Some(900.0);
    value.document_sidebar_width = Some(f32::NAN);
    value.split_pane_ratio = Some(0.9);
    store.upsert(&value)?;

    let restored = store.read()?;
    let restored = &restored[0];
    let restored_pane = restored.focused().unwrap();
    assert_eq!(restored_pane.tabs.len(), 2);
    assert_eq!(
        restored_pane.tabs[0].document.file_path(),
        Some(PathBuf::from("pinned.md").as_path())
    );
    assert_eq!(
        restored_pane.tabs[1].document.file_path(),
        Some(PathBuf::from("regular.md").as_path())
    );
    assert_eq!(restored_pane.active_tab, Some(restored_pane.tabs[1].id));
    assert!(restored_pane.tabs[1].state.view_mode.is_none());
    let selection = restored_pane.tabs[1]
        .state
        .selection
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("selection missing after normalization"))?;
    assert_eq!((selection.start, selection.end), (2, 9));
    assert_eq!(
        selection.selection_for_range(2..9),
        SessionSelection::from_range(2..9, true)
    );
    assert_eq!(restored_pane.tabs[1].state.scroll_x, Some(10_000_000.0));
    assert_eq!(restored_pane.tabs[1].state.scroll_y, Some(-10_000_000.0));
    assert!(restored.workspace_root.is_none());
    assert_eq!(restored.workspace_panel_width, Some(900.0));
    assert!(restored.document_sidebar_width.is_none());
    assert_eq!(restored.split_pane_ratio, Some(0.7));
    let window = restored
        .window
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("normalized window missing"))?;
    assert_eq!((window.x, window.y), (1_000_000.0, -1_000_000.0));
    assert_eq!((window.width, window.height), (720.0, 32_768.0));
    assert_eq!(window.state, WorkspaceSessionWindowState::Maximized);
    Ok(())
}

#[test]
fn sidebar_widths_round_trip_wide_values_and_normalize_invalid_values() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let wide_id = Uuid::new_v4();
    let mut wide = session(wide_id, "wide.md", false);
    wide.workspace_panel_width = Some(900.0);
    wide.document_sidebar_width = Some(650.0);
    store.upsert(&wide)?;
    let restored = store.read()?;
    let restored_wide = restored
        .iter()
        .find(|item| item.id == wide_id)
        .ok_or_else(|| anyhow::anyhow!("missing wide session"))?;
    assert_eq!(restored_wide.workspace_panel_width, Some(900.0));
    assert_eq!(restored_wide.document_sidebar_width, Some(650.0));

    for invalid in [f32::NAN, f32::INFINITY, -10.0, 0.0] {
        let id = Uuid::new_v4();
        let mut value = session(id, "invalid-width.md", false);
        value.workspace_panel_width = Some(invalid);
        value.document_sidebar_width = Some(invalid);
        store.upsert(&value)?;
        let restored = store.read()?;
        let restored_invalid = restored
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| anyhow::anyhow!("missing invalid session"))?;
        assert_eq!(restored_invalid.workspace_panel_width, None);
        assert_eq!(restored_invalid.document_sidebar_width, None);
    }

    let capped_id = Uuid::new_v4();
    let mut capped = session(capped_id, "capped.md", false);
    capped.workspace_panel_width = Some(999_999.0);
    capped.document_sidebar_width = Some(999_999.0);
    store.upsert(&capped)?;
    let restored = store.read()?;
    let restored_capped = restored
        .iter()
        .find(|item| item.id == capped_id)
        .ok_or_else(|| anyhow::anyhow!("missing capped session"))?;
    assert_eq!(restored_capped.workspace_panel_width, Some(32_768.0));
    assert_eq!(restored_capped.document_sidebar_width, Some(32_768.0));
    Ok(())
}

#[test]
fn updates_windows_atomically_and_removes_paths_with_active_index_repair() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let third_id = Uuid::new_v4();
    store.upsert(&session(first_id, "a.md", false))?;
    store.upsert(&session(second_id, "b.md", false))?;
    store.upsert(&session(first_id, "updated.md", false))?;
    let after_update = store.read()?;
    assert_eq!(
        after_update
            .iter()
            .map(|value| value.id)
            .collect::<Vec<_>>(),
        vec![second_id, first_id]
    );
    assert_eq!(
        after_update[1].focused().unwrap().tabs[0]
            .document
            .file_path(),
        Some(PathBuf::from("updated.md").as_path())
    );

    store.upsert(&session(third_id, "updated.md", true))?;
    let after_duplicate = store.read()?;
    assert_eq!(
        after_duplicate
            .iter()
            .map(|value| value.id)
            .collect::<Vec<_>>(),
        vec![second_id, first_id, third_id]
    );
    assert!(after_duplicate[2].focused().unwrap().tabs[0].pinned);

    let before_invalid_update = fs::read(store.dirs().workspace_session_file())?;
    let invalid = session_with_tabs(
        Uuid::new_v4(),
        (0..101)
            .map(|index| tab(&format!("{index}.md"), false))
            .collect(),
        0,
        None,
    );
    assert!(store.upsert(&invalid).is_err());
    assert_eq!(
        fs::read(store.dirs().workspace_session_file())?,
        before_invalid_update
    );

    store.remove_paths(&[PathBuf::from("updated.md")])?;
    assert_eq!(
        store
            .read()?
            .iter()
            .map(|value| value.id)
            .collect::<Vec<_>>(),
        vec![second_id]
    );
    store.remove(second_id)?;
    assert!(!store.dirs().workspace_session_file().exists());
    Ok(())
}

/// Session filtering must treat the same path expressed via Windows drive letters, device prefixes, and UNC as the same exclusion target.
#[cfg(windows)]
#[test]
fn without_paths_matches_drive_and_unc_aliases_in_both_directions() {
    let aliases = [
        (r"C:\docs\selection.md", r"\\?\c:\docs\selection.md"),
        (r"\\?\C:\docs\selection.md", "c:/docs/selection.md"),
        (
            r"\\server\share\docs\ime.md",
            r"\\?\UNC\SERVER\share\docs\ime.md",
        ),
        (
            r"\\?\UNC\server\share\docs\ime.md",
            "//SERVER/share/docs/ime.md",
        ),
    ];

    for (stored_path, excluded_path) in aliases {
        let workspace = session(Uuid::new_v4(), stored_path, false);
        assert!(
            workspace
                .without_paths(&[PathBuf::from(excluded_path)])
                .is_none(),
            "session path {stored_path:?} should match alias {excluded_path:?}"
        );
    }
}

/// Registry cleanup uses the same Windows path identity rules as session filtering, but preserves other window records.
#[cfg(windows)]
#[test]
fn remove_paths_matches_drive_and_unc_aliases_in_both_directions() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let aliases = [
        (r"C:\docs\selection.md", r"\\?\c:\docs\selection.md"),
        (r"\\?\C:\docs\selection.md", "c:/docs/selection.md"),
        (
            r"\\server\share\docs\ime.md",
            r"\\?\UNC\SERVER\share\docs\ime.md",
        ),
        (
            r"\\?\UNC\server\share\docs\ime.md",
            "//SERVER/share/docs/ime.md",
        ),
    ];

    for (stored_path, excluded_path) in aliases {
        let id = Uuid::new_v4();
        store.upsert(&session(id, stored_path, false))?;
        store.remove_paths(&[PathBuf::from(excluded_path)])?;
        assert!(
            store.read()?.iter().all(|workspace| workspace.id != id),
            "registry path {stored_path:?} should be removed using alias {excluded_path:?}"
        );
    }
    Ok(())
}

#[test]
fn rejects_unknown_corrupt_and_over_limit_registries() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    write_registry(&store, r#"{"version":99,"windows":[]}"#)?;
    assert!(store.read().is_err());

    write_registry(&store, "not json")?;
    assert!(store.read().is_err());

    write_registry(&store, vec![b' '; 1_048_577])?;
    assert!(store.read().is_err());

    let windows = (0..21)
        .map(|index| {
            format!(
                r#"{{"id":"{}","tabs":[{{"path":"{index}.md","pinned":false}}],"active_index":0}}"#,
                Uuid::new_v4()
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    write_registry(&store, format!(r#"{{"version":8,"windows":[{windows}]}}"#))?;
    assert!(store.read().is_err());
    Ok(())
}

#[test]
fn v10_round_trips_recursive_panes_references_and_view_state() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let first_id = Uuid::new_v4();
    let recovery_id = Uuid::new_v4();
    let mut first = WorkspaceSessionTab::new(PathBuf::from("same.md"), true);
    first.state = WorkspaceSessionPaneViewState {
        selection: Some(WorkspaceSessionSelection {
            start: 9,
            end: 2,
            reversed: true,
            anchor_affinity: None,
            head_affinity: None,
        }),
        scroll_x: Some(12.0),
        scroll_y: Some(-4.0),
        view_mode: Some("split".to_owned()),
        split_ratio: Some(0.25),
        markdown_fold: Some(serde_json::json!({"heading": 2})),
        markdown_folds: Vec::new(),
        table_layout: Some(serde_json::json!({"columns": [0.4, 0.6]})),
        forward: (0..40).map(|value| serde_json::json!(value)).collect(),
        back: (0..40).map(|value| serde_json::json!(value)).collect(),
        reading_anchor: Some(WorkspaceSessionReadingAnchor {
            view_mode: Some("split".to_owned()),
            revision: Some(7),
            rendered: Some(WorkspaceSessionReadingPosition {
                source_offset: 42,
                block_id: Some(Uuid::new_v4()),
                block_offset: 3,
                block_progress: 0.25,
                viewport_offset: -12.0,
                context: Some("目标上下文".to_owned()),
                context_anchor_offset: Some(6),
                horizontal_offset: Some(0.0),
                code_line: Some(12),
                table_row: None,
            }),
            source: None,
        }),
    };
    let recovery = WorkspaceSessionTab::recovery(recovery_id, false);
    let mut session = session_with_tabs(first_id, vec![first], 0, None);
    let left = session.focused_pane;
    let right = WorkspaceSessionPaneId::new();
    session
        .panes
        .insert(right, WorkspaceSessionPane::new(vec![recovery], None));
    session.root = WorkspaceSessionPaneNode::Split {
        axis: WorkspaceSessionSplitAxis::Vertical,
        ratio: 0.1,
        first: Box::new(WorkspaceSessionPaneNode::Leaf(left)),
        second: Box::new(WorkspaceSessionPaneNode::Leaf(right)),
    };
    session.focused_pane = right;
    store.upsert(&session)?;

    let restored = store.read()?;
    let restored = &restored[0];
    assert!(matches!(
        &restored.root,
        WorkspaceSessionPaneNode::Split {
            axis: WorkspaceSessionSplitAxis::Vertical,
            ratio,
            ..
        } if (*ratio - 0.1).abs() < f32::EPSILON
    ));
    assert_eq!(restored.panes.len(), 2);
    assert_eq!(restored.focused_pane, right);
    let focused = restored
        .panes
        .get(&right)
        .ok_or_else(|| anyhow::anyhow!("missing right pane"))?;
    assert!(
        matches!(focused.tabs[0].document, WorkspaceSessionDocumentRef::Recovery(id) if id == recovery_id)
    );
    assert_eq!(focused.active_tab, Some(focused.tabs[0].id));
    let left = restored
        .panes
        .get(&left)
        .ok_or_else(|| anyhow::anyhow!("missing left pane"))?;
    let state = &left.tabs[0].state;
    assert_eq!(state.forward.len(), 32);
    assert_eq!(state.back.len(), 32);
    assert_eq!(state.split_ratio, Some(0.25));
    let reading = state
        .reading_anchor
        .as_ref()
        .expect("reading anchor roundtrip");
    assert_eq!(reading.revision, Some(7));
    let rendered = reading.rendered.as_ref().expect("rendered anchor");
    assert_eq!(rendered.source_offset, 42);
    assert_eq!(rendered.block_offset, 3);
    assert!((rendered.block_progress - 0.25).abs() < f32::EPSILON);
    assert_eq!(rendered.context.as_deref(), Some("目标上下文"));
    assert_eq!(rendered.code_line, Some(12));
    assert_eq!(rendered.table_row, None);
    assert_eq!(
        state
            .selection
            .as_ref()
            .map(|value| (value.start, value.end)),
        Some((2, 9))
    );
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(store.dirs().workspace_session_file())?)?;
    assert_eq!(json["version"], serde_json::json!(10));
    assert!(json["windows"][0].get("tabs").is_none());
    Ok(())
}

#[test]
fn same_pane_paths_are_deduplicated_but_other_panes_and_windows_keep_them() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    let mut session = session_with_tabs(
        first_id,
        vec![
            tab("same.md", false),
            tab("same.md", true),
            tab("other.md", false),
        ],
        0,
        None,
    );
    let left = session.focused_pane;
    let right = WorkspaceSessionPaneId::new();
    session.panes.insert(
        right,
        WorkspaceSessionPane::new(vec![tab("same.md", false)], None),
    );
    session.root = WorkspaceSessionPaneNode::Split {
        axis: WorkspaceSessionSplitAxis::Horizontal,
        ratio: 0.5,
        first: Box::new(WorkspaceSessionPaneNode::Leaf(left)),
        second: Box::new(WorkspaceSessionPaneNode::Leaf(right)),
    };
    store.upsert(&session)?;
    store.upsert(&session_with_tabs(
        second_id,
        vec![tab("same.md", false)],
        0,
        None,
    ))?;
    let restored = store.read()?;
    assert_eq!(restored.len(), 2);
    let first = restored
        .iter()
        .find(|value| value.id == first_id)
        .ok_or_else(|| anyhow::anyhow!("first missing"))?;
    assert_eq!(first.panes.get(&left).map(|pane| pane.tabs.len()), Some(2));
    assert_eq!(first.panes.get(&right).map(|pane| pane.tabs.len()), Some(1));
    Ok(())
}

#[test]
fn malformed_v10_pane_references_fail_closed() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    let missing = WorkspaceSessionPaneId::new();
    write_registry(
        &store,
        serde_json::json!({
            "version": 10,
            "windows": [{
                "id": id,
                "root": {"leaf": missing},
                "panes": {},
                "focused_pane": missing
            }]
        })
        .to_string(),
    )?;
    assert!(store.read().is_err());
    Ok(())
}

#[test]
fn malformed_v10_view_ids_fail_closed() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    let pane_id = Uuid::new_v4();
    let nil = Uuid::nil();
    let base = |tabs: serde_json::Value| {
        serde_json::json!({
            "version": 10,
            "windows": [{
                "id": id,
                "root": {"leaf": pane_id},
                "panes": {
                    pane_id.to_string(): {"tabs": tabs, "active_tab": nil}
                },
                "focused_pane": pane_id
            }]
        })
    };

    write_registry(
        &store,
        base(serde_json::json!([{
            "id": nil,
            "document": {"file": "nil.md"},
            "state": {}
        }]))
        .to_string(),
    )?;
    assert!(store.read().is_err());

    let duplicate = Uuid::new_v4();
    write_registry(
        &store,
        base(serde_json::json!([
            {"id": duplicate, "document": {"file": "a.md"}, "state": {}},
            {"id": duplicate, "document": {"file": "b.md"}, "state": {}}
        ]))
        .to_string(),
    )?;
    assert!(store.read().is_err());
    Ok(())
}

#[test]
fn reading_anchor_is_optional_normalized_and_legacy_sessions_keep_pixel_scroll() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let mut cell = tab("reading.md", false);
    cell.state.scroll_y = Some(-120.0);
    cell.state.reading_anchor = Some(WorkspaceSessionReadingAnchor {
        view_mode: Some("unsupported".to_owned()),
        revision: Some(9),
        rendered: Some(WorkspaceSessionReadingPosition {
            source_offset: 88,
            block_id: Some(Uuid::nil()),
            block_offset: 4,
            block_progress: 7.0,
            viewport_offset: f32::INFINITY,
            context: Some("长".repeat(400)),
            context_anchor_offset: Some(4),
            horizontal_offset: Some(f32::NAN),
            code_line: Some(12),
            table_row: Some(3),
        }),
        source: None,
    });
    let session = session_with_tabs(Uuid::new_v4(), vec![cell], 0, None);
    store.upsert(&session)?;

    let restored = store.read()?;
    let state = &restored[0].focused().expect("pane").tabs[0].state;
    let anchor = state
        .reading_anchor
        .as_ref()
        .expect("reading anchor remains optional but present");
    assert!(anchor.view_mode.is_none());
    let rendered = anchor.rendered.as_ref().expect("rendered position");
    assert_eq!(rendered.block_id, None);
    assert_eq!(rendered.block_progress, 1.0);
    assert_eq!(rendered.viewport_offset, 0.0);
    assert!(
        rendered
            .context
            .as_ref()
            .is_some_and(|value| value.len() <= 256)
    );
    assert_eq!(rendered.horizontal_offset, None);
    assert_eq!(rendered.code_line, Some(12));
    assert_eq!(rendered.table_row, None);

    // Simulate a legacy session with optional fields removed: decoding still succeeds, and the pixel scroll position is preserved as a fallback.
    let file = store.dirs().workspace_session_file();
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
    assert!(remove_key_recursive(&mut json, "reading_anchor"));
    fs::write(&file, serde_json::to_vec(&json)?)?;
    let legacy = store.read()?;
    let state = &legacy[0].focused().expect("pane").tabs[0].state;
    assert!(state.reading_anchor.is_none());
    assert_eq!(state.scroll_y, Some(-120.0));
    Ok(())
}

fn remove_key_recursive(value: &mut serde_json::Value, key: &str) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            if map.remove(key).is_some() {
                return true;
            }
            map.values_mut()
                .any(|value| remove_key_recursive(value, key))
        }
        serde_json::Value::Array(values) => values
            .iter_mut()
            .any(|value| remove_key_recursive(value, key)),
        _ => false,
    }
}

#[test]
fn opaque_validation_enforces_exact_limits_linearly_on_wide_and_deep_payloads() -> Result<()> {
    let (_temporary, store) = temporary_store()?;

    // Wide object right under the 64 KiB opaque byte limit (16 keys * 4000 bytes + framing).
    let mut wide_map = serde_json::Map::new();
    for i in 0..15 {
        wide_map.insert(
            format!("k{i:02}"),
            serde_json::Value::String("x".repeat(4000)),
        );
    }
    let mut ok_cell = tab("wide-ok.md", false);
    ok_cell.state.markdown_fold = Some(serde_json::Value::Object(wide_map.clone()));
    let ok_session = session_with_tabs(Uuid::new_v4(), vec![ok_cell], 0, None);
    store.upsert(&ok_session)?;

    // Push slightly over 64 KiB using escaping (each quote serializes to 2 bytes,
    // so min_bytes_budget passes and the exact CountingWriter pass rejects it).
    let mut escaped_map = serde_json::Map::new();
    for i in 0..10 {
        escaped_map.insert(
            format!("q{i:02}"),
            serde_json::Value::String("\"".repeat(3800)),
        );
    }
    let mut escaped_over_cell = tab("wide-escaped-over.md", false);
    escaped_over_cell.state.markdown_fold = Some(serde_json::Value::Object(escaped_map));
    assert!(
        store
            .upsert(&session_with_tabs(
                Uuid::new_v4(),
                vec![escaped_over_cell],
                0,
                None
            ))
            .is_err()
    );

    // Depth 17 must fail with depth limit error.
    let mut deep = serde_json::json!(1);
    for _ in 0..17 {
        deep = serde_json::json!([deep]);
    }
    let mut deep_cell = tab("deep-over.md", false);
    deep_cell.state.table_layout = Some(deep);
    let err = store
        .upsert(&session_with_tabs(Uuid::new_v4(), vec![deep_cell], 0, None))
        .expect_err("depth 17 must be rejected");
    assert!(err.to_string().contains("depth limit"));

    // Depth 14 wide binary tree exceeding 64 KiB must be rejected quickly without O(N^2) blowup.
    let mut nested = serde_json::json!([1, 2, 3, 4]);
    for _ in 0..13 {
        nested = serde_json::json!([nested.clone(), nested]);
    }
    let mut blowup_cell = tab("deep-wide-over.md", false);
    blowup_cell.state.markdown_fold = Some(nested);
    let err = store
        .upsert(&session_with_tabs(
            Uuid::new_v4(),
            vec![blowup_cell],
            0,
            None,
        ))
        .expect_err("oversized nested tree must be rejected");
    assert!(err.to_string().contains("size limit"));

    Ok(())
}
