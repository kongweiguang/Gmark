// @author kongweiguang

//! Behavior regression tests for the standalone standard Markdown link completion model.
//!
//! Tests depend only on the standard library and pure functions of `gmark-markdown`, covering triggers, workspace/directory indexing,
//! CJK/pinyin/fuzzy/relative-path ranking, path and anchor escape parsing, bounded heading reads, and confirmation write-back validation.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use gmark_markdown::percent_decode_link_component;

struct TempDir(PathBuf);

impl TempDir {
    /// Creates fixtures in an isolated temporary directory, avoiding writes into the workspace or dependence on the real user directory.
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "gmark-link-completion-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp fixture directory");
        Self(path)
    }

    /// Returns a reference to the fixture root for reuse by indexing and path-resolution tests.
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    /// Cleans up the fixture directory; failures do not override the test's main assertions, avoiding false failures from delayed Windows file-handle release.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct CountingReader<'a> {
    data: &'a [u8],
    offset: usize,
    read_bytes: usize,
}

impl<'a> CountingReader<'a> {
    /// Wraps in-memory bytes and zeroes the read counter, avoiding test dependence on real large files.
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            offset: 0,
            read_bytes: 0,
        }
    }
}

impl Read for CountingReader<'_> {
    /// Reads according to the caller's buffer length and records the real bytes read, verifying the heading index never crosses the cap.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = &self.data[self.offset..];
        let count = remaining.len().min(buf.len());
        buf[..count].copy_from_slice(&remaining[..count]);
        self.offset += count;
        self.read_bytes += count;
        Ok(count)
    }
}

/// Constructs a standard-link test trigger with the cursor at the end of the text.
fn trigger_at_end(text: &str) -> StandardLinkTrigger {
    detect_standard_link_trigger(text, text.len()).expect("standard link trigger")
}

/// Creates a temporary workspace containing Markdown, CJK, duplicate-name, image, and target-document fixtures.
fn index_fixture() -> (TempDir, PathBuf) {
    let dir = TempDir::new("index");
    let root = dir.path().to_path_buf();
    for rel in [
        "index.md",
        "指南.md",
        "指南针.md",
        "guide.md",
        "sub/guide.md",
        "sub/nested.md",
        "notes.txt",
        "notes (draft).md",
        "assets/space name.png",
        "assets/hash#tag.svg",
        "assets/100%.png",
        "docs/指南 指南.md",
        "literal%20name.md",
    ] {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(&path, "# Fixture\n").expect("write fixture file");
    }
    (dir, root)
}

/// Lists all absolute file paths in `index_fixture` that need to enter the workspace index.
fn workspace_files(root: &Path) -> Vec<PathBuf> {
    [
        "index.md",
        "指南.md",
        "指南针.md",
        "guide.md",
        "sub/guide.md",
        "sub/nested.md",
        "notes.txt",
        "notes (draft).md",
        "assets/space name.png",
        "assets/hash#tag.svg",
        "assets/100%.png",
        "docs/指南 指南.md",
        "literal%20name.md",
    ]
    .into_iter()
    .map(|rel| root.join(rel))
    .collect()
}

