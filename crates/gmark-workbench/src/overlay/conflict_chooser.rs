// @author kongweiguang

//! 外部冲突确认小框：标题说明冲突类别，正文只保留文件名与“编辑已保留”，
//! 左侧“更多选项”折叠破坏性动作，右侧“取消 / 查看差异”保持默认主操作清晰。
//!
//! 小框只消费冻结的原文档目标快照，不查询当前焦点或执行磁盘 IO；所有动作经
//! `ConflictChooserAction` 回到工作台按绑定目标复核后再调用冲突宿主端口。
//! 使用窗口唯一模态焦点生命周期，保证默认焦点、Tab/Enter/Esc 与鼠标一致。

use std::path::PathBuf;
use std::rc::Rc;

use gmark_application::workflows::CloseTargetScope;
use gmark_document_core::DocumentRevision;
use gmark_document_runtime::{DocumentId, FileIdentity};
use gmark_ui::{
    controls::{ButtonVariant, Dialog},
    i18n::I18nStrings,
    theme::Theme,
};
use gpui::*;

use crate::contracts::PaneItemId;
use crate::pane_tree::{PaneId, TabId};

use super::modal_focus::{ModalFocusControl, ModalFocusState, modal_button, modal_button_ext};
use super::render::OverlayRenderCallbacks;
use super::render_modals::ModalActionCallback;

/// 小框宽度：容纳标题、两行说明与两组紧凑动作，窄窗由 `Dialog` 自动收窄。
pub(crate) const CONFLICT_CHOOSER_WIDTH: f32 = 400.0;
/// 正文文件名最大字符数：超出时省略并保留完整路径 tooltip，避免长文件名挤压说明与操作。
const MAX_CHOOSER_NAME_CHARS: usize = 44;

/// 冲突类别：只区分外部修改与外删，外删不提供无效的差异比较入口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChooserKind {
    Modified,
    Deleted,
}

/// 打开小框时冻结的原文档目标；之后焦点切换或切换标签都不改变这些字段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictChooserTarget {
    pub document_id: DocumentId,
    pub item_id: Option<PaneItemId>,
    pub pane_id: Option<PaneId>,
    pub tab_id: Option<TabId>,
    pub path: PathBuf,
    pub display_name: SharedString,
    pub kind: ConflictChooserKind,
    pub document_revision: DocumentRevision,
    pub disk_identity: Option<FileIdentity>,
    /// 关闭/退出流程触发的小框必须让取消中止原关闭流程，而不是只收起浮层。
    pub close_flow: bool,
}

/// 需要二次确认的破坏性动作；确认文案按类别生成，避免用户误触覆盖或丢失本地编辑。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictConfirmKind {
    UseDisk,
    Overwrite,
    Recreate,
}

/// 小框内的全部用户动作；工作台只接受来自当前冻结目标的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChooserAction {
    Cancel,
    ToggleMore,
    ViewDiff,
    UseDisk,
    Overwrite,
    SaveCopy,
    SafeClose,
    Back,
    Confirm,
}

/// 小框对应的后台/交互状态：Checking 准备目标（可取消），Working 已进入路径选择或写盘（禁止取消）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChooserActivity {
    Ready,
    Checking,
    Working,
}

/// 冲突确认小框的窗口级模态载荷；状态可变但目标绑定保持冻结。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictChooserModal {
    pub target: ConflictChooserTarget,
    pub more_open: bool,
    pub confirm: Option<ConflictConfirmKind>,
    pub error: Option<SharedString>,
    pub activity: ConflictChooserActivity,
}

impl ConflictChooserModal {
    /// 创建主操作态小框；默认折叠更多选项，首次保存不直接暴露破坏性入口。
    #[must_use]
    pub fn new(target: ConflictChooserTarget) -> Self {
        Self {
            target,
            more_open: false,
            confirm: None,
            error: None,
            activity: ConflictChooserActivity::Ready,
        }
    }

    /// 设置后台状态；保留冻结目标、确认上下文与错误文本，由完成回调决定清除或替换。
    pub fn set_activity(&mut self, activity: ConflictChooserActivity) {
        self.activity = activity;
    }

