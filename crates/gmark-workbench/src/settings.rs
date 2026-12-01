// @author kongweiguang

//! GPUI 运行期全局编辑器设置镜像，包装 `gmark_application::EditorSettingsState`。
//!
//! 供 `gmark-plugin-source`、`gmark-plugin-structured` 等不依赖 `gmark-plugin-markdown` 的插件
//! 无反向依赖地读取最新编辑器偏好（如 `editor_font_family`、`code_folding`、`format_on_save`）。

use gmark_application::EditorSettingsState;
use gpui::{App, Global};

/// 跨插件共享的 GPUI 全局编辑器设置快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobalEditorSettings(pub EditorSettingsState);

impl Global for GlobalEditorSettings {}

impl GlobalEditorSettings {
    /// 构造运行态全局编辑器设置包装对象。
    #[must_use]
    pub const fn new(state: EditorSettingsState) -> Self {
        Self(state)
    }

    /// 刷新全局运行态编辑器设置快照，供各插件渲染与保存钩子即时消费。
    pub fn set(state: EditorSettingsState, cx: &mut App) {
        cx.set_global(Self(state));
    }

    /// 读取当前全局编辑器设置快照；未初始化时回退至默认设置。
    #[must_use]
    pub fn current(cx: &App) -> EditorSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.0.clone())
            .unwrap_or_default()
    }
}
