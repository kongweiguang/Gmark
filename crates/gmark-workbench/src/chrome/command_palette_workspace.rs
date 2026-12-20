// @author kongweiguang

//! Workspace-level command palette descriptors kept out of the large default catalog builder.

use gmark_ui::i18n::I18nStrings;

use crate::chrome::command_palette_catalog::{
    CommandCapabilityRequirement, PaletteAction, PaletteCommandDescriptor,
    TOGGLE_WORKSPACE_GITIGNORE_COMMAND,
};
use crate::contracts::DocumentCommand;
use crate::i18n::is_chinese_strings;

/// Builds the localized file-tree `.gitignore` toggle without adding a persistent toolbar.
///
/// Execution stays on the existing custom `DocumentCommand` route so `Workbench` can delegate to
/// the installed workspace slot without expanding the public `ShellChromeAction` contract.
#[must_use]
pub(super) fn workspace_gitignore_command_descriptor(
    strings: &I18nStrings,
) -> PaletteCommandDescriptor {
    let chinese = is_chinese_strings(strings);
    PaletteCommandDescriptor {
        id: "workspace.toggle_gitignore".into(),
        label: if chinese {
            "切换文件树 .gitignore 过滤"
        } else {
            "Toggle .gitignore in File Tree"
        }
        .into(),
        description: if chinese {
            "显示或隐藏文件树中被 .gitignore 忽略的文件"
        } else {
            "Show or hide files ignored by .gitignore in the file tree"
        }
        .into(),
        keywords: "gitignore file tree filter ignore 文件树 过滤 忽略".into(),
        shortcut: None,
        icon: "icon/ui/files.svg",
        requirement: CommandCapabilityRequirement::Always,
        action: PaletteAction::Document(DocumentCommand::Custom(
            TOGGLE_WORKSPACE_GITIGNORE_COMMAND.to_owned(),
        )),
        danger: false,
    }
}
