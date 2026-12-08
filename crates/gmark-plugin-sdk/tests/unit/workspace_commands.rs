// @author kongweiguang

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
