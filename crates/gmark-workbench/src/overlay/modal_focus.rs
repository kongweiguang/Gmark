// @author kongweiguang

//! Unified keyboard focus lifecycle for modal windows: handling default security operations, tab
//! cycling, disabling/refreshing, and focus ring rendering.
//!
//! This module only provides focus states and button primitives for window-level modal management.
//! It does not handle any business actions. All focus handles are allocated once when the modal is
//! opened and remain stable throughout the same modal lifecycle. The background result refresh only
//! reconstructs the control layout snapshot, rather than the handle itself, to prevent the focus
//! from being lost between the loading and ready states.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::*;

/// The stable logical identifier for focusable controls within the modal context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ModalFocusControl {
    Container,
    Cancel,
    Close,
    Confirm,
    Discard,
    Save,
    Reload,
    SaveAs,
    Overwrite,
    Refresh,
    PreviousBlock,
    NextBlock,
    KeepLocal,
    KeepIncoming,
    KeepBoth,
    ApplyMerge,
    WriteDisk,
    ConflictMoreOptions,
    ConflictViewDiff,
    ConflictUseDisk,
    ConflictOverwrite,
    ConflictSaveCopy,
    ConflictSafeClose,
    EncodingKeepOriginal,
    EncodingConvertUtf8,
    DropOpenNewTab,
    DropReplaceTab,
    TableRowsDecrease,
    TableRowsIncrease,
    TableColsDecrease,
    TableColsIncrease,
    ResourceInput,
    DiagramZoomOut,
    DiagramZoomReset,
    DiagramZoomIn,
    DiagramZoomFit,
    DiagramSaveSvg,
}

impl ModalFocusControl {
    /// Returns the stable control identifier used for focus audit and regression assertions.
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Cancel => "cancel",
            Self::Close => "close",
            Self::Confirm => "confirm",
            Self::Discard => "discard",
            Self::Save => "save",
            Self::Reload => "reload",
            Self::SaveAs => "save_as",
            Self::Overwrite => "overwrite",
            Self::Refresh => "refresh",
            Self::PreviousBlock => "previous_block",
            Self::NextBlock => "next_block",
            Self::KeepLocal => "keep_local",
            Self::KeepIncoming => "keep_incoming",
            Self::KeepBoth => "keep_both",
            Self::ApplyMerge => "apply_merge",
            Self::WriteDisk => "write_disk",
            Self::ConflictMoreOptions => "conflict_more_options",
            Self::ConflictViewDiff => "conflict_view_diff",
            Self::ConflictUseDisk => "conflict_use_disk",
            Self::ConflictOverwrite => "conflict_overwrite",
            Self::ConflictSaveCopy => "conflict_save_copy",
            Self::ConflictSafeClose => "conflict_safe_close",
            Self::EncodingKeepOriginal => "encoding_keep_original",
            Self::EncodingConvertUtf8 => "encoding_convert_utf8",
            Self::DropOpenNewTab => "drop_open_new_tab",
            Self::DropReplaceTab => "drop_replace_tab",
            Self::TableRowsDecrease => "table_rows_dec",
            Self::TableRowsIncrease => "table_rows_inc",
            Self::TableColsDecrease => "table_cols_dec",
            Self::TableColsIncrease => "table_cols_inc",
            Self::ResourceInput => "resource_input",
            Self::DiagramZoomOut => "diagram_zoom_out",
            Self::DiagramZoomReset => "diagram_zoom_reset",
            Self::DiagramZoomIn => "diagram_zoom_in",
            Self::DiagramZoomFit => "diagram_zoom_fit",
            Self::DiagramSaveSvg => "diagram_save_svg",
        }
    }

    /// Pre-allocate all button controls required for reusable focus handles through `cx.focus_handle()`.
    fn focusable_controls() -> &'static [Self] {
        &[
            Self::Cancel,
            Self::Close,
            Self::Confirm,
            Self::Discard,
            Self::Save,
            Self::Reload,
            Self::SaveAs,
            Self::Overwrite,
            Self::Refresh,
            Self::PreviousBlock,
            Self::NextBlock,
            Self::KeepLocal,
            Self::KeepIncoming,
            Self::KeepBoth,
            Self::ApplyMerge,
            Self::WriteDisk,
            Self::ConflictMoreOptions,
            Self::ConflictViewDiff,
            Self::ConflictUseDisk,
            Self::ConflictOverwrite,
            Self::ConflictSaveCopy,
            Self::ConflictSafeClose,
            Self::EncodingKeepOriginal,
            Self::EncodingConvertUtf8,
            Self::DropOpenNewTab,
            Self::DropReplaceTab,
            Self::TableRowsDecrease,
            Self::TableRowsIncrease,
            Self::TableColsDecrease,
            Self::TableColsIncrease,
            Self::DiagramZoomOut,
            Self::DiagramZoomReset,
            Self::DiagramZoomIn,
            Self::DiagramZoomFit,
            Self::DiagramSaveSvg,
        ]
    }
}

