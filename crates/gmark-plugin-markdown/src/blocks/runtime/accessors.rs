// @author kongweiguang

//! [Block] 基础状态查询、模式切换、宿主回调配置与坐标换算访问器。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Bounds, Context, FocusHandle, Pixels, SharedString};

use super::*;
use crate::markdown::footnote::FootnoteRegistry;
use crate::markdown::image::ImageReferenceDefinitions;
use crate::markdown::link::LinkReferenceDefinitions;
impl Block {
    pub fn kind(&self) -> BlockKind {
        self.record.kind.clone()
    }

    pub fn is_source_raw_mode(&self) -> bool {
        self.edit_mode == EditMode::SourceRaw
    }

    /// 判定标题是否真正拥有可折叠内容：列表项标题要求存在实际子块，
    /// 列表作用域正文标题要求同父级后续兄弟，顶层普通标题保持原有折叠入口。
    pub fn is_foldable_heading(&self) -> bool {
        match self.record.kind {
            BlockKind::Heading { .. } => {
                if self.list_heading_anchor.is_some() {
                    self.structural_sibling_index + 1 < self.structural_sibling_count
                } else {
                    true
                }
            }
            BlockKind::HeadingListItem { .. } => !self.children.is_empty(),
            _ => false,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// 切换投影可编辑性，并同步清理所有可能跨模式残留的瞬态编辑状态；尤其是
    /// 代码语言菜单和独立链接输入不能在 Live 实体转为 Preview 后继续接受局部修改。
    pub fn set_read_only(&mut self, read_only: bool) {
        if self.read_only == read_only {
            return;
        }
        self.read_only = read_only;
        self.is_selecting = false;
        if let Some(code) = self.code.as_mut() {
            code.language_is_selecting = false;
            code.language_menu_open = false;
            code.language_marked_range = None;
        }
        self.marked_range = None;
        if let Some(math) = self.math.as_mut() {
            math.marked_range = None;
        }
        if read_only {
            // 只读期间可能错过释放事件，解锁后不能恢复旧手势。
            self.table_column_resize_session = None;
            self.selection_toolbar_link_input = None;
            self.selection_toolbar_link_focus = None;
            self.selection_toolbar_link_range = None;
            self.selection_toolbar_link_had_target = false;
            self.selection_toolbar_overflow_open = false;
            self.selection_toolbar_type_menu_open = false;
            if self.kind() == BlockKind::MermaidBlock {
                self.mermaid_state_mut().view_mode = MermaidViewMode::Preview;
            }
            self.clear_inline_projection();
            self.editor_selection_range = None;
            self.editor_selection_supports_inline_commands = false;
        }
    }

    pub fn take_quote_reparse_requested(&mut self) -> bool {
        let requested = self.quote_reparse_requested;
        self.quote_reparse_requested = false;
        requested
    }

    pub fn take_numbered_list_restart_requested(&mut self) -> bool {
        let requested = self.numbered_list_restart_requested;
        self.numbered_list_restart_requested = false;
        requested
    }

    pub fn set_runtime_context(
        &mut self,
        base_dir: Option<PathBuf>,
        image_reference_definitions: Arc<ImageReferenceDefinitions>,
        link_reference_definitions: Arc<LinkReferenceDefinitions>,
        footnote_registry: Arc<FootnoteRegistry>,
    ) {
        if self.image_base_dir != base_dir {
            self.image_base_dir = base_dir.clone();
        }
        if self.image_reference_definitions != image_reference_definitions {
            self.image_reference_definitions = image_reference_definitions;
        }
        self.sync_link_reference_definitions(link_reference_definitions);
        self.sync_footnote_registry(footnote_registry);
        self.sync_image_runtime();
        self.sync_resource_runtime_without_probe(base_dir);
    }

    pub fn set_document_revision(&mut self, revision: gmark_document::Revision) {
        self.document_revision = revision;
    }

    /// Updates the same context as the legacy/test-friendly setter and starts
    /// the asynchronous filesystem probe when a mounted editor block has a
    /// GPUI context available. Keeping the probe-specific argument out of the
    /// base setter preserves the narrow runtime API used by block tests and
    /// non-mounted callers.
    pub fn set_runtime_context_with_probe(
        &mut self,
        base_dir: Option<PathBuf>,
        image_reference_definitions: Arc<ImageReferenceDefinitions>,
        link_reference_definitions: Arc<LinkReferenceDefinitions>,
        footnote_registry: Arc<FootnoteRegistry>,
        cx: &mut Context<Self>,
    ) {
        self.set_runtime_context(
            base_dir.clone(),
            image_reference_definitions,
            link_reference_definitions,
            footnote_registry,
        );
        self.sync_resource_runtime(base_dir, cx);
    }

    pub fn uses_raw_text_editing(&self) -> bool {
        self.edit_mode.uses_raw_text_editing()
    }

    /// 返回当前块原生文本输入绑定的焦点句柄。
    pub fn text_input_focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn sync_edit_mode_from_kind(&mut self) {
        if self.table_cell_position.is_some() {
            self.edit_mode = EditMode::RenderedRich;
            return;
        }
        if self.edit_mode != EditMode::SourceRaw {
            if self.kind().is_code_block() {
                self.clear_inline_projection();
            }
            self.edit_mode = EditMode::for_kind(&self.record.kind);
        }
    }

    pub fn display_text(&self) -> &str {
        self.current_cache().visible_text()
    }

    /// 返回最接近窗口纵坐标的源码字节偏移，用于 Split 滚动锚点。
    pub fn text_offset_for_window_y(&self, window_y: Pixels) -> Option<usize> {
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let relative_y = (window_y - bounds.top()).max(px(0.0));
        let (line_index, _) =
            super::element::wrapped_line_for_y(lines, self.last_line_height, relative_y)?;
        super::element::hard_line_ranges(self.display_text())
            .get(line_index)
            .map(|range| range.start)
    }

    /// 返回源码字节偏移所在硬行的窗口纵坐标。
    pub fn window_y_for_text_offset(&self, offset: usize) -> Option<Pixels> {
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let ranges = super::element::hard_line_ranges(self.display_text());
        let (line_index, _) = super::element::line_index_for_offset(&ranges, offset);
        Some(
            bounds.top()
                + super::element::wrapped_line_top(lines, self.last_line_height, line_index),
        )
    }

    /// Cheap clone of the current display text as a `SharedString` (Arc bump)
    /// — avoids a fresh String allocation per render. The cached value is
    /// refreshed by [`Self::refresh_cached_display_text`] whenever the
    /// underlying text might have changed.
    pub fn shared_display_text(&self) -> SharedString {
        self.cached_display_text.clone()
    }

    /// 大文件活动行仍是普通 Block 输入面，但窗口级命令必须回到宿主文档处理，
    /// 否则聚焦行编辑后 Ctrl+F/Ctrl+G/保存/历史与翻页都会失去路由。
    pub fn set_host_action_handler(
        &mut self,
        handler: impl Fn(BlockHostAction, &mut Window, &mut App) + 'static,
    ) {
        self.host_action_handler = Some(Rc::new(handler));
    }

    pub fn has_host_action_handler(&self) -> bool {
        self.host_action_handler.is_some()
    }

    pub fn host_action_handler(&self) -> Option<HostActionHandler> {
        self.host_action_handler.clone()
    }

    /// 重新缓存可见文本并在实际变化时重算排版内容指纹；选区/光标本身不改变指纹。
    pub(crate) fn refresh_cached_display_text(&mut self) {
        let current = self.current_cache().visible_text();
        if self.cached_display_text.as_ref() != current {
            let next_text = current.to_string();
            let mut hasher = DefaultHasher::new();
            next_text.hash(&mut hasher);
            self.cached_display_text = SharedString::from(next_text);
            self.layout_content_fingerprint = hasher.finish();
            self.cached_line_offsets = None;
        }
    }

    /// 返回排版内容指纹；正文未变化时保持稳定，供几何缓存键 O(1) 复用。
    pub(crate) fn layout_content_fingerprint(&self) -> u64 {
        self.layout_content_fingerprint
    }

    /// 阅读锚点优先使用代码切片的当前可见边界，再回退完整实体边界；
    /// 使巨型代码在虚拟化后仍能持久化块内位置，而不改动光标命中的完整布局。
    pub(crate) fn reading_bounds(&self) -> Option<Bounds<Pixels>> {
        if self.virtual_slice_active {
            return self.virtual_slice_bounds;
        }
        self.virtual_slice_bounds.or(self.last_bounds)
    }

    /// 读取代码块窗口纵坐标对应的全局硬行与行内比例；切片优先用可见切片几何，
    /// 展开编辑时回退完整布局。
    pub(crate) fn reading_code_position_at_y(&self, window_y: Pixels) -> Option<(usize, f32)> {
        if let Some(position) = self
            .virtual_visible_text_slices
            .iter()
            .find_map(|slice| slice.position_at_window_y(window_y))
        {
            return Some(position);
        }
        if self.virtual_slice_active {
            return self
                .virtual_text_slice
                .as_ref()?
                .position_at_window_y(window_y);
        }
        if let Some(slice) = self.virtual_text_slice.as_ref()
            && let Some(position) = slice.position_at_window_y(window_y)
        {
            return Some(position);
        }
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        if window_y < bounds.top() || window_y > bounds.bottom() {
            return None;
        }
        let relative_y = (window_y - bounds.top()).max(px(0.0));
        let (line_index, y_in_line) =
            super::element::wrapped_line_for_y(lines, self.last_line_height, relative_y)?;
        let line = lines.get(line_index)?;
        let height = f32::from(super::element::wrapped_line_height(
            line,
            self.last_line_height,
        ))
        .max(1.0);
        Some((line_index, (f32::from(y_in_line) / height).clamp(0.0, 1.0)))
    }

    /// 将代码硬行号与行内比例换算为当前窗口纵坐标，供阅读恢复和定向跳转。
    pub(crate) fn reading_code_line_y(&self, code_line: usize, progress: f32) -> Option<f32> {
        if let Some(y) = self
            .virtual_visible_text_slices
            .iter()
            .find_map(|slice| slice.window_y_for_code_line(code_line, progress))
        {
            return Some(y);
        }
        if self.virtual_slice_active {
            return self
                .virtual_text_slice
                .as_ref()?
                .window_y_for_code_line(code_line, progress);
        }
        if let Some(slice) = self.virtual_text_slice.as_ref()
            && let Some(y) = slice.window_y_for_code_line(code_line, progress)
        {
            return Some(y);
        }
        let bounds = self.last_bounds?;
        let lines = self.last_layout.as_ref()?;
        let line_index = code_line.min(lines.len().saturating_sub(1));
        let line = lines.get(line_index)?;
        let top = super::element::wrapped_line_top(lines, self.last_line_height, line_index);
        let height = super::element::wrapped_line_height(line, self.last_line_height);
        Some(f32::from(bounds.top() + top) + f32::from(height) * progress.clamp(0.0, 1.0))
    }

    /// 将完整正文 UTF-8 字节偏移换算为 0-based 代码硬行号；用于聚焦行
    /// 跟随真实光标所在切片，同时保证输入/IME 始终使用全局字节坐标。
    pub(crate) fn code_line_for_byte_offset(&self, offset: usize) -> usize {
        let text = self.display_text();
        let mut clamped = offset.min(text.len());
        while clamped > 0 && !text.is_char_boundary(clamped) {
            clamped -= 1;
        }
        if let Some(offsets) = self.cached_line_offsets.as_ref() {
            return offsets
                .partition_point(|start| *start <= clamped)
                .saturating_sub(1);
        }
        text.as_bytes()[..clamped]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count()
    }

    /// 优先使用 IME 预编辑选区、否则块选区的光标全局字节位置。
    pub(crate) fn input_cursor_byte_offset(&self) -> usize {
        self.ime_render_selection(&crate::blocks::BlockImeCompositionOwner::BlockText)
            .map(|(range, reversed)| if reversed { range.start } else { range.end })
            .unwrap_or_else(|| self.cursor_offset())
    }

    /// 返回代码块每个硬行起始字节；只在正文变化后首次切片时扫描一次，避免每个可见切片重复 O(N)。
    pub(crate) fn ensure_line_offsets(&mut self) -> Arc<Vec<usize>> {
        if let Some(cached) = &self.cached_line_offsets {
            return Arc::clone(cached);
        }
        let mut offsets = vec![0usize];
        for (index, ch) in self.display_text().char_indices() {
            if ch == '\n' {
                offsets.push(index + 1);
            }
        }
        let offsets = Arc::new(offsets);
        self.cached_line_offsets = Some(Arc::clone(&offsets));
        offsets
    }

    /// 行计划只读取行数决定是否切片，不复制正文。
    pub(crate) fn code_line_count(&mut self) -> usize {
        self.ensure_line_offsets().len()
    }

    /// 返回硬行半开区间对应的源码字节范围；末尾换行不计入切片正文，避免切片多排一个空行。
    pub(crate) fn code_line_byte_range(
        &mut self,
        lines: std::ops::Range<usize>,
    ) -> std::ops::Range<usize> {
        let offsets = self.ensure_line_offsets();
        let text = self.display_text();
        let start = offsets.get(lines.start).copied().unwrap_or(text.len());
        let mut end = if lines.end >= offsets.len() {
            text.len()
        } else {
            offsets[lines.end]
        };
        if end > start && text.as_bytes().get(end.saturating_sub(1)) == Some(&b'\n') {
            end -= 1;
        }
        start..end.max(start)
    }

    /// 记录所属视图实体 ID，确保 `QuoteGroupEdgeStore` 按窗格隔离读取。
    pub(crate) fn set_quote_edge_owner(&mut self, owner: EntityId) {
        self.quote_edge_owner = Some(owner);
    }

    /// 只读访问代码块稀疏运行态（非代码块返回 `None`）。
    pub(crate) fn code_state(&self) -> Option<&CodeBlockState> {
        self.code.as_deref()
    }

    /// 按需初始化并返回代码块稀疏运行态的可变引用。
    pub(crate) fn code_state_mut(&mut self) -> &mut CodeBlockState {
        self.code.get_or_insert_with(Box::default)
    }

    /// 只读访问公式稀疏运行态（普通文本块返回 `None`）。
    pub(crate) fn math_state(&self) -> Option<&MathBlockState> {
        self.math.as_deref()
    }

    /// 只读返回当前结构化公式编辑会话（供无障碍与集成测试查询）。
    pub fn math_edit_session(&self) -> Option<&crate::math_edit::MathEditSession> {
        self.math_state().and_then(|m| m.edit_session.as_ref())
    }

    /// 只读返回当前行内公式编辑范围（供集成测试核验）。
    pub fn math_edit_inline_range(&self) -> Option<&Range<usize>> {
        self.math_state().and_then(|m| m.edit_inline_range.as_ref())
    }

    /// 只读返回紧凑 LaTeX 源码输入框最近一次排版边界。
    pub fn math_source_last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.math_state().and_then(|m| m.source_last_bounds)
    }

    /// 只读返回紧凑 LaTeX 源码输入框当前选区范围。
    pub fn math_source_selected_range(&self) -> Range<usize> {
        self.math_state()
            .map_or(0..0, |m| m.source_selected_range.clone())
    }

    /// 只读返回代码块语言输入框最近一次排版边界。
    pub fn code_language_last_bounds(&self) -> Option<Bounds<Pixels>> {
        self.code_state().and_then(|c| c.language_last_bounds)
    }

    /// 只读返回代码块语言输入框当前选区范围。
    pub fn code_language_selected_range(&self) -> Range<usize> {
        self.code_state()
            .map_or(0..0, |c| c.language_selected_range.clone())
    }

    /// 按需初始化并返回公式稀疏运行态的可变引用。
    pub(crate) fn math_state_mut(&mut self) -> &mut MathBlockState {
        self.math.get_or_insert_with(Box::default)
    }

    /// 判断代码块语言输入框是否持有焦点；未分配句柄时直接返回 `false`。
    pub(crate) fn is_code_language_focused(&self, window: &Window) -> bool {
        self.code_state()
            .and_then(|code| code.language_focus_handle.as_ref())
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// 按需分配代码块语言输入框焦点句柄，避免普通段落/列表实体承担额外分配开销。
    pub(crate) fn ensure_code_language_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.code_state_mut()
            .language_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// 按需分配代码块复制按钮焦点句柄。
    pub(crate) fn ensure_code_copy_focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.code_state_mut()
            .copy_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// 按需分配代码块水平滚动句柄。
    pub(crate) fn ensure_code_horizontal_scroll_handle(&mut self) -> ScrollHandle {
        self.code_state_mut()
            .horizontal_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }

    /// 判断二维公式结构表面是否持有焦点；未分配句柄时直接返回 `false`。
    pub fn is_math_structure_focused(&self, window: &Window) -> bool {
        self.math_state()
            .and_then(|math| math.structure_focus_handle.as_ref())
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// 判断紧凑 LaTeX 源码表面是否持有焦点；未分配句柄时直接返回 `false`。
    pub fn is_math_source_focused(&self, window: &Window) -> bool {
        self.math_state()
            .and_then(|math| math.source_focus_handle.as_ref())
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// 只读返回已分配的紧凑 LaTeX 源码焦点句柄（供集成测试检查焦点状态）。
    pub fn math_source_focus_handle(&self) -> Option<FocusHandle> {
        self.math_state()
            .and_then(|math| math.source_focus_handle.clone())
    }

    /// 按需分配二维公式结构焦点句柄，避免普通文本块承担 GPUI 句柄分配开销。
    pub(crate) fn ensure_math_structure_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.math_state_mut()
            .structure_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// 按需分配紧凑 LaTeX 源码焦点句柄。
    pub(crate) fn ensure_math_source_focus_handle(
        &mut self,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.math_state_mut()
            .source_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// 按需分配二维公式舞台滚动句柄。
    pub(crate) fn ensure_math_visual_scroll_handle(&mut self) -> ScrollHandle {
        self.math_state_mut()
            .visual_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }

    /// 按需分配 Mermaid 预览滚动句柄。
    pub(crate) fn ensure_mermaid_preview_scroll_handle(&mut self) -> ScrollHandle {
        self.mermaid_state_mut()
            .preview_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }

    /// 按需分配标题折叠按钮焦点句柄。
    pub(crate) fn ensure_fold_focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.fold_focus_handle
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// 按需分配 Slash 菜单滚动句柄。
    pub(crate) fn ensure_slash_menu_scroll_handle(&mut self) -> ScrollHandle {
        self.slash_menu_scroll_handle
            .get_or_insert_with(ScrollHandle::new)
            .clone()
    }
}
