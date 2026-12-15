// @author kongweiguang

//! `MarkdownView` 链接打开、多行/图片粘贴与 Mermaid SVG 导出/大图载荷辅助。

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use gmark_document::Revision;
use gmark_infrastructure::resource_io::open_local_resource;
use gmark_markdown::{percent_decode_link_component, slugify};
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{AppContext as _, Context, Entity, EntityId};

use crate::blocks::{Block, BlockKind, BlockRecord, MermaidSvgExportRequest, PastedImageSource};
use crate::link_completion::split_normalized_link_target;
use crate::markdown::image::ImageReferenceDefinitions;
use crate::markdown::inline::InlineTextTree;
use crate::markdown::link::LinkReferenceDefinitions;
use crate::projection::PreparedBlockNode;
use crate::render::mermaid::MermaidSvgRender;
use crate::tree::DocumentTree;
use crate::view_state::SharedMarkdownViewState;

use super::MarkdownView;
use super::overlays::build_mermaid_svg_overlay_request;
use super::table_runtime::TableCellRuntimeContext;

impl MarkdownView {
    /// 打开行内链接或资源链接：外链交系统浏览器、当前文档 `#锚点` 本地跳标题、其他本地文件经工作台事件应用内路由打开。
    /// 入参 `open_target` 已由行内解析器完成 ASCII 标点反转义，这里只做归一化目标的 `#` 拆分与单次百分号解码，
    /// 不得再次调用 raw 目标的 `parse_link_destination` 或重复反转义，以免含反斜杠的合法路径改指其它文件。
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

    /// 将真实 Mermaid 1:1 规范 SVG 直接提交给工作台大图弹窗（由工作台托管单份临时文件并在关闭/释放时自动清理）。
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

    /// 处理 Mermaid 块发起的导出 SVG 请求：缓存 SVG 并打开带保存入口的 `mermaid_svg` 模态。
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

    /// 将缓存的 Mermaid SVG 原子落盘到指定路径（供 `document:export_mermaid_svg:<path>` 命令调用）。
    pub(super) fn write_last_mermaid_svg_to_path(&self, target: &Path) -> anyhow::Result<()> {
        let Some(svg) = self.last_mermaid_svg.as_deref() else {
            anyhow::bail!("no rendered Mermaid SVG available to export");
        };
        if target.as_os_str().is_empty() {
            anyhow::bail!("export target path must not be empty");
        }
        write_bytes_atomically(target, svg.as_bytes())
    }

    /// 多行粘贴：将多行文本拆分为块并保留前后文本衔接，然后提交共享文档。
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
        // 结构化粘贴需要按根路径重建元数据，虚拟树先显式完整物化，避免可见局部树
        // 覆盖或丢失未物化的逻辑根；普通多行粘贴仍走下面的局部根事务。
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

    /// 粘贴剪贴板图片或本地资源：后台原子落盘，校验目标修订/身份后一次提交。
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

    /// 把转换后的多行 Markdown 转交统一的结构化粘贴路径，保证空前缀/带前后缀
    /// 选区都由同一事务实现处理。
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

    /// 从当前文档已验证的投影按需复用引用定义索引，避免粘贴收尾时再次物化并扫描全文；
    /// 仅接受同 `DocumentId` 的投影，后台投影尚未安装到新修订时沿用上一版索引，
    /// 安装完成后由投影安装路径继续刷新到最新定义。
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

    /// 为结构化粘贴新建的块与表格单元格补齐资源目录、引用定义和脚注上下文，
    /// 避免新块在后续整视图同步前丢失相对图片/链接解析；只更新当前视图树，不重建全文。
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

    /// 递归物化投影节点为带只读与修订信息的块实体。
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

    /// 解析文档内相对或绝对链接路径：优先尝试 UTF-8 安全的百分号解码路径，存在则采用，否则回退原路径以兼容字面 `%`。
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

