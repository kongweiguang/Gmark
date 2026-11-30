// @author kongweiguang

//! Editor-side GPUI watcher binding forwarding OS watch primitives to `gmark-infrastructure`.

use futures::StreamExt as _;
use gpui::*;

use super::super::Editor;

#[cfg(test)]
pub(crate) use gmark_infrastructure::file_watch::same_watch_path;
pub(crate) use gmark_infrastructure::file_watch::{
    FileWatchGuard, FileWatchSignal, external_conflict_for_snapshot, start_file_watch,
};

impl Editor {
    /// Restarts the debounced watcher for the currently open resident file.
    pub(in crate::editor) fn restart_file_watcher(&mut self, cx: &mut Context<Self>) {
        self.file_watch_task = None;
        self.file_watch_guard = None;
        if self.image_preview_path.is_some() {
            self.external_file_conflict = false;
            return;
        }
        if self.document_host.is_some() {
            // 大文档以 file id、抽样前缀和 generation 区分追加、截断与替换；普通
            // fingerprint watcher 会把合法 tail 追加误报成冲突，因此同一 Tab 只能保留
            // 大文档监控这一条事实来源。
            self.external_file_conflict = false;
            return;
        }
        if self.shared_document {
            return;
        }
        if cfg!(test) {
            return;
        }
        let Some(path) = self.file_path.clone() else {
            return;
        };
        let (guard, mut receiver) = match start_file_watch(path.clone()) {
            Ok(watch) => watch,
            Err(error) => {
                eprintln!("failed to watch '{}': {error}", path.display());
                return;
            }
        };
        self.file_watch_guard = Some(guard);
        self.file_watch_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Some(signal) = receiver.next().await {
                match signal {
                    FileWatchSignal::Error(detail) => {
                        eprintln!("file watcher error for '{}': {detail}", path.display());
                        let _ = this.update(cx, |editor, cx| {
                            if editor.file_path.as_deref() == Some(path.as_path())
                                && !editor.external_file_conflict
                            {
                                editor.external_file_conflict = true;
                                cx.notify();
                            }
                        });
                    }
                    FileWatchSignal::Changed => {
                        let snapshot = this.update(cx, |editor, _cx| {
                            (
                                editor.file_path.clone(),
                                editor.saved_file_fingerprint.clone(),
                            )
                        });
                        let Ok((Some(current_path), Some(expected))) = snapshot else {
                            continue;
                        };
                        if current_path != path {
                            continue;
                        }
                        let fingerprint_path = current_path.clone();
                        let current = cx
                            .background_spawn(async move {
                                crate::recovery::fingerprint_file(&fingerprint_path)
                            })
                            .await;
                        let _ = this.update(cx, |editor, cx| {
                            // 保存、另存或换文件会替换 expected；旧 fingerprint 结果不得回写。
                            let Some(conflict) = external_conflict_for_snapshot(
                                editor.file_path.as_deref(),
                                editor.saved_file_fingerprint.as_ref(),
                                &current_path,
                                &expected,
                                current.as_ref().map_err(|_| ()),
                            ) else {
                                return;
                            };
                            if editor.external_file_conflict != conflict {
                                editor.external_file_conflict = conflict;
                                cx.notify();
                            }
                        });
                    }
                }
            }
        }));
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/editor/file_watch.rs"]
mod tests;
