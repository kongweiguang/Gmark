// @author kongweiguang

//! 标签拖拽载荷与悬浮预览视图（供同窗格重排与跨窗格 `PaneTree::move_tab` 共享）。

use gmark_ui::{
    theme::{SurfaceKind, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::*;

use crate::pane_tree::{PaneId, TabId};

/// 拖拽标签时传递的源窗格、标签标识与展示标题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabDragPayload {
    pub source_pane: PaneId,
    pub tab_id: TabId,
    pub title: SharedString,
}

/// 拖拽标签期间跟随光标呈现的极简半透明胶囊预览。
pub(crate) struct TabDragPreview {
    pub(crate) title: SharedString,
}

impl Render for TabDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let wb = &theme.colors.workbench;
        let material = wb.material(SurfaceKind::Glass, visual_prefs);
        div()
            .px(px(10.0))
            .py(px(5.0))
            .max_w(px(200.0))
            .rounded(px(7.0))
            .border(px(1.0))
            .border_color(material.border)
            .bg(material.background)
            .text_size(px(theme.typography.dialog_body_size.clamp(12.0, 13.5)))
            .text_color(wb.text_primary)
            .overflow_hidden()
            .text_ellipsis()
            .line_clamp(1)
            .child(self.title.clone())
    }
}
