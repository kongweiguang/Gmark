// @author kongweiguang

//! Link opening, multiline/image paste, and Mermaid SVG export / large-image payload helpers for `MarkdownView`.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use gmark_document::Revision;
use gmark_infrastructure::resource_io::open_local_resource;
use gmark_markdown::{allocate_unique_slug, percent_decode_link_component, slugify};
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{AppContext as _, Context, Entity, EntityId};
use uuid::Uuid;

use crate::blocks::{Block, BlockKind, BlockRecord, MermaidSvgExportRequest, PastedImageSource};
use crate::link_completion::split_normalized_link_target;
use crate::markdown::image::ImageReferenceDefinitions;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::link::LinkReferenceDefinitions;
use crate::projection::PreparedBlockNode;
use crate::render::mermaid::MermaidSvgRender;
use crate::tree::DocumentTree;

use super::MarkdownView;
use super::fold_visibility::{FoldVisibilityEntry, evaluate_fold_visibility, virtual_fold_states};
use super::overlays::build_mermaid_svg_overlay_request;
use super::table_runtime::TableCellRuntimeContext;

impl MarkdownView {
    /// Opens an inline link or resource link: external links go to the system browser, current-document `#anchor` jumps locally to a heading, and other local files are routed in-app via workbench events.
    /// `open_target` has already had ASCII punctuation unescaped by the inline parser; here only `#` splitting and a single percent-decode are performed on the normalized target,
    /// `parse_link_destination` must not be called again on the raw target and unescaping must not be repeated, or valid paths containing backslashes could resolve to different files.
    pub(super) fn open_rendered_link_target(
        &mut self,
        prompt_target: &str,
        open_target: &str,
        cx: &mut Context<Self>,
    ) {
        let target = open_target.trim();
        let display_target = if prompt_target.trim().is_empty() {
            target
        } else {
            prompt_target.trim()
        };
        if target.is_empty() {
            return;
        }
        let lower = target.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:")
            || lower.starts_with("tel:")
        {
            cx.open_url(target);
            return;
        }

        if let Some(anchor) = target.strip_prefix('#') {
            if !self.jump_to_heading_anchor(anchor, cx) {
                let ui = crate::i18n::markdown_strings(cx);
                self.queue_notice(
                    NoticeLevel::Warning,
                    format!("{}{display_target}", ui.link_target_missing_prefix),
                    cx,
                );
            }
            return;
        }

        let (raw_path, anchor) = split_normalized_link_target(target);
        let anchor = anchor.map(str::trim).filter(|a| !a.is_empty());
        let resolved = self.resolve_relative_link_path(raw_path);
        if !resolved.exists() {
            let ui = crate::i18n::markdown_strings(cx);
            self.queue_notice(
                NoticeLevel::Warning,
                format!("{}{display_target}", ui.link_target_missing_prefix),
                cx,
            );
            return;
        }
        if self
            .file_path
            .as_deref()
            .is_some_and(|current| paths_refer_to_same_file(current, &resolved))
        {
            if let Some(anchor) = anchor
                && !self.jump_to_heading_anchor(anchor, cx)
            {
                let ui = crate::i18n::markdown_strings(cx);
                self.queue_notice(
                    NoticeLevel::Warning,
                    format!("{}{display_target}", ui.link_target_missing_prefix),
                    cx,
                );
            }
            return;
        }

        let target_path = dunce::canonicalize(&resolved).unwrap_or(resolved);
        if let Some(sink) = self.event_sink.clone() {
            let event = PaneItemEvent::RequestOpenLocalLink {
                item_id: self.item_id,
                path: target_path,
                anchor: anchor.map(ToOwned::to_owned),
            };
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window().or_else(|| cx.windows().last().copied()) {
                    let _ = window.update(cx, |_, window, cx| {
                        sink(event, window, cx);
                    });
                }
            });
            return;
        }

        if let Err(error) = open_local_resource(&target_path) {
            let ui = crate::i18n::markdown_strings(cx);
            self.queue_notice(
                NoticeLevel::Error,
                format!("{}{error}", ui.link_open_failed_prefix),
                cx,
            );
        }
    }

    /// Submits the real Mermaid 1:1 canonical SVG directly to the workbench's large-image popup (the workbench hosts one temporary file and cleans it up automatically on close/release).
    pub(super) fn open_mermaid_overlay(
        &mut self,
        _preview_key: u64,
        rendered: &MermaidSvgRender,
        cx: &mut Context<Self>,
    ) {
        self.last_mermaid_svg = Some(rendered.svg.clone());
        let title = crate::i18n::markdown_strings(cx).mermaid_diagram_title;
        self.queue_overlay_request(build_mermaid_svg_overlay_request(
            title,
            rendered.svg.clone(),
        ));
        cx.notify();
    }

    /// Handles an export-SVG request from a Mermaid block: caches the SVG and opens a `mermaid_svg` modal with a save entry.
    pub(super) fn handle_export_mermaid_svg(
        &mut self,
        request: &MermaidSvgExportRequest,
        cx: &mut Context<Self>,
    ) {
        self.last_mermaid_svg = Some(request.svg.clone());
        let title = crate::i18n::markdown_strings(cx).mermaid_export_title;
        self.queue_overlay_request(build_mermaid_svg_overlay_request(
            title,
            request.svg.clone(),
        ));
        cx.notify();
    }

    /// Atomically writes the cached Mermaid SVG to a specified path (called by `document:export_mermaid_svg:<path>`).
    pub(super) fn write_last_mermaid_svg_to_path(&self, target: &Path) -> anyhow::Result<()> {
        let Some(svg) = self.last_mermaid_svg.as_deref() else {
            anyhow::bail!("no rendered Mermaid SVG available to export");
        };
        if target.as_os_str().is_empty() {
            anyhow::bail!("export target path must not be empty");
        }
        write_bytes_atomically(target, svg.as_bytes())
    }

    /// Multiline paste: splits multiline text into blocks while preserving the surrounding text, then commits to the shared document.
    pub(super) fn paste_multiline_into_block(
        &mut self,
        entity_id: EntityId,
        leading: InlineTextTree,
        lines: &[String],
        trailing: InlineTextTree,
        split_physical_lines: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() || lines.is_empty() {
            return;
        }
        let structured_paste_candidate = lines.len() > 1
            && leading.visible_text().is_empty()
            && trailing.visible_text().is_empty()
            && looks_like_structured_pasted_markdown(lines)
            && (!split_physical_lines || lines.iter().any(|line| line.trim().is_empty()));
        // Structured paste needs metadata rebuilt along the root path, so the virtual tree first explicitly materializes all roots to prevent the visible partial tree
        // from overwriting or losing unmaterialized logical roots; ordinary multiline paste still uses the local root transaction below.
        if structured_paste_candidate
            && self.tree.is_virtual()
            && !self.ensure_full_tree_for_structural_command(cx)
        {
            return;
        }
        if self.tree.is_virtual() {
            let root_ordinal = self
                .tree
                .root_index_for_entity(entity_id)
                .filter(|ordinal| {
                    self.tree
                        .virtual_materialized_root(*ordinal)
                        .is_some_and(|root| root.entity_id() == entity_id)
                });
            if let Some(ordinal) = root_ordinal
                && let Some(block) = self.tree.block_entity_by_id(entity_id)
            {
                let first_line = &lines[0];
                let mut first_title = leading.clone();
                first_title.append_tree(InlineTextTree::from_markdown(first_line));
                if lines.len() == 1 {
                    let caret = first_title.visible_text().len();
                    first_title.append_tree(trailing.clone());
                    block.update(cx, |blk, cx| {
                        blk.record.set_title(first_title);
                        blk.sync_render_cache();
                        blk.move_to_with_preferred_x(caret, None, cx);
                    });
                    self.commit_paste_tree(cx);
                    return;
                }
                block.update(cx, |blk, cx| {
                    blk.record.set_title(first_title);
                    blk.sync_render_cache();
                    cx.notify();
                });
                let sibling_kind = if split_physical_lines {
                    block.read(cx).kind().newline_sibling_kind()
                } else {
                    BlockKind::Paragraph
                };
                let mut new_blocks = Vec::with_capacity(lines.len() - 1);
                for (idx, raw_line) in lines.iter().enumerate().skip(1) {
                    let is_last = idx + 1 == lines.len();
                    let mut record = if split_physical_lines {
                        BlockRecord::new(
                            sibling_kind.clone(),
                            InlineTextTree::from_markdown(raw_line),
                        )
                    } else {
                        parse_single_pasted_line(raw_line)
                    };
                    let caret_end = record.title.visible_text().len();
                    if is_last {
                        record.title.append_tree(trailing.clone());
                    }
                    new_blocks.push(cx.new(|cx| {
                        let mut blk = Block::with_record(cx, record);
                        if is_last {
                            blk.move_to_with_preferred_x(caret_end, None, cx);
                        }
                        blk
                    }));
                }
                let mut roots = Vec::with_capacity(1 + new_blocks.len());
                roots.push(block.clone());
                roots.extend(new_blocks.iter().cloned());
                let old_start = self
                    .tree
                    .live_root_range_at(ordinal)
                    .map(|range| range.start)
                    .unwrap_or(0);
                let replacement = DocumentTree::markdown_text_for_roots(&roots, cx);
                let last_md = new_blocks
                    .last()
                    .map(|last| {
                        DocumentTree::markdown_text_for_roots(std::slice::from_ref(last), cx)
                    })
                    .unwrap_or_default();
                let relative = replacement.rfind(&last_md).unwrap_or(0);
                let committed = self.commit_virtual_local_root_replacement(
                    ordinal..ordinal + 1,
                    &roots,
                    Some(old_start.saturating_add(relative as u64)),
                    cx,
                );
                if !committed {
                    self.report_paste_commit_failure(cx);
                }
                return;
            }
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(block) = self.tree.block_entity_by_id(entity_id) else {
            return;
        };
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };
        if structured_paste_candidate && self.paste_structured_markdown_lines(entity_id, lines, cx)
        {
            return;
        }

        let first_line = &lines[0];
        let mut first_title = leading;
        first_title.append_tree(InlineTextTree::from_markdown(first_line));
        if lines.len() == 1 {
            let caret = first_title.visible_text().len();
            first_title.append_tree(trailing);
            block.update(cx, |blk, cx| {
                blk.record.set_title(first_title);
                blk.sync_render_cache();
                blk.move_to_with_preferred_x(caret, None, cx);
            });
            self.commit_paste_tree(cx);
            return;
        }

        block.update(cx, |blk, cx| {
            blk.record.set_title(first_title);
            blk.sync_render_cache();
            cx.notify();
        });

        let sibling_kind = if split_physical_lines {
            block.read(cx).kind().newline_sibling_kind()
        } else {
            BlockKind::Paragraph
        };
        let mut new_blocks = Vec::with_capacity(lines.len() - 1);
        for (idx, raw_line) in lines.iter().enumerate().skip(1) {
            let is_last = idx + 1 == lines.len();
            let mut record = if split_physical_lines {
                BlockRecord::new(
                    sibling_kind.clone(),
                    InlineTextTree::from_markdown(raw_line),
                )
            } else {
                parse_single_pasted_line(raw_line)
            };
            let caret_end = record.title.visible_text().len();
            if is_last {
                record.title.append_tree(trailing.clone());
            }
            let entity = cx.new(|cx| {
                let mut blk = Block::with_record(cx, record);
                if is_last {
                    blk.move_to_with_preferred_x(caret_end, None, cx);
                }
                blk
            });
            new_blocks.push(entity);
        }
        let last_id = new_blocks
            .last()
            .map(Entity::entity_id)
            .unwrap_or(entity_id);
        self.tree
            .insert_blocks_at(location.parent, location.index + 1, new_blocks, cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(last_id, cx);
        self.commit_paste_tree(cx);
    }

    /// Pastes a clipboard image or local resource: writes to disk asynchronously in an atomic fashion, then commits once after validating target revision/identity.
    pub(super) fn paste_image_into_block(
        &mut self,
        entity_id: EntityId,
        leading: InlineTextTree,
        source: &PastedImageSource,
        trailing: InlineTextTree,
        cx: &mut Context<Self>,
    ) {
        self.paste_image_into_block_async(entity_id, leading, source, trailing, cx);
    }

    /// Hands the converted multiline Markdown to the unified structured-paste path so empty-prefix selections and selections with before/after text
    /// are handled by the same transaction implementation.
    pub(super) fn paste_structured_markdown_lines(
        &mut self,
        entity_id: EntityId,
        lines: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        if lines.is_empty() {
            return false;
        }
        self.paste_structured_markdown_with_prefix_suffix(
            Some(entity_id),
            &lines.join("\n"),
            true,
            cx,
        )
    }

    /// Reuses the reference-definition index from the current document's validated projection on demand, avoiding a full-document rematerialization and scan at paste cleanup;
    /// only projections with the same `DocumentId` are accepted, and when the background projection has not yet installed the new revision the previous index is used,
    /// with the projection install path refreshing to the latest definitions once it finishes.
    fn pasted_reference_definitions(
        &self,
    ) -> Option<(
        Arc<ImageReferenceDefinitions>,
        Arc<LinkReferenceDefinitions>,
    )> {
        let document_id = self.document.document_id()?;
        let projection = self.prepared_projection.as_ref()?;
        if projection.document_id() != document_id {
            return None;
        }
        Some((
            Arc::new(projection.image_reference_definitions().clone()),
            Arc::new(projection.link_reference_definitions().clone()),
        ))
    }

    /// Fills resource directories, reference definitions, and footnote context for blocks and table cells newly created by structured paste,
    /// so new blocks do not lose relative image/link resolution before the next whole-view sync; updates only the current view tree, no full-document rebuild.
    pub(super) fn sync_pasted_block_runtime_contexts(&mut self, cx: &mut Context<Self>) {
        let (image_defs, link_defs) = self.pasted_reference_definitions().unwrap_or_else(|| {
            (
                Arc::new(ImageReferenceDefinitions::new()),
                Arc::new(LinkReferenceDefinitions::new()),
            )
        });
        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf);
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let footnote_registry = Arc::clone(&self.footnote_registry);
        for visible in self.tree.visible_blocks() {
            visible.entity.update(cx, |block, cx| {
                block.set_read_only(read_only);
                block.set_document_revision(revision);
                block.set_runtime_context_with_probe(
                    base_dir.clone(),
                    Arc::clone(&image_defs),
                    Arc::clone(&link_defs),
                    Arc::clone(&footnote_registry),
                    cx,
                );
            });
        }
        self.sync_table_cell_runtime_contexts(
            TableCellRuntimeContext {
                base_dir: base_dir.as_ref(),
                image_defs: &image_defs,
                link_defs: &link_defs,
                footnote_registry: &footnote_registry,
                read_only,
                revision,
            },
            cx,
        );
    }

    /// Recursively materializes projection nodes into block entities carrying read-only and revision context.
    pub(super) fn materialize_pasted_node(
        &mut self,
        node: &PreparedBlockNode,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let record = node.record.clone();
        let children = node
            .children
            .iter()
            .map(|child| self.materialize_pasted_node(child, read_only, revision, cx))
            .collect::<Vec<_>>();
        cx.new(move |cx| {
            let mut block = Block::with_record(cx, record);
            block.children = children;
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block
        })
    }

    /// Resolves a relative or absolute link path in the document: tries the UTF-8-safe percent-decoded path first and uses it if it exists, otherwise falls back to the original path for literal `%`.
    fn resolve_relative_link_path(&self, raw_path: &str) -> PathBuf {
        let trimmed = raw_path.trim();
        let resolve = |candidate_str: &str| -> PathBuf {
            let candidate = PathBuf::from(candidate_str);
            if candidate.is_absolute() {
                return candidate;
            }
            if let Some(parent) = self.file_path.as_deref().and_then(Path::parent) {
                return parent.join(candidate);
            }
            candidate
        };
        let raw_resolved = resolve(trimmed);
        let decoded = percent_decode_link_component(trimmed);
        if decoded.as_ref() != trimmed {
            let decoded_resolved = resolve(decoded.as_ref());
            if decoded_resolved.exists() || !raw_resolved.exists() {
                return decoded_resolved;
            }
        }
        raw_resolved
    }

    /// Locates the target heading block precisely via `gmark_markdown::slugify` + `percent_decode_link_component` + the shared unique-slug allocation rules
    /// and delegates the actual jump to `jump_to_heading_block`.
    pub(super) fn jump_to_heading_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) -> bool {
        let raw_anchor = anchor.trim().trim_start_matches('#');
        if raw_anchor.is_empty() {
            return false;
        }
        let decoded = percent_decode_link_component(raw_anchor);
        let trimmed = decoded.trim();
        if trimmed.is_empty() || !trimmed.chars().any(|ch| ch.is_alphanumeric() || ch == '_') {
            return false;
        }
        let target_slug = slugify(trimmed);
        let mut used_slugs = HashSet::<String>::new();
        if self.tree.is_virtual() {
            let target_line = {
                let mut found_line = None;
                for meta in self.tree.virtual_visible_block_metas(None) {
                    if meta.kind.heading_level().is_none() {
                        continue;
                    }
                    let text = meta.fold_text.unwrap_or_default();
                    let base = slugify(text.trim());
                    let candidate = allocate_unique_slug(&base, &mut used_slugs);
                    if candidate == target_slug {
                        found_line = self
                            .document
                            .line_for_offset(meta.source_byte_start)
                            .map(|line| line as usize);
                        break;
                    }
                }
                found_line
            };
            let Some(line) = target_line else {
                return false;
            };
            self.jump_to_source_line(line, None, cx);
            return true;
        }
        let target = self.tree.visible_blocks().iter().find_map(|visible| {
            let blk = visible.entity.read(cx);
            blk.kind()
                .heading_level()
                .is_some()
                .then(|| {
                    let base = slugify(&blk.record.title.visible_text());
                    let candidate = allocate_unique_slug(&base, &mut used_slugs);
                    (candidate == target_slug).then_some(visible.entity.entity_id())
                })
                .flatten()
        });
        let Some(target_id) = target else {
            return false;
        };
        self.jump_to_heading_block(target_id, cx)
    }

    /// Unified heading-block jump entry (shared by `#anchor`, `[TOC]`, and cross-document anchor commands):
    /// ancestor expansion is centralized in the shared `jump_to_source_line` path, ensuring history, four-view
    /// scrolling, and Live focus are computed on the real line numbers after expansion.
    pub(super) fn jump_to_heading_block(
        &mut self,
        target_id: EntityId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target_entity) = self.tree.block_entity_by_id(target_id) else {
            return false;
        };
        let heading_key = target_entity
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .map(gpui::SharedString::to_string);
        let zero_based_line = heading_key
            .as_deref()
            .and_then(|key| {
                self.outline_contribution(cx)
                    .entries
                    .into_iter()
                    .find(|entry| entry.id.as_ref() == key)
                    .map(|entry| entry.source_line.saturating_sub(1))
            })
            .unwrap_or_else(|| self.block_start_line_zero_based(target_id, cx));
        self.jump_to_source_line(zero_based_line, heading_key, cx);
        if self.active_block_id != Some(target_id) {
            self.active_block_id = Some(target_id);
            self.sync_live_cursor_and_selection(cx);
        }
        self.pending_rendered_scroll_target = Some(target_id);
        if self.view_mode == super::MarkdownViewMode::Live {
            self.pending_focus_block = Some(target_id);
        }
        self.bump_accessibility_revision();
        cx.notify();
        true
    }

    /// Expands folded ancestor headings that would hide the target block and syncs to `SharedMarkdownViewState`.
    pub(super) fn expand_collapsed_heading_ancestors(
        &mut self,
        target_id: EntityId,
        cx: &mut Context<Self>,
    ) {
        expand_collapsed_heading_ancestors(self, target_id, cx);
    }
}