    /// 按 `gmark_markdown::slugify` + `percent_decode_link_component` + 同名标题计数消歧（`base` / `base-1` / `base-2`）
    /// 精准定位目标标题块并委托 `jump_to_heading_block` 执行统一跳转。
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
        let mut used_slugs: HashMap<String, usize> = HashMap::new();
        if self.tree.is_virtual() {
            let target_line = {
                let mut found_line = None;
                for meta in self.tree.virtual_visible_block_metas(None) {
                    let BlockKind::Heading { .. } = meta.kind else {
                        continue;
                    };
                    let text = meta.fold_text.unwrap_or_default();
                    let base = slugify(text.trim());
                    let count = used_slugs.entry(base.clone()).or_insert(0);
                    let candidate = if *count == 0 {
                        base
                    } else {
                        format!("{base}-{count}")
                    };
                    *count += 1;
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
            matches!(blk.kind(), BlockKind::Heading { .. })
                .then(|| {
                    let base = slugify(&blk.record.title.visible_text());
                    let count = used_slugs.entry(base.clone()).or_insert(0);
                    let candidate = if *count == 0 {
                        base
                    } else {
                        format!("{base}-{count}")
                    };
                    *count += 1;
                    (candidate == target_slug).then_some(visible.entity.entity_id())
                })
                .flatten()
        });
        let Some(target_id) = target else {
            return false;
        };
        self.jump_to_heading_block(target_id, cx)
    }

    /// 统一标题块跳转入口（供 `#anchor`、`[TOC]` 与跨文档锚点命令共用）：
    /// 自动展开目标标题上方的已折叠祖先标题链并同步 `SharedMarkdownViewState`，再复用
    /// `jump_to_source_line` / `pending_rendered_scroll_target` 链路完成历史记录、四视图滚动与 Live 聚焦。
    pub(super) fn jump_to_heading_block(
        &mut self,
        target_id: EntityId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target_entity) = self.tree.block_entity_by_id(target_id) else {
            return false;
        };
        self.expand_collapsed_heading_ancestors(target_id, cx);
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

    /// 逆向扫描目标块之前的标题层级链，仅展开会隐藏目标块的已折叠祖先标题并同步至 `SharedMarkdownViewState`。
    fn expand_collapsed_heading_ancestors(&mut self, target_id: EntityId, cx: &mut Context<Self>) {
        let Some(target_pos) = self.tree.visible_index_for_entity_id(target_id) else {
            return;
        };
        let all_blocks = self.tree.visible_blocks();
        let target_level = all_blocks
            .get(target_pos)
            .map(|visible| match visible.entity.read(cx).kind() {
                BlockKind::Heading { level } => level,
                _ => u8::MAX,
            })
            .unwrap_or(u8::MAX);
        let mut min_level = target_level;
        let mut keys_to_expand = Vec::new();
        for visible in all_blocks[..target_pos].iter().rev() {
            let block = visible.entity.read(cx);
            let BlockKind::Heading { level } = block.kind() else {
                continue;
            };
            if level < min_level {
                min_level = level;
                if block.presentation_collapsed
                    && let Some(key) = block.presentation_fold_key.as_ref()
                {
                    keys_to_expand.push(key.to_string());
                }
                if min_level <= 1 {
                    break;
                }
            }
        }
        if keys_to_expand.is_empty() {
            return;
        }
        for key in keys_to_expand {
            self.view_state
                .collapsed_headings
                .insert(key.clone(), false);
            if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                shared.set_heading_collapsed(self.tab_state_id, key, false);
            }
        }
        self.apply_presentation_state_to_blocks(cx);
    }
}

/// 判断多行粘贴是否包含需要投影级解析的 Markdown 结构，避免普通多行文本
/// 改变既有逐行拆块语义。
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

/// 在目标父目录创建临时文件并 `sync_all` 后原子替换目标路径，避免半写文件或孤立临时文件残留。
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

/// 规范化比较两个本地路径是否指向同一文件（兼容 `./`、`../`、符号链接与 Windows 大小写/前缀差异）。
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

/// 在无法访问磁盘或路径尚不存在时，对 `.` 与 `..` 做纯词法归一化以便稳定比对路径。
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
