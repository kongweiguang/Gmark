// @author kongweiguang

//! Recent-file persistence and menu refresh.

use super::*;

use std::time::Duration;

use futures::future::{Either, select};

const RECENT_HISTORY_DEADLINE: Duration = Duration::from_secs(30);

/// The startup menu first uses an empty snapshot, then a worker reads the bounded history and returns to the UI to install results.
// Rationale: menu initialization happens before the first frame, so slow-disk history reads must not occupy GPUI callbacks.
pub(crate) fn load_recent_files_in_background(cx: &mut App) {
    cx.spawn(async move |cx| {
        let result = match select(
            cx.background_spawn(async { gmark_config::read_recent_files() }),
            cx.background_executor().timer(RECENT_HISTORY_DEADLINE),
        )
        .await
        {
            Either::Left((result, _timer)) => result,
            Either::Right((_elapsed, _reading)) => {
                eprintln!("timed out reading recent file history");
                return;
            }
        };
        match result {
            Ok(recent_files) => {
                cx.update(|cx| {
                    install_menus_with_recent_files(cx, recent_files);
                    cx.refresh_windows();
                });
            }
            Err(error) => eprintln!("failed to read recent file history: {error}"),
        }
    })
    .detach();
}

/// Successful file operations hand history read-modify-write to a dedicated worker and refresh menus with the returned snapshot.
// Rationale: history files may live on slow disks, and the config layer must lock the entire read-modify-write transaction.
pub(crate) fn record_recent_file_and_refresh(path: &Path, cx: &mut App) {
    let path = path.to_path_buf();
    cx.spawn(async move |cx| {
        let result = match select(
            cx.background_spawn(async move { gmark_config::record_recent_file(&path) }),
            cx.background_executor().timer(RECENT_HISTORY_DEADLINE),
        )
        .await
        {
            Either::Left((result, _timer)) => result,
            Either::Right((_elapsed, _writing)) => {
                eprintln!("timed out updating recent file history");
                return;
            }
        };
        match result {
            Ok(recent_files) => {
                cx.update(|cx| {
                    install_menus_with_recent_files(cx, recent_files);
                    cx.refresh_windows();
                });
            }
            Err(error) => eprintln!("failed to update recent file history: {error}"),
        }
    })
    .detach();
}

/// Missing history entries are removed in the worker, preserving the ordering between UI hints and persistent cleanup.
// Rationale: even deleting a single history line rewrites the whole file, so it must not run on the menu action thread.
pub(crate) fn remove_recent_file_and_refresh(path: &Path, cx: &mut App) {
    let path = path.to_path_buf();
    cx.spawn(async move |cx| {
        let result = match select(
            cx.background_spawn(async move { gmark_config::remove_recent_file(&path) }),
            cx.background_executor().timer(RECENT_HISTORY_DEADLINE),
        )
        .await
        {
            Either::Left((result, _timer)) => result,
            Either::Right((_elapsed, _writing)) => {
                eprintln!("timed out removing recent file history");
                return;
            }
        };
        match result {
            Ok(recent_files) => {
                cx.update(|cx| {
                    install_menus_with_recent_files(cx, recent_files);
                    cx.refresh_windows();
                });
            }
            Err(error) => eprintln!("failed to remove recent file history: {error}"),
        }
    })
    .detach();
}