/// Decides whether a multiline paste contains Markdown structures requiring projection-level parsing, so ordinary multiline text
/// keeps its existing line-by-line block splitting semantics.
pub(super) fn looks_like_structured_pasted_markdown(lines: &[String]) -> bool {
    lines.iter().enumerate().any(|(index, line)| {
        let trimmed = line.trim_start();
        trimmed.is_empty()
            || trimmed.starts_with('|')
            || trimmed.starts_with("```")
            || trimmed.starts_with("~~~")
            || trimmed.starts_with('#')
            || trimmed.starts_with('>')
            || trimmed.starts_with("-")
            || trimmed.starts_with('*')
            || trimmed.starts_with('+')
            || trimmed.starts_with("$$")
            || (index > 0
                && trimmed
                    .bytes()
                    .all(|byte| matches!(byte, b'-' | b':' | b'|' | b' '))
                && trimmed.contains('-'))
            || (index > 0
                && line
                    .trim_end()
                    .bytes()
                    .all(|byte| matches!(byte, b'=' | b'-' | b' ')))
    })
}

/// Creates a temporary file in the target parent directory, calls `sync_all`, then atomically replaces the target path, avoiding half-written files or leftover orphan temp files.
fn write_bytes_atomically(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            std::fs::create_dir_all(dir)?;
            dir
        }
        _ => Path::new("."),
    };
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|err| err.error)?;
    Ok(())
}

