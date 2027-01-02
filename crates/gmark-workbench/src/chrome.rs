// @author kongweiguang

//! The Chrome module surrounding the window (title bar, custom-made menu bar, bottom status bar, command panel, QuickOpen, and update overlay).
//!
//! Strictly follow `AGENTS.md` and `DESIGN.md`:
//! - The status of shared documents is only displayed in the bottom status bar via `ChromeSnapshot`. No permanent elements are added between the tab bar and the edited text.
//! - The command panel and QuickOpen input fields now fully utilize `gmark-ui::text::TextInput` (no reliance on `Block`);
//! - Command availability is 100%. It is determined in real time based on the current focus `PaneItemHandle::capabilities(cx)`. The original focus will be restored after the command is disabled (BUG-06).
//! - All surfaces and the overlay have been parsed using `WorkbenchThemeTokens::material`; there are no bare colors, and all elements are explicitly marked as `.text_color(...)` using `svg()`.

pub mod command_palette;
pub mod command_palette_catalog;
mod command_palette_code_reading;
mod command_palette_defaults;
mod command_palette_dispatch;
mod command_palette_render;
pub mod menu_bar;
mod menu_bar_defaults;
mod menu_bar_format;
mod menu_bar_model;
mod menu_bar_render;
mod menu_bar_sync;
pub mod quick_open;
mod quick_open_events;
mod quick_open_file;
pub mod quick_open_query;
mod quick_open_render;
mod quick_open_symbol;
pub mod slot;
pub mod status_bar;
mod status_bar_buttons;
pub mod status_bar_controls;
mod status_bar_notice;
pub mod status_bar_overflow;
mod status_bar_pickers;
mod status_bar_render;
pub mod titlebar;
pub mod update_panel;
mod update_panel_model;

use gmark_document::{DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId};
use gpui::{AnyElement, App, SharedString, Window};

use crate::contracts::{NoticeLevel, OutlineContribution, StatusBarContribution};
use crate::overlay::TransientOverlayState;
use crate::pane_tree::{PaneId, TabId};

pub use command_palette::{
    CommandPaletteExecution, CommandPaletteSurfaceStyle, CommandPaletteView,
    DisabledPluginsProvider, ShellActionCallback, command_palette_surface_style,
};
pub use command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, PaletteCommandDescriptor, ResolvedPaletteCommand,
    ShellChromeAction, contribution_to_descriptor, default_command_palette_catalog,
    default_command_palette_catalog_localized, filter_resolved_commands, fuzzy_match_score,
    is_descriptor_allowed, is_descriptor_visible_for_policy, merge_and_resolve_palette_commands,
    resolve_palette_commands, resolve_palette_commands_for_format,
};
pub use menu_bar::{
    MenuBarItem, MenuBarRuntimeState, MenuBarSurfaceStyle, MenuBarView, MenuShellActionCallback,
    RecentFilesProvider, TopLevelMenu, default_top_level_menus, default_top_level_menus_for_format,
    default_top_level_menus_localized, default_top_level_menus_with_recent,
    default_top_level_menus_with_state, default_top_level_menus_with_state_and_policy,
    menu_bar_surface_style,
};
pub use menu_bar_format::{
    build_format_top_level_menu, build_format_top_level_menu_with_policy,
    build_format_top_level_menu_with_shortcuts,
};
pub use quick_open::{
    QuickOpenCallback, QuickOpenCandidate, QuickOpenSurfaceStyle, QuickOpenView,
    filter_quick_open_candidates, quick_open_surface_style, route_quick_open_file,
};
pub use quick_open_query::{
    LineColTarget, ParsedQuickOpenQuery, QuickOpenMode, QuickOpenRow, filter_symbol_entries,
    parse_quick_open_query,
};
pub use slot::StandardChromeSlot;
pub use status_bar::{
    StatusBarActionCallback, StatusBarCallbacks, StatusBarConfig, StatusBarCustomActionCallback,
    StatusBarDisplaySummary, StatusBarOverflowCallback, StatusBarSidebarActiveState,
    StatusBarSurfaceStyle, build_line_ending_picker_overlay_localized,
    build_view_mode_picker_overlay_localized, open_line_ending_picker, open_view_mode_picker,
    render_status_bar, resolve_status_bar_sidebar_active, status_bar_surface_style,
    summarize_status_bar_localized,
};
pub use status_bar_controls::{
    DOCUMENT_FORMAT_PICKER_CATEGORY, OPEN_LANGUAGE_PICKER_COMMAND, SOURCE_LANGUAGE_PICKER_CATEGORY,
    build_language_picker_overlay, build_untitled_format_picker_overlay,
    filter_language_picker_overlay, interactive_overflow_entries, language_picker_payload,
    open_language_picker, read_only_control_label, read_only_control_tooltip,
    read_only_snapshot_label, soft_wrap_control_label, soft_wrap_control_tooltip,
    untitled_document_formats,
};
pub use status_bar_overflow::{
    STATUS_BAR_CUSTOM_ACTION_PREFIX, STATUS_BAR_OVERFLOW_COMPACT_BREAKPOINT,
    STATUS_BAR_OVERFLOW_WIDE_BREAKPOINT, StatusBarOverflowPartition, dispatch_status_bar_action_id,
    normalized_action_id, open_status_overflow_picker, partition_status_bar_overflow,
};
pub use titlebar::{
    TITLEBAR_BUTTON_WIDTH, TITLEBAR_ICON_SIZE, TitleBarCallback, TitleBarCallbacks, TitleBarConfig,
    TitleBarSurfaceStyle, TitlebarControlStrategy, TitlebarDoubleClickStrategy,
    TitlebarDragStrategy, WORKBENCH_TITLEBAR_HEIGHT, render_titlebar,
    titlebar_control_strategy_for_target_os, titlebar_double_click_strategy_for_target_os,
    titlebar_drag_strategy_for_target_os, titlebar_maximize_icon, titlebar_surface_style,
};
pub use update_panel::{
    UPDATE_PANEL_AUTO_DISMISS_DELAY, UpdateActionCallback, UpdateAutoDismissCallback,
    UpdatePanelAction, UpdatePanelState, UpdatePanelSurfaceStyle, UpdatePanelView,
    update_panel_surface_style,
};

