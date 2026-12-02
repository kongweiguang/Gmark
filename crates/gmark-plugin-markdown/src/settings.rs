// @author kongweiguang

//! GPUI 运行期全局 Markdown 编辑器设置镜像，包装无 GPUI 的 [`gmark_application::EditorSettingsState`]。

use gmark_application::EditorSettingsState;
use gmark_config::{MediaDisplayPreferences, ResourceInsertBehavior};
use gpui::{App, BorrowAppContext as _, Global, SharedString};

/// 挂在 GPUI `App` 全局槽中的 Markdown 编辑器设置快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownEditorSettings {
    pub state: EditorSettingsState,
    pub image_paste_behavior: ResourceInsertBehavior,
}

impl Default for MarkdownEditorSettings {
    /// 默认采用 `CopyToAssetsFolder` 以与既定资源落盘回归契约保持一致；显式偏好可覆盖全部 4 种策略。
    fn default() -> Self {
        Self {
            state: EditorSettingsState::default(),
            image_paste_behavior: ResourceInsertBehavior::CopyToAssetsFolder,
        }
    }
}

impl Global for MarkdownEditorSettings {}

impl MarkdownEditorSettings {
    /// 从权威应用层状态构建全局快照。
    #[must_use]
    pub const fn new(state: EditorSettingsState) -> Self {
        Self {
            state,
            image_paste_behavior: ResourceInsertBehavior::CopyToAssetsFolder,
        }
    }

    /// 携带图片/资源粘贴落盘策略构建全局快照。
    #[must_use]
    pub const fn with_image_paste_behavior(
        state: EditorSettingsState,
        image_paste_behavior: ResourceInsertBehavior,
    ) -> Self {
        Self {
            state,
            image_paste_behavior,
        }
    }

    /// 写入当前 GPUI 全局快照（保留已同步的图片粘贴策略）。
    pub fn set(state: EditorSettingsState, cx: &mut App) {
        let preserved_behavior = cx
            .try_global::<Self>()
            .map(|settings| settings.image_paste_behavior)
            .unwrap_or(ResourceInsertBehavior::CopyToAssetsFolder);
        cx.set_global(Self::with_image_paste_behavior(state, preserved_behavior));
    }

    /// 一次性同步运行态设置快照与图片粘贴落盘策略。
    pub fn set_with_image_paste_behavior(
        state: EditorSettingsState,
        behavior: ResourceInsertBehavior,
        cx: &mut App,
    ) {
        cx.set_global(Self::with_image_paste_behavior(state, behavior));
    }

    /// 更新当前 GPUI 全局的图片/资源粘贴落盘策略。
    pub fn set_image_paste_behavior(behavior: ResourceInsertBehavior, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _| {
                settings.image_paste_behavior = behavior;
            });
        } else {
            cx.set_global(Self::with_image_paste_behavior(
                EditorSettingsState::default(),
                behavior,
            ));
        }
    }

    /// 读取当前快照（未显式初始化时返回安全默认值，不触盘）。
    #[must_use]
    pub fn current(cx: &App) -> EditorSettingsState {
        cx.try_global::<Self>()
            .map(|settings| settings.state.clone())
            .unwrap_or_default()
    }

    /// 读取当前生效的图片/资源粘贴落盘策略（未初始化时回落默认值）。
    #[must_use]
    pub fn image_paste_behavior(cx: &App) -> ResourceInsertBehavior {
        cx.try_global::<Self>()
            .map(|settings| settings.image_paste_behavior)
            .unwrap_or(ResourceInsertBehavior::CopyToAssetsFolder)
    }

    /// 读取规范化后的编辑器字体族；为空字符串时返回 `None` 以沿用主题默认字体。
    #[must_use]
    pub fn editor_font_family(cx: &App) -> Option<SharedString> {
        let configured = Self::current(cx).editor_font_family;
        let trimmed = configured.trim();
        (!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned()))
    }

    /// 是否开启本地离线拼写检查。
    #[must_use]
    pub fn spell_check(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.spell_check)
            .unwrap_or_else(|| EditorSettingsState::default().spell_check)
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

    /// 读取当前生效的标准 CommonMark 媒体与附件呈现偏好（图片 / 音视频 / 文件）。
    #[must_use]
    pub fn media_display(cx: &App) -> MediaDisplayPreferences {
        cx.try_global::<Self>()
            .map(|settings| settings.state.media_display)
            .unwrap_or_default()
    }
}