fn parse_single_pasted_line(line: &str) -> BlockRecord {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix("# ") {
        BlockRecord::new(
            BlockKind::Heading { level: 1 },
            InlineTextTree::from_markdown(rest),
        )
    } else if let Some(rest) = trimmed.strip_prefix("## ") {
        BlockRecord::new(
            BlockKind::Heading { level: 2 },
            InlineTextTree::from_markdown(rest),
        )
    } else if let Some(rest) = trimmed.strip_prefix("### ") {
        BlockRecord::new(
            BlockKind::Heading { level: 3 },
            InlineTextTree::from_markdown(rest),
        )
    } else if let Some(rest) = trimmed
        .strip_prefix("- [x] ")
        .or_else(|| trimmed.strip_prefix("- [X] "))
    {
        BlockRecord::new(
            BlockKind::TaskListItem { checked: true },
            InlineTextTree::from_markdown(rest),
        )
    } else if let Some(rest) = trimmed.strip_prefix("- [ ] ") {
        BlockRecord::new(
            BlockKind::TaskListItem { checked: false },
            InlineTextTree::from_markdown(rest),
        )
    } else if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        BlockRecord::new(
            BlockKind::BulletedListItem,
            InlineTextTree::from_markdown(rest),
        )
    } else if let Some(rest) = trimmed.strip_prefix("> ") {
        BlockRecord::new(BlockKind::Quote, InlineTextTree::from_markdown(rest))
    } else {
        BlockRecord::new(BlockKind::Paragraph, InlineTextTree::from_markdown(line))
    }
}