/// The read-only snapshot at the status bar conflict entry; it is bound to the original document during rendering, and does not change focus instantaneously when clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictIndicator {
    pub document_id: gmark_session::DocumentId,
    pub item_id: Option<crate::contracts::PaneItemId>,
    pub pane_id: Option<PaneId>,
    pub tab_id: Option<TabId>,
    pub path: std::path::PathBuf,
    pub kind: crate::overlay::ConflictChooserKind,
}

/// The interaction semantics of the type/language button at the bottom status bar (parsed by the host based on the document persistence to disk status and the ability to share handles).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageControl {
    /// Static read-only tags (compound documents that have been saved, forced to read-only mode, non-text media files, and tool pages).
    #[default]
    Static,
    /// Source code syntax highlighting language selector (only available for source code plugins that have saved `PLAIN_TEXT` or do not have shared handles).
    SourceLanguage,
    /// A unified document type for unnamed editable text + a source language switcher.
    UntitledDocument,
}

/// Analyze the effective interaction semantics of the type/language button in the status bar at the bottom.
///
/// When the host explicitly writes `language_control`, it will be prioritized. When old snapshots
/// or unit tests only set `status_bar.can_pick_language = true`, it will smoothly fallback to
/// `SourceLanguage`.
#[must_use]
pub fn effective_language_control(snapshot: &ChromeSnapshot) -> LanguageControl {
    if snapshot.language_control != LanguageControl::Static {
        snapshot.language_control
    } else if snapshot.status_bar.can_pick_language {
        LanguageControl::SourceLanguage
    } else {
        LanguageControl::Static
    }
}

