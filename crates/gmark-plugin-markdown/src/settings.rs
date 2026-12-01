// @author kongweiguang

//! GPUI 运行期全局 Markdown 编辑器设置镜像，包装无 GPUI 的 [`gmark_application::EditorSettingsState`]。

use gmark_application::EditorSettingsState;
use gpui::{App, Global};

/// 挂在 GPUI `App` 全局槽中的 Markdown 编辑器设置快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkdownEditorSettings {
    pub state: EditorSettingsState,
}

impl Global for MarkdownEditorSettings {}

impl MarkdownEditorSettings {
    /// 从权威应用层状态构建全局快照。
    #[must_use]
    pub const fn new(state: EditorSettingsState) -> Self {
        Self { state }
    }

    /// 写入当前 GPUI 全局快照。
    pub fn set(state: EditorSettingsState, cx: &mut App) {
        cx.set_global(Self::new(state));
    }

    /// 读取当前快照（未显式初始化时返回安全默认值，不触盘）。
    #[must_use]
    pub fn current(cx: &App) -> EditorSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.state.clone())
            .unwrap_or_default()
    }

    /// 是否在渲染表格时显示表头样式。
    #[must_use]
    pub fn show_table_headers(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.show_table_headers)
            .unwrap_or_else(|| EditorSettingsState::default().show_table_headers)
    }

    /// 是否自动补全括号。
    #[must_use]
    pub fn auto_pair_brackets(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.auto_pair_brackets)
            .unwrap_or_else(|| EditorSettingsState::default().auto_pair_brackets)
    }

    /// 是否自动补全 Markdown 行内成对标记。
    #[must_use]
    pub fn auto_pair_markdown(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.auto_pair_markdown)
            .unwrap_or_else(|| EditorSettingsState::default().auto_pair_markdown)
    }
}
