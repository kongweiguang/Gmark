// @author kongweiguang

//! `MarkdownView` 只读状态查询、分离门禁与壳层贡献（状态栏/大纲）。

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use gmark_document_core::{
    DocumentCapabilities, FormatId, SourceAnchor, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentId, ExternalConflictReason};
use gmark_plugin_sdk::{
    DetachGuard, DocumentEditBlock, OutlineContribution, StatusBarContribution,
};
use gpui::{App, Context, EntityId, SharedString};

use crate::find_replace::MarkdownFindState;
use crate::link_completion::WorkspaceLinkCompletionState;
use crate::table::TableCellRectangle;
use crate::tree::DocumentTree;

use super::mode::{MarkdownNavigationEntry, clamp_split_ratio};
use super::shared_doc::{SharedMarkdownDocument, markdown_encoding_label};
use super::{CrossBlockSelection, MarkdownView, MarkdownViewEvent, MarkdownViewMode};

impl MarkdownView {
    /// 返回底层共享文档租约句柄（供测试与集成核验）。
    #[must_use]
    pub fn document(&self) -> &SharedMarkdownDocument {
        &self.document
    }

    /// 返回当前共享文档标识。
    #[must_use]
    pub fn shared_document_id(&self) -> Option<DocumentId> {
        self.document.document_id()
    }

    /// 返回当前绑定的磁盘文件路径（未命名文档返回 `None`）。
    #[must_use]
    pub fn file_path(&self) -> Option<PathBuf> {
        self.file_path.clone()
    }

