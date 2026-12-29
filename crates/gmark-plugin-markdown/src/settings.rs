// @author kongweiguang

//! GPUI 运行期全局 Markdown 编辑器设置镜像，包装无 GPUI 的 [`gmark_application::EditorSettingsState`]。

use std::borrow::Cow;

use gmark_application::EditorSettingsState;
use gmark_config::{MediaDisplayPreferences, ResourceInsertBehavior};
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_code_font_stack, resolve_gpui_font_stack};
use gmark_ui::theme::Theme;
use gpui::{App, BorrowAppContext as _, Global, SharedString};

/// 挂在 GPUI `App` 全局槽中的 Markdown 编辑器设置快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownEditorSettings {
    pub state: EditorSettingsState,
    pub image_paste_behavior: ResourceInsertBehavior,
    pub table_stripe_enabled: bool,
}

impl Default for MarkdownEditorSettings {
    /// 默认采用 `CopyToAssetsFolder` 以与既定资源落盘回归契约保持一致；显式偏好可覆盖全部 4 种策略。
    fn default() -> Self {
        Self {
            state: EditorSettingsState::default(),
            image_paste_behavior: ResourceInsertBehavior::CopyToAssetsFolder,
            table_stripe_enabled: true,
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
            table_stripe_enabled: true,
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
            table_stripe_enabled: true,
        }
    }

    /// 写入当前 GPUI 全局快照（保留已同步的图片粘贴策略与表格斑马纹偏好）。
    pub fn set(state: EditorSettingsState, cx: &mut App) {
        let (preserved_behavior, preserved_stripe) = cx
            .try_global::<Self>()
            .map(|settings| (settings.image_paste_behavior, settings.table_stripe_enabled))
            .unwrap_or((ResourceInsertBehavior::CopyToAssetsFolder, true));
        let mut next = Self::with_image_paste_behavior(state, preserved_behavior);
        next.table_stripe_enabled = preserved_stripe;
        cx.set_global(next);
    }

    /// 一次性同步运行态设置快照与图片粘贴落盘策略。
    pub fn set_with_image_paste_behavior(
        state: EditorSettingsState,
        behavior: ResourceInsertBehavior,
        cx: &mut App,
    ) {
        let preserved_stripe = cx
            .try_global::<Self>()
            .map(|settings| settings.table_stripe_enabled)
            .unwrap_or(true);
        let mut next = Self::with_image_paste_behavior(state, behavior);
        next.table_stripe_enabled = preserved_stripe;
        cx.set_global(next);
    }

    /// 更新表格斑马纹开关偏好。
    pub fn set_table_stripe_enabled(enabled: bool, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.update_global::<Self, _>(|settings, _| {
                settings.table_stripe_enabled = enabled;
            });
        } else {
            cx.set_global(Self {
                table_stripe_enabled: enabled,
                ..Self::default()
            });
        }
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

    /// 读取未经拆分的原始编辑器字体配置串，供代码块与只读链路合并回退链使用。
    #[must_use]
    pub fn raw_editor_font_family(cx: &App) -> String {
        Self::current(cx).editor_font_family
    }

    /// 返回当前生效的原始编辑器字体配置串：用户设置非空（经 `trim()`）时优先采用，
    /// 否则借用主题正文 `body_font_family`，避免未自定义字体时各渲染入口丢失主题回退链。
    #[must_use]
    pub(crate) fn effective_editor_font_raw<'a>(theme: &'a Theme, cx: &App) -> Cow<'a, str> {
        let raw = Self::raw_editor_font_family(cx);
        if !raw.trim().is_empty() {
            Cow::Owned(raw)
        } else {
            Cow::Borrowed(
                theme
                    .markdown_style
                    .typography
                    .body_font_family
                    .as_deref()
                    .unwrap_or(""),
            )
        }
    }

    /// 统一解析代码块与行内代码字体规格：合并样式包 `code_font_family` 与生效的编辑器回退链，
    /// 保证用户未配置字体时仍保留主题正文回退字体，消除各渲染分支的重复拼接与行为漂移。
    #[must_use]
    pub(crate) fn effective_code_font_spec(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
        resolve_gpui_code_font_stack(
            theme.markdown_style.typography.code_font_family.as_deref(),
            &Self::effective_editor_font_raw(theme, cx),
        )
    }

    /// 将当前编辑器字体配置解析为 GPUI 主字体族与回退链组合。
    #[must_use]
    pub fn editor_font_spec(cx: &App) -> ResolvedGpuiFont {
        resolve_gpui_font_stack(&Self::current(cx).editor_font_family)
    }

    /// 读取规范化后的编辑器主字体族；为空字符串时返回 `None` 以沿用主题默认字体。
    #[must_use]
    pub fn editor_font_family(cx: &App) -> Option<SharedString> {
        Self::editor_font_spec(cx).family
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

    /// 滚动长 Markdown 表格时是否将表头行固定在视口顶部（默认开启）。
    #[must_use]
    pub fn sticky_table_headers(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.sticky_table_headers)
            .unwrap_or_else(|| EditorSettingsState::default().sticky_table_headers)
    }

    /// 是否在渲染表格正文行时启用极柔和斑马纹。
    #[must_use]
    pub fn table_stripe_enabled(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.table_stripe_enabled)
            .unwrap_or(true)
    }

    /// 是否允许折叠 Markdown 标题与 Callout 区块（默认开启）。
    #[must_use]
    pub fn code_folding(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|settings| settings.state.code_folding)
            .unwrap_or_else(|| EditorSettingsState::default().code_folding)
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

#[cfg(test)]
#[path = "../tests/unit/settings.rs"]
mod tests;