/// Covers every standard trigger input in the schedule and checks the replacement range lands only on the target or anchor query.
#[test]
fn standard_trigger_matrix_covers_plan_inputs_and_ranges() {
    let text = "[文字](";
    let trigger = trigger_at_end(text);
    assert_eq!(trigger.kind, StandardLinkCompletionKind::WorkspaceFile);
    assert!(!trigger.is_image);
    assert_eq!(trigger.label, "文字");
    assert_eq!(trigger.query, "");
    assert_eq!(trigger.syntax_range, 0..text.len());
    assert_eq!(trigger.destination_range, text.len()..text.len());
    assert_eq!(trigger.replace_range, text.len()..text.len());
    assert_eq!(MAX_TRIGGER_LOOKBACK_BYTES, 8 * 1024);

    let text = "[文字](gu";
    let trigger = trigger_at_end(text);
    let after_open = text.rfind('(').expect("open paren") + 1;
    assert_eq!(trigger.kind, StandardLinkCompletionKind::WorkspaceFile);
    assert_eq!(trigger.query, "gu");
    assert_eq!(trigger.destination_range, after_open..text.len());
    assert_eq!(trigger.replace_range, after_open..text.len());

    let text = "![](";
    let trigger = trigger_at_end(text);
    assert!(trigger.is_image);
    assert_eq!(trigger.kind, StandardLinkCompletionKind::ImageResource);
    assert_eq!(trigger.label, "");
    assert_eq!(trigger.query, "");

    let text = "![图](assets/";
    let trigger = trigger_at_end(text);
    assert!(trigger.is_image);
    assert_eq!(trigger.kind, StandardLinkCompletionKind::ImageResource);
    assert_eq!(trigger.label, "图");
    assert_eq!(trigger.query, "assets/");

    for text in ["[文字](./", "[文字](../", "[文字](./sub/gu"] {
        let trigger = trigger_at_end(text);
        assert_eq!(
            trigger.kind,
            StandardLinkCompletionKind::RelativePath,
            "text={text}"
        );
        assert_eq!(trigger.query, &text[text.rfind('(').unwrap() + 1..]);
        assert_eq!(trigger.replace_range, trigger.destination_range);
    }

    let text = "[文字](#";
    let trigger = trigger_at_end(text);
    assert_eq!(
        trigger.kind,
        StandardLinkCompletionKind::CurrentDocumentHeading
    );
    assert_eq!(trigger.query, "");
    assert_eq!(trigger.replace_range, text.len()..text.len());

    let text = "[文字](#指南";
    let trigger = trigger_at_end(text);
    assert_eq!(
        trigger.kind,
        StandardLinkCompletionKind::CurrentDocumentHeading
    );
    assert_eq!(trigger.query, "指南");
    assert_eq!(
        &text[trigger.replace_range.clone()],
        "指南",
        "heading replacement must only replace the anchor query after #"
    );

    let text = "[文字](guide.md#";
    let trigger = trigger_at_end(text);
    assert_eq!(
        trigger.kind,
        StandardLinkCompletionKind::TargetDocumentHeading {
            target: "guide.md".to_owned()
        }
    );
    assert_eq!(trigger.query, "");
    assert_eq!(&text[trigger.destination_range.clone()], "guide.md#");
    assert_eq!(trigger.replace_range, text.len()..text.len());

    let text = "[文字](docs/指南 指南.md#标题";
    let trigger = trigger_at_end(text);
    assert_eq!(
        trigger.kind,
        StandardLinkCompletionKind::TargetDocumentHeading {
            target: "docs/指南 指南.md".to_owned()
        }
    );
    assert_eq!(trigger.query, "标题");
    assert_eq!(&text[trigger.replace_range.clone()], "标题");

    assert_eq!(
        trigger_at_end("[文字](guide.markdown#").kind,
        StandardLinkCompletionKind::TargetDocumentHeading {
            target: "guide.markdown".to_owned()
        }
    );
    assert!(
        detect_standard_link_trigger("[文字](guide.txt#", "[文字](guide.txt#".len()).is_none(),
        "non-Markdown explicit target must not offer heading completion"
    );

    let text = "前缀 [a](b) 然后 [c](gu";
    let trigger = trigger_at_end(text);
    assert_eq!(trigger.label, "c");
    assert_eq!(trigger.query, "gu");
    assert_eq!(&text[trigger.syntax_range.clone()], "[c](gu");
    assert_eq!(&text[trigger.replace_range.clone()], "gu");

    let text = "[a [b] c](gu";
    let trigger = trigger_at_end(text);
    assert_eq!(trigger.label, "a [b] c");
    assert_eq!(trigger.query, "gu");
}

/// Escapes, inline code, closed links, non-character boundaries, and long prefixes must all be handled per the boundary rules.
#[test]
fn standard_trigger_rejects_escaped_code_closed_and_multiline_forms() {
    for text in [
        "[文字]",
        "[文字]()",
        "[文字](guide.md)",
        "\\[文字](gu",
        "\\![文字](gu",
        "`[文字](gu",
        "`代码 [文字](gu`",
        "``代码 ` [文字](gu``",
        "[文字](gu\n",
        "[文字](gu\r",
        "[[gui",
    ] {
        assert!(
            detect_standard_link_trigger(text, text.len()).is_none(),
            "text must not trigger: {text:?}"
        );
    }

    let text = "`code` [文字](gu";
    assert_eq!(trigger_at_end(text).query, "gu");

    let text = "``a`` [文字](gu";
    assert_eq!(trigger_at_end(text).query, "gu");

    let text = "\\[a](b) [文字](gu";
    assert_eq!(trigger_at_end(text).query, "gu");

    let text = "\\\\[文字](gu";
    assert_eq!(
        trigger_at_end(text).query,
        "gu",
        "an even backslash run must not escape the link opener"
    );

    let text = "[文字](gu)";
    let inside = text.find(')').expect("closing paren");
    let trigger = detect_standard_link_trigger(text, inside).expect("mid-link trigger");
    assert_eq!(trigger.query, "gu");
    assert_eq!(trigger.destination_range, trigger.replace_range);

    let text = "[文字](gu) 后续";
    assert!(detect_standard_link_trigger(text, text.len()).is_none());
    assert!(detect_standard_link_trigger(text, inside).is_some());

    let text = "[文](gu";
    assert!(detect_standard_link_trigger(text, 2).is_none());
    assert!(detect_standard_link_trigger(text, text.len() + 1).is_none());

    let mut long = "x".repeat(9000);
    long.push_str("[指南](zh");
    let trigger = trigger_at_end(&long);
    assert_eq!(trigger.query, "zh");
    assert_eq!(trigger.syntax_range.start, 9000);
    assert_eq!(&long[trigger.replace_range.clone()], "zh");
}

