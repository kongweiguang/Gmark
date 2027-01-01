// @author kongweiguang

//! External-confirmation dialog: the title states the conflict kind, the body keeps only the file name and
//! "edits kept", "More options" on the left folds away destructive actions, and "Cancel / View Diff" on the
//! right keeps the default primary action clear.
//!
//! The dialog consumes only the frozen original-document target snapshot; it never queries current focus or
//! performs disk IO. All actions return through `ConflictChooserAction` to the workbench, which re-checks the
//! bound target before calling the conflict host port. Uses the window's unique modal focus lifecycle so default
//! focus, Tab/Enter/Esc, and the mouse stay consistent.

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

/// Dialog width: accommodates the title, two lines of explanation, and two compact action groups; `Dialog` narrows it automatically in small windows.
pub(crate) const CONFLICT_CHOOSER_WIDTH: f32 = 400.0;
/// Maximum character count for the file name in the body; longer names are elided while the full path stays in the hover tooltip, preventing long names from crowding the explanation and actions.
const MAX_CHOOSER_NAME_CHARS: usize = 44;

/// Conflict kind: distinguishes only external modification from external deletion; external deletion offers no invalid diff-comparison entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChooserKind {
    Modified,
    Deleted,
}

/// Original-document target frozen when the dialog opens; later focus changes or tab switches never alter these fields.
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
    /// A dialog triggered by the close/exit flow must let Cancel abort that original flow instead of only dismissing the overlay.
    pub close_flow: bool,
}

/// Destructive actions requiring a second confirmation; confirmation copy is generated per kind to prevent accidental overwrites or loss of local edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictConfirmKind {
    UseDisk,
    Overwrite,
    Recreate,
}

/// All user actions inside the dialog; the workbench only accepts actions coming from the currently frozen target.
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

/// Background/interaction state of the dialog: `Checking` is preparing the target (cancellable), `Working` has
/// entered path selection or writing (cancellation forbidden).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChooserActivity {
    Ready,
    Checking,
    Working,
}

/// Window-level modal payload for the conflict-confirmation dialog; state is mutable while the target binding stays frozen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictChooserModal {
    pub target: ConflictChooserTarget,
    pub more_open: bool,
    pub confirm: Option<ConflictConfirmKind>,
    pub error: Option<SharedString>,
    pub activity: ConflictChooserActivity,
}

impl ConflictChooserModal {
    /// Creates the dialog in primary-action state; more options are collapsed by default so the first save does not expose destructive entries directly.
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

    /// Sets the background state; preserves the frozen target, confirmation context, and error text, leaving clearing or replacement to the completion callback.
    pub fn set_activity(&mut self, activity: ConflictChooserActivity) {
        self.activity = activity;
    }

    /// Only the `Ready` state accepts non-cancel actions, preventing double clicks and re-entry of background tasks.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.activity == ConflictChooserActivity::Ready
    }

    /// `Working` is selecting a path or writing; dismissing the modal is forbidden so cancel cannot be confused with a hidden ongoing write.
    #[must_use]
    pub fn blocks_dismiss(&self) -> bool {
        self.activity == ConflictChooserActivity::Working
    }

    /// External deletion has no diff page to open, so the primary action becomes "save a copy" and invalid entries are omitted.
    #[must_use]
    pub fn is_deleted(&self) -> bool {
        self.target.kind == ConflictChooserKind::Deleted
    }

    /// Expands or collapses more options; collapsing is forbidden during the confirmation phase to avoid losing the current confirmation context.
    pub fn toggle_more(&mut self) {
        if self.confirm.is_some() {
            return;
        }
        self.more_open = !self.more_open;
        self.error = None;
    }

    /// Enters second confirmation inside the dialog; the frozen target's revision and disk identity stay unchanged.
    pub fn request_confirm(&mut self, kind: ConflictConfirmKind) {
        self.more_open = true;
        self.confirm = Some(kind);
        self.error = None;
    }

    /// Returns from the confirmation phase to more options; clears the old error and allows choosing a different action.
    pub fn back(&mut self) {
        self.confirm = None;
        self.error = None;
    }

    /// Displays a failure or staleness message; keeps the current phase and target so the user can retry in place or go back.
    pub fn set_error(&mut self, message: impl Into<SharedString>) {
        self.error = Some(message.into());
    }
}

/// Small-confirmation payload when closing a scope containing an unsaved comparison draft; after confirmation the workbench runs the normal close gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictDraftCloseModal {
    pub scope: CloseTargetScope,
    pub pane_id: Option<PaneId>,
    pub pane_tab: Option<(PaneId, TabId)>,
    pub draft_count: usize,
}

/// Short background-state copy for the dialog: reuses the workbench's short-label localization style without adding new language keys, keeping the existing key set intact.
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

/// Returns a bounded file name for the body; extremely long names are elided while the full path remains in the hover tooltip.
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

/// The title only distinguishes modified/deleted; the body states the file name, current state, and that edits are kept in natural copy.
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

/// Short title, consequence explanation, and confirm-button text for the confirmation phase; clearly distinguishes reload, overwrite, and recreate.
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

/// Dialog action-dispatch closure alias, avoiding repetition of complex trait types across multiple sites.
type ConflictDispatch = Rc<dyn Fn(ConflictChooserAction, &mut Window, &mut App)>;

/// Builds a dialog action button with the unified focus lifecycle; actions are only dispatched through the caller's handler.
// Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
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

/// Builds a left-aligned compact menu row; shares focus handles, focus ring, and single Enter/Space activation with
/// ordinary modal buttons.
// Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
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

/// Renders the external-conflict confirmation dialog; `ModalDialogState` binds the default focus to "View Diff / Save Copy".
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

    // More options are left-aligned compact menu rows: uniform 30px row height, full-width hover/focus surface,
    // and left-aligned copy; external deletion keeps only valid recreate/safe-close entries, showing no disabled or
    // invalid ones.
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
        // Register Cancel before the primary action so ModalFocusState's Tab order strictly matches the visual
        // order (left More -> right Cancel -> primary action), preventing Shift+Tab from skipping Cancel.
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

/// Renders the small confirmation dialog for closing an unsaved comparison draft; default focus is on "keep editing", and only confirming continues with the normal close.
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