/// Canonically compares whether two local paths point to the same file (handling `./`, `../`, symlinks, and Windows case/prefix differences).
fn paths_refer_to_same_file(lhs: &Path, rhs: &Path) -> bool {
    let norm_lhs = dunce::canonicalize(lhs).unwrap_or_else(|_| normalize_lexical_path(lhs));
    let norm_rhs = dunce::canonicalize(rhs).unwrap_or_else(|_| normalize_lexical_path(rhs));
    #[cfg(target_os = "windows")]
    {
        norm_lhs
            .to_string_lossy()
            .eq_ignore_ascii_case(&norm_rhs.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        norm_lhs == norm_rhs
    }
}

/// Performs purely lexical normalization of `.` and `..` when the disk is inaccessible or the path does not exist yet, enabling stable comparison.
fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Expands folded ancestor headings that would hide the target block and syncs to `SharedMarkdownViewState`.
///
/// Merges two paths:
/// 1. The actual parent chain and `list_heading_anchor` chain, covering list/list-heading ancestors at any depth;
/// 2. The shared folding state machine's shadowing keys, covering document section headings and list-scope body headings,
///    even if an ancestor lies in an unmaterialized virtual list root or the target is shadowed by multiple folds at once.
fn expand_collapsed_heading_ancestors(
    view: &mut MarkdownView,
    target_id: EntityId,
    cx: &mut Context<MarkdownView>,
) {
    let Some(target_record_id) = view
        .tree
        .block_entity_by_id(target_id)
        .map(|block| block.read(cx).record.id)
    else {
        return;
    };
    let mut keys: Vec<(String, bool)> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    collect_structural_ancestor_keys(view, target_id, &mut keys, &mut seen_keys, cx);
    collect_hidden_by_keys(
        view,
        target_id,
        target_record_id,
        &mut keys,
        &mut seen_keys,
        cx,
    );
    if keys.is_empty() {
        return;
    }
    let updates = keys
        .into_iter()
        .filter(|(_, heading)| *heading)
        .map(|(key, heading)| (key, heading, false))
        .collect::<Vec<_>>();
    if updates.is_empty() {
        return;
    }
    view.apply_fold_updates(updates, cx);
}

fn push_key(
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
    key: String,
    heading: bool,
) {
    if seen.insert(key.clone()) {
        keys.push((key, heading));
    }
}

/// Walks up the actual parent block chain and list heading anchors to collect folded headings (without relying on heading level order).
fn collect_structural_ancestor_keys(
    view: &MarkdownView,
    target_id: EntityId,
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
    cx: &gpui::App,
) {
    let mut pending = Vec::new();
    if let Some(parent) = view
        .tree
        .find_block_location(target_id)
        .and_then(|location| location.parent)
    {
        pending.push(parent.entity_id());
    }
    if let Some(anchor) = view
        .tree
        .block_entity_by_id(target_id)
        .and_then(|block| block.read(cx).list_heading_anchor)
        && let Some(anchor_entity) = view.tree.block_entity_by_record_id(anchor)
    {
        pending.push(anchor_entity.entity_id());
    }
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(block) = view.tree.block_entity_by_id(id) else {
            continue;
        };
        let (list_heading_anchor, parent_id, collapsed_key) = {
            let block_ref = block.read(cx);
            let collapsed_key =
                if block_ref.kind().heading_level().is_some() && block_ref.presentation_collapsed {
                    block_ref
                        .presentation_fold_key
                        .as_ref()
                        .map(gpui::SharedString::to_string)
                } else {
                    None
                };
            (
                block_ref.list_heading_anchor,
                view.tree
                    .find_block_location(id)
                    .and_then(|location| location.parent)
                    .map(|parent| parent.entity_id()),
                collapsed_key,
            )
        };
        if let Some(key) = collapsed_key {
            push_key(keys, seen, key, true);
        }
        if let Some(anchor) = list_heading_anchor
            && let Some(anchor_entity) = view.tree.block_entity_by_record_id(anchor)
        {
            pending.push(anchor_entity.entity_id());
        }
        if let Some(parent_id) = parent_id {
            pending.push(parent_id);
        }
    }
}

