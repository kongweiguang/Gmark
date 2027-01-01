// @author kongweiguang

//! Session registry v10-only policy: explicitly reject v1-v9 and the legacy single-window format.

use anyhow::Result;
use uuid::Uuid;

use super::{temporary_store, write_registry};

#[test]
fn rejects_legacy_v1_through_v9_registries() -> Result<()> {
    let (_temporary, store) = temporary_store()?;

    write_registry(
        &store,
        r#"{"version":1,"tabs":[{"path":"v1.md","pinned":true}],"active_index":0}"#,
    )?;
    let err = store.read().expect_err("v1 registry must be rejected");
    assert!(
        format!("{err:#}").contains("unsupported workspace session registry version 1"),
        "unexpected v1 error: {err:#}"
    );

    for version in 2..=9 {
        let id = Uuid::new_v4();
        let contents = format!(
            r#"{{"version":{version},"windows":[{{"id":"{id}","tabs":[{{"path":"v{version}.md","pinned":false}}],"active_index":0}}]}}"#
        );
        write_registry(&store, contents)?;
        let err = store.read().expect_err("pre-v10 registry must be rejected");
        assert!(
            format!("{err:#}").contains(&format!(
                "unsupported workspace session registry version {version}"
            )),
            "unexpected v{version} error: {err:#}"
        );
    }
    Ok(())
}

#[test]
fn rejects_v9_registry_with_board_marker() -> Result<()> {
    let (_temporary, store) = temporary_store()?;
    let id = Uuid::new_v4();
    write_registry(
        &store,
        format!(
            r#"{{"version":9,"windows":[{{"id":"{id}","tabs":[{{"path":"board.gboard","pinned":false,"view_mode":"board","board":{{}}}}],"active_index":0}}]}}"#
        ),
    )?;
    let err = store
        .read()
        .expect_err("v9 board registry must be rejected");
    assert!(
        format!("{err:#}").contains("unsupported workspace session registry version 9"),
        "unexpected v9 error: {err:#}"
    );
    Ok(())
}
