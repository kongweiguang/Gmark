// @author kongweiguang

//! 2.2 虚拟行共享的 Callout 语义色查询。
//!
//! 行分组、间距与切片已迁移到纯逻辑 `virtual_rows`，元素构建在 `render_virtual`；
//! 本模块只保留跨旧/新渲染路径共用的主题色映射，避免重复维护五类 Callout 色相。

use gmark_ui::theme::Theme;
use gpui::Hsla;

use crate::blocks::CalloutVariant;

/// 统一消费 `ThemeColors` 的 5 类 Callout 语义强调色与底色，不跨界借用 `workbench.accent`。
pub(super) fn markdown_callout_colors(variant: CalloutVariant, theme: &Theme) -> (Hsla, Hsla) {
    let c = &theme.colors;
    match variant {
        CalloutVariant::Note => (c.callout_note_border, c.callout_note_bg),
        CalloutVariant::Tip => (c.callout_tip_border, c.callout_tip_bg),
        CalloutVariant::Important => (c.callout_important_border, c.callout_important_bg),
        CalloutVariant::Warning => (c.callout_warning_border, c.callout_warning_bg),
        CalloutVariant::Caution => (c.callout_caution_border, c.callout_caution_bg),
    }
}
