// @author kongweiguang

//! Dynamic format-specific native menu bridging layer.
//!
//! Strictly reuses the single source of truth `gmark_workbench::chrome::build_format_top_level_menu_with_shortcuts`,
//! projecting the currently focused document's (Markdown / Typst / PDF / JSON / JSONL / CSV / TSV / SVG / Image / Text
//! or any plugin `DocumentMenuContribution`) declarative menu tree directly into the macOS system menu bar's native `Menu`,
//! suppressing unchanged reloads through fingerprint comparison to avoid flickering and redundant `NSMenu` allocations.

#[cfg(any(target_os = "macos", test))]
use std::collections::BTreeMap;
#[cfg(target_os = "macos")]
use std::fmt::Write as _;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[cfg(any(target_os = "macos", test))]
use gmark_document_core::{DocumentCapabilities, FormatId};
#[cfg(any(target_os = "macos", test))]
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::DocumentCommand;
#[cfg(any(target_os = "macos", test))]
use gmark_workbench::DocumentMenuContribution;
#[cfg(any(target_os = "macos", test))]
use gmark_workbench::chrome::{
    MenuBarItem, PaletteAction, TopLevelMenu, build_format_top_level_menu_with_shortcuts,
};
#[cfg(target_os = "macos")]
use gpui::App;
#[cfg(target_os = "macos")]
use gpui::SharedString;
#[cfg(any(target_os = "macos", test))]
use gpui::{Action, Menu, MenuItem, NoAction};

#[cfg(any(target_os = "macos", test))]
use super::*;

const KIND_SET_VIEW_MODE: &str = "set_view_mode";
const KIND_NORMALIZE_LINE_ENDINGS: &str = "normalize_line_endings";
const KIND_CUSTOM: &str = "custom";

use crate::actions::DispatchFormatDocumentCommand;
#[cfg(any(target_os = "macos", test))]
use crate::actions::JumpToTypstPreview;

/// Minimal read-only snapshot driving dynamic native system menu state (format menu, capability gates, zero-window gates, and sidebar checkmarks).
#[derive(Clone, Debug)]
pub(super) struct ActiveNativeMenuContext {
    #[cfg(any(target_os = "macos", test))]
    pub(super) format_id: Option<FormatId>,
    #[cfg(any(target_os = "macos", test))]
    pub(super) custom_menu: Option<DocumentMenuContribution>,
    #[cfg(any(target_os = "macos", test))]
    pub(super) capabilities: DocumentCapabilities,
    #[cfg(target_os = "macos")]
    pub(super) has_window: bool,
    #[cfg(target_os = "macos")]
    pub(super) has_focused_item: bool,
    #[cfg(target_os = "macos")]
    pub(super) has_closed_tabs: bool,
    #[cfg(target_os = "macos")]
    pub(super) pane_count: usize,
    #[cfg(target_os = "macos")]
    pub(super) workspace_sidebar_open: bool,
    #[cfg(target_os = "macos")]
    pub(super) document_sidebar_open: bool,
}

impl Default for ActiveNativeMenuContext {
    /// Default structured menu snapshot: retains baseline capabilities of editable, saveable, multi-split, and has-closed-tabs,
    /// for static menu-structure unit tests without window context and non-macOS build paths;
    /// use [`Self::no_window`] when there is no active window at runtime.
    fn default() -> Self {
        Self {
            #[cfg(any(target_os = "macos", test))]
            format_id: None,
            #[cfg(any(target_os = "macos", test))]
            custom_menu: None,
            #[cfg(any(target_os = "macos", test))]
            capabilities: DocumentCapabilities {
                editable: true,
                saveable: true,
                searchable: true,
                replaceable: true,
                go_to_line: true,
                outline: true,
                exportable: true,
                exportable_selection: true,
                has_document_sidebar: true,
                selectable_text: true,
                can_split_same_document: true,
                supports_view_modes: true,
                supports_formatting: true,
                supports_folding: true,
                ..DocumentCapabilities::default()
            },
            #[cfg(target_os = "macos")]
            has_window: true,
            #[cfg(target_os = "macos")]
            has_focused_item: true,
            #[cfg(target_os = "macos")]
            has_closed_tabs: true,
            #[cfg(target_os = "macos")]
            pane_count: 2,
            #[cfg(target_os = "macos")]
            workspace_sidebar_open: false,
            #[cfg(target_os = "macos")]
            document_sidebar_open: false,
        }
    }
}