/// The read-only Chrome view model that is gathered from the current focus pane at each frame.
#[derive(Clone, Debug, Default)]
pub struct ChromeSnapshot {
    pub focused_pane: Option<PaneId>,
    pub focused_tab: Option<TabId>,
    pub format_id: Option<FormatId>,
    pub title: SharedString,
    pub dirty: bool,
    pub capabilities: DocumentCapabilities,
    /// The current focus document supports all available view modes declared by `PaneItemHandle::available_modes` (used for dynamic rendering of the bottom mode selector).
    pub available_modes: Vec<DocumentModeOption>,
    /// The current focus document uses the strongly typed current view mode declared by `PaneItemHandle::active_mode`.
    pub active_mode: Option<DocumentMode>,
    pub status_bar: StatusBarContribution,
    pub outline: OutlineContribution,
    /// The total number of views of the currently focused document that are open within the window (only displayed in the bottom status bar when there are more than 1 views).
    pub shared_views_for_focused_document: usize,
    pub pane_count: usize,
    pub notice: Option<(NoticeLevel, SharedString)>,
    /// Whether the view mode selector in the bottom right corner (`StatusPicker("view_mode")`) is
    /// in expanded mode. When it is enabled, the status bar mode button prevents the hover tooltip
    /// from being displayed on the mount, to avoid overlapping with the bottom edge of the overlay.
    pub mode_picker_open: bool,
    /// Whether the document type/source language selector is expanded currently; when expanded, the language button tooltip is hidden to avoid covering the bottom row.
    pub language_picker_open: bool,
    /// Interactions for the type/language button in the bottom status bar; by default, it is set to `Static`. Only old snapshots that are compatible with this setting can be used.
    pub language_control: LanguageControl,
    /// The actual visible state of the sidebar in the workspace on the left side of the current frame (`<900px` is `Some(false)` when the drawer is temporarily closed; docking preferences are not altered).
    pub effective_workspace_sidebar_open: Option<bool>,
    /// The actual visible state of the outline column on the right side of the current frame (`<900px` is set to `Some(false)` when the drawer is temporarily closed; docking preferences are not altered).
    pub effective_document_sidebar_open: Option<bool>,
    /// The current focus document indicates external conflicts in the conflicting host memory state; there are no conflicts or the host is not installed, denoted as None.
    pub focused_conflict: Option<ConflictIndicator>,
}

/// Window-level Chrome slot, injecting the title bar, bottom status bar, and right-side document outline sidebar into `Workbench`.
pub trait WorkbenchChromeSlot {
    /// The render can be selected from the top window title bar/toolbar.
    fn render_titlebar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// The status bar at the bottom can be rendered as an option (the shared document status is uniquely displayed there).
    fn render_status_bar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// The outline of the document on the right side or the sidebar in the viewer can be selected for rendering.
    fn render_document_sidebar(
        &self,
        _snapshot: &ChromeSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// Render the document sidebar with the effective width allocated for this frame according to `Workbench`; by default, the original method is used to maintain compatibility with existing slots.
    fn render_document_sidebar_with_width(
        &self,
        snapshot: &ChromeSnapshot,
        _effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.render_document_sidebar(snapshot, window, cx)
    }

    /// When the slot is mounted with a dedicated overlay view (such as `CommandPaletteView` /
    /// `QuickOpenView`), the slot will handle the rendering of that overlay view exclusively. When
    /// returning to `Some`, `Workbench` will never redraw the `OverlayStack` panel again.
    fn render_transient_overlay(
        &self,
        _transient: &TransientOverlayState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<AnyElement> {
        None
    }

    /// Returns the width of the current document sidebar (for persistence by `WorkspaceSession`).
    fn document_sidebar_width(&self) -> Option<f32> {
        None
    }

    /// Adjust the width of the right-side document navigation sidebar (used for calling the 6px drag handle on the left side).
    fn set_document_sidebar_width(&mut self, _width: f32) {}

    /// Returns whether the sidebar of the current document is in the expanded state.
    fn document_sidebar_open(&self) -> Option<bool> {
        None
    }

    /// Whether optional quick tool buttons are displayed on the right side of the tab bar in the pane (disabled by default, only `+` and split panes are retained).
    fn show_tab_bar_actions(&self, _cx: &App) -> bool {
        false
    }

    /// Respond to the overlay `Escape` key to close the currently visible update overlay; return `false` if the update overlay is not enabled or mounted.
    fn dismiss_update_panel(&self, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }

    /// Returns a list of the most recently opened files available in the current window (used for reuse in the welcome page when it is empty; default is empty).
    fn recent_files(&self, _cx: &App) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

/// By default, there is no Chrome implementation available. It is used for headless unit testing and starting the minimum workbench shell.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopChromeSlot;

impl WorkbenchChromeSlot for NoopChromeSlot {}
