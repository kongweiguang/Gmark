// @author kongweiguang

//! 既有 `[[` 工作区链接补全的兼容回归测试。
//!
//! 标准链接补全只能在独立模型中扩展，不得改变旧触发、排名、相对路径和命令解析契约。

use std::path::{Path, PathBuf};

use gmark_plugin_sdk::{DocumentCommand, OverlayRequest};
use gpui::EntityId;

use super::{
    LINK_COMPLETE_COMMAND_PREFIX, MarkdownLinkTrigger, StandardLinkCandidate,
    StandardLinkCandidateKind, StandardLinkCompletionKind, StandardLinkCompletionSession,
    WorkspaceLinkCandidate, WorkspaceLinkCompletionState, detect_markdown_link_trigger,
    detect_standard_link_trigger, detect_workspace_link_trigger, format_completed_markdown_link,
    parse_link_complete_command, rank_workspace_link_candidates, relative_markdown_path,
    workspace_link_block_kind,
};

/// 旧 `[[query` 触发、转义与行内代码排除行为保持原样。
#[test]
fn wiki_trigger_contract_is_unchanged() {
    let text = "see [[gui";
    assert_eq!(
        detect_workspace_link_trigger(text, text.len()),
        Some((4..text.len(), "gui".to_owned()))
    );
    assert_eq!(
        detect_workspace_link_trigger("[[", 2),
        Some((0..2, String::new()))
    );
    let text = "first [[a";
    assert_eq!(
        detect_workspace_link_trigger(text, text.len()),
        Some((6..text.len(), "a".to_owned()))
    );
    assert_eq!(detect_workspace_link_trigger("[[a]", 4), None);
    assert_eq!(detect_workspace_link_trigger("[[a[", 4), None);
    assert_eq!(detect_workspace_link_trigger("[[a\n", 4), None);
    let escaped = "\\[[a";
    assert_eq!(detect_workspace_link_trigger(escaped, escaped.len()), None);
    let double_escaped = "\\\\[[a";
    assert_eq!(
        detect_workspace_link_trigger(double_escaped, double_escaped.len()).map(|(range, _)| range),
        Some(2..double_escaped.len())
    );
    assert_eq!(detect_workspace_link_trigger("`[[a", 4), None);
    assert_eq!(detect_workspace_link_trigger("[[a", 99), None);
    assert_eq!(detect_workspace_link_trigger("[[文", 4), None);
}

/// 旧 Wiki 候选排名、排除当前文件、工作区外过滤、重名消歧与截断前缀保持不变。
#[test]
fn wiki_ranking_and_disambiguation_are_unchanged() {
    let root = Path::new("/workspace");
    let current = root.join("index.md");
    let paths = vec![
        current.clone(),
        root.join("docs").join("Guide.md"),
        root.join("other").join("Guide.md"),
        root.join("guide-extra.md"),
        root.join("zzz.md"),
        PathBuf::from("/outside/guide.md"),
    ];
    let ranked = rank_workspace_link_candidates(root, paths, &current, "gui");
    assert!(ranked.iter().all(|candidate| candidate.path != current));
    assert!(
        ranked
            .iter()
            .all(|candidate| candidate.relative_workspace_path != "../outside/guide.md")
    );
    let guides: Vec<_> = ranked
        .iter()
        .filter(|candidate| candidate.title == "Guide")
        .collect();
    assert_eq!(guides.len(), 2);
    assert!(guides.iter().all(|candidate| candidate.disambiguate));
    assert_eq!(guides[0].relative_workspace_path, "docs/Guide.md");
    assert_eq!(guides[1].relative_workspace_path, "other/Guide.md");
    assert!(
        ranked
            .iter()
            .any(|candidate| candidate.title == "guide-extra")
    );
    assert!(
        rank_workspace_link_candidates(root, vec![root.join("a.md")], &current, "zzzz").is_empty()
    );
}