    /// 只有 Ready 状态接受非取消动作，防止双击与后台任务重入。
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.activity == ConflictChooserActivity::Ready
    }

    /// Working 正在选路或写盘，禁止关闭模态以免取消与暗中继续写盘混淆。
    #[must_use]
    pub fn blocks_dismiss(&self) -> bool {
        self.activity == ConflictChooserActivity::Working
    }

    /// 外删没有可打开的差异页，主动作改为另存副本并省略无效入口。
    #[must_use]
    pub fn is_deleted(&self) -> bool {
        self.target.kind == ConflictChooserKind::Deleted
    }

    /// 展开或收起更多选项；确认阶段禁止折叠，避免丢失当前确认上下文。
    pub fn toggle_more(&mut self) {
        if self.confirm.is_some() {
            return;
        }
        self.more_open = !self.more_open;
        self.error = None;
    }

    /// 进入小框内二次确认；冻结目标的修订与磁盘身份保持不变。
    pub fn request_confirm(&mut self, kind: ConflictConfirmKind) {
        self.more_open = true;
        self.confirm = Some(kind);
        self.error = None;
    }

    /// 从确认阶段返回更多选项；清掉旧错误，允许重新选择动作。
    pub fn back(&mut self) {
        self.confirm = None;
        self.error = None;
    }

    /// 展示失败或过期提示；保留当前阶段与目标，便于原地重试或返回。
    pub fn set_error(&mut self, message: impl Into<SharedString>) {
        self.error = Some(message.into());
    }
}

/// 关闭含未保存比较草稿范围时的小确认载荷；确认后由工作台走正常关闭门禁。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDraftCloseModal {
    pub scope: CloseTargetScope,
    pub pane_id: Option<PaneId>,
    pub pane_tab: Option<(PaneId, TabId)>,
    pub draft_count: usize,
}

/// 小框后台状态短文案：沿用工作台短标签本地化方式，不新增语言键，保持与既有键集一致。
fn chooser_busy_label(activity: ConflictChooserActivity, strings: &I18nStrings) -> SharedString {
    let zh = crate::i18n::is_chinese_strings(strings);
    match activity {
        ConflictChooserActivity::Checking => SharedString::from(if zh {
            "正在检查文件状态…"
        } else {
            "Checking file status…"
        }),
        ConflictChooserActivity::Working => {
            SharedString::from(if zh { "正在处理…" } else { "Working…" })
        }
        ConflictChooserActivity::Ready => SharedString::default(),
    }
}

/// 返回用于正文展示的有界文件名；极长名称省略但完整路径仍保留在悬停 tooltip。
fn display_name(data: &ConflictChooserModal, strings: &I18nStrings) -> String {
    let name = data.target.display_name.trim();
    if name.is_empty() {
        return strings.shell.conflict_chooser_unknown_file.clone();
    }
    let mut chars = name.chars();
    let bounded: String = chars.by_ref().take(MAX_CHOOSER_NAME_CHARS).collect();
    if chars.next().is_some() {
        let mut short: String = bounded.chars().take(MAX_CHOOSER_NAME_CHARS - 1).collect();
        short.push('…');
        short
    } else {
        bounded
    }
}

/// 标题只区分修改/外删；正文用自然中文完整说明文件名、当前状态和编辑已保留。
fn chooser_title_and_body(
    data: &ConflictChooserModal,
    strings: &I18nStrings,
) -> (SharedString, SharedString) {
    let name = display_name(data, strings);
    if data.is_deleted() {
        (
            SharedString::from(strings.shell.conflict_chooser_deleted_title.clone()),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_deleted_body
                    .replace("{name}", &name),
            ),
        )
    } else {
        (
            SharedString::from(strings.shell.conflict_chooser_modified_title.clone()),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_modified_body
                    .replace("{name}", &name),
            ),
        )
    }
}

