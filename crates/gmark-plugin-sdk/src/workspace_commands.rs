// @author kongweiguang

//! Workspace command codec shared by the shell and all document plugins.
//!
//! Uniformly encapsulates path rename/move notifications, path deletion notifications, source line jumps, and outline entry jump commands,
//! letting `gmark-workbench` and `gmark-plugin-*` share the same command protocol with zero duplication and zero reverse dependencies.

use std::path::{Path, PathBuf};

use gpui::SharedString;

use crate::types::{DocumentCommand, OutlineEntryContribution};

/// Command prefix notifying an open document that its bound path has been renamed/moved.
pub const PATH_RENAMED_COMMAND_PREFIX: &str = "workspace:path_renamed:";
/// Command prefix notifying an open document that its bound file has been deleted.
pub const PATH_DELETED_COMMAND_PREFIX: &str = "workspace:path_deleted:";
/// Command prefix for jumping to a search hit's target line (1-based line number).
pub const WORKSPACE_JUMP_LINE_COMMAND_PREFIX: &str = "workspace:jump_line:";
/// Command prefix for jumping to a heading anchor across or within documents (carried in `DocumentCommand::Custom`).
pub const WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX: &str = "workspace:jump_heading_anchor:";
/// Command prefix for outline jumps dispatched to the focused pane (carried in `DocumentCommand::Custom`).
pub const OUTLINE_JUMP_COMMAND_PREFIX: &str = "outline:jump:";

/// Parsed outline jump target payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineJumpTarget {
    pub entry_id: SharedString,
    pub source_line: usize,
}

/// Construct a document notification command after a path rename/move (for plugins to synchronize internal bound paths and titles).
#[must_use]
pub fn build_path_renamed_command(old_path: &Path, new_path: &Path) -> DocumentCommand {
    let payload = serde_json::json!({
        "from": old_path.to_string_lossy(),
        "to": new_path.to_string_lossy(),
    });
    DocumentCommand::Custom(format!("{PATH_RENAMED_COMMAND_PREFIX}{payload}"))
}

/// Parse a path rename/move notification command, returning `(old_path, new_path)`.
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

/// Construct a document notification command after file deletion (for dirty documents or tabs that could not close immediately due to `DetachGuard` blocking).
#[must_use]
pub fn build_path_deleted_command(deleted_path: &Path) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{PATH_DELETED_COMMAND_PREFIX}{}",
        deleted_path.to_string_lossy()
    ))
}

/// Parse a file deletion notification command, returning the deleted disk path.
#[must_use]
pub fn parse_path_deleted_command(command: &DocumentCommand) -> Option<PathBuf> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    raw.strip_prefix(PATH_DELETED_COMMAND_PREFIX)
        .map(PathBuf::from)
}

/// Construct a legacy jump command containing only a 1-based line number, keeping the existing line format for compatibility with old plugins.
#[must_use]
pub fn build_jump_line_command(line: usize) -> DocumentCommand {
    DocumentCommand::Custom(format!("{WORKSPACE_JUMP_LINE_COMMAND_PREFIX}{line}"))
}

/// Parse a jump command ignoring the optional column number, ensuring old callers can consume the new `line:col` form.
#[must_use]
pub fn parse_jump_line_command(command: &DocumentCommand) -> Option<usize> {
    parse_jump_line_col_command(command).map(|(line, _column)| line)
}

/// Construct an explicit 1-based line-and-column jump command; the field is kept even when the column is 0, avoiding protocol ambiguity.
#[must_use]
pub fn build_jump_line_col_command(line: usize, col: usize) -> DocumentCommand {
    DocumentCommand::Custom(format!("{WORKSPACE_JUMP_LINE_COMMAND_PREFIX}{line}:{col}"))
}

/// Parse legacy line commands or new line-and-column commands; accepts only one or two numeric fields, refusing to silently ignore extra content.
#[must_use]
pub fn parse_jump_line_col_command(command: &DocumentCommand) -> Option<(usize, usize)> {
    let DocumentCommand::Custom(raw) = command else {
        return None;
    };
    let rest = raw.strip_prefix(WORKSPACE_JUMP_LINE_COMMAND_PREFIX)?;
    let mut parts = rest.split(':');
    let line = parts.next()?.parse::<usize>().ok()?;
    let col = match (parts.next(), parts.next()) {
        (None, None) => 0,
        (Some(raw_col), None) => raw_col.parse::<usize>().ok()?,
        _ => return None,
    };
    Some((line, col))
}

/// Construct a document command jumping to the given heading anchor (uniformly using the `workspace:jump_heading_anchor:<anchor>` protocol).
#[must_use]
pub fn build_jump_heading_anchor_command(anchor: &str) -> DocumentCommand {
    let normalized = anchor.trim().trim_start_matches('#');
    DocumentCommand::Custom(format!(
        "{WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX}{normalized}"
    ))
}

/// Parse a document command jumping to the given heading anchor, returning the non-empty anchor fragment.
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

/// Construct a jump command for the given outline entry (precisely dispatched to the currently focused `PaneItemHandle`).
#[must_use]
pub fn build_outline_jump_command(entry: &OutlineEntryContribution) -> DocumentCommand {
    DocumentCommand::Custom(format!(
        "{OUTLINE_JUMP_COMMAND_PREFIX}{}:{}",
        entry.source_line, entry.id
    ))
}

/// Parse an outline jump target from a `DocumentCommand`, for uniform consumption by document plugins.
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
#[path = "../tests/unit/workspace_commands.rs"]
mod tests;
