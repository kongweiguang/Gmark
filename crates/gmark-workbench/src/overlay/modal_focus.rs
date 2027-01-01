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

use gmark_ui::{
    controls::{ButtonVariant, button_style},
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::prelude::FluentBuilder as _;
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

/// Workbench modal button elements: Reuse the theme color and semantic hierarchy of
/// `gmark_ui::controls::button_style`, but always retain a fixed-width border as the focus ring
/// carrier. This ensures that the focus state only changes the border color, without altering the
/// box size.
type ModalActivate = Rc<dyn Fn(&mut Window, &mut App)>;

struct ModalActionButton {
    id: &'static str,
    label: SharedString,
    variant: ButtonVariant,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    activate: ModalActivate,
    trailing_icon: Option<&'static str>,
    align_start: bool,
    compact_row: bool,
}

/// Write `IntoElement` instead of using the derived version: The workbench in non-testing
/// environments on Windows does not directly rely on `gpui_kit`. The derived macro will generate
/// the path according to testing dependencies, resulting in library build failures. Here,
/// `RenderOnce` components are directly adapted through GPUI's `ViewElement`, maintaining the same
/// layout, cache, and pre-paint semantics as the derived version. No additional dependency lists
/// need to be changed.
impl IntoElement for ModalActionButton {
    type Element = ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }

    fn into_any_element(self) -> AnyElement {
        Element::into_any(self.into_element())
    }
}

impl RenderOnce for ModalActionButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let preferences = VisualPreferencesManager::resolved_in(cx);
        let style = button_style(&theme, self.variant, self.disabled, preferences);
        let dimensions = &theme.dimensions;
        let typography = &theme.typography;
        let height = if self.compact_row {
            30.0
        } else {
            dimensions.dialog_button_height
        };
        let padding_x = if self.compact_row {
            10.0
        } else {
            dimensions.dialog_button_padding_x
        };
        let radius = if self.compact_row {
            dimensions.menu_item_radius.clamp(5.0, 8.0)
        } else {
            (dimensions.dialog_radius - 6.0).clamp(8.0, 12.0)
        };
        let text_size = if self.compact_row {
            (typography.dialog_button_size - 1.0).max(11.0)
        } else {
            typography.dialog_button_size
        };
        let border_width = dimensions.dialog_border_width;
        let trailing_icon_color = style.icon;
        let border_base = if style.bordered {
            style.border
        } else {
            hsla(0.0, 0.0, 0.0, 0.0)
        };
        let hover_background = style.hover_background;
        let pressed_background = style.pressed_background;
        let focus_ring = style.focus_ring;
        let id = self.id;
        let label = self.label;
        let accessibility_label = label.clone();
        let mut element = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .aria_label(accessibility_label)
            .h(px(height))
            .min_w(px(if self.compact_row { 0.0 } else { 64.0 }))
            .when(self.compact_row, |this| this.w_full())
            .px(px(padding_x))
            .flex()
            .items_center()
            .when(self.align_start, |this| this.justify_start())
            .when(!self.align_start, |this| this.justify_center())
            .gap(px(6.0))
            .flex_shrink_0()
            .whitespace_nowrap()
            .line_height(relative(1.0))
            .rounded(px(radius))
            .border(px(border_width))
            .border_color(border_base)
            .bg(style.background)
            .text_size(px(text_size))
            .font_weight(typography.dialog_button_weight.to_font_weight())
            .text_color(style.text)
            .child(label)
            .when_some(self.trailing_icon, |this, path| {
                this.child(
                    svg()
                        .path(path)
                        .size(px(12.0))
                        .text_color(trailing_icon_color),
                )
            });
        if self.disabled {
            return element;
        }
        let click = Rc::clone(&self.activate);
        element = element
            .cursor_pointer()
            .hover(move |style| style.bg(hover_background))
            .active(move |style| style.bg(pressed_background))
            .on_click(move |event, window, cx| {
                // The native KeyUp event is also considered as a keyboard click event. The
                // activation of the keyboard is handled by on_key_down, thereby avoiding
                // double-clicking on the same button during actual use.
                if matches!(event, ClickEvent::Keyboard(_)) {
                    return;
                }
                click(window, cx);
            });
        if let Some(handle) = self.focus_handle {
            let key_activate = self.activate;
            element = element
                .tab_index(0)
                .track_focus(&handle)
                .focus(move |style| style.border_color(focus_ring))
                .on_key_down(move |event, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        key_activate(window, cx);
                    }
                });
        }
        element
    }
}

/// Construct modal operation buttons with unified focus lifecycle and clear focus ring.
pub(crate) fn modal_button(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    modal_button_ext(
        id, label, variant, disabled, control, focus, None, false, false, activate,
    )
}

/// Construct a modal button that can include chevron/left-aligned menu items at the end; maintain the same focus and keyboard activation semantics as regular modal buttons.
// Reason: The boundary needs to pass the state and context separately when calling it. The parameters are removed once a stable context object is obtained.
#[allow(clippy::too_many_arguments)]
pub(crate) fn modal_button_ext(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    control: ModalFocusControl,
    focus: Option<&ModalFocusState>,
    trailing_icon: Option<&'static str>,
    align_start: bool,
    compact_row: bool,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    if let Some(focus) = focus {
        focus.register(control, !disabled);
    }
    let focus_handle = focus.and_then(|focus| focus.handle(control));
    ModalActionButton {
        id,
        label: label.into(),
        variant,
        disabled,
        focus_handle,
        activate: Rc::new(activate),
        trailing_icon,
        align_start,
        compact_row,
    }
    .into_any_element()
}