/// 确认阶段短标题、后果说明与确认按钮文本；明确区分重载、覆盖和重建。
fn confirm_copy(
    data: &ConflictChooserModal,
    kind: ConflictConfirmKind,
    strings: &I18nStrings,
) -> (SharedString, SharedString, SharedString) {
    let name = display_name(data, strings);
    match kind {
        ConflictConfirmKind::UseDisk => (
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_use_disk_title
                    .clone(),
            ),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_use_disk_detail
                    .replace("{name}", &name),
            ),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_use_disk_action
                    .clone(),
            ),
        ),
        ConflictConfirmKind::Overwrite => (
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_overwrite_title
                    .clone(),
            ),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_overwrite_detail
                    .replace("{name}", &name),
            ),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_overwrite_action
                    .clone(),
            ),
        ),
        ConflictConfirmKind::Recreate => (
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_recreate_title
                    .clone(),
            ),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_recreate_detail
                    .replace("{name}", &name),
            ),
            SharedString::from(
                strings
                    .shell
                    .conflict_chooser_confirm_recreate_action
                    .clone(),
            ),
        ),
    }
}

/// 小框动作分发闭包别名，避免多处重复复杂 trait 类型。
type ConflictDispatch = Rc<dyn Fn(ConflictChooserAction, &mut Window, &mut App)>;

/// 构造带统一焦点生命周期的小框动作按钮；动作只经调用方处理器派发。
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
fn action_button(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    handler: &ConflictDispatch,
    action: ConflictChooserAction,
) -> AnyElement {
    let handler = Rc::clone(handler);
    modal_button(
        id,
        label,
        variant,
        disabled,
        control,
        focus,
        move |window, cx| {
            handler(action, window, cx);
        },
    )
}

/// 构造左对齐紧凑菜单行；与普通模态按钮共享焦点句柄、焦点环与 Enter/Space 单次激活。
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
fn menu_action_button(
    id: &'static str,
    label: impl Into<SharedString>,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    handler: &ConflictDispatch,
    action: ConflictChooserAction,
) -> AnyElement {
    let handler = Rc::clone(handler);
    modal_button_ext(
        id,
        label,
        ButtonVariant::Ghost,
        disabled,
        control,
        focus,
        None,
        true,
        true,
        move |window, cx| {
            handler(action, window, cx);
        },
    )
}