/// Path and anchor escaping must round-trip back to the original file names, covering spaces, parentheses, `#`, `%`, and CJK.
#[test]
fn path_escaping_and_parsing_roundtrip_special_names() {
    assert_eq!(
        escape_link_path("./sub/指南 (v2)#100%.md"),
        "./sub/指南%20%28v2%29%23100%25.md"
    );
    assert_eq!(escape_link_path("../other/a b.png"), "../other/a%20b.png");
    assert_eq!(
        escape_link_path("./plain-guide_v2.md"),
        "./plain-guide_v2.md"
    );
    assert_eq!(escape_link_anchor("中文-标题_1"), "中文-标题_1");
    assert_eq!(escape_link_anchor("a b#c%"), "a%20b%23c%25");

    let destination = format_link_destination("./sub/指南 (v2)#100%.md", Some("中文-标题"));
    assert_eq!(destination, "./sub/指南%20%28v2%29%23100%25.md#中文-标题");
    let parsed: ParsedLinkDestination = parse_link_destination(&destination);
    assert_eq!(parsed.decoded_path, "./sub/指南 (v2)#100%.md");
    assert_eq!(parsed.decoded_anchor.as_deref(), Some("中文-标题"));

    let encoded = parse_link_destination(
        "./sub/%E6%8C%87%E5%8D%97%20%28v2%29%23100%25.md#%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98",
    );
    assert_eq!(encoded.decoded_path, "./sub/指南 (v2)#100%.md");
    assert_eq!(encoded.decoded_anchor.as_deref(), Some("中文-标题"));
    assert_eq!(
        encoded.raw_anchor.as_deref(),
        Some("%E4%B8%AD%E6%96%87-%E6%A0%87%E9%A2%98")
    );

    let trailing_hash = parse_link_destination("guide.md#");
    assert_eq!(trailing_hash.decoded_path, "guide.md");
    assert_eq!(trailing_hash.raw_anchor.as_deref(), Some(""));
    assert_eq!(trailing_hash.decoded_anchor.as_deref(), Some(""));

    let invalid = parse_link_destination("100%完成.md#a%2");
    assert_eq!(invalid.decoded_path, "100%完成.md");
    assert_eq!(invalid.decoded_anchor.as_deref(), Some("a%2"));

    let backslash_escaped = parse_link_destination("./a\\(1\\).md#a\\#b");
    assert_eq!(backslash_escaped.decoded_path, "./a(1).md");
    assert_eq!(backslash_escaped.decoded_anchor.as_deref(), Some("a#b"));

    assert_eq!(
        decode_link_destination_query("./a%20b\\(1\\).md"),
        "./a b(1).md"
    );
    assert_eq!(percent_decode_link_component("a%20b"), "a b");

    let root = Path::new("/workspace");
    let current = root.join("index.md");
    assert!(path_is_within_root(root, &current));
    assert!(!path_is_within_root(root, Path::new("/outside/a.md")));
    assert_eq!(
        resolve_workspace_target_path(root, &current, "guide.md"),
        Some(root.join("guide.md"))
    );
    let resolved =
        resolve_relative_workspace_path(root, &current, "./sub%20dir/guide%20%28v2%29.md")
            .expect("encoded relative path resolves");
    assert_eq!(resolved, root.join("sub dir").join("guide (v2).md"));
    assert_eq!(
        resolve_relative_workspace_path(root, &current, "./100%25.md").expect("percent filename"),
        root.join("100%.md")
    );
    assert_eq!(
        resolve_relative_workspace_path(root, &current, "./literal%2520name.md")
            .expect("literal percent filename"),
        root.join("literal%20name.md")
    );
    assert_eq!(
        resolve_relative_workspace_path(root, &current, "./sub/../guide.md")
            .expect("lexical normalization"),
        root.join("guide.md")
    );
    for raw in [
        "../escape.md",
        "sub/../../escape.md",
        "/etc/passwd",
        "C:/escape.md",
        "C:\\escape.md",
    ] {
        assert!(
            resolve_relative_workspace_path(root, &current, raw).is_none(),
            "path escape must be rejected: {raw}"
        );
    }

    assert_eq!(
        relative_completion_destination(&root.join("index.md"), &root.join("guide.md")).as_deref(),
        Some("./guide.md")
    );
    assert_eq!(
        relative_completion_destination(
            &root.join("sub").join("nested.md"),
            &root.join("guide.md")
        )
        .as_deref(),
        Some("../guide.md")
    );

    let escaped_link = format_standard_link("a [b]\\", "./a%20b.png", true);
    assert_eq!(escaped_link, "![a \\[b\\]\\\\](./a%20b.png)");
}

