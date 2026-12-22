// @author kongweiguang

//! Code-reading command palette descriptors and resolved shortcut hints.

use std::collections::BTreeMap;

use gmark_ui::{
    actions::{
        CodeReadingShortcutCommand, format_shortcut_for_display,
        resolved_code_reading_shortcut_keys,
    },
    i18n::I18nStrings,
};

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, PaletteCommandDescriptor, ShellChromeAction,
};
use crate::contracts::DocumentCommand;
use crate::i18n::is_chinese_strings;

/// Builds the eight Wave 2B commands without growing the legacy palette catalog module.
#[must_use]
pub(super) fn code_reading_command_descriptors(
    strings: &I18nStrings,
    overrides: &BTreeMap<String, Vec<String>>,
) -> Vec<PaletteCommandDescriptor> {
    let zh = is_chinese_strings(strings);
    let pick =
        |zh_text: &str, en_text: &str| -> String { if zh { zh_text } else { en_text }.to_owned() };
    let key = |command| {
        resolved_code_reading_shortcut_keys(overrides, command)
            .first()
            .map(|raw| format_shortcut_for_display(raw))
    };
    vec![
        descriptor(
            (
                "doc.toggle_read_only",
                pick("切换只读", "Toggle Read Only"),
                pick(
                    "切换当前源码窗格的只读/可编辑状态",
                    "Toggle read-only/editable in the focused source pane",
                ),
                "read only editable lock 只读 可编辑 锁定",
                key(CodeReadingShortcutCommand::ToggleReadOnly),
                "icon/ui/code.svg",
            ),
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Document(DocumentCommand::ToggleReadOnly),
        ),
        descriptor(
            (
                "doc.toggle_soft_wrap",
                pick("切换自动折行", "Toggle Soft Wrap"),
                pick(
                    "切换当前源码窗格的自动折行",
                    "Toggle soft wrap in the focused source pane",
                ),
                "soft wrap fold 折行 自动换行",
                key(CodeReadingShortcutCommand::ToggleSoftWrap),
                "icon/ui/type.svg",
            ),
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Document(DocumentCommand::ToggleSoftWrap),
        ),
        descriptor(
            (
                "doc.change_language",
                pick("选择源码语言", "Change Language"),
                pick(
                    "为当前源码窗格选择语法语言",
                    "Choose the syntax language for the focused source pane",
                ),
                "language syntax 语言 语法",
                key(CodeReadingShortcutCommand::ChangeLanguage),
                "icon/ui/code.svg",
            ),
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Shell(ShellChromeAction::OpenLanguagePicker),
        ),
        descriptor(
            (
                "doc.go_to_symbol",
                pick("转到符号", "Go to Symbol"),
                pick(
                    "按名称过滤当前文档大纲符号",
                    "Filter outline symbols in the current document",
                ),
                "symbol outline go 到 符号 大纲",
                key(CodeReadingShortcutCommand::GoToSymbol),
                "icon/ui/search.svg",
            ),
            CommandCapabilityRequirement::Outline,
            PaletteAction::Shell(ShellChromeAction::OpenSymbolPicker),
        ),
        descriptor(
            (
                "doc.go_to_definition",
                pick("转到定义", "Go to Definition"),
                pick(
                    "跨工作区文件查找符号定义",
                    "Find a symbol definition across workspace files",
                ),
                "definition f12 go 定义 跳转",
                key(CodeReadingShortcutCommand::GoToDefinition),
                "icon/ui/search.svg",
            ),
            CommandCapabilityRequirement::Searchable,
            PaletteAction::Document(DocumentCommand::GoToDefinition),
        ),
        descriptor(
            (
                "doc.find_usages",
                pick("查找全部用法", "Find Usages"),
                pick(
                    "跨工作区文件查找符号用法",
                    "Find symbol usages across workspace files",
                ),
                "usages references shift f12 用法 引用 查找",
                key(CodeReadingShortcutCommand::FindUsages),
                "icon/ui/search.svg",
            ),
            CommandCapabilityRequirement::Searchable,
            PaletteAction::Document(DocumentCommand::FindUsages),
        ),
        descriptor(
            (
                "doc.navigate_back",
                pick("向后导航", "Navigate Back"),
                pick(
                    "返回上一个光标或文件位置",
                    "Return to the previous cursor or file location",
                ),
                "back history alt left 后退 历史",
                key(CodeReadingShortcutCommand::NavigateBack),
                "icon/ui/arrow-left.svg",
            ),
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Document(DocumentCommand::NavigateBack),
        ),
        descriptor(
            (
                "doc.navigate_forward",
                pick("向前导航", "Navigate Forward"),
                pick(
                    "前往下一个光标或文件位置",
                    "Go to the next cursor or file location",
                ),
                "forward history alt right 前进 历史",
                key(CodeReadingShortcutCommand::NavigateForward),
                "icon/ui/arrow-right.svg",
            ),
            CommandCapabilityRequirement::GoToLine,
            PaletteAction::Document(DocumentCommand::NavigateForward),
        ),
    ]
}

type CommandMetadata = (
    &'static str,
    String,
    String,
    &'static str,
    Option<String>,
    &'static str,
);

fn descriptor(
    metadata: CommandMetadata,
    requirement: CommandCapabilityRequirement,
    action: PaletteAction,
) -> PaletteCommandDescriptor {
    let (id, label, description, keywords, shortcut, icon) = metadata;
    PaletteCommandDescriptor {
        id: id.into(),
        label: label.into(),
        description: description.into(),
        keywords: keywords.into(),
        shortcut: shortcut.map(Into::into),
        icon,
        requirement,
        action,
        danger: false,
        plugin_id: None,
        format_ids: Vec::new(),
    }
}
