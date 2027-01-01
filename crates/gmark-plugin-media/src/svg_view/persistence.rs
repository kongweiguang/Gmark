// @author kongweiguang

//! Shared-lease SVG persistence helpers (`prepare_save`, `execute_save`, `discard_unsaved`,
//! `reload_from_disk`, encoding & external-conflict reporting) so dirty edits made in
//! Source mode are safely preserved or discarded when saving or closing from SVG Preview.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};
use gmark_application::workflows::EncodingConversionGate;
use gmark_document_core::{DocumentRevision, TextEncoding};
use gmark_document_runtime::{ControllerError, DocumentViewInstanceId, SaveFailureCode};
use gmark_paged_document::{ExternalChange, SearchCancellation};
use gmark_plugin_sdk::{DiscardOutcome, NoticeLevel, PaneItemEvent, PreparedSave, SaveMode};
use gpui::{Context, SharedString, Window};

use super::{SvgPreviewView, SvgSourceBacking};
use crate::i18n::MediaStrings;
use crate::svg_raster::read_bounded_svg_bytes;

impl SvgPreviewView {
    /// Returns the active text encoding of the backing shared SVG document (UTF-8 for standalone).
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.backing
            .shared_handle()
            .and_then(|(handle, _)| {
                handle
                    .lock()
                    .ok()
                    .map(|controller| controller.session().encoding().clone())
            })
            .unwrap_or(TextEncoding::Utf8 { bom: false })
    }

    /// Return the current content revision of the shared SVG document; `None` for a standalone byte preview with no shared controller,
    /// so workbench encoding confirmation can check whether another view modified the body before confirmation.
    #[must_use]
    pub fn content_revision(&self) -> Option<DocumentRevision> {
        self.backing.shared_handle().and_then(|(handle, _)| {
            handle
                .lock()
                .ok()
                .map(|controller| DocumentRevision(controller.session().revision()))
        })
    }

    /// Returns whether the backing shared SVG file has diverged externally on disk.
    #[must_use]
    pub fn has_external_conflict(&self) -> bool {
        self.backing
            .shared_handle()
            .and_then(|(handle, _)| {
                handle
                    .lock()
                    .ok()
                    .and_then(|controller| controller.session().external_change().ok())
            })
            .is_some_and(|change| !matches!(change, ExternalChange::Unchanged))
    }

    /// Reloads bounded SVG bytes from disk (for standalone views) and clears the raster cache.
    ///
    /// Records localized error diagnostics on failure instead of silently discarding I/O errors.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.invalidate_raster_cache(cx);
        if let SvgSourceBacking::Standalone { bytes, revision } = &mut self.backing
            && let Some(path) = self.path.as_deref()
        {
            match read_bounded_svg_bytes(path) {
                Ok(loaded) => {
                    *bytes = Ok(Arc::from(loaded));
                    *revision = revision.saturating_add(1);
                    self.deleted_from_disk = false;
                }
                Err(error) => {
                    let message = MediaStrings::for_app(cx)
                        .reload_failed_notice(&error.to_string())
                        .to_string();
                    self.last_error = Some(message);
                    cx.notify();
                    return Err(error);
                }
            }
        }
        self.last_error = None;
        cx.notify();
        Ok(())
    }

    /// Evaluates save readiness for a shared-lease SVG preview, mirroring `SourceSurfaceView`.
    ///
    /// Standalone byte-only previews have no shared `DocumentController` and explicitly report
    /// `PreparedSave::Unsupported`.
    pub fn prepare_save(&self, mode: SaveMode) -> Result<PreparedSave> {
        if matches!(self.backing, SvgSourceBacking::Standalone { .. }) {
            return Ok(PreparedSave::Unsupported(
                "standalone SVG preview cannot be saved".to_owned(),
            ));
        }

        let encoding = self.encoding();
        let dirty = self.is_dirty();
        let (target_path, explicit_utf8, is_save_as) = match mode {
            SaveMode::Save => {
                if !dirty {
                    return Ok(PreparedSave::NotDirty);
                }
                let Some(path) = self.path.clone() else {
                    return Ok(PreparedSave::NeedsSaveAs);
                };
                (path, false, false)
            }
            SaveMode::SaveAs(path) => (path, false, true),
            SaveMode::SaveAsUtf8(path) => (path, true, true),
        };

        if !is_save_as && self.has_external_conflict() {
            return Ok(PreparedSave::NeedsExternalConflictResolution { target_path });
        }
        if !explicit_utf8 && EncodingConversionGate::requires_confirmation(&encoding) {
            return Ok(PreparedSave::NeedsEncodingConfirmation {
                target_path,
                encoding,
            });
        }
        Ok(PreparedSave::Ready {
            target_path,
            encoding: if explicit_utf8 {
                TextEncoding::Utf8 { bom: false }
            } else {
                encoding
            },
            convert_to_utf8: explicit_utf8,
        })
    }

    /// Atomically persists the SVG document (shared-lease or standalone) to `target_path`.
    pub fn execute_save(
        &mut self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if let SvgSourceBacking::Standalone { bytes, .. } = &self.backing {
            let data = match bytes {
                Ok(data) => Arc::clone(data),
                Err(error) => bail!("{error}"),
            };
            if let Some(parent) = target_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(target_path, &data)?;
            self.path = Some(target_path.to_path_buf());
            self.deleted_from_disk = false;
            self.last_error = None;
            self.invalidate_raster_cache(cx);
            self.emit_pane_event(
                PaneItemEvent::TitleChanged {
                    item_id: self.item_id,
                    title: self.title(),
                },
                window,
                cx,
            );
            self.emit_pane_event(
                PaneItemEvent::AccessibilityChanged {
                    item_id: self.item_id,
                },
                window,
                cx,
            );
            cx.notify();
            return Ok(());
        }
        let Some((handle, _)) = self.backing.shared_handle() else {
            bail!("standalone SVG preview cannot be saved");
        };

        if convert_to_utf8 && EncodingConversionGate::requires_confirmation(&self.encoding()) {
            let tx_id = handle
                .next_transaction_id()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            handle
                .set_encoding(
                    DocumentViewInstanceId::new(),
                    tx_id,
                    TextEncoding::Utf8 { bom: false },
                )
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        }

        let is_save_as = self
            .path
            .as_deref()
            .is_none_or(|existing| existing != target_path)
            || !target_path.exists();
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let snapshot = match handle
            .request_save_snapshot()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?
        {
            Some(snapshot) => snapshot,
            None => bail!("a save operation is already in flight"),
        };

        let cancel = SearchCancellation::default();
        let write_result = if is_save_as {
            snapshot.save_as_atomic_cancellable(target_path, &cancel)
        } else {
            snapshot.save_atomic_cancellable(target_path, &cancel)
        };

        let saved_identity = match write_result {
            Ok(identity) => identity,
            Err(error) => {
                let _ = handle.fail_save(snapshot.revision, SaveFailureCode::Other);
                self.last_error = Some(error.to_string());
                cx.notify();
                return Err(anyhow::anyhow!(error.to_string()));
            }
        };

        if let Err(error) = handle.complete_save(snapshot.revision, saved_identity) {
            let _ = handle.fail_save(snapshot.revision, SaveFailureCode::Other);
            self.last_error = Some(error.to_string());
            cx.notify();
            return Err(anyhow::anyhow!(error.to_string()));
        }

        let path_changed = self.path.as_deref() != Some(target_path);
        self.path = Some(target_path.to_path_buf());
        self.deleted_from_disk = false;
        self.last_error = None;
        self.invalidate_raster_cache(cx);
        self.emit_pane_event(
            PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty: self.is_dirty(),
            },
            window,
            cx,
        );
        if path_changed {
            self.emit_pane_event(
                PaneItemEvent::TitleChanged {
                    item_id: self.item_id,
                    title: self.title(),
                },
                window,
                cx,
            );
        }
        self.emit_pane_event(
            PaneItemEvent::AccessibilityChanged {
                item_id: self.item_id,
            },
            window,
            cx,
        );
        cx.notify();
        Ok(())
    }

    /// Handles `Ctrl/Cmd+S` (`DocumentCommand::Save`) directly while viewing an SVG preview.
    pub fn handle_save_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let strings = MediaStrings::for_app(cx);
        match self.prepare_save(SaveMode::Save) {
            Ok(PreparedSave::Ready {
                target_path,
                convert_to_utf8,
                ..
            }) => match self.execute_save(&target_path, convert_to_utf8, window, cx) {
                Ok(()) => {
                    self.emit_notice(
                        NoticeLevel::Info,
                        strings.saved_notice(&target_path),
                        window,
                        cx,
                    );
                }
                Err(error) => {
                    self.emit_notice(
                        NoticeLevel::Error,
                        strings.save_failed_notice(&error.to_string()),
                        window,
                        cx,
                    );
                }
            },
            Ok(PreparedSave::NeedsEncodingConfirmation { encoding, .. }) => {
                self.emit_notice(
                    NoticeLevel::Warning,
                    strings.encoding_confirmation_notice(&encoding),
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NeedsExternalConflictResolution { .. }) => {
                self.emit_notice(
                    NoticeLevel::Warning,
                    strings.external_conflict_notice(),
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NeedsSaveAs) => {
                self.emit_notice(
                    NoticeLevel::Info,
                    strings.untitled_save_as_required_notice(),
                    window,
                    cx,
                );
            }
            Ok(PreparedSave::NotDirty) => {}
            Ok(PreparedSave::Unsupported(_)) => {
                self.emit_notice(
                    NoticeLevel::Warning,
                    strings.standalone_save_unsupported_notice(),
                    window,
                    cx,
                );
            }
            Err(error) => {
                self.emit_notice(
                    NoticeLevel::Error,
                    strings.save_failed_notice(&error.to_string()),
                    window,
                    cx,
                );
            }
        }
    }

    /// Safely discards unsaved edits on the shared SVG controller when caller owns all leases.
    pub fn discard_unsaved(
        &mut self,
        expected_owned_leases: usize,
        cx: &mut Context<Self>,
    ) -> Result<DiscardOutcome> {
        let Some((handle, document_id)) = self.backing.shared_handle() else {
            return Ok(DiscardOutcome::NotDirty);
        };
        if !self.is_dirty() {
            return Ok(DiscardOutcome::NotDirty);
        }

        let actual_total = handle.lease_count();
        match handle.discard_current_changes_for_owned_leases(expected_owned_leases) {
            Ok(discarded_dirty) => {
                self.invalidate_raster_cache(cx);
                self.last_error = None;
                cx.notify();
                Ok(DiscardOutcome::Discarded {
                    document_id: Some(document_id),
                    discarded_dirty,
                })
            }
            Err(ControllerError::SharedDocumentStillLeased) => Ok(DiscardOutcome::LeaseMismatch {
                expected_owned_leases,
                actual_total_leases: actual_total,
            }),
            Err(error) => Err(anyhow::anyhow!(error.to_string())),
        }
    }

    pub(super) fn emit_pane_event(
        &self,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sink) = self.hooks.event_sink.clone() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            sink(event, window, cx);
        });
    }

    pub(super) fn emit_notice(
        &self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message: message.into(),
            },
            window,
            cx,
        );
    }
}
