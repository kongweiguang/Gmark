// @author kongweiguang

//! GPUI 运行期全局编辑器设置镜像，包装 `gmark_application::EditorSettingsState`。
//!
//! 供 `gmark-plugin-source`、`gmark-plugin-structured` 等不依赖 `gmark-plugin-markdown` 的插件
//! 无反向依赖地读取最新编辑器偏好（如 `editor_font_family`、`code_folding`、`format_on_save`）。

use gmark_application::EditorSettingsState;
use gmark_document_core::{FormatId, LoadingPolicy, OpenPolicyResolver};
use gmark_plugin_sdk::DocumentOpenRequest;
use gpui::{App, Global};

/// 运行期全局大文件分级加载策略快照，供已打开窗口的 4 条打开路径即时响应阈值变更。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlobalLoadingPolicy(pub LoadingPolicy);

impl Global for GlobalLoadingPolicy {}

impl GlobalLoadingPolicy {
    /// 刷新全局大文件加载策略快照。
    pub fn set(policy: LoadingPolicy, cx: &mut App) {
        cx.set_global(Self(policy));
    }

    /// 若运行期已显式注册加载策略则返回当前快照，否则返回 `None`。
    #[must_use]
    pub fn try_current(cx: &App) -> Option<LoadingPolicy> {
        cx.try_global::<Self>().map(|policy| policy.0)
    }

    /// 读取当前全局加载策略快照；未初始化时回退默认阈值策略。
    #[must_use]
    pub fn current(cx: &App) -> LoadingPolicy {
        Self::try_current(cx).unwrap_or_default()
    }
}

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

    /// 读取当前默认新建标签页使用的文档格式；未初始化时回退至 `FormatId::MARKDOWN`。
    #[must_use]
    pub fn default_new_file_format(cx: &App) -> FormatId {
        Self::current(cx).default_new_file_format.to_format_id()
    }

    /// 构造遵循用户「默认新建文件类型」偏好的未命名文档打开请求。
    #[must_use]
    pub fn new_untitled_request(cx: &App) -> DocumentOpenRequest {
        DocumentOpenRequest::new_untitled(Self::default_new_file_format(cx))
    }

    /// 当打开请求未携带会话恢复 `view_mode` 或显式 `initial_view` 时，按用户默认模式偏好补全 `initial_view`。
    pub fn apply_default_view_to_request(request: &mut DocumentOpenRequest, cx: &App) {
        let has_explicit_session_mode = request
            .view_state
            .as_ref()
            .and_then(|state| state.view_mode.as_deref())
            .is_some();
        if request.initial_view.is_some() || has_explicit_session_mode {
            return;
        }
        let settings = Self::current(cx);
        let default_mode = settings
            .default_view_modes
            .default_mode_for_format(request.format_id.as_str());
        request.initial_view =
            OpenPolicyResolver.view_id_for_default_mode(&request.format_id, default_mode);
    }
}