/// 旧 Wiki 完整链接格式、相对路径与命令索引解析保持兼容。
#[test]
fn wiki_link_format_relative_path_and_command_parsing_are_unchanged() {
    let current = Path::new("/workspace/sub/index.md");
    let target = Path::new("/workspace/my guide (1).md");
    assert_eq!(
        relative_markdown_path(Path::new("/workspace/sub"), target).as_deref(),
        Some("../my guide (1).md")
    );
    assert_eq!(
        relative_markdown_path(Path::new("relative/root"), Path::new("/absolute/a.md")),
        None
    );

    let candidate = super::WorkspaceLinkCandidate {
        title: "A[B]C".to_owned(),
        path: target.to_path_buf(),
        relative_workspace_path: "my guide (1).md".to_owned(),
        disambiguate: false,
    };
    assert_eq!(
        format_completed_markdown_link(current, &candidate).as_deref(),
        Some("[A\\[B\\]C](<../my guide (1).md>)")
    );

    assert_eq!(
        parse_link_complete_command(&DocumentCommand::Custom(format!(
            "{LINK_COMPLETE_COMMAND_PREFIX}7"
        ))),
        Some(7)
    );
    assert_eq!(
        parse_link_complete_command(&DocumentCommand::Custom(
            "markdown:link_complete:x".to_owned()
        )),
        None
    );
    assert_eq!(
        parse_link_complete_command(&DocumentCommand::Custom(
            "markdown:link_complete:".to_owned()
        )),
        None
    );
    assert_eq!(parse_link_complete_command(&DocumentCommand::Save), None);

    assert!(workspace_link_block_kind(
        &crate::blocks::BlockKind::Paragraph
    ));
    assert!(workspace_link_block_kind(
        &crate::blocks::BlockKind::Heading { level: 1 }
    ));
    assert!(!workspace_link_block_kind(
        &crate::blocks::BlockKind::CodeBlock { language: None }
    ));
}

/// 标准补全状态复用唯一 OverlayStack 请求通道，但展示标准结果标签与类别标题。
#[test]
fn standard_completion_overlay_uses_standard_labels_and_commands() {
    let text = "[指南](gu";
    let trigger = detect_standard_link_trigger(text, text.len()).expect("standard trigger");
    let candidate = StandardLinkCandidate {
        kind: StandardLinkCandidateKind::File,
        title: "guide".to_owned(),
        detail: Some("sub/guide.md".to_owned()),
        disambiguate: true,
        path: Some(PathBuf::from("/workspace/sub/guide.md")),
        relative_workspace_path: Some("sub/guide.md".to_owned()),
        anchor: None,
        heading_level: None,
        insert_text: "./sub/guide.md".to_owned(),
        destination: "./sub/guide.md".to_owned(),
    };
    let state = WorkspaceLinkCompletionState {
        block_id: EntityId::from(1),
        base_revision: 4,
        trigger_range: trigger.syntax_range.clone(),
        selected: 0,
        candidates: vec![WorkspaceLinkCandidate {
            title: candidate.title.clone(),
            path: candidate.path.clone().unwrap_or_default(),
            relative_workspace_path: "sub/guide.md".to_owned(),
            disambiguate: true,
        }],
        standard: Some(StandardLinkCompletionSession {
            trigger,
            candidates: vec![candidate],
            index_generation: 9,
            document_id: None,
            document_identity: None,
            current_file: PathBuf::from("/workspace/index.md"),
            caret: text.len(),
            target_document: None,
        }),
    };
    let request = state.to_localized_overlay_request(12.0, 34.0, false);
    match request {
        OverlayRequest::OpenContextMenu {
            title,
            anchor_x,
            anchor_y,
            items,
        } => {
            assert_eq!(
                title.as_ref().map(gpui::SharedString::as_ref),
                Some("File Links")
            );
            assert_eq!(anchor_x, 12.0);
            assert_eq!(anchor_y, 34.0);
            assert_eq!(items.len(), 1);
            assert_eq!(
                gpui::SharedString::as_ref(&items[0].label),
                "▸ guide (sub/guide.md)"
            );
            assert_eq!(
                items[0].command,
                Some(DocumentCommand::Custom(
                    "markdown:link_complete:0".to_owned()
                ))
            );
        }
        other => panic!("expected context menu request, got {other:?}"),
    }
    assert_eq!(
        WorkspaceLinkCompletionState::standard_overlay_title(
            &StandardLinkCompletionKind::WorkspaceFile,
            false,
            false
        ),
        "File Links"
    );
}

/// 新的统一触发入口继续优先返回 Wiki 形态，不改变旧 `[[` 语义。
#[test]
fn unified_trigger_prefers_existing_wiki_behaviour() {
    let text = "[[gui";
    let detected = detect_markdown_link_trigger(text, text.len()).expect("wiki trigger");
    assert_eq!(
        detected,
        MarkdownLinkTrigger::WorkspaceWiki {
            range: 0..text.len(),
            query: "gui".to_owned(),
        }
    );
    let text = "[文字](gu";
    let detected = detect_markdown_link_trigger(text, text.len()).expect("standard trigger");
    assert!(matches!(detected, MarkdownLinkTrigger::Standard(_)));
}
