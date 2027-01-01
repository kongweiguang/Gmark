// @author kongweiguang

//! Code-reading command palette descriptors and resolved shortcut hints.

use std::collections::BTreeMap;

use gmark_ui::{
    actions::{
        CodeReadingShortcutCommand as SC, format_shortcut_for_display,
        resolved_code_reading_shortcut_keys,
    },
    i18n::I18nStrings,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement as Req, PaletteAction, PaletteCommandDescriptor,
    ShellChromeAction as Shell,
};
use crate::contracts::DocumentCommand as Cmd;
use crate::i18n::is_chinese_strings;

macro_rules! code_cmds {
    ($(($id:expr, $lbl:expr, $desc:expr, $kw:expr, $key:expr, $icon:expr, $req:expr, $act:expr)),* $(,)?) => {
        vec![$(PaletteCommandDescriptor { id: $id.into(), label: $lbl.into(), description: $desc.into(), keywords: $kw.into(), shortcut: $key.map(Into::into), icon: $icon, requirement: $req, action: $act, danger: false, plugin_id: None, format_ids: Vec::new() }),*]
    };
}

/// Builds the eight Wave 2B commands without growing the legacy palette catalog module.
#[must_use]
pub(super) fn code_reading_command_descriptors(
    strings: &I18nStrings,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Vec<PaletteCommandDescriptor> {
    let zh = is_chinese_strings(strings);
    let pick = |z: &str, e: &str| if zh { z } else { e }.to_owned();
    let k = |cmd| {
        resolved_code_reading_shortcut_keys(overrides, cmd)
            .first()
            .map(|raw| format_shortcut_for_display(raw))
    };
    code_cmds![
        (
            "doc.toggle_read_only",
            pick("切换只读", "Toggle Read Only"),
            pick(
                "切换当前源码窗格的只读/可编辑状态",
                "Toggle read-only/editable in the focused source pane"
            ),
            "read only editable lock 只读 可编辑 锁定",
            k(SC::ToggleReadOnly),
            "icon/ui/code.svg",
            Req::GoToLine,
            PaletteAction::Document(Cmd::ToggleReadOnly)
        ),
        (
            "doc.toggle_soft_wrap",
            pick("切换自动折行", "Toggle Soft Wrap"),
            pick(
                "切换当前源码窗格的自动折行",
                "Toggle soft wrap in the focused source pane"
            ),
            "soft wrap fold 折行 自动换行",
            k(SC::ToggleSoftWrap),
            "icon/ui/type.svg",
            Req::GoToLine,
            PaletteAction::Document(Cmd::ToggleSoftWrap)
        ),
        (
            "doc.change_language",
            pick("选择源码语言", "Change Language"),
            pick(
                "为当前源码窗格选择语法语言",
                "Choose the syntax language for the focused source pane"
            ),
            "language syntax 语言 语法",
            k(SC::ChangeLanguage),
            "icon/ui/code.svg",
            Req::GoToLine,
            PaletteAction::Shell(Shell::OpenLanguagePicker)
        ),
        (
            "doc.go_to_symbol",
            pick("转到符号", "Go to Symbol"),
            pick(
                "按名称过滤当前文档大纲符号",
                "Filter outline symbols in the current document"
            ),
            "symbol outline go 到 符号 大纲",
            k(SC::GoToSymbol),
            "icon/ui/search.svg",
            Req::Outline,
            PaletteAction::Shell(Shell::OpenSymbolPicker)
        ),
        (
            "doc.go_to_definition",
            pick("转到定义", "Go to Definition"),
            pick(
                "跨工作区文件查找符号定义",
                "Find a symbol definition across workspace files"
            ),
            "definition f12 go 定义 跳转",
            k(SC::GoToDefinition),
            "icon/ui/search.svg",
            Req::Searchable,
            PaletteAction::Document(Cmd::GoToDefinition)
        ),
        (
            "doc.find_usages",
            pick("查找全部用法", "Find Usages"),
            pick(
                "跨工作区文件查找符号用法",
                "Find symbol usages across workspace files"
            ),
            "usages references shift f12 用法 引用 查找",
            k(SC::FindUsages),
            "icon/ui/search.svg",
            Req::Searchable,
            PaletteAction::Document(Cmd::FindUsages)
        ),
        (
            "doc.navigate_back",
            pick("向后导航", "Navigate Back"),
            pick(
                "返回上一个光标或文件位置",
                "Return to the previous cursor or file location"
            ),
            "back history alt left 后退 历史",
            k(SC::NavigateBack),
            "icon/ui/arrow-left.svg",
            Req::GoToLine,
            PaletteAction::Document(Cmd::NavigateBack)
        ),
        (
            "doc.navigate_forward",
            pick("向前导航", "Navigate Forward"),
            pick(
                "前往下一个光标或文件位置",
                "Go to the next cursor or file location"
            ),
            "forward history alt right 前进 历史",
            k(SC::NavigateForward),
            "icon/ui/arrow-right.svg",
            Req::GoToLine,
            PaletteAction::Document(Cmd::NavigateForward)
        ),
    ]
}