/// 渲染外部冲突确认小框；默认焦点由 `ModalDialogState` 绑定到“查看差异/另存副本”。
pub(super) fn render_conflict_chooser_dialog(
    data: &ConflictChooserModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let focus_ref = focus.as_ref();
    let wb = &theme.colors.workbench;
    let d = &theme.dimensions;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 14.0);
    let small_size = (body_size * 0.88).max(11.0);

    let dispatch: ConflictDispatch =
        if let Some(handler) = callbacks.on_conflict_chooser_action.take() {
            Rc::from(handler)
        } else if let Some(dismiss) = dismiss {
            Rc::new(move |action, window, cx| {
                if matches!(
                    action,
                    ConflictChooserAction::Cancel | ConflictChooserAction::Back
                ) {
                    dismiss(window, cx);
                }
            })
        } else {
            Rc::new(|_, _, _| {})
        };

    let ready = data.is_ready();
    let working = data.activity == ConflictChooserActivity::Working;
    let (title, detail, confirm_action) = match data.confirm {
        Some(kind) => {
            let (confirm_title, confirm_detail, confirm_label) = confirm_copy(data, kind, strings);
            (confirm_title, confirm_detail, Some(confirm_label))
        }
        None => {
            let (title, body) = chooser_title_and_body(data, strings);
            (title, body, None)
        }
    };

    let full_path_tooltip = data.target.path.display().to_string();
    let header = div()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            svg()
                .path("icon/ui/triangle-alert.svg")
                .size(px(16.0))
                .text_color(wb.warning),
        )
        .child(
            div()
                .id("wb-conflict-chooser-title")
                .debug_selector(|| "wb-conflict-chooser-title".to_owned())
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(wb.text_primary)
                .child(title),
        );

    let mut body = div()
        .id("wb-conflict-chooser-body")
        .debug_selector(|| "wb-conflict-chooser-body".to_owned())
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .id("wb-conflict-chooser-detail")
                .debug_selector(|| "wb-conflict-chooser-detail".to_owned())
                .w_full()
                .text_size(px(body_size))
                .line_height(relative(1.45))
                .text_color(wb.text_secondary)
                .child(detail),
        );
    if !full_path_tooltip.is_empty() {
        body = body.tooltip(move |_window, cx| {
            gmark_ui::controls::ui_tooltip(SharedString::from(full_path_tooltip.clone()), cx)
        });
    }
    if let Some(error) = data.error.clone() {
        body = body.child(
            div()
                .id("wb-conflict-chooser-error")
                .debug_selector(|| "wb-conflict-chooser-error".to_owned())
                .w_full()
                .text_size(px(small_size))
                .line_height(relative(1.35))
                .text_color(wb.danger)
                .child(error),
        );
    }
    if data.activity != ConflictChooserActivity::Ready {
        let busy = chooser_busy_label(data.activity, strings);
        body = body.child(
            div()
                .id("wb-conflict-chooser-busy")
                .debug_selector(|| "wb-conflict-chooser-busy".to_owned())
                .w_full()
                .text_size(px(small_size))
                .text_color(wb.text_secondary)
                .child(busy),
        );
    }

    // 更多选项改为左对齐紧凑菜单行：统一 30px 行高、全宽悬浮/焦点表面与左对齐文案，
    // 外删只保留有效的重建/安全关闭，不展示禁用或无效入口。
    if confirm_action.is_none() && data.more_open && ready {
        let mut options = div()
            .id("wb-conflict-chooser-more-panel")
            .debug_selector(|| "wb-conflict-chooser-more-panel".to_owned())
            .w_full()
            .min_w(px(0.0))
            .pt(px(6.0))
            .px(px(2.0))
            .border_t(px(d.dialog_border_width))
            .border_color(wb.border_subtle)
            .flex()
            .flex_col()
            .gap(px(2.0));
        if data.is_deleted() {
            options = options.child(menu_action_button(
                "wb-conflict-chooser-recreate",
                strings.shell.conflict_chooser_recreate.clone(),
                false,
                ModalFocusControl::ConflictOverwrite,
                focus_ref,
                &dispatch,
                ConflictChooserAction::Overwrite,
            ));
            if !data.target.close_flow {
                options = options.child(menu_action_button(
                    "wb-conflict-chooser-safe-close",
                    strings.shell.conflict_chooser_safe_close.clone(),
                    false,
                    ModalFocusControl::ConflictSafeClose,
                    focus_ref,
                    &dispatch,
                    ConflictChooserAction::SafeClose,
                ));
            }
        } else {
            options = options
                .child(menu_action_button(
                    "wb-conflict-chooser-use-disk",
                    strings.shell.conflict_chooser_use_disk.clone(),
                    false,
                    ModalFocusControl::ConflictUseDisk,
                    focus_ref,
                    &dispatch,
                    ConflictChooserAction::UseDisk,
                ))
                .child(menu_action_button(
                    "wb-conflict-chooser-overwrite",
                    strings.shell.conflict_chooser_overwrite.clone(),
                    false,
                    ModalFocusControl::ConflictOverwrite,
                    focus_ref,
                    &dispatch,
                    ConflictChooserAction::Overwrite,
                ))
                .child(menu_action_button(
                    "wb-conflict-chooser-save-copy",
                    strings.shell.conflict_chooser_save_copy.clone(),
                    false,
                    ModalFocusControl::ConflictSaveCopy,
                    focus_ref,
                    &dispatch,
                    ConflictChooserAction::SaveCopy,
                ));
        }
        body = body.child(options);
    }

    let footer = if let Some(confirm_label) = confirm_action {
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(action_button(
                "wb-conflict-chooser-back",
                strings.shell.conflict_chooser_back.clone(),
                ButtonVariant::Ghost,
                !ready,
                ModalFocusControl::Cancel,
                focus_ref,
                &dispatch,
                ConflictChooserAction::Back,
            ))
            .child(action_button(
                "wb-conflict-chooser-confirm",
                confirm_label,
                ButtonVariant::Secondary,
                !ready,
                ModalFocusControl::Confirm,
                focus_ref,
                &dispatch,
                ConflictChooserAction::Confirm,
            ))
    } else {
        let more_label = if data.more_open {
            strings.shell.conflict_chooser_fewer_options.clone()
        } else {
            strings.shell.conflict_chooser_more_options.clone()
        };
        let chevron = if data.more_open {
            "icon/ui/chevron-up.svg"
        } else {
            "icon/ui/chevron-down.svg"
        };
        let more_handler = Rc::clone(&dispatch);
        let more_button = modal_button_ext(
            "wb-conflict-chooser-more",
            more_label,
            ButtonVariant::Ghost,
            !ready,
            ModalFocusControl::ConflictMoreOptions,
            focus_ref,
            Some(chevron),
            false,
            false,
            move |window, cx| {
                more_handler(ConflictChooserAction::ToggleMore, window, cx);
            },
        );
        // 先注册取消再注册主操作，使 ModalFocusState 的 Tab 顺序严格匹配视觉顺序
        // （左更多 -> 右取消 -> 主操作），避免 Shift+Tab 跳过取消。
        let cancel_button = action_button(
            "wb-conflict-chooser-cancel",
            strings.shell.conflict_chooser_cancel.clone(),
            ButtonVariant::Secondary,
            working,
            ModalFocusControl::Cancel,
            focus_ref,
            &dispatch,
            ConflictChooserAction::Cancel,
        );
        let primary = if data.is_deleted() {
            action_button(
                "wb-conflict-chooser-save-copy",
                strings.shell.conflict_chooser_save_copy.clone(),
                ButtonVariant::Primary,
                !ready,
                ModalFocusControl::ConflictSaveCopy,
                focus_ref,
                &dispatch,
                ConflictChooserAction::SaveCopy,
            )
        } else {
            action_button(
                "wb-conflict-chooser-view-diff",
                strings.shell.conflict_chooser_view_diff.clone(),
                ButtonVariant::Primary,
                !ready,
                ModalFocusControl::ConflictViewDiff,
                focus_ref,
                &dispatch,
                ConflictChooserAction::ViewDiff,
            )
        };
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(more_button)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(cancel_button)
                    .child(primary),
            )
    };

    Dialog::new("wb-modal-conflict-chooser")
        .width(CONFLICT_CHOOSER_WIDTH)
        .child(header)
        .child(body)
        .child(footer)
        .into_any_element()
}