    /// 返回当前文档展示标题。
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| SharedString::from("Untitled.md"))
    }

    /// 返回按当前界面语言本地化的文档展示标题（未命名文档随中英文切换）。
    #[must_use]
    pub fn localized_title(&self, cx: &App) -> SharedString {
        if let Some(name) = self
            .file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
        {
            return name;
        }
        SharedString::from(crate::i18n::markdown_strings(cx).untitled_document)
    }

    /// 返回是否存在未落盘修改。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty()
    }

    /// 返回当前文档编码。
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.document.encoding()
    }

    /// 返回当前窗格私有的 Markdown 视图模式（绝不与兄弟窗格共享）。
    #[must_use]
    pub const fn view_mode(&self) -> MarkdownViewMode {
        self.view_mode
    }

    /// 在跨插件原地替换后同步撤销防抖任务、标记视图已替换并归还内嵌源码租约。
    ///
    /// 避免 GPUI 延后 `Drop` 期间 `lease_count` 虚高，同时防止随后真正回收时误触发关闭恢复屏障。
    pub fn release_replaced_lease(&mut self, cx: &mut Context<Self>) {
        self.recovery_debounce_task = None;
        self.document.mark_replaced();
        let source = self.source_surface.clone();
        source.update(cx, |view, _| view.release_replaced_lease());
    }

    /// 切换模式前结束渲染列和表格手势，避免卸载后错过鼠标释放并沿用冻结的滚动范围。
    pub fn set_view_mode(&mut self, mode: MarkdownViewMode, cx: &mut Context<Self>) {
        if self.view_mode == mode || self.has_pending_recovery_input() {
            return;
        }
        if self.view_mode == MarkdownViewMode::Split && mode != MarkdownViewMode::Split {
            self.split_host.update(cx, |host, cx| {
                host.cancel_drag(cx);
            });
        }
        self.end_rendered_scrollbar_drag();
        self.before_reading_mode_change(cx);
        for entry in self.tree.visible_blocks() {
            entry.entity.update(cx, |block, cx| {
                block.finish_table_column_resize(cx);
            });
        }
        self.view_mode = mode;
        self.rendered_plan_dirty = true;
        // 切模式后由阅读锚点/旧像素恢复接管位置，不能让切换前的表格揭示目标在新布局里反向滚动。
        self.pending_table_cell_reveal = None;
        self.cancel_pending_sticky_header_jump();
        self.cancel_pending_table_navigation_verify();
        self.table_frame_state.borrow_mut().clear();
        self.active_sticky_table
            .set(super::sticky_table_header::ActiveStickyTableState::default());
        if mode.is_read_only_projection() {
            self.find_state.replace_visible = false;
        }
        if mode.shows_source() {
            self.sync_source_surface_from_shared(cx);
            if self.find_state.visible {
                self.sync_source_surface_search_highlights(cx);
            }
        }
        if mode == MarkdownViewMode::Source {
            self.clear_cross_block_selection(cx);
        }
        let read_only = self.is_editing_blocked();
        self.set_all_blocks_read_only(read_only, cx);
        self.sync_live_cursor_and_selection(cx);
        self.sync_spellcheck_state(cx);
        self.after_reading_mode_change(mode, cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ViewModeChanged(mode));
        cx.notify();
    }

    /// 返回 Split 模式下源码/预览列的分割比例。
    #[must_use]
    pub const fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// 更新本窗格独立的 Split 分割比例，并同步内嵌 `SplitViewHost`。
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let clamped = clamp_split_ratio(ratio);
        self.split_host
            .update(cx, |host, cx| host.set_ratio(clamped, cx));
        if (self.split_ratio - clamped).abs() < f32::EPSILON {
            return;
        }
        self.split_ratio = clamped;
        cx.notify();
    }

    /// 返回当前是否因非 UTF-8 编码锁定或正在重载而禁止写入。
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.encoding_read_only_locked || self.reloading
    }

    /// 返回当前视图是否禁止所有内容修改（含非 UTF-8 锁定、磁盘重载中与 `Preview` 只读模式）。
    #[must_use]
    pub fn is_editing_blocked(&self) -> bool {
        self.is_read_only() || self.view_mode.is_read_only_projection()
    }

    /// 返回差异合并前需要拒绝的精确门禁原因，优先区分编码锁定与普通只读投影。
    #[must_use]
    pub fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        if self.encoding_read_only_locked {
            return Some(DocumentEditBlock::EncodingLocked);
        }
        if self.reloading {
            return Some(DocumentEditBlock::Reloading);
        }
        if self.view_mode.is_read_only_projection() {
            return Some(DocumentEditBlock::ReadOnly);
        }
        if self.saving {
            return Some(DocumentEditBlock::Saving);
        }
        if self.has_pending_recovery_input() || self.document.has_pending_recovery_input() {
            // 与 can_detach 保持一致：SDK 暂无独立恢复变体，复用 Saving 阻止
            // 差异合并/覆盖在待恢复输入尚未备份时绕过落盘门禁。
            return Some(DocumentEditBlock::Saving);
        }
        if self.has_active_ime_composition(cx) {
            return Some(DocumentEditBlock::ActiveIme);
        }
        None
    }

    /// 返回是否处于非 UTF-8 只读门禁锁定状态。
    #[must_use]
    pub const fn is_encoding_read_only_locked(&self) -> bool {
        self.encoding_read_only_locked
    }

    /// 返回是否存在待解决的磁盘外部冲突。
    #[must_use]
    pub const fn has_external_conflict(&self) -> bool {
        self.has_external_conflict
    }

    /// 返回当前未解冲突的保守分类，供状态栏/提示与保存门禁区分外删、重叠等。
    #[must_use]
    pub const fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.external_conflict_reason
    }

    /// 标记外部磁盘冲突状态（供文件监听与回归测试调用）。
    pub fn set_external_conflict(&mut self, conflict: bool, cx: &mut Context<Self>) {
        self.has_external_conflict = conflict;
        self.external_conflict_reason = conflict.then_some(ExternalConflictReason::DiskChanged);
        cx.notify();
    }

    /// 标记进行中保存状态（用于驱动 `can_detach` 防护）。
    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    /// 标记进行中磁盘重载状态（用于驱动 `can_detach` 防护）。
    pub fn set_reloading(&mut self, reloading: bool, cx: &mut Context<Self>) {
        self.reloading = reloading;
        cx.notify();
    }

    /// 返回当前只读文档块树引用。
    #[must_use]
    pub fn tree(&self) -> &DocumentTree {
        &self.tree
    }

    /// 返回渲染列（Live / Preview / Split 右侧）滚动句柄，供测试与外围诊断核验真实视口滚动。
    #[must_use]
    pub fn rendered_scroll_handle(&self) -> &gpui::ScrollHandle {
        &self.rendered_scroll_handle
    }

    /// 返回当前查找与替换状态机引用。
    #[must_use]
    pub fn find_state(&self) -> &MarkdownFindState {
        &self.find_state
    }

    /// 返回当前活动的链接补全会话状态（如有）。
    #[must_use]
    pub fn link_completion(&self) -> Option<&WorkspaceLinkCompletionState> {
        self.link_completion.as_ref()
    }

    /// 返回当前活跃块 ID。
    #[must_use]
    pub const fn active_block_id(&self) -> Option<EntityId> {
        self.active_block_id
    }

    /// 设置当前活跃块 ID（供无障碍与测试定位使用）。
    pub fn set_active_block_id(&mut self, id: Option<EntityId>, cx: &mut Context<Self>) {
        self.active_block_id = id;
        self.sync_live_cursor_and_selection(cx);
        self.request_typewriter_scroll();
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 返回后退导航历史栈。
    #[must_use]
    pub fn back_history(&self) -> &[MarkdownNavigationEntry] {
        &self.back_history
    }

    /// 返回前进导航历史栈。
    #[must_use]
    pub fn forward_history(&self) -> &[MarkdownNavigationEntry] {
        &self.forward_history
    }

    /// 返回无障碍修订号（模式、折叠或内容变更时单调递增）。
    #[must_use]
    pub const fn accessibility_revision(&self) -> u64 {
        self.accessibility_revision
    }

    /// 返回 Go-To-Line 浮动条是否打开。
    #[must_use]
    pub const fn is_go_to_line_visible(&self) -> bool {
        self.go_to_visible
    }

    /// 返回当前跨块选区快照（如有）。
    #[must_use]
    pub fn cross_block_selection(&self) -> Option<&CrossBlockSelection> {
        self.cross_block_selection.as_ref()
    }

    /// 设置或清空当前跨块选区，同步稳定 UUID 镜像并投影到各可见块的视觉高亮。
    pub fn set_cross_block_selection(
        &mut self,
        selection: Option<CrossBlockSelection>,
        cx: &mut Context<Self>,
    ) {
        self.cross_block_selection = selection;
        self.sync_stable_cross_block_selection(cx);
        self.sync_cross_block_selection_projection(cx);
        self.sync_live_cursor_and_selection(cx);
        cx.notify();
    }

    /// 返回当前活动的表格单元格矩形选区（如有）。
    #[must_use]
    pub fn table_selection(&self) -> Option<(EntityId, &TableCellRectangle)> {
        self.table_selection
            .as_ref()
            .map(|(entity_id, rect)| (*entity_id, rect))
    }

    /// 更新当前表格单元格矩形选区。
    pub fn set_table_selection(
        &mut self,
        selection: Option<(EntityId, TableCellRectangle)>,
        cx: &mut Context<Self>,
    ) {
        self.table_selection = selection;
        cx.notify();
    }

    /// 返回当前配置的恢复目录（如有）。
    #[must_use]
    pub fn recovery_dir(&self) -> Option<&Path> {
        self.recovery_dir.as_deref()
    }

    /// 设置候选视图在通过身份校验后接管的恢复目录；避免候选构造期间提前启动/配置恢复线程。
    pub(crate) fn set_recovery_dir(&mut self, recovery_dir: Option<PathBuf>) {
        self.recovery_dir = recovery_dir;
    }

    /// 返回当前视图的权威源码字节选区，用于跨插件格式切换时无损保留光标与选区。
    ///
    /// `Source`/`Split` 优先读取内嵌 `SourceSurfaceView`，其余模式读取由 Live 映射同步的共享选区。
    #[must_use]
    pub fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        if self.view_mode.shows_source() {
            return self
                .source_surface
                .read(cx)
                .current_source_selection()
                .or_else(|| Some(self.document.selection()));
        }
        Some(self.document.selection())
    }

    /// 在跨插件切换或租约接管后恢复源码字节选区，并同步至共享控制器与内嵌源码表面。
    pub fn restore_source_selection(&mut self, selection: SourceSelection, cx: &mut Context<Self>) {
        let doc_len = self.document.len();
        let anchor_offset = selection.anchor.byte_offset.min(doc_len);
        let head_offset = selection.head.byte_offset.min(doc_len);
        let clamped = SourceSelection {
            anchor: SourceAnchor::new(anchor_offset, selection.anchor.affinity),
            head: SourceAnchor::new(head_offset, selection.head.affinity),
        };
        let _ = self.document.set_selection(clamped);
        self.active_source_line = self
            .document
            .line_for_offset(clamped.head.byte_offset)
            .unwrap_or(0) as usize;
        self.source_surface.update(cx, |source, cx| {
            source.restore_source_selection(clamped, cx);
        });
        cx.notify();
    }

    /// 在恢复重绑定成功后再撤销待执行的防抖快照，确保重绑定失败时未落盘编辑仍由既有定时器兜底。
    pub fn commit_recovery_format_rebind(
        &mut self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &App,
    ) -> Result<()> {
        let recovery = self.document.recovery_state();
        if recovery.is_discarded() {
            bail!("markdown recovery session is discarded");
        }
        if self.recovery_dir.is_none() && !recovery.has_active_worker() {
            return Ok(());
        }
        let snapshot = recovery.capture_controller_snapshot(self.file_path.as_deref())?;
        if snapshot.source_format.is_none() {
            bail!("format rebind requires a resident document backend");
        }
        let selection = self.current_source_selection(cx).unwrap_or_default();
        let dirty = self.document.is_dirty();
        recovery.rebind_format(
            self.recovery_dir.as_deref(),
            self.file_path.as_deref(),
            format_id.as_str(),
            source_language,
            snapshot,
            selection,
            Some(selection.anchor.affinity),
            Some(selection.head.affinity),
            view_mode,
            dirty,
        )?;
        self.recovery_debounce_task = None;
        Ok(())
    }

    /// 返回崩溃恢复且尚未绑定磁盘路径的文档是否必须走「另存为」路径。
    #[must_use]
    pub fn is_recovery_forced_save_as(&self) -> bool {
        self.is_recovered_from_crash() && self.file_path.is_none()
    }

    /// 检查全部可见 `Block`、内嵌 `SourceSurfaceView` 及查找/替换/跳转 `TextInput` 是否存在活跃 IME 组合。
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        if self.find_state.has_active_ime(cx) || self.go_to_input.read(cx).has_ime_composition() {
            return true;
        }
        if self.source_surface.read(cx).has_active_ime_composition(cx) {
            return true;
        }
        if self
            .table_cells
            .values()
            .any(|binding| binding.cell.read(cx).has_ime_composition())
        {
            return true;
        }
        self.tree
            .visible_blocks()
            .iter()
            .any(|visible| visible.entity.read(cx).has_ime_composition())
    }

    /// 评估防卸载门禁：拦截 `saving || reloading || active_ime`。
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        if self.saving {
            return DetachGuard::Saving;
        }
        if self.reloading {
            return DetachGuard::Reloading;
        }
        if self.has_pending_recovery_input() {
            // SDK 尚无独立恢复变体；复用 Saving 阻止所有关闭/移动/自动保存入口，
            // 具体原因由视图顶部恢复条与 pending_recovery_error 展示。
            return DetachGuard::Saving;
        }
        if self.has_active_ime_composition(cx) {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// 依据当前视图模式与非 UTF-8 只读门禁计算真实可用文档能力（供命令面板/菜单消费，根治 BUG-06）。
    #[must_use]
    pub fn capabilities(&self) -> DocumentCapabilities {
        let mut caps = DocumentCapabilities::markdown();
        if self.encoding_read_only_locked {
            caps.editable = false;
            caps.replaceable = false;
            caps.read_only_forced = true;
        } else if self.view_mode.is_read_only_projection() {
            caps.editable = false;
            caps.replaceable = false;
        }
        caps
    }

    /// 返回当前光标 1-based `(line, column)`（Live / Split 渲染区跟随活跃块，其余由共享选区按字素列计算）。
    #[must_use]
    pub fn cursor_line_and_column(&self) -> (usize, usize) {
        if matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Split
        ) && let Some(pos) = self.live_cursor_position
        {
            return pos;
        }
        self.source_cursor_line_and_column()
    }

    /// 生成底部状态栏贡献（共享文档状态只放底部状态栏，不在 Tab 与正文间增加常驻条）。
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (cursor_line, cursor_column) = if self.view_mode == MarkdownViewMode::Preview {
            (None, None)
        } else {
            let (line, column) = self.cursor_line_and_column();
            (Some(line), Some(column))
        };
        let selection_chars = if self.view_mode == MarkdownViewMode::Source {
            self.source_selection_character_count()
        } else {
            self.live_selection_chars
                .or_else(|| self.source_selection_character_count())
        };
        let word_count = self.derived_character_count();
        // `Workbench` 状态栏左侧已展示本地化的“共享文档 · N 个视图”，右侧不再重复输出英文 `Shared (N)`。
        let custom_segments = Vec::new();
        StatusBarContribution {
            mode_label: Some(SharedString::from(self.view_mode.status_label())),
            cursor_line,
            cursor_column,
            selection_chars,
            encoding_label: Some(SharedString::from(markdown_encoding_label(
                &self.document.encoding(),
            ))),
            line_ending_label: Some(SharedString::from(self.document.line_ending_label())),
            word_count: Some(word_count),
            language_label: Some(SharedString::from("Markdown")),
            read_only: self.is_rendered_read_only(),
            custom_segments,
            ..StatusBarContribution::default()
        }
    }

    /// 生成按当前界面语种本地化的状态栏贡献（四模式名严格统一为 `实时编辑`/`源码`/`分屏`/`预览` 与 `Live`/`Source`/`Split`/`Preview`）。
    /// 仅在包含源码编辑列的模式（`Source`/`Split`）暴露软换行状态与切换能力，避免纯渲染视图误导用户。
    #[must_use]
    pub fn status_bar_contribution_for_app(&self, cx: &App) -> StatusBarContribution {
        let mut contribution = self.status_bar_contribution();
        contribution.mode_label = Some(SharedString::from(self.view_mode.localized_label(cx)));
        if self.view_mode.shows_source() {
            let source = self.source_surface.read(cx);
            contribution.soft_wrap = Some(source.soft_wrap_enabled());
            contribution.can_toggle_soft_wrap = !source.is_paged();
        }
        contribution
    }

    /// 返回专注模式是否开启。
    #[must_use]
    pub const fn is_focus_mode(&self) -> bool {
        self.focus_mode
    }

    /// 返回打字机模式是否开启。
    #[must_use]
    pub const fn is_typewriter_mode(&self) -> bool {
        self.typewriter_mode
    }

    /// 由缓存的大纲投影生成当前贡献；标题未变化时不再扫描全文行或整树。
    #[must_use]
    pub fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.derived_outline_contribution(cx)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/view/state.rs"]
mod tests;
