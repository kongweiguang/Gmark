// @author kongweiguang

//! Unified shell UI controls and layout primitives backed by `WorkbenchThemeTokens::material`.

pub mod button;
pub mod dialog;
pub mod dropdown;
pub mod layout;
pub mod popover;
pub mod popup_menu;
pub mod switch;
pub mod tabs;
pub mod tooltip;

pub use button::{Button, ButtonSize, ButtonStyle, ButtonVariant, button_style};
pub use dialog::{
    Dialog, DialogFooter, DialogHeader, DialogSurfaceStyle, dialog_panel, dialog_surface_style,
    modal_overlay,
};
pub use dropdown::{
    Dropdown, DropdownItem, DropdownSurfaceStyle, dropdown_list, dropdown_list_style,
    dropdown_trigger_style,
};
pub use layout::{centered_column_ratio, centered_column_width};
pub use popover::{Popover, PopoverSurfaceKind, PopoverSurfaceStyle, popover_surface_style};
pub use popup_menu::{
    PopupMenu, PopupMenuItem, PopupMenuSeparator, PopupMenuSurfaceStyle, popup_menu_surface_style,
};
pub use switch::{Switch, SwitchStyle, switch_style};
pub use tabs::{
    TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT, TERMINAL_TAB_SHOULDER_RADIUS, TabItem, TabStripStyle,
    Tabs, should_render_inactive_tab_separator, tab_strip_style, terminal_inactive_tab_separator,
    terminal_tab_shoulder_cutout,
};
pub use tooltip::{Tooltip, TooltipSurfaceStyle, tooltip_surface_style, ui_tooltip};