/// Candidate ordinary document section headings, recorded in document order and folding state to backtrack the section chain truly enclosing the target.
struct SectionAncestorCandidate {
    level: u8,
    collapsed: bool,
    fold_key: Option<String>,
}

/// Backtracks nested section heading ancestors from the target forward.
///
/// Unlike the folding state machine, this looks only at document structure and heading levels, and does not ignore an ancestor's own folding state
/// just because an outer fold currently hides it; thus `H1 > H2 > H3` all folded can expand the complete ancestor chain at once, while sibling
/// subsequent headings truncate earlier same-level siblings (leaving unrelated folded siblings untouched).
fn collect_section_ancestor_keys(
    candidates: &[Option<SectionAncestorCandidate>],
    target_index: usize,
    target_kind: &BlockKind,
    target_is_nested: bool,
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
) {
    let mut threshold = match (target_kind.heading_level(), target_is_nested) {
        (Some(level), true) => level.saturating_add(1),
        (Some(level), false) => level,
        (None, _) => u8::MAX,
    };
    for candidate in candidates[..target_index].iter().rev().flatten() {
        if candidate.level >= threshold {
            continue;
        }
        threshold = candidate.level;
        if candidate.collapsed
            && let Some(key) = candidate.fold_key.as_ref()
        {
            push_key(keys, seen, key.clone(), true);
        }
    }
}

