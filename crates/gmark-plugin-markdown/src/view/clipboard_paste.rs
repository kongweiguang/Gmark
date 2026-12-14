// @author kongweiguang

//! Shared Markdown smart-paste dispatch for context menus and background image
//! materialization. Keyboard paste funnels through the same Block model and
//! snapshot reader in `blocks::interactions::deletion_clipboard`.

use std::collections::HashMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use gmark_config::ResourceInsertBehavior;
use gmark_infrastructure::resource_io::{
    markdown_target, resource_candidate_path, resource_markdown_for_path,
};
use gmark_markdown::format_standard_markdown_link;
use gmark_plugin_sdk::{CommandDispatchResult, NoticeLevel};
use gpui::{App, Context, Entity, EntityId, Image, WeakEntity, Window};

use crate::blocks::interactions::deletion_clipboard::read_paste_clipboard;
use crate::blocks::interactions::deletion_clipboard::smart_paste::{
    MAX_PASTE_INPUT_BYTES, PasteBlockReason, PasteContext, PasteDecision, PasteIntent, PasteKind,
    PasteSurface, decide,
};
use crate::blocks::{Block, PastedImageSource, UndoCaptureKind};
use crate::markdown::inline::InlineTextTree;
use crate::markdown::paste::should_split_plain_multiline_paste;
use crate::settings::MarkdownEditorSettings;
use crate::view::MarkdownView;
use crate::view::block_ops::CrossBlockReplaceOutcome;

const MAX_PASTE_IMAGE_NAME_ATTEMPTS: usize = 1_000;

/// Content fingerprint captured when this paste created a file; cleanup only removes the file
/// when its current bytes still match, so user changes or replacements are never deleted by a
/// stale or cancelled paste result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PastedImageFingerprint {
    len: u64,
    content_hash: u64,
}

