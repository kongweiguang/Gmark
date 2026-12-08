// @author kongweiguang

//! `MarkdownView` 链接打开、多行/图片粘贴与 Mermaid SVG 导出/大图载荷辅助。

use std::io::Write as _;
use std::path::{Path, PathBuf};

use gmark_config::ResourceInsertBehavior;
use gmark_infrastructure::resource_io::{
    markdown_target, open_local_resource, resource_candidate_path, resource_markdown_for_path,
};
use gmark_plugin_sdk::NoticeLevel;
use gpui::{AppContext as _, Context, Entity, EntityId};

use crate::blocks::{Block, BlockKind, BlockRecord, MermaidSvgExportRequest, PastedImageSource};
use crate::markdown::inline::InlineTextTree;
use crate::render::mermaid::MermaidSvgRender;

use super::MarkdownView;
use super::overlays::build_mermaid_svg_overlay_request;

impl MarkdownView {
    /// 打开行内链接或资源链接：外链交系统浏览器、文档内 `#锚点` 跳标题、相对路径经系统打开。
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

        let (raw_path, _anchor) = target
            .split_once('#')
            .map(|(p, a)| (p, Some(a)))
            .unwrap_or((target, None));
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
        if let Err(error) = open_local_resource(&resolved) {
            let ui = crate::i18n::markdown_strings(cx);
            self.queue_notice(
                NoticeLevel::Error,
                format!("{}{error}", ui.link_open_failed_prefix),
                cx,
            );
        }
    }

    /// 将真实 Mermaid 1:1 规范 SVG（带主题底色，经内容哈希落盘防 GPUI 路径缓存串图）提交给大图弹窗。
    pub(super) fn open_mermaid_overlay(
        &mut self,
        _preview_key: u64,
        rendered: &MermaidSvgRender,
        cx: &mut Context<Self>,
    ) {
        self.last_mermaid_svg = Some(rendered.svg.clone());
        let detail = persist_mermaid_svg_payload("preview", Path::new(""), &rendered.svg);
        let title = crate::i18n::markdown_strings(cx).mermaid_diagram_title;
        self.queue_overlay_request(build_mermaid_svg_overlay_request(title, detail));
        cx.notify();
    }

    /// 处理 Mermaid 块发起的导出 SVG 请求：缓存 SVG 并打开带保存入口的 `mermaid_svg` 模态。
    pub(super) fn handle_export_mermaid_svg(
        &mut self,
        request: &MermaidSvgExportRequest,
        cx: &mut Context<Self>,
    ) {
        self.last_mermaid_svg = Some(request.svg.clone());
        let detail = persist_mermaid_svg_payload("export", Path::new(""), &request.svg);
        let title = crate::i18n::markdown_strings(cx).mermaid_export_title;
        self.queue_overlay_request(build_mermaid_svg_overlay_request(title, detail));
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
        let Some(block) = self.tree.block_entity_by_id(entity_id) else {
            return;
        };
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };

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
            self.commit_tree_to_shared_document(cx);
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
        self.commit_tree_to_shared_document(cx);
    }

    /// 粘贴剪贴板图片或本地资源：落盘至文档资源目录并插入标准 Markdown 图片/资源语法。
    pub(super) fn paste_image_into_block(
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
        let Some(block) = self.tree.block_entity_by_id(entity_id) else {
            return;
        };
        let behavior = crate::settings::MarkdownEditorSettings::image_paste_behavior(cx);
        let snippet_result = match source {
            PastedImageSource::ClipboardImage(image) => {
                self.save_clipboard_image_snippet(image, behavior, cx)
            }
            PastedImageSource::LocalPath(path) | PastedImageSource::LocalResource(path) => {
                resource_markdown_for_path("", path, self.file_path.as_deref(), behavior, None)
                    .map(|(snippet, _)| snippet)
            }
        };
        match snippet_result {
            Ok(snippet) => {
                let mut next_title = leading;
                next_title.append_tree(InlineTextTree::from_markdown(&snippet));
                let caret = next_title.visible_text().len();
                next_title.append_tree(trailing);
                block.update(cx, |blk, cx| {
                    blk.record.set_title(next_title);
                    blk.sync_render_cache();
                    blk.move_to_with_preferred_x(caret, None, cx);
                });
                self.focus_block_on_next_frame(entity_id, cx);
                self.commit_tree_to_shared_document(cx);
            }
            Err(error) => {
                let ui = crate::i18n::markdown_strings(cx);
                self.queue_notice(
                    NoticeLevel::Error,
                    format!("{}{error}", ui.image_paste_failed_prefix),
                    cx,
                );
            }
        }
    }

    fn save_clipboard_image_snippet(
        &self,
        image: &gpui::Image,
        behavior: ResourceInsertBehavior,
        cx: &Context<Self>,
    ) -> anyhow::Result<String> {
        let Some(doc_path) = self.file_path.as_deref() else {
            let ui = crate::i18n::markdown_strings(cx);
            anyhow::bail!("{}", ui.image_paste_needs_save);
        };
        let target_dir = resolve_clipboard_image_target_dir(doc_path, behavior)?;
        std::fs::create_dir_all(&target_dir)?;
        let ext = match image.format() {
            gpui::ImageFormat::Png => "png",
            gpui::ImageFormat::Jpeg => "jpg",
            gpui::ImageFormat::Webp => "webp",
            gpui::ImageFormat::Gif => "gif",
            gpui::ImageFormat::Svg => "svg",
            _ => "png",
        };
        let preferred = format!("pasted-image.{ext}");
        let target = (0..)
            .map(|idx| resource_candidate_path(&target_dir, &preferred, idx))
            .find(|candidate| !candidate.exists())
            .ok_or_else(|| anyhow::anyhow!("unable to allocate pasted image file path"))?;
        std::fs::write(&target, image.bytes())?;
        let link_target = match behavior {
            ResourceInsertBehavior::None => markdown_target(None, &target)?,
            ResourceInsertBehavior::CopyToDocumentFolder
            | ResourceInsertBehavior::CopyToAssetsFolder
            | ResourceInsertBehavior::CopyToNamedAssetsFolder => {
                markdown_target(Some(doc_path), &target)?
            }
        };
        Ok(format!("![image]({link_target})"))
    }

    fn resolve_relative_link_path(&self, raw_path: &str) -> PathBuf {
        let candidate = PathBuf::from(raw_path);
        if candidate.is_absolute() {
            return candidate;
        }
        if let Some(parent) = self.file_path.as_deref().and_then(Path::parent) {
            return parent.join(candidate);
        }
        candidate
    }

    fn jump_to_heading_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) -> bool {
        let target_slug = normalize_heading_slug(anchor);
        if target_slug.is_empty() {
            return false;
        }
        let target = self.tree.visible_blocks().iter().find_map(|visible| {
            let blk = visible.entity.read(cx);
            matches!(blk.kind(), BlockKind::Heading { .. })
                .then(|| {
                    let slug = normalize_heading_slug(blk.display_text());
                    (slug == target_slug).then_some(visible.entity.entity_id())
                })
                .flatten()
        });
        let Some(target_id) = target else {
            return false;
        };
        self.focus_block_on_next_frame(target_id, cx);
        true
    }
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

