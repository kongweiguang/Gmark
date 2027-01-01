// @author kongweiguang

//! Mermaid/SVG: Scaling and saving large images, canceling the export process, dragging external files into the host's SaveAs request scheduling.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gmark_document_core::FormatId;
use gmark_document_runtime::{DocumentId, atomic_write};
use gmark_ui::svg_size::parse_svg_intrinsic_size;
use gpui::{App, AppContext as _, Context, SharedString, Window};
use uuid::Uuid;

use crate::chrome::ChromeSnapshot;
use crate::contracts::{AnyPaneItem, CommandDispatchResult, DocumentCommand, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{
    DiagramZoomAction, DropReplaceModal, ExportProgressModal, ModalDialogState,
    OverlayRenderCallbacks, resolve_diagram_viewport_size,
};

use super::Workbench;
use super::hooks::{PendingSaveAsTarget, SaveAsPromptRequest, default_filename_for_format_and_ext};

impl Workbench {
    /// Load the Mermaid/SVG large image preview source (supports direct input of `<svg` source code
    /// for persistence to disk or existing SVG file paths). First, clean up any previous temporary
    /// files and state, then parse the actual native dimensions and automatically calculate the
    /// initial scaling ratio based on the viewport size.
    pub(super) fn prepare_diagram_payload(&mut self, payload: &str) {
        self.modal_aux.clear_diagram();
        let trimmed = payload.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed.contains("<svg") {
            let temp_path =
                std::env::temp_dir().join(format!("gmark-mermaid-{}.svg", Uuid::new_v4()));
            if atomic_write(&temp_path, trimmed.as_bytes()).is_ok() {
                self.modal_aux.diagram_svg_path = Some(temp_path.clone());
                self.modal_aux.diagram_temp_file = Some(temp_path);
                self.modal_aux.diagram_svg_source = Some(trimmed.to_owned());
                self.modal_aux.diagram_intrinsic_size = parse_svg_intrinsic_size(trimmed);
                self.modal_aux.diagram_zoom = compute_diagram_fit_zoom(
                    self.modal_aux.diagram_intrinsic_size,
                    self.modal_aux.last_window_viewport,
                );
            }
            return;
        }
        let path = PathBuf::from(trimmed);
        if path.is_file() {
            let source = fs::read_to_string(&path).ok();
            self.modal_aux.diagram_intrinsic_size =
                source.as_deref().and_then(parse_svg_intrinsic_size);
            self.modal_aux.diagram_zoom = compute_diagram_fit_zoom(
                self.modal_aux.diagram_intrinsic_size,
                self.modal_aux.last_window_viewport,
            );
            self.modal_aux.diagram_svg_path = Some(path);
            self.modal_aux.diagram_svg_source = source;
        }
    }

    /// Adjust the zoom ratio of the Mermaid/SVG large image pop-up window: `Reset` will return to the original 100% size, while `Fit` will adapt to the current window viewport.
    pub fn adjust_diagram_zoom(&mut self, action: DiagramZoomAction, cx: &mut Context<Self>) {
        let next = match action {
            DiagramZoomAction::ZoomOut => (self.modal_aux.diagram_zoom - 0.25).clamp(0.25, 4.0),
            DiagramZoomAction::Reset => 1.0,
            DiagramZoomAction::Fit => compute_diagram_fit_zoom(
                self.modal_aux.diagram_intrinsic_size,
                self.modal_aux.last_window_viewport,
            ),
            DiagramZoomAction::ZoomIn => (self.modal_aux.diagram_zoom + 0.25).clamp(0.25, 4.0),
        };
        self.modal_aux.diagram_zoom = next;
        cx.notify();
    }

    /// Adjust the zoom level of the Mermaid/SVG large image pop-up window based on the desired magnification factor. This can be done by using the two-finger pinch gesture on the touchpad, or by using the `Ctrl`/scroll wheel.
    pub fn scale_diagram_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let next = (self.modal_aux.diagram_zoom * factor).clamp(0.25, 4.0);
        if (next - self.modal_aux.diagram_zoom).abs() > f32::EPSILON {
            self.modal_aux.diagram_zoom = next;
            cx.notify();
        }
    }

    /// The native save path selector is displayed, allowing you to save the current Mermaid SVG file to the disk.
    pub fn save_diagram_svg(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(svg_source) = self.modal_aux.diagram_svg_source.clone() else {
            let strings = current_i18n(cx);
            self.push_notice(
                NoticeLevel::Warning,
                SharedString::from(strings.mermaid_export_unavailable.clone()),
                cx,
            );
            return;
        };
        let default_dir = self
            .focused_item()
            .and_then(|item| item.file_path(cx))
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace_slot.workspace_root())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir);
        let prompt = cx.prompt_for_new_path(&default_dir, Some("diagram.svg"));
        cx.spawn(async move |this, cx| {
            let target_path = match prompt.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    let _ = this.update(cx, |wb, cx| {
                        let strings = current_i18n(cx);
                        let msg = strings
                            .export_failed_generic_template
                            .replace("{error}", &error.to_string());
                        wb.push_notice(NoticeLevel::Error, SharedString::from(msg), cx);
                    });
                    return;
                }
            };
            let write_path = target_path.clone();
            let result = cx
                .background_spawn(async move { atomic_write(&write_path, svg_source.as_bytes()) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                let strings = current_i18n(cx);
                match result {
                    Ok(()) => {
                        let msg = strings
                            .export_completed_template
                            .replace("{path}", &target_path.display().to_string());
                        wb.push_notice(NoticeLevel::Info, SharedString::from(msg), cx);
                    }
                    Err(error) => {
                        let msg = strings
                            .export_failed_generic_template
                            .replace("{error}", &error.to_string());
                        wb.push_notice(NoticeLevel::Error, SharedString::from(msg), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Display a cancelable export progress modal, and register a cancel token in the backend; if there are already ongoing previous exports, cancel them together first.
    pub fn begin_export_progress(
        &mut self,
        label: impl Into<SharedString>,
        cancel_flag: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        self.modal_aux.cancel_export();
        self.open_modal(
            ModalDialogState::ExportProgress(ExportProgressModal {
                label: label.into(),
                progress: None,
                cancellable: true,
            }),
            cx,
        );
        self.modal_aux.active_export_cancel = Some(cancel_flag);
    }

    /// The export progress modal will only end and the cancel token will be released when the passed token matches the currently active export. This prevents new exports from being accidentally closed due to race conditions between old tasks.
    pub fn finish_export_progress(
        &mut self,
        cancel_flag: &Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let matches_active = self
            .modal_aux
            .active_export_cancel
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, cancel_flag));
        if !matches_active {
            return false;
        }
        self.modal_aux.active_export_cancel = None;
        if matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ExportProgress(_))
        ) {
            self.close_modal_and_cleanup(window, cx);
        }
        true
    }

    /// Cancel the currently ongoing export task and close the progress dialog box.
    pub fn cancel_active_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal_aux.cancel_export();
        let strings = current_i18n(cx);
        self.close_modal_and_cleanup(window, cx);
        self.push_notice(
            NoticeLevel::Info,
            SharedString::from(strings.export_cancelled.clone()),
            cx,
        );
    }

    /// First, fix the drag-and-drop target and the decision-making process. Then, notify the host after the physical lease expires, ensuring that the host can safely open the document.
    pub fn handle_external_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let valid_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
        if valid_paths.is_empty() {
            return;
        }
        let focused_pane = self.focused_pane_id();
        let mut dropped_dirs = Vec::new();
        let mut remaining_files = Vec::new();
        let focused_is_editable_md = self.focused_item().is_some_and(|item| {
            item.format_id() == FormatId::MARKDOWN && item.capabilities(cx).editable
        });

        for path in valid_paths {
            if path.is_dir() {
                dropped_dirs.push(path);
                continue;
            }
            if focused_is_editable_md && is_image_path(&path) {
                let result = self.dispatch_document_command(
                    DocumentCommand::Custom(format!(
                        "markdown:insert_dropped_image:{}",
                        path.display()
                    )),
                    window,
                    cx,
                );
                if matches!(result, CommandDispatchResult::Handled) {
                    continue;
                }
            }
            remaining_files.push(path);
        }
        if !dropped_dirs.is_empty()
            && let Some(folder_handler) = self.host_hooks.on_external_folder_drop.clone()
        {
            window.defer(cx, move |window, cx| {
                folder_handler(dropped_dirs, window, cx)
            });
        }
        if remaining_files.is_empty() {
            return;
        }

        let focused_dirty = self.focused_item().is_some_and(|item| item.is_dirty(cx));
        if focused_dirty
            && let Some(target_tab) = self.pane_tree.focused_tab().map(|tab| tab.tab_id)
        {
            self.open_modal(
                ModalDialogState::DropReplace(DropReplaceModal {
                    target_pane: focused_pane,
                    target_tab,
                    incoming_paths: remaining_files,
                }),
                cx,
            );
            return;
        }

        if let Some(handler) = self.host_hooks.on_external_drop.clone() {
            window.defer(cx, move |window, cx| {
                handler(remaining_files, false, focused_pane, None, window, cx)
            });
        }
    }

    /// Capture the original document identity during the current shutdown process, and then delay notifying the host to prevent reentrancy during the write-back process.
    pub(super) fn trigger_host_save_as(
        &mut self,
        is_close_workflow: bool,
        document_id: Option<DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let item = if let Some(doc_id) = document_id {
            let single_target = self.active_close.as_ref().and_then(|wf| wf.single_target);
            self.find_representative_item(doc_id, single_target, cx)
        } else {
            self.focused_item()
        };
        let Some(item) = item else {
            return false;
        };
        self.trigger_host_save_as_for_item(&item, is_close_workflow, document_id, window, cx)
    }

    /// Construct and async-upload the request for the specified entry; the target pane/tag remains fixed to the entry rather than updating the current focus.
    ///
    /// The unnamed fallback and the host encoding confirmation entry must reuse this path after encoding confirmation, to prevent incorrect storage due to focus switching.
    pub(super) fn trigger_host_save_as_for_item(
        &mut self,
        item: &AnyPaneItem,
        is_close_workflow: bool,
        document_id: Option<DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handler) = self.host_hooks.on_save_as_request.clone() else {
            return false;
        };
        let Some((target_pane, entry)) = self
            .pane_tree
            .all_tabs()
            .into_iter()
            .find(|(_, entry)| entry.item.item_id() == item.item_id())
        else {
            return false;
        };
        let target_tab = entry.tab_id;
        let target_item = item.item_id();
        let format_id = Some(item.format_id());
        let title = item.title(cx).to_string();
        let suggested_dir = item
            .file_path(cx)
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace_slot.workspace_root());
        let suggested_ext = if item.file_path(cx).is_none() {
            item.suggested_save_extension(cx)
        } else {
            None
        };
        let suggested_name = default_filename_for_format_and_ext(
            format_id.clone(),
            suggested_ext.as_deref(),
            &title,
        );
        let request = SaveAsPromptRequest {
            request_id: uuid::Uuid::new_v4(),
            target_pane,
            target_tab,
            target_item,
            close_workflow_id: self
                .active_close
                .as_ref()
                .filter(|_| is_close_workflow)
                .map(|wf| wf.id),
            is_close_workflow,
            document_id,
            suggested_name,
            suggested_dir,
            format_id,
        };
        let effective_document_id = document_id.or_else(|| item.shared_document_id(cx));
        self.host_hooks.pending_save_as.insert(
            request.request_id,
            PendingSaveAsTarget {
                target_pane,
                target_tab,
                target_item,
                document_id: effective_document_id,
            },
        );
        let weak = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let valid = weak
                .read_with(cx, |wb, _| wb.save_as_request_is_current(&request))
                .unwrap_or(false);
            if valid {
                handler(request, window, cx);
            } else {
                let _ = weak.update(cx, |wb, cx| {
                    let _ = wb.take_save_as_request(&request, cx);
                });
            }
        });
        true
    }

    /// Returns whether the export cancel token has been canceled so far (for testing assertions).
    #[must_use]
    pub fn is_export_cancelled(&self) -> bool {
        self.modal_aux
            .active_export_cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    pub(super) fn build_overlay_callbacks(
        &self,
        snapshot: &ChromeSnapshot,
        cx: &Context<Self>,
    ) -> OverlayRenderCallbacks {
        let weak = cx.entity().downgrade();
        let make = |f: fn(&mut Workbench, &mut Window, &mut Context<Workbench>)| {
            let entity = weak.clone();
            Some(Box::new(move |window: &mut Window, cx: &mut App| {
                let _ = entity.update(cx, |this, cx| f(this, window, cx));
            })
                as Box<dyn Fn(&mut Window, &mut App) + 'static>)
        };

        let weak_dismiss_transient = weak.clone();
        let weak_command = weak.clone();
        let weak_select_command = weak.clone();
        let weak_table_adj = weak.clone();
        let weak_drop_replace = weak.clone();
        let weak_drop_new = weak.clone();
        let weak_zoom = weak.clone();
        let weak_zoom_factor = weak.clone();
        let weak_conflict = weak.clone();

        OverlayRenderCallbacks {
            on_conflict_chooser_action: Some(Box::new(move |action, window, cx| {
                let _ = weak_conflict.update(cx, |this, cx| {
                    this.handle_conflict_chooser_action(action, window, cx);
                });
            })),
            on_unsaved_save: make(|this, window, cx| {
                let _ = this.confirm_close_save(window, cx);
            }),
            on_unsaved_discard: make(|this, window, cx| {
                let _ = this.confirm_close_discard(window, cx);
            }),
            on_dismiss_modal: make(Workbench::cancel_close_workflow),
            on_dismiss_transient: Some(Box::new(move |window, cx| {
                let _ = weak_dismiss_transient.update(cx, |this, cx| {
                    let _ = this.complete_transient_overlay_command(None, window, cx);
                });
            })),
            on_execute_command: Some(Box::new(move |command, window, cx| {
                let _ = weak_command.update(cx, |this, cx| {
                    let _ = this.complete_transient_overlay_command(Some(command), window, cx);
                });
            })),
            on_select_command: Some(Box::new(move |command, window, cx| {
                let _ = weak_select_command.update(cx, |this, cx| {
                    let _ = this.dispatch_transient_command_without_close(command, window, cx);
                });
            })),
            on_external_conflict_reload: make(Workbench::handle_external_conflict_reload),
            on_external_conflict_overwrite: make(Workbench::handle_external_conflict_overwrite),
            on_external_conflict_save_as: make(Workbench::handle_external_conflict_save_as),
            on_encoding_convert_utf8: make(Workbench::handle_encoding_convert_utf8),
            on_encoding_keep_original: make(Workbench::handle_encoding_keep_original),
            on_drop_replace_tab: Some(Box::new(move |window, cx| {
                let _ = weak_drop_replace.update(cx, |this, cx| {
                    this.handle_drop_replace_choice(true, window, cx);
                });
            })),
            on_drop_open_new_tab: Some(Box::new(move |window, cx| {
                let _ = weak_drop_new.update(cx, |this, cx| {
                    this.handle_drop_replace_choice(false, window, cx);
                });
            })),
            on_table_insert_adjust: Some(Box::new(move |dr, dc, _window, cx| {
                let _ = weak_table_adj.update(cx, |this, cx| {
                    this.adjust_table_insert_dimensions(dr, dc, cx);
                });
            })),
            on_table_insert_confirm: make(Workbench::confirm_table_insert),
            on_table_fragment_merge_confirm: make(Workbench::confirm_table_fragment_merge),
            on_resource_title_confirm: make(Workbench::confirm_resource_title),
            resource_title_input: self.modal_aux.resource_title_input.clone(),
            diagram_zoom: self.modal_aux.diagram_zoom,
            diagram_svg_path: self.modal_aux.diagram_svg_path.clone(),
            diagram_intrinsic_size: self.modal_aux.diagram_intrinsic_size,
            window_viewport_size: self.modal_aux.last_window_viewport,
            on_diagram_zoom: Some(Box::new(move |action, window, cx| {
                let vp = window.viewport_size();
                let _ = weak_zoom.update(cx, |this, cx| {
                    this.modal_aux.last_window_viewport =
                        Some((f32::from(vp.width), f32::from(vp.height)));
                    this.adjust_diagram_zoom(action, cx);
                });
            })),
            on_diagram_zoom_factor: Some(Box::new(move |factor, _window, cx| {
                let _ = weak_zoom_factor.update(cx, |this, cx| {
                    this.scale_diagram_zoom(factor, cx);
                });
            })),
            on_diagram_save_svg: make(Workbench::save_diagram_svg),
            on_export_cancel: make(Workbench::cancel_active_export),
            active_status_mode: snapshot
                .active_mode
                .map(|mode| SharedString::from(mode.as_str()))
                .or_else(|| snapshot.status_bar.mode_label.clone()),
            active_status_line_ending: snapshot.status_bar.line_ending_label.clone(),
            status_picker_selected: self.modal_aux.status_picker_selected,
            status_picker_scroll_handle: self.status_picker_scroll_handle.clone(),
            status_picker_search_input: self.modal_aux.status_picker_runtime.search_input.clone(),
            viewport_height: self.modal_aux.last_window_viewport.map(|(_, h)| h),
            // The modal focus state is held by OverlayStack, and the render entry is injected during the assembly callback.
            modal_focus: None,
        }
    }
}

fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg"
            )
        })
}

/// The scaling is calculated based on the SVG element's natural dimensions and the available space in the current window. This ensures that both extremely wide images are properly scaled, without any risk of them being distorted or overly enlarged.
fn compute_diagram_fit_zoom(
    intrinsic: Option<(f32, f32)>,
    window_viewport: Option<(f32, f32)>,
) -> f32 {
    let Some((width, height)) = intrinsic else {
        return 1.0;
    };
    let (viewport_w, viewport_h) = resolve_diagram_viewport_size(window_viewport);
    let fit_w = (viewport_w - 32.0).max(160.0) / width.max(1.0);
    let fit_h = (viewport_h - 32.0).max(88.0) / height.max(1.0);
    fit_w.min(fit_h).clamp(0.25, 1.20)
}
