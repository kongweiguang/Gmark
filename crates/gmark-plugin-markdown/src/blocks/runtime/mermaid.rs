// @author kongweiguang

//! Mermaid workbench state transitions kept separate from Markdown persistence.

use gpui::{AnyWindowHandle, AsyncApp, ClipboardItem, Context, WeakEntity, Window};

use super::{Block, BlockEvent, BlockKind, MermaidViewMode};
use crate::blocks::MermaidSvgExportRequest;

impl Block {
    /// 只读访问 Mermaid 稀疏运行态（非 Mermaid 块返回 `None`）。
    pub(crate) fn mermaid_state(&self) -> Option<&super::MermaidBlockState> {
        self.mermaid.as_deref()
    }

    /// 按需初始化并返回 Mermaid 稀疏运行态的可变引用。
    pub(crate) fn mermaid_state_mut(&mut self) -> &mut super::MermaidBlockState {
        self.mermaid.get_or_insert_with(Box::default)
    }

    pub fn mermaid_view_mode(&self) -> MermaidViewMode {
        self.mermaid_state()
            .map_or(MermaidViewMode::default(), |state| state.view_mode)
    }

    /// 切换工作台视图不触发文档编辑；预览同样接管焦点，使块菜单、删除和键盘导航
    /// 在没有文本输入面的情况下仍可用。
    pub fn set_mermaid_view_mode(
        &mut self,
        mode: MermaidViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.kind() != BlockKind::MermaidBlock
            || (self.is_read_only() && mode != MermaidViewMode::Preview)
            || self.mermaid_view_mode() == mode
        {
            return;
        }
        self.mermaid_state_mut().view_mode = mode;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn copy_mermaid_source(&mut self, cx: &mut Context<Self>) {
        if self.kind() != BlockKind::MermaidBlock {
            return;
        }
        let source = self
            .record
            .raw_fallback
            .as_deref()
            .unwrap_or_else(|| self.display_text())
            .to_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(source));
        let task = cx.spawn(async |this: WeakEntity<Block>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1_200))
                .await;
            let _ = this.update(cx, |block, cx| {
                let state = block.mermaid_state_mut();
                state.copy_feedback = false;
                state.copy_feedback_task = None;
                cx.notify();
            });
        });
        let state = self.mermaid_state_mut();
        state.copy_feedback = true;
        state.copy_feedback_task = Some(task);
        cx.notify();
    }

    pub fn can_export_mermaid_svg(&self) -> bool {
        self.kind() == BlockKind::MermaidBlock
            && self.mermaid_state().is_some_and(|state| {
                state.render_error.is_none()
                    && state.preview_task.is_none()
                    && state.preview_key.is_some()
                    && state.preview_key == state.successful_preview_key
                    && state.last_successful_render.is_some()
            })
    }

    pub fn request_mermaid_svg_export(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        if !self.can_export_mermaid_svg() {
            return;
        }
        let Some(rendered) = self
            .mermaid_state()
            .and_then(|state| state.last_successful_render.as_ref())
        else {
            return;
        };
        cx.emit(BlockEvent::RequestExportMermaidSvg(
            MermaidSvgExportRequest {
                svg: rendered.svg.clone(),
                window,
            },
        ));
    }
}