/// The workspace index must cover CJK, pinyin, initials, fuzzy matching, relative paths, and duplicate-name file disambiguation.
#[test]
fn workspace_index_ranking_covers_chinese_pinyin_fuzzy_path_and_duplicates() {
    let (_dir, root) = index_fixture();
    let files = workspace_files(&root);
    let index = WorkspaceLinkIndex::new(&root, files.clone());
    let current = root.join("index.md");
    assert_eq!(index.root(), root.as_path());
    assert_eq!(index.file_count(), files.len());
    assert_eq!(
        WorkspaceLinkIndex::classify_file(Path::new("assets/logo.svg")),
        WorkspaceLinkFileClass::Image
    );
    assert_eq!(
        WorkspaceLinkIndex::classify_file(Path::new("guide.md")),
        WorkspaceLinkFileClass::Markdown
    );
    assert_eq!(
        WorkspaceLinkIndex::classify_file(Path::new("notes.txt")),
        WorkspaceLinkFileClass::Other
    );

    let context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &[],
    };

    let trigger = trigger_at_end("[链接](");
    let candidates = index.complete(&trigger, &context);
    assert!(
        candidates
            .iter()
            .all(|c| c.path.as_deref() != Some(current.as_path())),
        "current document must be excluded from file completion: {candidates:?}"
    );
    assert!(candidates.iter().any(|c| c.title == "notes"));
    assert!(candidates.iter().any(|c| c.title == "指南"));
    assert!(
        candidates
            .iter()
            .all(|c| c.kind == StandardLinkCandidateKind::File)
    );
    assert_eq!(
        candidates
            .iter()
            .find(|c| c.title == "指南")
            .expect("指南 candidate")
            .insert_text,
        "./指南.md"
    );

    let trigger = trigger_at_end("[链接](指南");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(candidates.first().expect("top 指南").title, "指南");
    assert_eq!(candidates[0].insert_text, "./指南.md");

    let trigger = trigger_at_end("[链接](zhinan");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(candidates.first().expect("pinyin 指南").title, "指南");
    assert!(candidates.iter().any(|c| c.title == "指南针"));

    let trigger = trigger_at_end("[链接](zn");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(candidates.first().expect("initials 指南").title, "指南");
    assert!(candidates.iter().any(|c| c.title == "指南针"));

    let trigger = trigger_at_end("[链接](gid");
    let candidates = index.complete(&trigger, &context);
    let guides: Vec<_> = candidates.iter().filter(|c| c.title == "guide").collect();
    assert_eq!(
        guides.len(),
        2,
        "both duplicate guide files must be offered"
    );
    assert!(guides.iter().all(|c| c.disambiguate));
    let labels: Vec<_> = guides.iter().map(|c| c.display_label()).collect();
    assert!(labels.contains(&"guide (guide.md)".to_owned()));
    assert!(labels.contains(&"guide (sub/guide.md)".to_owned()));
    let destinations: Vec<_> = guides.iter().map(|c| c.insert_text.as_str()).collect();
    assert!(destinations.contains(&"./guide.md"));
    assert!(destinations.contains(&"./sub/guide.md"));

    let trigger = trigger_at_end("[链接](sub/gu");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(
        candidates
            .first()
            .expect("relative workspace path")
            .insert_text,
        "./sub/guide.md"
    );

    let trigger = trigger_at_end("[链接](guide.md");
    let candidates = index.complete(&trigger, &context);
    assert!(
        candidates.iter().any(|c| c.insert_text == "./guide.md"),
        "extension-aware relative path query must match"
    );

    let trigger = trigger_at_end("[链接](notes");
    let candidates = index.complete(&trigger, &context);
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.insert_text == "./notes.txt")
    );
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.insert_text == "./notes%20%28draft%29.md")
    );

    let trigger = trigger_at_end("[链接](literal");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(
        candidates
            .first()
            .expect("literal percent file")
            .insert_text,
        "./literal%2520name.md"
    );

    let trigger = trigger_at_end("[链接](不存在");
    assert!(index.complete(&trigger, &context).is_empty());
}

#[path = "standard/relative_destinations.rs"]
mod relative_destinations;