/// 渲染关闭未保存比较草稿的小确认框；默认焦点在“继续编辑”，确认才按正常关闭继续。
pub(super) fn render_conflict_draft_close_dialog(
    data: &ConflictDraftCloseModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let focus_ref = focus.as_ref();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 14.0);
    let dispatch: ConflictDispatch =
        if let Some(handler) = callbacks.on_conflict_chooser_action.take() {
            Rc::from(handler)
        } else if let Some(dismiss) = dismiss {
            Rc::new(move |action, window, cx| {
                if matches!(
                    action,
                    ConflictChooserAction::Cancel | ConflictChooserAction::Back
                ) {
                    dismiss(window, cx);
                }
            })
        } else {
            Rc::new(|_, _, _| {})
        };
    let _ = data.draft_count;
    Dialog::new("wb-modal-conflict-draft-close")
        .width(CONFLICT_CHOOSER_WIDTH)
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    svg()
                        .path("icon/ui/triangle-alert.svg")
                        .size(px(16.0))
                        .text_color(wb.warning),
                )
                .child(
                    div()
                        .id("wb-conflict-draft-title")
                        .debug_selector(|| "wb-conflict-draft-title".to_owned())
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(wb.text_primary)
                        .child(strings.shell.conflict_close_draft_title.clone()),
                ),
        )
        .child(
            div()
                .id("wb-conflict-draft-body")
                .debug_selector(|| "wb-conflict-draft-body".to_owned())
                .w_full()
                .text_size(px(body_size))
                .line_height(relative(1.45))
                .text_color(wb.text_secondary)
                .child(strings.shell.conflict_close_draft_detail.clone()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(action_button(
                    "wb-conflict-draft-keep",
                    strings.shell.conflict_close_draft_keep.clone(),
                    ButtonVariant::Secondary,
                    false,
                    ModalFocusControl::Cancel,
                    focus_ref,
                    &dispatch,
                    ConflictChooserAction::Cancel,
                ))
                .child(action_button(
                    "wb-conflict-draft-discard",
                    strings.shell.conflict_close_draft_discard.clone(),
                    ButtonVariant::Secondary,
                    false,
                    ModalFocusControl::Confirm,
                    focus_ref,
                    &dispatch,
                    ConflictChooserAction::Confirm,
                )),
        )
        .into_any_element()
}
