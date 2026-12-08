// @author kongweiguang

//! 壳层与所有文档插件共享的工作区命令编解码器。
//!
//! 统一封装路径重命名/移动通知、路径删除通知、源码行跳转与大纲条目跳转命令，
//! 让 `gmark-workbench` 与 `gmark-plugin-*` 零重复、零反向依赖地共享同一命令协议。

use std::path::{Path, PathBuf};

use gpui::SharedString;

use crate::types::{DocumentCommand, OutlineEntryContribution};

/// 通知已打开文档其绑定路径发生重命名/移动的命令前缀。
pub const PATH_RENAMED_COMMAND_PREFIX: &str = "workspace:path_renamed:";
/// 通知已打开文档其绑定文件已被删除的命令前缀。
pub const PATH_DELETED_COMMAND_PREFIX: &str = "workspace:path_deleted:";
/// 搜索命中跳转目标行的命令前缀（1-based 行号）。
pub const WORKSPACE_JUMP_LINE_COMMAND_PREFIX: &str = "workspace:jump_line:";
/// 跨文档或文档内跳转标题锚点的命令前缀（承载于 `DocumentCommand::Custom`）。
pub const WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX: &str = "workspace:jump_heading_anchor:";
/// 派发给焦点窗格的大纲跳转命令前缀（承载于 `DocumentCommand::Custom`）。
pub const OUTLINE_JUMP_COMMAND_PREFIX: &str = "outline:jump:";

/// 解析后的大纲跳转目标载荷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineJumpTarget {
    pub entry_id: SharedString,
    pub source_line: usize,
}

/// 构造路径重命名/移动后的文档通知命令（供插件同步内部绑定路径与标题）。
#[must_use]
pub fn build_path_renamed_command(old_path: &Path, new_path: &Path) -> DocumentCommand {
    let payload = serde_json::json!({
        "from": old_path.to_string_lossy(),
        "to": new_path.to_string_lossy(),
    });
    DocumentCommand::Custom(format!("{PATH_RENAMED_COMMAND_PREFIX}{payload}"))
}

/// 解析路径重命名/移动通知命令，返回 `(old_path, new_path)`。
#[must_use]
pub fn parse_path_renamed_command(command: &DocumentCommand) -> Option<(PathBuf, PathBuf)> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    let json = raw.strip_prefix(PATH_RENAMED_COMMAND_PREFIX)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let from = value.get("from")?.as_str()?;
    let to = value.get("to")?.as_str()?;
    Some((PathBuf::from(from), PathBuf::from(to)))
}

/// 构造文件删除后的文档通知命令（用于脏文档或被 `DetachGuard` 阻塞未能立即关闭的标签）。
#[must_use]
pub fn build_path_deleted_command(deleted_path: &Path) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{PATH_DELETED_COMMAND_PREFIX}{}",
        deleted_path.to_string_lossy()
    ))
}

/// 解析文件删除通知命令，返回被删除的磁盘路径。
#[must_use]
pub fn parse_path_deleted_command(command: &DocumentCommand) -> Option<PathBuf> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    raw.strip_prefix(PATH_DELETED_COMMAND_PREFIX)
        .map(PathBuf::from)
}

/// 构造跳转到指定 1-based 源码行的文档命令。
#[must_use]
pub fn build_jump_line_command(line: usize) -> DocumentCommand {
    DocumentCommand::Custom(format!("{WORKSPACE_JUMP_LINE_COMMAND_PREFIX}{line}"))
}

/// 解析跳转到源码行命令，返回 1-based 行号。
#[must_use]
pub fn parse_jump_line_command(command: &DocumentCommand) -> Option<usize> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    raw.strip_prefix(WORKSPACE_JUMP_LINE_COMMAND_PREFIX)?
        .parse::<usize>()
        .ok()
}

/// 构造跳转到指定标题锚点的文档命令（统一使用 `workspace:jump_heading_anchor:<anchor>` 协议）。
#[must_use]
pub fn build_jump_heading_anchor_command(anchor: &str) -> DocumentCommand {
    let normalized = anchor.trim().trim_start_matches('#');
    DocumentCommand::Custom(format!(
        "{WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX}{normalized}"
    ))
}

/// 解析跳转到指定标题锚点的文档命令，返回非空锚点片段。
#[must_use]
pub fn parse_jump_heading_anchor_command(command: &DocumentCommand) -> Option<&str> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    let anchor = raw
        .strip_prefix(WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX)?
        .trim();
    (!anchor.is_empty()).then_some(anchor)
}

/// 为指定大纲条目构造跳转命令（精准派发给当前焦点 `PaneItemHandle`）。
#[must_use]
pub fn build_outline_jump_command(entry: &OutlineEntryContribution) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{OUTLINE_JUMP_COMMAND_PREFIX}{}:{}",
        entry.source_line, entry.id
    ))
}

/// 从 `DocumentCommand` 解析大纲跳转目标，供各文档插件统一消费。
#[must_use]
pub fn parse_outline_jump_command(command: &DocumentCommand) -> Option<OutlineJumpTarget> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    let rest = raw.strip_prefix(OUTLINE_JUMP_COMMAND_PREFIX)?;
    let (line_str, id_str) = rest.split_once(':')?;
    let source_line = line_str.parse::<usize>().ok()?;
    Some(OutlineJumpTarget {
        entry_id: SharedString::from(id_str.to_owned()),
        source_line,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX, build_jump_heading_anchor_command,
        parse_jump_heading_anchor_command,
    };
    use crate::types::DocumentCommand;

    #[test]
    fn jump_heading_anchor_command_roundtrips_unicode_and_percent_encoded_anchors() {
        let ascii = build_jump_heading_anchor_command("getting-started-1");
        assert_eq!(
            ascii,
            DocumentCommand::Custom(format!(
                "{WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX}getting-started-1"
            ))
        );
        assert_eq!(
            parse_jump_heading_anchor_command(&ascii),
            Some("getting-started-1")
        );

        let unicode = build_jump_heading_anchor_command("#中文-标题");
        assert_eq!(parse_jump_heading_anchor_command(&unicode), Some("中文-标题"));

        let encoded = build_jump_heading_anchor_command("%E4%B8%AD%E6%96%87");
        assert_eq!(
            parse_jump_heading_anchor_command(&encoded),
            Some("%E4%B8%AD%E6%96%87")
        );
    }

    #[test]
    fn jump_heading_anchor_command_rejects_empty_and_unrelated_commands() {
        let empty = build_jump_heading_anchor_command("  #  ");
        assert_eq!(parse_jump_heading_anchor_command(&empty), None);
        assert_eq!(
            parse_jump_heading_anchor_command(&DocumentCommand::Custom(
                "workspace:jump_line:42".to_owned()
            )),
            None
        );
        assert_eq!(parse_jump_heading_anchor_command(&DocumentCommand::Find), None);
    }
}