/// The order and availability of modal controls rendered in the current frame, as captured by a snapshot.
#[derive(Debug)]
struct ModalFocusShared {
    container: FocusHandle,
    handles: HashMap<ModalFocusControl, FocusHandle>,
    /// The current modal explicitly defaults to the preferred action (e.g., the default "View Differences" for conflict pop-ups); if it is missing, the security cancel function will be used instead.
    preferred_default: Option<ModalFocusControl>,
    /// Record the current frame's controls and their availability in a visual order; clear the reconstruction when each frame is rendered.
    layout: RefCell<Vec<(ModalFocusControl, bool)>>,
    /// It is set when the new mode enters for the first time. After the render is completed, it will be processed by the workbench and the default security operations will be focused.
    pending_initial: Cell<bool>,
    /// It indicates the next iteration direction requested by contexts without windows (such as those related to the ResourceTitle input field events).
    pending_cycle: Cell<Option<bool>>,
}

impl ModalFocusShared {
    /// Only the controls available in the current frame are collected. The order of these controls corresponds to the visual registration order.
    fn enabled_controls(&self) -> Vec<ModalFocusControl> {
        self.layout
            .borrow()
            .iter()
            .filter_map(|(control, enabled)| (*enabled).then_some(*control))
            .collect()
    }

    /// Prioritize the default action specified in the modal; if no action is specified or the action is not available, revert to safe operations such as canceling or shutting down.
    fn safe_default_control(
        preferred: Option<ModalFocusControl>,
        enabled: &[ModalFocusControl],
    ) -> Option<ModalFocusControl> {
        let candidates = [
            preferred,
            Some(ModalFocusControl::ResourceInput),
            Some(ModalFocusControl::Cancel),
            Some(ModalFocusControl::Close),
        ];
        candidates
            .into_iter()
            .flatten()
            .find(|control| enabled.contains(control))
    }
}

/// A shared handle for the modal focus state; cloning shares the same handle table and frame layout.
#[derive(Clone, Debug)]
pub(crate) struct ModalFocusState {
    shared: Rc<ModalFocusShared>,
}

impl ModalFocusState {
    /// Assign a persistent focus handle to the newly opened modal window; `input_handle` is used for pop-ups that contain built-in input fields.
    #[must_use]
    pub(crate) fn new(app: &App, input_handle: Option<FocusHandle>) -> Self {
        Self::new_with_default(app, input_handle, None)
    }

    /// Create a focus state and allow specifying a default action; the conflict box should default to "View Differences".
    #[must_use]
    pub(crate) fn new_with_default(
        app: &App,
        input_handle: Option<FocusHandle>,
        preferred_default: Option<ModalFocusControl>,
    ) -> Self {
        let mut handles = HashMap::with_capacity(ModalFocusControl::focusable_controls().len());
        for control in ModalFocusControl::focusable_controls() {
            handles.insert(*control, app.focus_handle());
        }
        if let Some(handle) = input_handle {
            handles.insert(ModalFocusControl::ResourceInput, handle);
        }
        Self {
            shared: Rc::new(ModalFocusShared {
                container: app.focus_handle(),
                handles,
                preferred_default,
                layout: RefCell::new(Vec::new()),
                pending_initial: Cell::new(true),
                pending_cycle: Cell::new(None),
            }),
        }
    }

    /// Returns the modal root focus handle, which is used to handle keyboard events in a buttonless modal and prevent the focus from returning to the editor.
    #[must_use]
    pub(crate) fn container_handle(&self) -> FocusHandle {
        self.shared.container.clone()
    }

    /// Returns the stable focus handle of the specified control.
    #[must_use]
    pub(crate) fn handle(&self, control: ModalFocusControl) -> Option<FocusHandle> {
        self.shared.handles.get(&control).cloned()
    }

    /// Clear the control layout from the previous frame; called when rendering starts in a modal state to avoid retaining removed buttons.
    pub(crate) fn reset_layout(&self) {
        self.shared.layout.borrow_mut().clear();
    }

    /// Does the current frame have any available buttons/input controls? If there are no available controls, the modal root must take over the focus itself.
    #[must_use]
    pub(crate) fn has_enabled_controls(&self) -> bool {
        self.shared
            .layout
            .borrow()
            .iter()
            .any(|(_, enabled)| *enabled)
    }

