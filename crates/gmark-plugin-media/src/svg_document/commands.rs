// @author kongweiguang

//! `SvgDocumentView` 的命令分发、保存、重载、派生与辅助操作实现。

use std::path::Path;

use anyhow::Result;
use gmark_document_core::TextEncoding;
use gmark_plugin_sdk::workspace_commands::{
    parse_path_deleted_command, parse_path_renamed_command,
};
use gmark_plugin_sdk::{
    CommandDispatchResult, DiscardOutcome, DocumentCommand, NoticeLevel, PaneItemEvent, PaneItemId,
    PreparedSave, SaveMode,
};
use gmark_plugin_source::SourceSurfaceView;
use gpui::{App, AppContext as _, Context, Entity, SharedString, Window};

use super::{SvgDocumentView, SvgViewMode};
use crate::handle::parse_save_as_path_command;
use crate::i18n::MediaStrings;
use crate::svg_view::SvgPreviewView;
use crate::zoom::MediaZoomAction;

impl SvgDocumentView {
    /// 为分窗/复制视图派生共享同一底层 `DocumentController` 的新 `SvgDocumentView` 实例。
    pub fn fork_document_view(
        entity: &Entity<Self>,
        next_id: PaneItemId,
        cx: &mut App,
    ) -> Result<(Entity<Self>, Entity<SvgPreviewView>)> {
        let (state, hooks, source) = {
            let current = entity.read(cx);
            (
                current.serialize_view_state(cx),
                current.hooks.clone(),
                current.source.clone(),
            )
        };
        let config = Self::source_config(next_id, &hooks);
        let forked_source = SourceSurfaceView::fork_entity(&source, config, cx)?;
        let doc =
            cx.new(|cx| Self::from_source_entity(next_id, forked_source, Some(&state), hooks, cx));
        let preview = doc.read(cx).preview.clone();
        Ok((doc, preview))
    }

    /// 分发 `DocumentCommand`：统一处理模式切换、缩放、另存为、工作区重命名/删除与源码编辑命令。
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if let Some((_old_path, new_path)) = parse_path_renamed_command(&cmd) {
            let sync_path = new_path.clone();
            let _ = self
                .source
                .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
            self.preview
                .update(cx, |prev, cx| prev.sync_path_from_host(Some(sync_path), cx));
            return CommandDispatchResult::Handled;
        }
        if let Some(deleted_path) = parse_path_deleted_command(&cmd) {
            // 仅由 `preview.handle_path_deleted` 发出唯一一条本地化删除告警，`source` 静默同步外部冲突态防重复弹窗。
            self.source
                .update(cx, |src, cx| src.set_external_conflict(true, cx));
            self.preview.update(cx, |prev, cx| {
                prev.handle_path_deleted(&deleted_path, window, cx)
            });
            return CommandDispatchResult::Handled;
        }