/// 按 4 种 `ResourceInsertBehavior` 计算剪贴板图片应落盘的目标目录。
fn resolve_clipboard_image_target_dir(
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

/// 使用内容哈希命名落盘大图弹窗 SVG，避免不同图表复写同一路径导致 GPUI 图像缓存串图。
fn persist_mermaid_svg_payload(slot: &str, existing_path: &Path, svg: &str) -> String {
    if existing_path.is_file() {
        return existing_path.to_string_lossy().into_owned();
    }
    let content_hash = crate::render::mermaid::mermaid_cache_key(svg);
    if let Ok(dirs) = gmark_config::AppDirs::from_system() {
        let cached_path = dirs
            .mermaid_svg_dir()
            .join(format!("overlay-{slot}-{content_hash}.svg"));
        if cached_path.is_file() {
            return cached_path.to_string_lossy().into_owned();
        }
        if dirs.ensure_cache_parent(&cached_path).is_ok()
            && std::fs::write(&cached_path, svg.as_bytes()).is_ok()
        {
            return cached_path.to_string_lossy().into_owned();
        }
    }
    let fallback_path = std::env::temp_dir().join(format!(
        "gmark-mermaid-overlay-{slot}-{}-{content_hash}.svg",
        std::process::id()
    ));
    if fallback_path.is_file() || std::fs::write(&fallback_path, svg.as_bytes()).is_ok() {
        return fallback_path.to_string_lossy().into_owned();
    }
    svg.to_owned()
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

fn normalize_heading_slug(raw: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in raw.trim().to_lowercase().chars() {
        if ch.is_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    slug.trim_end_matches('-').to_owned()
}