    /// Record the controls that are rendered in the current frame and their availability, for use in focus cycling and refresh repairs.
    pub(crate) fn register(&self, control: ModalFocusControl, enabled: bool) {
        if control == ModalFocusControl::Container {
            return;
        }
        let mut layout = self.shared.layout.borrow_mut();
        if let Some((_, existing_enabled)) = layout.iter_mut().find(|(item, _)| *item == control) {
            *existing_enabled = enabled;
        } else {
            layout.push((control, enabled));
        }
    }

    /// Through the event, without a window context, the next render is requested, and a focus cycle is executed.
    pub(crate) fn request_cycle(&self, backwards: bool) {
        self.shared.pending_cycle.set(Some(backwards));
    }

    /// After the background preparation is completed, request the next frame to resume focusing. This action prevents the focus from being canceled temporarily.
    pub(crate) fn request_default_focus(&self) {
        self.shared.pending_initial.set(true);
    }

    /// Reverse-check the logical control identifier based on the focus handle; containers are also considered as modal internal focuses.
    #[must_use]
    pub(crate) fn control_for_handle(&self, handle: &FocusHandle) -> Option<ModalFocusControl> {
        if handle == &self.shared.container {
            return Some(ModalFocusControl::Container);
        }
        self.shared
            .handles
            .iter()
            .find_map(|(control, candidate)| (candidate == handle).then_some(*control))
    }

    /// Cycle through available controls using Tab/Shift+Tab; disable or unmounted controls will be skipped automatically.
    pub(crate) fn cycle_focus(&self, backwards: bool, window: &mut Window, cx: &mut App) {
        let enabled = self.shared.enabled_controls();
        self.cycle_with_enabled(backwards, &enabled, window, cx);
    }

    /// After opening or refreshing in the background, the focus is corrected. When entering the
    /// default safe mode for the first time, if the focus escapes or the current control is
    /// disabled/moved, it will return to the safe default state to prevent accidental risky
    /// operations due to pressing Enter/Space.
    pub(crate) fn sync(&self, window: &mut Window, cx: &mut App) {
        let enabled = self.shared.enabled_controls();
        if self.shared.pending_initial.replace(false) {
            self.shared.pending_cycle.set(None);
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        }
        if let Some(backwards) = self.shared.pending_cycle.take() {
            self.cycle_with_enabled(backwards, &enabled, window, cx);
            return;
        }
        let Some(focused) = window.focused(cx) else {
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        };
        let Some(control) = self.control_for_handle(&focused) else {
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        };
        if control == ModalFocusControl::Container {
            if enabled.is_empty() {
                return;
            }
            self.focus_safe_default_or_container(&enabled, window, cx);
            return;
        }
        if !enabled.contains(&control) {
            self.focus_safe_default_or_container(&enabled, window, cx);
        }
    }

    fn focus_safe_default_or_container(
        &self,
        enabled: &[ModalFocusControl],
        window: &mut Window,
        cx: &mut App,
    ) {
        let target = ModalFocusShared::safe_default_control(self.shared.preferred_default, enabled)
            .and_then(|control| self.handle(control));
        if let Some(handle) = target {
            window.focus(&handle, cx);
        } else {
            window.focus(&self.shared.container, cx);
        }
    }

    fn cycle_with_enabled(
        &self,
        backwards: bool,
        enabled: &[ModalFocusControl],
        window: &mut Window,
        cx: &mut App,
    ) {
        if enabled.is_empty() {
            window.focus(&self.shared.container, cx);
            return;
        }
        let next_handle = window
            .focused(cx)
            .and_then(|handle| self.control_for_handle(&handle))
            .and_then(|current| {
                let layout = self.shared.layout.borrow();
                let current_index = layout.iter().position(|(control, _)| *control == current)?;
                let len = layout.len();
                for step in 1..=len {
                    let index = if backwards {
                        (current_index + len - (step % len)) % len
                    } else {
                        (current_index + step) % len
                    };
                    if let Some((control, true)) = layout.get(index) {
                        return self.handle(*control);
                    }
                }
                None
            })
            .or_else(|| {
                let fallback = if backwards {
                    enabled.last().copied()
                } else {
                    ModalFocusShared::safe_default_control(self.shared.preferred_default, enabled)
                        .or_else(|| enabled.first().copied())
                };
                fallback.and_then(|control| self.handle(control))
            });
        if let Some(handle) = next_handle {
            window.focus(&handle, cx);
        } else {
            window.focus(&self.shared.container, cx);
        }
    }
}

pub(crate) use super::modal_button::{modal_button, modal_button_ext};
