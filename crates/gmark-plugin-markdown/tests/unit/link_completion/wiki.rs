// @author kongweiguang

//! Compatibility regression tests for the existing `[[` workspace link completion.
//!
//! Standard link completion may only extend the standalone model and must not change the legacy trigger, ranking, relative-path, or command-parsing contracts.

use std::path::{Path, PathBuf};

use gmark_markdown::percent_decode_link_component;
use gmark_plugin_sdk::{DocumentCommand, OverlayRequest};
use gpui::EntityId;

use crate::markdown::inline::InlineTextTree;

use super::{
    LINK_COMPLETE_COMMAND_PREFIX, MarkdownLinkTrigger, StandardLinkCandidate,
    StandardLinkCandidateKind, StandardLinkCompletionKind, StandardLinkCompletionSession,
    WorkspaceLinkCandidate, WorkspaceLinkCompletionState, detect_markdown_link_trigger,
    detect_standard_link_trigger, detect_workspace_link_trigger, format_completed_markdown_link,
    parse_link_complete_command, parse_link_destination, rank_workspace_link_candidates,
    relative_markdown_path, split_normalized_link_target, workspace_link_block_kind,
};

/// The legacy `[[query` trigger, escaping, and inline-code exclusion behavior stays unchanged.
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

/// Legacy Wiki candidate ranking, current-file exclusion, outside-workspace filtering, duplicate disambiguation, and prefix truncation stay unchanged.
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

/// The legacy Wiki full-link format, relative paths, and command-index parsing stay compatible.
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
        Some("[A\\[B\\]C](../my%20guide%20%281%29.md)")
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

/// Wiki completion links encode exactly once over CJK, parentheses, spaces, `#`, `%`, and literal `%23` file names,
/// and can be restored to the original target file through the real inline parser and navigation normalization splitting.
#[test]
fn wiki_link_path_escaping_roundtrips_special_names_without_double_escaping() {
    let current = Path::new("/workspace/sub/index.md");
    let cases = [
        (
            "/workspace/中文 指南.md",
            "中文 指南",
            "[中文 指南](../中文%20指南.md)",
            "../中文%20指南.md",
            "../中文 指南.md",
        ),
        (
            "/workspace/notes (draft).md",
            "notes (draft)",
            "[notes (draft)](../notes%20%28draft%29.md)",
            "../notes%20%28draft%29.md",
            "../notes (draft).md",
        ),
        (
            "/workspace/a#b.md",
            "a#b",
            "[a#b](../a%23b.md)",
            "../a%23b.md",
            "../a#b.md",
        ),
        (
            "/workspace/100%.md",
            "100%",
            "[100%](../100%25.md)",
            "../100%25.md",
            "../100%.md",
        ),
        (
            "/workspace/a%23b.md",
            "a%23b",
            "[a%23b](../a%2523b.md)",
            "../a%2523b.md",
            "../a%23b.md",
        ),
        (
            "/workspace/sub/plain.md",
            "plain",
            "[plain](plain.md)",
            "plain.md",
            "plain.md",
        ),
    ];
    for (target, title, expected_markdown, expected_destination, expected_decoded) in cases {
        let candidate = WorkspaceLinkCandidate {
            title: title.to_owned(),
            path: PathBuf::from(target),
            relative_workspace_path: target.trim_start_matches("/workspace/").to_owned(),
            disambiguate: false,
        };
        let markdown = format_completed_markdown_link(current, &candidate).expect("wiki link");
        assert_eq!(markdown, expected_markdown, "target={target}");
        assert!(
            !markdown.contains("%252523"),
            "double escaped link: {markdown}"
        );
        let tree = InlineTextTree::from_markdown(&markdown);
        assert_eq!(
            tree.visible_text().as_str(),
            title,
            "parsed label for {target}"
        );
        let cache = tree.render_cache();
        let hit = cache
            .spans()
            .iter()
            .find_map(|span| span.link.as_ref())
            .expect("parsed inline link");
        assert_eq!(hit.prompt_target, expected_destination, "target={target}");
        assert_eq!(hit.open_target, expected_destination, "target={target}");
        let (raw_path, raw_anchor) = split_normalized_link_target(&hit.open_target);
        assert_eq!(raw_anchor, None, "encoded hash must stay in path: {target}");
        assert_eq!(raw_path, expected_destination, "target={target}");
        assert_eq!(
            percent_decode_link_component(raw_path),
            expected_decoded,
            "path must be percent-decoded exactly once: {target}"
        );
    }
}

/// A raw Markdown target is unescaped once by the raw parser; navigation normalization splitting must not unescape again or percent-decode twice.
#[test]
fn normalized_link_target_does_not_unescape_or_decode_twice() {
    let raw = parse_link_destination(r"a\\(1).md");
    assert_eq!(raw.decoded_path, r"a\(1).md");
    let (path, anchor) = split_normalized_link_target(&raw.decoded_path);
    assert_eq!(path, r"a\(1).md");
    assert_eq!(anchor, None);

    let (path, anchor) = split_normalized_link_target("a%2523b.md#%E6%A0%87%E9%A2%98");
    assert_eq!(path, "a%2523b.md");
    assert_eq!(anchor, Some("%E6%A0%87%E9%A2%98"));
    assert_eq!(percent_decode_link_component(path), "a%23b.md");
}

/// The standard completion state reuses the single OverlayStack request channel but displays standard result labels and category titles.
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

/// The new unified trigger entry continues to prefer the Wiki form, without changing the legacy `[[` semantics.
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
