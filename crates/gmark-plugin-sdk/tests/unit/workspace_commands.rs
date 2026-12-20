// @author kongweiguang

use super::{
    WORKSPACE_JUMP_HEADING_ANCHOR_COMMAND_PREFIX, build_jump_heading_anchor_command,
    build_jump_line_col_command, build_jump_line_command, parse_jump_heading_anchor_command,
    parse_jump_line_col_command, parse_jump_line_command,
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
    assert_eq!(
        parse_jump_heading_anchor_command(&unicode),
        Some("中文-标题")
    );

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
    assert_eq!(
        parse_jump_heading_anchor_command(&DocumentCommand::Find),
        None
    );
}

#[test]
fn jump_line_command_preserves_legacy_wire_format() {
    let command = build_jump_line_command(42);
    assert_eq!(
        command,
        DocumentCommand::Custom("workspace:jump_line:42".to_owned())
    );
    assert_eq!(parse_jump_line_command(&command), Some(42));
    assert_eq!(parse_jump_line_col_command(&command), Some((42, 0)));
}

#[test]
fn jump_line_col_command_roundtrips_and_legacy_parser_ignores_column() {
    for (line, col) in [(7, 3), (9, 0), (usize::MAX, usize::MAX)] {
        let command = build_jump_line_col_command(line, col);
        assert_eq!(
            command,
            DocumentCommand::Custom(format!("workspace:jump_line:{line}:{col}"))
        );
        assert_eq!(parse_jump_line_col_command(&command), Some((line, col)));
        assert_eq!(parse_jump_line_command(&command), Some(line));
    }
}

#[test]
fn jump_line_codecs_reject_malformed_and_unrelated_commands() {
    let invalid = [
        "workspace:jump_line:",
        "workspace:jump_line:abc",
        "workspace:jump_line:1:",
        "workspace:jump_line:1:abc",
        "workspace:jump_line:1::2",
        "workspace:jump_line:1:2:3",
        "workspace:jump_line:-1",
        "workspace:jump_line:999999999999999999999999999999999",
    ];
    for raw in invalid {
        let command = DocumentCommand::Custom(raw.to_owned());
        assert_eq!(parse_jump_line_col_command(&command), None, "{raw}");
        assert_eq!(parse_jump_line_command(&command), None, "{raw}");
    }

    assert_eq!(parse_jump_line_col_command(&DocumentCommand::Find), None);
    assert_eq!(parse_jump_line_command(&DocumentCommand::Find), None);
}