impl PastedImageFingerprint {
    /// Streams the file so fingerprinting stays memory-bounded while still detecting user edits
    /// before automatic cleanup; FNV-1a is sufficient for accidental-change protection.
    fn read(path: &Path) -> Option<Self> {
        let mut file = fs::File::open(path).ok()?;
        let mut len = 0u64;
        let mut content_hash = 0xcbf2_9ce4_8422_2325u64;
        let mut buffer = [0u8; 8192];
        loop {
            let read = file.read(&mut buffer).ok()?;
            if read == 0 {
                break;
            }
            len = len.saturating_add(read as u64);
            for byte in &buffer[..read] {
                content_hash ^= u64::from(*byte);
                content_hash = content_hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        Some(Self { len, content_hash })
    }
}

struct PastedImageFile {
    path: PathBuf,
    created: bool,
    fingerprint: Option<PastedImageFingerprint>,
}

impl PastedImageFile {
    /// Captures the created file's identity so Drop can verify the file was neither modified nor
    /// replaced before deleting an unused paste result; if fingerprinting fails we conservatively
    /// keep the file instead of risking deletion of user data.
    fn track(path: PathBuf, created: bool) -> Self {
        let fingerprint = if created {
            PastedImageFingerprint::read(&path)
        } else {
            None
        };
        Self {
            path,
            created: created && fingerprint.is_some(),
            fingerprint,
        }
    }

    /// Marks the resource as owned by the visible document or pending recovery so Drop no longer
    /// removes it; commit success and failed commits entering pending recovery both keep the image
    /// available for retry and clipboard backup until the user resolves the pending state.
    fn disarm(&mut self) {
        self.created = false;
        self.fingerprint = None;
    }
}

impl Drop for PastedImageFile {
    /// Removes only files atomically created and still byte-identical to this paste attempt;
    /// cancelled/failed writes never delete referenced or user-edited files.
    fn drop(&mut self) {
        if !self.created {
            return;
        }
        if let Some(expected) = self.fingerprint
            && PastedImageFingerprint::read(&self.path) == Some(expected)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct PastedImagePayload {
    snippet: String,
    file: Option<PastedImageFile>,
}

enum PastedImageRequest {
    Clipboard {
        bytes: Vec<u8>,
        extension: &'static str,
        doc_path: PathBuf,
        behavior: ResourceInsertBehavior,
    },
    Local {
        source: PathBuf,
        doc_path: Option<PathBuf>,
        behavior: ResourceInsertBehavior,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CrossBlockPasteSelection {
    anchor_block: EntityId,
    anchor_offset: usize,
    head_block: EntityId,
    head_offset: usize,
}

/// Snapshot of the single-block paste target so async completion cannot overwrite
/// text or a selection that changed while the image was being materialized.
#[derive(Clone)]
struct ImagePasteTargetSnapshot {
    selected_range: std::ops::Range<usize>,
    title: InlineTextTree,
}

impl CrossBlockPasteSelection {
    fn matches(&self, selection: &crate::view::CrossBlockSelection) -> bool {
        self.anchor_block == selection.anchor_block
            && self.anchor_offset == selection.anchor_offset
            && self.head_block == selection.head_block
            && self.head_offset == selection.head_offset
    }

    /// Endpoints bound the only active blocks that may still own this selection.
    fn contains(&self, entity_id: EntityId) -> bool {
        self.anchor_block == entity_id || self.head_block == entity_id
    }
}

/// Per-view image paste generation tokens used to cancel superseded background
/// saves. Keeping the map on `MarkdownView` avoids process-global EntityId
/// collisions between independent windows/tests and releases state with the view.
#[derive(Default)]
pub(crate) struct ImagePasteGenerationTracker {
    generations: HashMap<u64, u64>,
}

impl ImagePasteGenerationTracker {
    /// Advances a target entity's paste generation and returns the new token.
    pub(crate) fn next(&mut self, entity_id: EntityId) -> u64 {
        let entry = self.generations.entry(entity_id.as_u64()).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }

    /// Clears a completed token only if it is still newest, bounding map growth.
    pub(crate) fn clear(&mut self, entity_id: EntityId, generation: u64) {
        let key = entity_id.as_u64();
        if self.generations.get(&key).copied() == Some(generation) {
            self.generations.remove(&key);
        }
    }

    /// Returns whether a completing task still owns the latest target token.
    pub(crate) fn is_current(&self, entity_id: EntityId, generation: u64) -> bool {
        self.generations
            .get(&entity_id.as_u64())
            .copied()
            .is_some_and(|current| current == generation)
    }
}

/// Resolves the same four image-paste target directories as the preferences
/// contract while keeping the filesystem write out of the UI thread.
fn resolve_paste_image_target_dir(
    doc_path: &Path,
    behavior: ResourceInsertBehavior,
) -> anyhow::Result<PathBuf> {
    let parent = doc_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("document path has no parent directory"))?;
    Ok(match behavior {
        ResourceInsertBehavior::None | ResourceInsertBehavior::CopyToDocumentFolder => {
            parent.to_path_buf()
        }
        ResourceInsertBehavior::CopyToAssetsFolder => parent.join("assets"),
        ResourceInsertBehavior::CopyToNamedAssetsFolder => {
            let stem = doc_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| !stem.trim().is_empty())
                .unwrap_or("untitled");
            parent.join(format!("{stem}.assets"))
        }
    })
}

/// Atomically creates a uniquely named image file, retrying only bounded name
/// collisions and never touching a pre-existing user file.
fn materialize_clipboard_image(
    bytes: &[u8],
    extension: &str,
    doc_path: &Path,
    behavior: ResourceInsertBehavior,
) -> anyhow::Result<PastedImagePayload> {
    let target_dir = resolve_paste_image_target_dir(doc_path, behavior)?;
    fs::create_dir_all(&target_dir)?;
    let preferred = format!("pasted-image.{extension}");
    let mut temp = tempfile::NamedTempFile::new_in(&target_dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;

    let mut persisted = None;
    for attempt in 0..MAX_PASTE_IMAGE_NAME_ATTEMPTS {
        let candidate = resource_candidate_path(&target_dir, &preferred, attempt);
        match temp.persist_noclobber(&candidate) {
            Ok(file) => {
                drop(file);
                persisted = Some(candidate);
                break;
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temp = error.file;
            }
            Err(error) => return Err(error.error.into()),
        }
    }
    let Some(target) = persisted else {
        return Err(anyhow::anyhow!(
            "unable to allocate pasted image file path after {MAX_PASTE_IMAGE_NAME_ATTEMPTS} attempts"
        ));
    };
    let file = PastedImageFile::track(target.clone(), true);
    let link_target = match behavior {
        ResourceInsertBehavior::None => markdown_target(None, &target)?,
        ResourceInsertBehavior::CopyToDocumentFolder
        | ResourceInsertBehavior::CopyToAssetsFolder
        | ResourceInsertBehavior::CopyToNamedAssetsFolder => {
            markdown_target(Some(doc_path), &target)?
        }
    };
    Ok(PastedImagePayload {
        snippet: format_standard_markdown_link("image", &link_target, None, true),
        file: Some(file),
    })
}

/// Runs one image materialization on the background executor; local resources
/// reuse the repository's no-overwrite copy helper and keep its created flag.
fn materialize_pasted_image(request: PastedImageRequest) -> anyhow::Result<PastedImagePayload> {
    match request {
        PastedImageRequest::Clipboard {
            bytes,
            extension,
            doc_path,
            behavior,
        } => materialize_clipboard_image(&bytes, extension, &doc_path, behavior),
        PastedImageRequest::Local {
            source,
            doc_path,
            behavior,
        } => {
            let (snippet, materialized) =
                resource_markdown_for_path("", &source, doc_path.as_deref(), behavior, None)?;
            Ok(PastedImagePayload {
                snippet,
                file: Some(PastedImageFile::track(
                    materialized.path,
                    materialized.created,
                )),
            })
        }
    }
}

impl MarkdownView {
    /// 键盘与菜单粘贴共享的视图分派入口：一次快照、一次决策、一个事务。
    pub(crate) fn handle_block_paste_request(
        &mut self,
        entity_id: EntityId,
        intent: PasteIntent,
        cx: &mut Context<Self>,
    ) {
        let _ = self.execute_smart_paste(Some(entity_id), intent, cx);
    }

    /// 右键粘贴复用视图分派，并在完成后通知脏状态，避免块内私有决策分叉。
    pub(crate) fn execute_smart_context_paste(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let result = self.execute_smart_paste(None, PasteIntent::Smart, cx);
        if matches!(result, CommandDispatchResult::Handled) {
            self.emit_dirty_changed(window, cx);
        }
        result
    }

    /// Resolves an entity id through table-cell bindings before the visible tree
    /// so keyboard paste works identically inside table cells and paragraphs.
    fn editable_block_by_id(&self, entity_id: EntityId, _cx: &App) -> Option<Entity<Block>> {
        self.table_cells
            .get(&entity_id)
            .map(|binding| binding.cell.clone())
            .or_else(|| self.tree.block_entity_by_id(entity_id))
    }

    /// Executes one unified smart paste decision for keyboard, menu, context menu,
    /// and cross-block selections without opening the clipboard a second time.
    fn execute_smart_paste(
        &mut self,
        target: Option<EntityId>,
        intent: PasteIntent,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.is_editing_blocked() || self.has_active_ime_composition(cx) {
            return CommandDispatchResult::Ignored;
        }
        let crossing = self.cross_block_selection.is_some();
        let rendered = self.prefers_rendered_block_context();
        let target_block = if crossing || !rendered {
            None
        } else {
            target
                .and_then(|entity_id| self.editable_block_by_id(entity_id, cx))
                .or_else(|| self.active_editable_block(cx))
                .or_else(|| {
                    self.tree
                        .visible_blocks()
                        .first()
                        .map(|visible| visible.entity.clone())
                })
        };

        let (surface, selected_text) = if crossing {
            (PasteSurface::Live, self.selected_text_snapshot(cx))
        } else if !rendered {
            (PasteSurface::Source, None)
        } else if let Some(block) = target_block.as_ref() {
            let block = block.read(cx);
            let selected_text = (!block.selected_range.is_empty())
                .then(|| {
                    block
                        .display_text()
                        .get(block.selected_range.clone())
                        .map(str::to_owned)
                })
                .flatten();
            (block.smart_paste_surface(), selected_text)
        } else {
            (PasteSurface::Live, None)
        };
        let allow_image = surface == PasteSurface::Live;
        let allow_html = allow_image && intent == PasteIntent::Smart;
        let Some(snapshot) = read_paste_clipboard(cx, allow_html, allow_image) else {
            return CommandDispatchResult::Ignored;
        };
        if intent == PasteIntent::Smart
            && !crossing
            && rendered
            && snapshot.image().is_none()
            && !snapshot.plain_text_oversized
            && !snapshot.html_oversized
            && !snapshot.image_oversized
            && let Some(block) = target_block.as_ref()
            && block.read(cx).smart_paste_surface() == PasteSurface::Live
            && let Some(text) = snapshot.plain_text.as_deref()
            && text.len() <= MAX_PASTE_INPUT_BYTES
            && let Some(source) = Block::pasted_image_source_from_text(text)
        {
            let (leading, trailing) = block.read(cx).paste_resource_split();
            self.paste_image_into_block_async(block.entity_id(), leading, &source, trailing, cx);
            return CommandDispatchResult::Handled;
        }
        let context = PasteContext {
            surface,
            intent,
            read_only: false,
            ime_composing: false,
            selected_text: selected_text.as_deref(),
        };
        let model_snapshot = snapshot.smart_snapshot();
        match decide(model_snapshot, context) {
            PasteDecision::Blocked { reason } => {
                self.report_paste_blocked(reason, cx);
                CommandDispatchResult::Ignored
            }
            PasteDecision::ImageClipboard => {
                let Some(image) = snapshot.image().cloned() else {
                    return CommandDispatchResult::Ignored;
                };
                if crossing {
                    let Some(selection) = self.cross_block_selection.as_ref().map(|selection| {
                        CrossBlockPasteSelection {
                            anchor_block: selection.anchor_block,
                            anchor_offset: selection.anchor_offset,
                            head_block: selection.head_block,
                            head_offset: selection.head_offset,
                        }
                    }) else {
                        return CommandDispatchResult::Ignored;
                    };
                    self.paste_image_into_cross_block_async(selection, image, cx);
                    return CommandDispatchResult::Handled;
                }
                let Some(block) = target_block else {
                    return CommandDispatchResult::Ignored;
                };
                let (leading, trailing) = block.read(cx).paste_resource_split();
                self.paste_image_into_block_async(
                    block.entity_id(),
                    leading,
                    &PastedImageSource::ClipboardImage(image),
                    trailing,
                    cx,
                );
                CommandDispatchResult::Handled
            }
            PasteDecision::Insert {
                kind,
                text: resolved,
            } => {
                if resolved.len() > MAX_PASTE_INPUT_BYTES {
                    self.report_paste_blocked(PasteBlockReason::InputTooLarge, cx);
                    return CommandDispatchResult::Ignored;
                }
                if !rendered && !crossing {
                    let range = self.document.selection().range();
                    if self.document.replace_range(range, resolved).is_err() {
                        self.report_paste_commit_failure(cx);
                        return CommandDispatchResult::Ignored;
                    }
                    self.last_observed_revision = self.document.revision();
                    self.sync_source_surface_from_shared(cx);
                    self.rebuild_projection_from_document(cx);
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
                if crossing {
                    let force_structured = matches!(
                        kind,
                        PasteKind::HtmlMarkdown | PasteKind::TsvTable | PasteKind::AlreadyMarkdown
                    );
                    if self.paste_structured_markdown_with_prefix_suffix(
                        None,
                        &resolved,
                        force_structured,
                        cx,
                    ) {
                        return CommandDispatchResult::Handled;
                    }
                    self.document
                        .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
                    self.replace_cross_block_selection(&resolved, cx);
                    self.sync_live_cursor_and_selection(cx);
                    return CommandDispatchResult::Handled;
                }
                let Some(block) = target_block else {
                    return CommandDispatchResult::Ignored;
                };
                let entity_id = block.entity_id();
                if block.read(cx).paste_output_exceeds_limit(&resolved) {
                    self.report_paste_blocked(PasteBlockReason::InputTooLarge, cx);
                    return CommandDispatchResult::Ignored;
                }
                if matches!(kind, PasteKind::UrlLink | PasteKind::ImageUrl) {
                    block.update(cx, |block, cx| {
                        block.paste_inline_markdown(&resolved, cx);
                    });
                    return CommandDispatchResult::Handled;
                }
                if resolved.contains('\n') || resolved.contains('\r') {
                    if surface != PasteSurface::Live || block.read(cx).quote_depth > 0 {
                        block.update(cx, |block, cx| {
                            block.apply_pasted_text(&resolved, cx);
                        });
                        return CommandDispatchResult::Handled;
                    }
                    let force_structured = matches!(
                        kind,
                        PasteKind::HtmlMarkdown | PasteKind::TsvTable | PasteKind::AlreadyMarkdown
                    );
                    if self.paste_structured_markdown_with_prefix_suffix(
                        Some(entity_id),
                        &resolved,
                        force_structured,
                        cx,
                    ) {
                        return CommandDispatchResult::Handled;
                    }
                    let (leading, trailing) = block.read(cx).paste_resource_split();
                    let normalized = resolved.replace("\r\n", "\n").replace('\r', "\n");
                    let lines = normalized
                        .split('\n')
                        .map(ToOwned::to_owned)
                        .collect::<Vec<_>>();
                    let split_physical_lines = should_split_plain_multiline_paste(&lines);
                    self.paste_multiline_into_block(
                        entity_id,
                        leading,
                        &lines,
                        trailing,
                        split_physical_lines,
                        cx,
                    );
                    return CommandDispatchResult::Handled;
                }
                block.update(cx, |block, cx| {
                    block.apply_pasted_text(&resolved, cx);
                });
                CommandDispatchResult::Handled
            }
        }
    }

    /// Reports a denied paste with the shared localized copy for every entry
    /// point, without mutating text or selection.
    pub(crate) fn report_paste_blocked(
        &mut self,
        reason: PasteBlockReason,
        cx: &mut Context<Self>,
    ) {
        let ui = crate::i18n_writing::writing_strings(cx);
        let message = match reason {
            PasteBlockReason::TooManyCells => ui.paste_too_many_cells_message,
            PasteBlockReason::InputTooLarge => ui.paste_too_large_message,
            PasteBlockReason::ReadOnly
            | PasteBlockReason::ImeComposing
            | PasteBlockReason::NoContent => return,
        };
        self.queue_notice(NoticeLevel::Error, message, cx);
    }

    /// Keeps the visible paste tree and reports a commit failure instead of
    /// rolling back user input. C4's pending-live-recovery path owns retry and
    /// backup once merged; this notice prevents a silent loss in the meantime.
    pub(crate) fn report_paste_commit_failure(&mut self, cx: &mut Context<Self>) {
        let ui = crate::i18n_writing::writing_strings(cx);
        if !self.has_pending_recovery_input() {
            self.error = Some(ui.paste_commit_failed_message.into());
        }
        self.queue_notice(NoticeLevel::Error, ui.paste_commit_failed_message, cx);
    }

    /// Commits a paste tree change while preserving visible pasted content on
    /// failure; the C4 live-recovery contract can retry or copy it later.
    pub(crate) fn commit_paste_tree(&mut self, cx: &mut Context<Self>) -> bool {
        let before = self.document.revision();
        self.commit_tree_to_shared_document(cx);
        let committed = self.document.revision() != before;
        if !committed {
            self.report_paste_commit_failure(cx);
        }
        committed
    }

    /// 报告图片粘贴因目标位置或输入状态变化而取消，避免静默丢失用户可见反馈。
    fn report_image_paste_cancelled_target_changed(&mut self, cx: &mut Context<Self>) {
        let ui = crate::i18n::markdown_strings(cx);
        self.queue_notice(
            NoticeLevel::Warning,
            format!(
                "{}{}",
                ui.image_paste_failed_prefix, ui.image_paste_cancelled_target_changed
            ),
            cx,
        );
    }

    /// 统一报告后台图片保存错误，确保任何失败路径都不会静默返回。
    fn report_image_paste_error(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        let ui = crate::i18n::markdown_strings(cx);
        self.queue_notice(
            NoticeLevel::Error,
            format!("{}{error}", ui.image_paste_failed_prefix),
            cx,
        );
    }

    /// 保存剪贴板/本地图片到后台并校验目标块快照、焦点、IME 与视图同步状态。
    pub(crate) fn paste_image_into_block_async(
        &mut self,
        entity_id: EntityId,
        leading: InlineTextTree,
        source: &PastedImageSource,
        trailing: InlineTextTree,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        let Some(target_block) = self.editable_block_by_id(entity_id, cx) else {
            return;
        };
        let target_snapshot = {
            let block = target_block.read(cx);
            ImagePasteTargetSnapshot {
                selected_range: block.selected_range.clone(),
                title: block.record.title.clone(),
            }
        };
        let behavior = MarkdownEditorSettings::image_paste_behavior(cx);
        let doc_path = self.file_path.clone();
        let request = match source {
            PastedImageSource::ClipboardImage(image) => {
                let Some(doc_path) = doc_path.clone() else {
                    let ui = crate::i18n::markdown_strings(cx);
                    self.queue_notice(
                        NoticeLevel::Error,
                        format!(
                            "{}{}",
                            ui.image_paste_failed_prefix, ui.image_paste_needs_save
                        ),
                        cx,
                    );
                    return;
                };
                PastedImageRequest::Clipboard {
                    bytes: image.bytes().to_vec(),
                    extension: image.format().extension(),
                    doc_path,
                    behavior,
                }
            }
            PastedImageSource::LocalPath(path) | PastedImageSource::LocalResource(path) => {
                PastedImageRequest::Local {
                    source: path.clone(),
                    doc_path: doc_path.clone(),
                    behavior,
                }
            }
        };
        let document_id = self.document.document_id();
        let generation = self.image_paste_generations.next(entity_id);
        let expected_path = doc_path;
        let task = cx.spawn(async move |weak: WeakEntity<MarkdownView>, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { materialize_pasted_image(request) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.finish_pasted_image(
                    entity_id,
                    generation,
                    target_snapshot,
                    document_id,
                    expected_path,
                    leading,
                    trailing,
                    result,
                    cx,
                );
                view.image_paste_generations.clear(entity_id, generation);
            });
        });
        task.detach();
    }

    /// Saves a clipboard image for a cross-block replacement and only applies
    /// the image reference while the exact selection/document generation still
    /// matches; stale files are removed by the payload guard.
    fn paste_image_into_cross_block_async(
        &mut self,
        selection: CrossBlockPasteSelection,
        image: Image,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only()
            || !self
                .cross_block_selection
                .as_ref()
                .is_some_and(|current| selection.matches(current))
        {
            return;
        }
        let Some(doc_path) = self.file_path.clone() else {
            let ui = crate::i18n::markdown_strings(cx);
            self.queue_notice(
                NoticeLevel::Error,
                format!(
                    "{}{}",
                    ui.image_paste_failed_prefix, ui.image_paste_needs_save
                ),
                cx,
            );
            return;
        };
        let behavior = MarkdownEditorSettings::image_paste_behavior(cx);
        let request = PastedImageRequest::Clipboard {
            bytes: image.bytes().to_vec(),
            extension: image.format().extension(),
            doc_path: doc_path.clone(),
            behavior,
        };
        let document_id = self.document.document_id();
        let target_key = cx.entity_id();
        let generation = self.image_paste_generations.next(target_key);
        let expected_path = Some(doc_path);
        let task = cx.spawn(async move |weak: WeakEntity<MarkdownView>, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { materialize_pasted_image(request) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.finish_pasted_cross_block_image(
                    selection,
                    target_key,
                    generation,
                    document_id,
                    expected_path,
                    result,
                    cx,
                );
                view.image_paste_generations.clear(target_key, generation);
            });
        });
        task.detach();
    }

    /// Applies the saved cross-block image only if the exact selection, target
    /// focus contract, IME state, and synced view revision still match; stale
    /// tasks report the cancellation and never steal focus.
    #[allow(clippy::too_many_arguments)]
    fn finish_pasted_cross_block_image(
        &mut self,
        selection: CrossBlockPasteSelection,
        target_key: EntityId,
        generation: u64,
        document_id: Option<gmark_document_runtime::DocumentId>,
        expected_path: Option<PathBuf>,
        result: anyhow::Result<PastedImagePayload>,
        cx: &mut Context<Self>,
    ) {
        let still_current = self
            .image_paste_generations
            .is_current(target_key, generation)
            && self.document.document_id() == document_id
            && self.file_path == expected_path
            && !self.is_rendered_read_only()
            && !self.has_active_ime_composition(cx)
            && self.document.revision() == self.last_observed_revision
            && self
                .cross_block_selection
                .as_ref()
                .is_some_and(|current| selection.matches(current))
            && self.active_block_id.is_none_or(|id| selection.contains(id))
            && self
                .pending_focus_block
                .is_none_or(|id| selection.contains(id));
        if !still_current {
            match result {
                Ok(_) => self.report_image_paste_cancelled_target_changed(cx),
                Err(error) => self.report_image_paste_error(&error, cx),
            }
            return;
        }
        match result {
            Ok(mut payload) => {
                match self.replace_cross_block_selection_without_focus_outcome(&payload.snippet, cx)
                {
                    CrossBlockReplaceOutcome::Applied => {
                        self.sync_live_cursor_and_selection(cx);
                        if let Some(file) = payload.file.as_mut() {
                            file.disarm();
                        }
                    }
                    CrossBlockReplaceOutcome::CommitFailed => {
                        // 主目录已保留可见粘贴树和待恢复载荷；保持图片文件供重试/复制备份，
                        // 不把提交失败误报成目标取消，也不删仍被可见树引用的新文件。
                        if let Some(file) = payload.file.as_mut() {
                            file.disarm();
                        }
                        self.sync_live_cursor_and_selection(cx);
                    }
                    CrossBlockReplaceOutcome::NotApplicable => {
                        self.report_image_paste_cancelled_target_changed(cx);
                    }
                }
            }
            Err(error) => self.report_image_paste_error(&error, cx),
        }
    }

    /// Applies a completed background image save only when the target block
    /// still matches the captured title/selection, remains the active target,
    /// is not composing, and the view tree is synced with the shared revision.
    /// It never forces focus back to the old block when the target became stale.
    #[allow(clippy::too_many_arguments)]
    fn finish_pasted_image(
        &mut self,
        entity_id: EntityId,
        generation: u64,
        target_snapshot: ImagePasteTargetSnapshot,
        document_id: Option<gmark_document_runtime::DocumentId>,
        expected_path: Option<PathBuf>,
        leading: InlineTextTree,
        trailing: InlineTextTree,
        result: anyhow::Result<PastedImagePayload>,
        cx: &mut Context<Self>,
    ) {
        let target_matches = self
            .editable_block_by_id(entity_id, cx)
            .is_some_and(|block| {
                let block = block.read(cx);
                !block.has_ime_composition()
                    && block.selected_range == target_snapshot.selected_range
                    && block.record.title == target_snapshot.title
            });
        let still_current = self
            .image_paste_generations
            .is_current(entity_id, generation)
            && self.document.document_id() == document_id
            && self.file_path.as_deref() == expected_path.as_deref()
            && !self.is_rendered_read_only()
            && !self.has_active_ime_composition(cx)
            && self.document.revision() == self.last_observed_revision
            && self.active_block_id.is_none_or(|id| id == entity_id)
            && self.pending_focus_block.is_none_or(|id| id == entity_id)
            && target_matches;
        if !still_current {
            match result {
                Ok(_) => self.report_image_paste_cancelled_target_changed(cx),
                Err(error) => self.report_image_paste_error(&error, cx),
            }
            return;
        }
        match result {
            Ok(mut payload) => {
                let Some(block) = self.editable_block_by_id(entity_id, cx) else {
                    self.report_image_paste_cancelled_target_changed(cx);
                    return;
                };
                let mut next_title = leading;
                next_title.append_tree(InlineTextTree::from_markdown(&payload.snippet));
                let caret = next_title.visible_text().len();
                next_title.append_tree(trailing);
                block.update(cx, |blk, cx| {
                    blk.record.set_title(next_title);
                    blk.sync_render_cache();
                    cx.notify();
                });
                self.active_block_id = Some(entity_id);
                self.document
                    .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
                if !self.commit_paste_tree(cx) {
                    // 提交失败后保留可见输入与待恢复载荷，不删除本次新建图片；
                    // 主目录待恢复横幅负责重试/复制备份闭环，绝不回滚或丢图。
                    if let Some(file) = payload.file.as_mut() {
                        file.disarm();
                    }
                    block.update(cx, |blk, cx| {
                        blk.move_to_with_preferred_x(caret, None, cx);
                        cx.notify();
                    });
                    self.tree.rebuild_metadata_and_snapshot(cx);
                    cx.notify();
                    return;
                }
                block.update(cx, |blk, cx| {
                    blk.move_to_with_preferred_x(caret, None, cx);
                });
                // 共享文档接受图片引用后释放文件所有权，文件保留供正文引用。
                if let Some(file) = payload.file.as_mut() {
                    file.disarm();
                }
            }
            Err(error) => self.report_image_paste_error(&error, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Escapes clipboard image targets for paths with `#` and unmatched parentheses
    /// so the emitted Markdown still parses back to the created local file.
    #[test]
    fn clipboard_image_materialization_escapes_special_document_paths() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let doc_path = dir.path().join("doc#(unbalanced.md");
        std::fs::write(&doc_path, "").expect("write doc");
        let payload = materialize_clipboard_image(
            b"png-special",
            "png",
            &doc_path,
            ResourceInsertBehavior::CopyToNamedAssetsFolder,
        )
        .expect("materialize named assets image");
        let created = payload.file.as_ref().expect("created file").path.clone();
        let expected_target = markdown_target(Some(&doc_path), &created).expect("named target");
        assert_eq!(
            payload.snippet,
            format_standard_markdown_link("image", &expected_target, None, true)
        );
        assert!(
            payload.snippet.contains("<./doc#(unbalanced.assets/"),
            "snippet={}",
            payload.snippet
        );
        let parsed = gmark_markdown::parse_standard_media_link(&payload.snippet, Some(dir.path()))
            .expect("escaped image snippet should parse");
        assert_eq!(
            parsed
                .local_path()
                .expect("local path")
                .canonicalize()
                .expect("canonical parsed path"),
            created.canonicalize().expect("canonical created path")
        );

        let special_dir = dir.path().join("abs#(dir");
        std::fs::create_dir_all(&special_dir).expect("special dir");
        let absolute_doc = special_dir.join("note.md");
        std::fs::write(&absolute_doc, "").expect("write absolute doc");
        let absolute_payload = materialize_clipboard_image(
            b"png-absolute",
            "png",
            &absolute_doc,
            ResourceInsertBehavior::None,
        )
        .expect("materialize absolute image");
        let absolute_created = absolute_payload
            .file
            .as_ref()
            .expect("created absolute file")
            .path
            .clone();
        let absolute_target = markdown_target(None, &absolute_created).expect("absolute target");
        assert_eq!(
            absolute_payload.snippet,
            format_standard_markdown_link("image", &absolute_target, None, true)
        );
        let parsed_absolute =
            gmark_markdown::parse_standard_media_link(&absolute_payload.snippet, Some(dir.path()))
                .expect("absolute escaped image snippet should parse");
        assert_eq!(
            parsed_absolute
                .local_path()
                .expect("absolute local path")
                .canonicalize()
                .expect("canonical parsed absolute path"),
            absolute_created
                .canonicalize()
                .expect("canonical created absolute path")
        );
    }

    /// Advances a superseded target token so stale background saves cannot
    /// commit and only the current token owns generation map cleanup.
    #[test]
    fn image_generation_cancels_superseded_tasks() {
        let entity_id = EntityId::from(0x5A17_0001u64);
        let mut tracker = ImagePasteGenerationTracker::default();
        let first = tracker.next(entity_id);
        let second = tracker.next(entity_id);
        assert!(!tracker.is_current(entity_id, first));
        assert!(tracker.is_current(entity_id, second));
        tracker.clear(entity_id, first);
        assert!(tracker.is_current(entity_id, second));
        tracker.clear(entity_id, second);
        assert!(!tracker.is_current(entity_id, second));
    }

    /// Creates a unique file without overwriting an existing paste and removes
    /// only the task-created file when the commit guard is dropped unarmed.
    #[test]
    fn clipboard_image_materialization_is_atomic_and_bounded() {
        let dir = match tempfile::TempDir::new() {
            Ok(dir) => dir,
            Err(error) => panic!("temp dir: {error}"),
        };
        let doc_path = dir.path().join("doc.md");
        if let Err(error) = std::fs::write(&doc_path, "") {
            panic!("write doc: {error}");
        }
        let existing = dir.path().join("pasted-image.png");
        if let Err(error) = std::fs::write(&existing, b"original") {
            panic!("write existing: {error}");
        }
        let payload = match materialize_clipboard_image(
            b"new-bytes",
            "png",
            &doc_path,
            ResourceInsertBehavior::CopyToDocumentFolder,
        ) {
            Ok(payload) => payload,
            Err(error) => panic!("materialize image: {error}"),
        };
        let created = match payload.file.as_ref() {
            Some(file) => file.path.clone(),
            None => panic!("created path"),
        };
        assert_eq!(created, dir.path().join("pasted-image-1.png"));
        match std::fs::read(&existing) {
            Ok(original) => assert_eq!(original, b"original"),
            Err(error) => panic!("read original: {error}"),
        }
        match std::fs::read(&created) {
            Ok(new_bytes) => assert_eq!(new_bytes, b"new-bytes"),
            Err(error) => panic!("read created: {error}"),
        }
        drop(payload);
        assert!(!created.exists());
        assert!(existing.exists());
    }
}