/// Uses the shared folding state machine to find the folding keys actually shadowing the target (including unmaterialized virtual ancestors).
fn collect_hidden_by_keys(
    view: &MarkdownView,
    target_id: EntityId,
    target_record_id: Uuid,
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
    cx: &gpui::App,
) {
    if view.tree.is_virtual() {
        let metas = view.tree.virtual_visible_block_metas(None);
        let fold_states = virtual_fold_states(&metas, &view.view_state);
        let entries: Vec<FoldVisibilityEntry<'_>> = metas
            .iter()
            .zip(fold_states.iter())
            .map(|(meta, (fold_key, collapsed))| FoldVisibilityEntry {
                record_id: meta.record_id,
                kind: &meta.kind,
                collapsed: *collapsed,
                fold_key: fold_key.as_deref(),
                list_heading_anchor: meta.list_heading_anchor,
                callout_anchor: meta.callout_anchor,
            })
            .collect();
        let outcomes = evaluate_fold_visibility(&entries);
        let heading_keys: HashMap<&str, bool> = metas
            .iter()
            .zip(fold_states.iter())
            .filter_map(|(meta, (fold_key, _))| {
                fold_key
                    .as_deref()
                    .map(|key| (key, meta.kind.heading_level().is_some()))
            })
            .collect();
        let Some(index) = metas
            .iter()
            .position(|meta| meta.record_id == target_record_id)
        else {
            return;
        };
        let section_candidates: Vec<Option<SectionAncestorCandidate>> = metas
            .iter()
            .zip(fold_states.iter())
            .map(|(meta, (fold_key, collapsed))| {
                let is_doc_heading = matches!(meta.kind, BlockKind::Heading { .. })
                    && meta.list_heading_anchor.is_none();
                is_doc_heading.then(|| SectionAncestorCandidate {
                    level: meta.kind.heading_level().unwrap_or(1),
                    collapsed: *collapsed,
                    fold_key: fold_key.clone(),
                })
            })
            .collect();
        collect_section_ancestor_keys(
            &section_candidates,
            index,
            &metas[index].kind,
            metas[index].kind.is_heading_list_item() || metas[index].list_heading_anchor.is_some(),
            keys,
            seen,
        );
        for key in &outcomes[index].hidden_by {
            let heading = heading_keys.get(key.as_str()).copied().unwrap_or(true);
            push_key(keys, seen, key.clone(), heading);
        }
        return;
    }

    let visible = view.tree.visible_blocks();
    let entries: Vec<FoldVisibilityEntry<'_>> = visible
        .iter()
        .map(|visible| {
            let block = visible.entity.read(cx);
            FoldVisibilityEntry {
                record_id: block.record.id,
                kind: &block.record.kind,
                collapsed: block.presentation_collapsed,
                fold_key: block.presentation_fold_key.as_deref(),
                list_heading_anchor: block.list_heading_anchor,
                callout_anchor: block.callout_anchor,
            }
        })
        .collect();
    let outcomes = evaluate_fold_visibility(&entries);
    let Some(index) = visible
        .iter()
        .position(|visible| visible.entity.entity_id() == target_id)
    else {
        return;
    };
    let section_candidates: Vec<Option<SectionAncestorCandidate>> = visible
        .iter()
        .map(|visible| {
            let block = visible.entity.read(cx);
            let is_doc_heading = matches!(block.record.kind, BlockKind::Heading { .. })
                && block.list_heading_anchor.is_none();
            is_doc_heading.then(|| SectionAncestorCandidate {
                level: block.record.kind.heading_level().unwrap_or(1),
                collapsed: block.presentation_collapsed,
                fold_key: block
                    .presentation_fold_key
                    .as_ref()
                    .map(ToString::to_string),
            })
        })
        .collect();
    {
        let target_block = visible[index].entity.read(cx);
        collect_section_ancestor_keys(
            &section_candidates,
            index,
            &target_block.record.kind,
            target_block.record.kind.is_heading_list_item()
                || target_block.list_heading_anchor.is_some(),
            keys,
            seen,
        );
    }
    let heading_keys: HashMap<&str, bool> = visible
        .iter()
        .filter_map(|visible| {
            let block = visible.entity.read(cx);
            block
                .presentation_fold_key
                .as_deref()
                .map(|key| (key, block.presentation_fold_heading))
        })
        .collect();
    for key in &outcomes[index].hidden_by {
        let heading = heading_keys.get(key.as_str()).copied().unwrap_or(true);
        push_key(keys, seen, key.clone(), heading);
    }
}
