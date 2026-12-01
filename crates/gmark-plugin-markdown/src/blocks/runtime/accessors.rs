// @author kongweiguang

//! [Block] 基础状态查询、模式切换、宿主回调配置与坐标换算访问器。

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Context, FocusHandle, Pixels, SharedString, Window};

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
        self.code_language_is_selecting = false;
        self.code_language_menu_open = false;
        self.marked_range = None;
        self.code_language_marked_range = None;
        self.math_marked_range = None;
        if read_only {
            self.selection_toolbar_link_input = None;
            self.selection_toolbar_link_focus = None;
            self.selection_toolbar_link_range = None;
            self.selection_toolbar_link_had_target = false;
            self.selection_toolbar_overflow_open = false;
            self.selection_toolbar_type_menu_open = false;
            if self.kind() == BlockKind::MermaidBlock {
                self.mermaid_view_mode = MermaidViewMode::Preview;
            }
            self.clear_inline_projection();
            self.editor_selection_range = None;
            self.editor_selection_supports_inline_commands = false;
        }
    }

    pub fn show_source_line_numbers(&self) -> bool {
        self.show_source_line_numbers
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

    pub fn set_source_raw_mode(&mut self) {
        self.clear_inline_projection();
        self.edit_mode = EditMode::SourceRaw;
        self.show_source_line_numbers = false;
        self.compact_source_host = false;
    }

    pub fn set_compact_source_host(&mut self) {
        self.set_source_raw_mode();
        self.compact_source_host = true;
    }

    /// 原生输入桥只绑定当前挂载的 Source 行，快捷键继续由 Host 持有焦点。
    pub fn set_source_host_input_focus_handle(
        &mut self,
        focus_handle: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) {
        if !self.compact_source_host
            || self.source_host_input_focus_handle.is_some() == focus_handle.is_some()
        {
            return;
        }
        self.source_host_input_focus_handle = focus_handle;
        cx.notify();
    }

    /// Source 通过 Host 桥接原生输入，其它 Block 仍使用自身焦点，避免影响独立字段。
    pub fn text_input_focus_handle(&self) -> &FocusHandle {
        self.source_host_input_focus_handle
            .as_ref()
            .unwrap_or(&self.focus_handle)
    }

    /// 校验 Source 原生输入回调的 Host 焦点；无桥接标记的普通 Block 沿用自身输入路由。
    pub fn source_host_input_is_focused(&self, window: &Window) -> bool {
        self.source_host_input_focus_handle
            .as_ref()
            .is_none_or(|focus_handle| focus_handle.is_focused(window))
    }

    pub fn set_host_text_size(&mut self, text_size: f32) {
        self.host_text_size = Some(text_size.max(1.0));
    }

    pub fn host_text_size(&self) -> Option<f32> {
        self.host_text_size
    }

    pub fn set_source_layout_identity(&mut self, identity: SourceLayoutIdentity) {
        if self.source_layout_identity.as_ref() == Some(&identity) {
            return;
        }
        self.source_layout_identity = Some(identity);
        self.source_layout_cache_key = None;
    }

    pub fn compact_source_host(&self) -> bool {
        self.compact_source_host
    }

    pub fn set_source_document_mode(&mut self) {
        self.set_source_document_mode_with_language(Some("markdown"));
    }

    /// Source 的单实体承载完整原文，不参与 Live 资源和图片的语义推断。
    pub fn set_source_document_mode_with_language(&mut self, language: Option<&'static str>) {
        self.set_source_raw_mode();
        self.record.mark_source_document();
        self.show_source_line_numbers = true;
        self.set_source_syntax_language(language);
    }

    pub fn sync_edit_mode_from_kind(&mut self) {
        if self.table_cell_position.is_some() {
            self.edit_mode = EditMode::RenderedRich;
            self.show_source_line_numbers = false;
            return;
        }
        if self.edit_mode != EditMode::SourceRaw {
            if self.kind().is_code_block() {
                self.clear_inline_projection();
            }
            self.edit_mode = EditMode::for_kind(&self.record.kind);
            self.show_source_line_numbers = false;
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

    pub fn set_input_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.input_placeholder = Some(placeholder.into());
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

    pub fn set_host_submit_enabled(&mut self, enabled: bool) {
        self.host_submit_enabled = enabled;
    }

    pub fn host_submit_enabled(&self) -> bool {
        self.host_submit_enabled
    }

    pub fn host_action_handler(&self) -> Option<HostActionHandler> {
        self.host_action_handler.clone()
    }

    pub fn input_placeholder(&self) -> Option<SharedString> {
        self.input_placeholder.clone()
    }

    pub(crate) fn refresh_cached_display_text(&mut self) {
        let current = self.current_cache().visible_text();
        if self.cached_display_text.as_ref() != current {
            self.cached_display_text = SharedString::from(current.to_string());
        }
    }
}