#[cfg(target_os = "macos")]
impl ActiveNativeMenuContext {
    /// Zero-window snapshot for the macOS Dock-resident state: only global commands like new/open/preferences/quit are kept; window and document commands are all grayed out.
    pub(super) fn no_window() -> Self {
        Self {
            format_id: None,
            custom_menu: None,
            capabilities: DocumentCapabilities::default(),
            has_window: false,
            has_focused_item: false,
            has_closed_tabs: false,
            pane_count: 0,
            workspace_sidebar_open: false,
            document_sidebar_open: false,
        }
    }
}

/// Collect the dynamic native menu context from the current frontmost `Workbench`; returns the zero-window snapshot when no active workbench window exists.
#[cfg(target_os = "macos")]
pub(super) fn collect_active_native_menu_context(cx: &App) -> ActiveNativeMenuContext {
    let Some(window) = primary_window(cx).and_then(|handle| handle.downcast::<Workbench>()) else {
        return ActiveNativeMenuContext::no_window();
    };
    let Ok(wb) = window.read(cx) else {
        return ActiveNativeMenuContext::no_window();
    };
    let mut ctx = ActiveNativeMenuContext {
        format_id: None,
        custom_menu: None,
        capabilities: DocumentCapabilities::default(),
        has_window: true,
        has_focused_item: false,
        has_closed_tabs: !wb.closed_tabs().is_empty(),
        pane_count: wb.pane_tree().pane_count(),
        workspace_sidebar_open: wb.is_workspace_sidebar_open(),
        document_sidebar_open: wb.is_document_sidebar_open(),
    };
    if let Some(item) = wb.focused_item() {
        let format_id = item.format_id();
        ctx.has_focused_item = true;
        if crate::composition::extensions_wiring::is_format_plugin_enabled(&format_id, cx) {
            ctx.format_id = Some(format_id);
            ctx.custom_menu = item.document_menu_contribution(cx);
        }
        ctx.capabilities = item.capabilities(cx);
    }
    ctx
}

/// Convert the format-specific menu generated by the `gmark-workbench` single source of truth into a native `gpui::Menu`.
///
/// Key constraint: macOS `NSMenu` queries global Action availability through `validateMenuItem:`;
/// if a disabled item keeps a globally registered Action, AppKit re-enables it; therefore disabled items uniformly bind the unregistered `NoAction`
/// and explicitly set `disabled: true`, ensuring the native menu bar grays out accurately and cannot be triggered by mistake.
#[cfg(any(target_os = "macos", test))]
pub(super) fn build_native_format_menu(
    context: &ActiveNativeMenuContext,
    strings: &I18nStrings,
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
) -> Option<Menu> {
    let top_menu = build_format_top_level_menu_with_shortcuts(
        context.format_id.clone(),
        context.custom_menu.as_ref(),
        strings,
        shortcut_overrides,
    )?;
    Some(convert_top_level_menu(top_menu, context.capabilities))
}

#[cfg(any(target_os = "macos", test))]
fn convert_top_level_menu(menu: TopLevelMenu, capabilities: DocumentCapabilities) -> Menu {
    let items = convert_menu_items(menu.items, capabilities);
    Menu {
        name: menu.label,
        disabled: false,
        items,
    }
}