        match cmd {
            DocumentCommand::ToggleViewMode => {
                if self.can_preview(cx) {
                    let next = self.mode.next_cycle();
                    self.set_mode(next, Some(window), cx);
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(mode) => {
                if let Some(target) = SvgViewMode::from_mode_str(&mode) {
                    if target != SvgViewMode::Source && !self.can_preview(cx) {
                        return CommandDispatchResult::Unsupported(format!(
                            "paged SVG does not support view mode '{mode}'"
                        ));
                    }
                    self.set_mode(target, Some(window), cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "SVG document does not support view mode '{mode}'"
                    ))
                }
            }
            DocumentCommand::Custom(ref name) if parse_zoom_command(name).is_some() => {
                if let Some(action) = parse_zoom_command(name) {
                    self.preview.update(cx, |prev, cx| {
                        prev.apply_zoom_action_with_last_fit(action, cx)
                    });
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::Custom(ref name)
                if name.starts_with(crate::handle::SAVE_AS_PATH_COMMAND_PREFIX) =>
            {
                if let Some(target_path) = parse_save_as_path_command(name) {
                    let result = self.execute_save(&target_path, false, window, cx);
                    let strings = MediaStrings::for_app(cx);
                    match result {
                        Ok(()) => self.emit_notice(
                            NoticeLevel::Info,
                            strings.saved_as_notice(&target_path),
                            window,
                            cx,
                        ),
                        Err(error) => self.emit_notice(
                            NoticeLevel::Error,
                            strings.save_failed_notice(&error.to_string()),
                            window,
                            cx,
                        ),
                    }
                } else {
                    self.preview.update(cx, |prev, cx| {
                        prev.emit_save_as_empty_path_error(window, cx)
                    });
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::Save | DocumentCommand::SaveAs => {
                let res = self
                    .source
                    .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
                let updated_path = self.source.read(cx).file_path();
                self.preview
                    .update(cx, |prev, cx| prev.sync_path_from_host(updated_path, cx));
                res
            }
            DocumentCommand::Custom(ref name)
                if matches!(
                    name.as_str(),
                    "document:reload_from_disk"
                        | "document:overwrite_disk"
                        | "document:convert_encoding_utf8"
                        | "document:keep_original_encoding"
                ) =>
            {
                let res = self
                    .source
                    .update(cx, |src, cx| src.dispatch_document_command(cmd, window, cx));
                self.last_observed_revision = Some(self.source.read(cx).document().revision());
                self.preview
                    .update(cx, |prev, cx| prev.invalidate_raster_cache(cx));
                cx.notify();
                res
            }
            // SVG 文档语法固定，所有视图模式下均拒绝手动语言覆盖以防状态栏与高亮语义错位。
            DocumentCommand::SetSourceLanguage(_) => CommandDispatchResult::Unsupported(
                "source language override is not supported for SVG documents".to_owned(),
            ),
            other => {
                if self.mode == SvgViewMode::Preview {
                    CommandDispatchResult::Unsupported(format!(
                        "SVG preview mode does not support command '{other:?}'"
                    ))
                } else {
                    self.source.update(cx, |src, cx| {
                        src.dispatch_document_command(other, window, cx)
                    })
                }
            }
        }
    }

    /// 预检保存策略，委托内部共享源码控制器。
    pub fn prepare_save(&self, mode: SaveMode, cx: &App) -> Result<PreparedSave> {
        self.source.read(cx).prepare_save(mode)
    }

    /// 执行保存并同步更新内部预览路径与缓存，同时经防重入事件通道上报 `DirtyChanged`/`TitleChanged`。
    pub fn execute_save(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let previous_path = self.source.read(cx).file_path();
        self.source.update(cx, |src, cx| {
            src.execute_save(target_path, convert_to_utf8, cx)
        })?;
        let (new_path, is_dirty) = {
            let src = self.source.read(cx);
            (src.file_path(), src.is_dirty())
        };
        let path_changed = previous_path != new_path;
        self.preview
            .update(cx, |prev, cx| prev.sync_path_from_host(new_path, cx));
        let title = self.preview.read(cx).title();
        self.emit_pane_event(
            PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty: is_dirty,
            },
            window,
            cx,
        );
        if path_changed {
            self.emit_pane_event(
                PaneItemEvent::TitleChanged {
                    item_id: self.item_id,
                    title,
                },
                window,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    /// 返回当前文本编码。
    #[must_use]
    pub fn encoding(&self, cx: &App) -> TextEncoding {
        self.source.read(cx).encoding()
    }

    /// 返回是否存在外部磁盘冲突。
    #[must_use]
    pub fn has_external_conflict(&self, cx: &App) -> bool {
        self.source.read(cx).has_external_conflict()
    }

    /// 丢弃未保存修改并通知预览刷新。
    pub fn discard_unsaved(
        &mut self,
        expected_owned_leases: usize,
        cx: &mut Context<Self>,
    ) -> Result<DiscardOutcome> {
        let outcome = self
            .source
            .update(cx, |src, _| src.discard_unsaved(expected_owned_leases))?;
        self.last_observed_revision = Some(self.source.read(cx).document().revision());
        self.preview
            .update(cx, |prev, cx| prev.invalidate_raster_cache(cx));
        cx.notify();
        Ok(outcome)
    }

    /// 清理废弃恢复文件。
    pub fn checkpoint_discarded_recovery(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.source
            .update(cx, |src, _| src.checkpoint_discarded_recovery())
    }

    /// 从磁盘重新加载内容并刷新实时 SVG 预览。
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.source.update(cx, |src, cx| src.reload_from_disk(cx))?;
        self.last_observed_revision = Some(self.source.read(cx).document().revision());
        self.preview
            .update(cx, |prev, cx| prev.invalidate_raster_cache(cx));
        cx.notify();
        Ok(())
    }

    fn emit_pane_event(&self, event: PaneItemEvent, window: &mut Window, cx: &mut App) {
        if let Some(sink) = self.hooks.event_sink.clone() {
            window.defer(cx, move |window, cx| {
                sink(event, window, cx);
            });
        }
    }

    fn emit_notice(
        &self,
        level: NoticeLevel,
        message: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message,
            },
            window,
            cx,
        );
    }
}

fn parse_zoom_command(name: &str) -> Option<MediaZoomAction> {
    match name {
        "media.zoom_out" => Some(MediaZoomAction::ZoomOut),
        "media.actual_size" | "media.zoom_reset" => Some(MediaZoomAction::ActualSize),
        "media.zoom_in" => Some(MediaZoomAction::ZoomIn),
        "media.fit_width" => Some(MediaZoomAction::FitWidth),
        _ => None,
    }
}
