// @author kongweiguang

//! 动态格式专属原生菜单桥接层。
//!
//! 严格复用 `gmark_workbench::chrome::build_format_top_level_menu_with_shortcuts` 单一事实源，
//! 将当前焦点文档（Markdown / Typst / PDF / JSON / JSONL / CSV / TSV / SVG / Image / Text
//! 或任意插件 `DocumentMenuContribution`）的声明式菜单树直接投影为 macOS 系统顶栏原生 `Menu`，
//! 并通过指纹比对抑制无变化重装，避免闪烁与多余 `NSMenu` 分配。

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

use crate::ui::actions::DispatchFormatDocumentCommand;
#[cfg(any(target_os = "macos", test))]
use crate::ui::actions::JumpToTypstPreview;

/// 驱动原生系统菜单动态态（格式菜单、能力门禁、零窗口门禁与侧栏勾选态）的最小只读快照。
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
    /// 默认结构化菜单快照：保留可编辑、可保存、多分屏、有已关闭标签的基线能力，
    /// 供无窗口上下文的静态菜单结构单测与非 macOS 构建路径使用；
    /// 运行期无活跃窗口时请使用 [`Self::no_window`]。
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
    /// macOS Dock 常驻零窗口态快照：仅保留新建/打开/偏好/退出等全局命令，窗口与文档命令一律置灰。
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

/// 从当前最前端 `Workbench` 采集动态原生菜单上下文；无活跃工作台窗口时返回零窗口快照。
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

/// 将 `gmark-workbench` 单一事实源生成的格式专属菜单转换为原生 `gpui::Menu`。
///
/// 关键约束：macOS `NSMenu` 会通过 `validateMenuItem:` 查询全局 Action 可用性，
/// 若对禁用项保留已全局注册的 Action 会被 AppKit 重新启用；因此禁用项统一绑定未注册的 `NoAction`
/// 并显式设置 `disabled: true`，确保原生菜单栏准确置灰且不可误触。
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

/// 将 `DocumentCommand` 优先映射为带平台快捷键绑定的标准 GPUI Action，
/// 让 macOS 系统菜单自动展示对应 `⌘` 快捷键；其余参数化与插件自定义命令走 `DispatchFormatDocumentCommand`。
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

/// 将 `DispatchFormatDocumentCommand` 还原为工作台 `DocumentCommand`。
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

/// 计算原生顶栏菜单的结构指纹，用于 macOS 窗口/标签变化时的无闪烁去重同步。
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

/// 构造带能力/窗口门禁与可选勾选态的 macOS 原生菜单项：
/// 禁用时统一改绑未注册的 `NoAction` 并设置 `disabled: true`，避免 AppKit `validateMenuItem:`
/// 因全局监听器已注册而将其重新启用。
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