#[cfg(any(target_os = "macos", test))]
fn convert_menu_items(
    items: Vec<MenuBarItem>,
    capabilities: DocumentCapabilities,
) -> Vec<MenuItem> {
    items
        .into_iter()
        .filter_map(|item| convert_menu_item(item, capabilities))
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn convert_menu_item(item: MenuBarItem, capabilities: DocumentCapabilities) -> Option<MenuItem> {
    match item {
        MenuBarItem::Separator => Some(MenuItem::separator()),
        MenuBarItem::Submenu { label, items, .. } => {
            let converted = convert_menu_items(items, capabilities);
            if converted.is_empty() {
                return None;
            }
            let all_disabled = converted.iter().all(|child| match child {
                MenuItem::Separator => true,
                MenuItem::Action { disabled, .. } => *disabled,
                MenuItem::Submenu(sub) => sub.disabled,
                MenuItem::SystemMenu(_) => false,
            });
            Some(MenuItem::submenu(Menu {
                name: label,
                disabled: all_disabled,
                items: converted,
            }))
        }
        MenuBarItem::Action {
            label,
            checked,
            requirement,
            action,
            ..
        } => {
            let enabled = requirement.is_satisfied_by(capabilities);
            let gpui_action: Box<dyn Action> = if enabled {
                palette_action_to_native_action(action)?
            } else {
                Box::new(NoAction)
            };
            Some(MenuItem::Action {
                name: label,
                action: gpui_action,
                os_action: None,
                checked,
                disabled: !enabled,
            })
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn palette_action_to_native_action(action: PaletteAction) -> Option<Box<dyn Action>> {
    match action {
        PaletteAction::Document(command) => Some(document_command_to_native_action(command)),
        PaletteAction::Shell(_) => None,
    }
}

/// Map `DocumentCommand` preferentially to standard GPUI Actions with platform shortcut bindings,
/// letting macOS system menus automatically display the corresponding `Cmd` shortcuts; parameterized and plugin-custom commands go through `DispatchFormatDocumentCommand`.
#[cfg(any(target_os = "macos", test))]
fn document_command_to_native_action(command: DocumentCommand) -> Box<dyn Action> {
    match command {
        DocumentCommand::Find => Box::new(FindInDocument),
        DocumentCommand::Replace => Box::new(ReplaceInDocument),
        DocumentCommand::FindNext => Box::new(FindNext),
        DocumentCommand::FindPrevious => Box::new(FindPrevious),
        DocumentCommand::GoToLine => Box::new(GoToLine),
        DocumentCommand::Save => Box::new(SaveDocument),
        DocumentCommand::SaveAs => Box::new(SaveDocumentAs),
        DocumentCommand::Undo => Box::new(Undo),
        DocumentCommand::Redo => Box::new(Redo),
        DocumentCommand::FormatDocument => Box::new(FormatDocument),
        DocumentCommand::FormatSelection => Box::new(FormatSelection),
        DocumentCommand::CancelFormatting => Box::new(CancelFormatting),
        DocumentCommand::CollapseFold => Box::new(CollapseFold),
        DocumentCommand::ExpandFold => Box::new(ExpandFold),
        DocumentCommand::CollapseAllFolds => Box::new(CollapseAllFolds),
        DocumentCommand::ExpandAllFolds => Box::new(ExpandAllFolds),
        DocumentCommand::ToggleViewMode => Box::new(ToggleViewMode),
        DocumentCommand::ExportHtml => Box::new(ExportHtml),
        DocumentCommand::ExportImage => Box::new(ExportImage),
        DocumentCommand::ExportPdf => Box::new(ExportPdf),
        DocumentCommand::ExportTypst => Box::new(ExportTypst),
        DocumentCommand::ExportSvg => Box::new(ExportSvg),
        DocumentCommand::ExportMarkdown => Box::new(ExportMarkdown),
        DocumentCommand::ExportSelection => Box::new(ExportSelection),
        DocumentCommand::ShowDocumentInfo => Box::new(ShowDocumentInfo),
        DocumentCommand::ShowDocumentOutline => Box::new(ShowDocumentOutline),
        DocumentCommand::ShowStructureView => Box::new(ShowStructureView),
        DocumentCommand::ShowStructuredInspector => Box::new(ShowStructuredInspector),
        DocumentCommand::FocusStructuredFilter => Box::new(FocusStructuredFilter),
        DocumentCommand::FocusStructuredColumns => Box::new(FocusStructuredColumns),
        DocumentCommand::InsertResource => Box::new(InsertResource),
        DocumentCommand::SetViewMode(mode) => Box::new(DispatchFormatDocumentCommand {
            kind: KIND_SET_VIEW_MODE.to_owned(),
            arg: mode,
        }),
        DocumentCommand::NormalizeLineEndings(ending) => Box::new(DispatchFormatDocumentCommand {
            kind: KIND_NORMALIZE_LINE_ENDINGS.to_owned(),
            arg: ending,
        }),
        DocumentCommand::Custom(cmd) if cmd == "markdown:toggle_focus_mode" => {
            Box::new(ToggleFocusMode)
        }
        DocumentCommand::Custom(cmd) if cmd == "markdown:toggle_typewriter_mode" => {
            Box::new(ToggleTypewriterMode)
        }
        DocumentCommand::Custom(cmd) if cmd == "typst.jump_to_preview" => {
            Box::new(JumpToTypstPreview)
        }
        DocumentCommand::Custom(cmd) => Box::new(DispatchFormatDocumentCommand {
            kind: KIND_CUSTOM.to_owned(),
            arg: cmd,
        }),
        // New semantic commands stay inert until their native menu bindings are defined.
        _ => Box::new(NoAction),
    }
}

/// Restore `DispatchFormatDocumentCommand` back into a workbench `DocumentCommand`.
pub(super) fn decode_format_document_command(
    action: &DispatchFormatDocumentCommand,
) -> Option<DocumentCommand> {
    match action.kind.as_str() {
        KIND_SET_VIEW_MODE => Some(DocumentCommand::SetViewMode(action.arg.clone())),
        KIND_NORMALIZE_LINE_ENDINGS => {
            Some(DocumentCommand::NormalizeLineEndings(action.arg.clone()))
        }
        KIND_CUSTOM => Some(DocumentCommand::Custom(action.arg.clone())),
        _ => None,
    }
}

/// Compute the structural fingerprint of the native menu bar for flicker-free dedup syncing on macOS window/tab changes.
#[cfg(target_os = "macos")]
pub(super) fn native_menu_sync_fingerprint(
    language_id: &str,
    cli_installed: bool,
    recent_files: &[PathBuf],
    shortcut_overrides: &BTreeMap<String, Vec<String>>,
    context: &ActiveNativeMenuContext,
    format_menu: Option<&Menu>,
) -> String {
    let mut out = String::with_capacity(320);
    let caps = context.capabilities;
    let _ = write!(
        out,
        "lang={language_id};cli={cli_installed};win={};item={};closed={};panes={};ws={};doc={};caps={}{}{}{}{}{}{}{};fmt={:?};",
        context.has_window,
        context.has_focused_item,
        context.has_closed_tabs,
        context.pane_count,
        context.workspace_sidebar_open,
        context.document_sidebar_open,
        u8::from(caps.saveable),
        u8::from(caps.go_to_line),
        u8::from(caps.supports_formatting),
        u8::from(caps.supports_folding),
        u8::from(caps.supports_view_modes),
        u8::from(caps.can_split_same_document),
        u8::from(caps.has_document_sidebar),
        u8::from(caps.read_only_forced),
        context.format_id.as_ref().map(|id| id.as_str()),
    );
    for path in recent_files {
        let _ = write!(out, "r={};", path.to_string_lossy());
    }
    for (k, v) in shortcut_overrides {
        let _ = write!(out, "k={k}:{};", v.join(","));
    }
    if let Some(menu) = format_menu {
        write_menu_fingerprint(&mut out, menu);
    }
    out
}

#[cfg(target_os = "macos")]
fn write_menu_fingerprint(out: &mut String, menu: &Menu) {
    let _ = write!(out, "M({},d={})[", menu.name, menu.disabled);
    for item in &menu.items {
        match item {
            MenuItem::Separator => out.push_str("|,"),
            MenuItem::SystemMenu(os) => {
                let _ = write!(out, "S({}),", os.name);
            }
            MenuItem::Submenu(sub) => {
                write_menu_fingerprint(out, sub);
                out.push(',');
            }
            MenuItem::Action {
                name,
                checked,
                disabled,
                ..
            } => {
                let _ = write!(out, "A({name},c={checked},d={disabled}),");
            }
        }
    }
    out.push(']');
}

/// Construct a macOS native menu item with capability/window gates and optional checkmark state:
/// when disabled, uniformly rebind to the unregistered `NoAction` and set `disabled: true`, preventing AppKit `validateMenuItem:`
/// from re-enabling it because a global listener is registered.
#[cfg(target_os = "macos")]
pub(super) fn gated_menu_action(
    name: impl Into<SharedString>,
    action: impl Action,
    enabled: bool,
    checked: bool,
) -> MenuItem {
    MenuItem::Action {
        name: name.into(),
        action: if enabled {
            Box::new(action)
        } else {
            Box::new(NoAction)
        },
        os_action: None,
        checked: enabled && checked,
        disabled: !enabled,
    }
}
