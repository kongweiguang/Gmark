// @author kongweiguang

//! 标准 Markdown 链接补全独立模型的行为回归测试。
//!
//! 测试只依赖标准库与 `gmark-markdown` 的纯函数，覆盖触发器、工作区/目录索引、
//! 中文/拼音/模糊/相对路径排序、路径与锚点转义解析、有界标题读取和确认回写校验。

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use gmark_markdown::percent_decode_link_component;

struct TempDir(PathBuf);

impl TempDir {
    /// 在隔离临时目录创建夹具，避免测试写入工作区或依赖真实用户目录。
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

    /// 返回夹具根目录引用，供索引与路径解析测试复用。
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    /// 清理夹具目录；失败不覆盖测试主断言，避免 Windows 文件句柄延迟释放导致假失败。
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
    /// 包装内存字节串并清零读取计数，避免测试依赖真实大文件。
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            offset: 0,
            read_bytes: 0,
        }
    }
}

impl Read for CountingReader<'_> {
    /// 按调用方缓冲区长度读取，并记录真实读取字节数，验证标题索引不会越过上限。
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = &self.data[self.offset..];
        let count = remaining.len().min(buf.len());
        buf[..count].copy_from_slice(&remaining[..count]);
        self.offset += count;
        self.read_bytes += count;
        Ok(count)
    }
}

/// 构造光标位于文本末尾的标准链接测试触发器。
fn trigger_at_end(text: &str) -> StandardLinkTrigger {
    detect_standard_link_trigger(text, text.len()).expect("standard link trigger")
}

/// 创建包含 Markdown、中文、重名、图片与目标文档夹具的临时工作区。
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

/// 列出 `index_fixture` 中全部需要进入工作区索引的绝对文件路径。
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

/// 覆盖计划表中的全部标准触发输入，并核对替换范围只落在目标或锚点查询上。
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

/// 转义、行内代码、闭合链接、非字符边界与长前缀都必须按边界规则处理。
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

/// 路径与锚点转义必须能解析回原始文件名，并覆盖空格、括号、`#`、`%` 与中文。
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

/// 工作区索引需要覆盖中文、拼音、首字母、模糊匹配、相对路径与重名文件消歧。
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

/// 图片触发只返回支持的图片/图形资源，`./`、`../` 目录触发遵守工作区访问边界。
#[test]
fn image_and_relative_directory_candidates_respect_kind_and_workspace_boundary() {
    let (_dir, root) = index_fixture();
    let files = workspace_files(&root);
    let index = WorkspaceLinkIndex::new(&root, files);
    let current = root.join("index.md");
    let context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &[],
    };

    let trigger = trigger_at_end("![](");
    let images = index.complete(&trigger, &context);
    assert_eq!(images.len(), 3);
    assert!(
        images
            .iter()
            .all(|c| c.kind == StandardLinkCandidateKind::Image)
    );
    let destinations: Vec<_> = images.iter().map(|c| c.insert_text.as_str()).collect();
    assert!(destinations.contains(&"./assets/space%20name.png"));
    assert!(destinations.contains(&"./assets/hash%23tag.svg"));
    assert!(destinations.contains(&"./assets/100%25.png"));
    assert!(!destinations.iter().any(|d| d.ends_with(".md")));
    assert!(!destinations.iter().any(|d| d.ends_with(".txt")));
    for candidate in &images {
        let parsed = parse_link_destination(&candidate.insert_text);
        assert!(parsed.raw_anchor.is_none());
        let resolved = resolve_relative_workspace_path(&root, &current, &parsed.raw_path)
            .expect("generated destination resolves");
        assert_eq!(
            resolved.as_path(),
            candidate.path.as_deref().expect("image path")
        );
    }

    let trigger = trigger_at_end("![图](./assets/");
    let relative_images = index.complete(&trigger, &context);
    assert_eq!(relative_images.len(), 3);
    assert!(
        relative_images
            .iter()
            .all(|c| c.kind == StandardLinkCandidateKind::Image)
    );
    assert!(
        relative_images
            .iter()
            .any(|c| c.insert_text == "./assets/space%20name.png")
    );

    let trigger = trigger_at_end("[链接](./");
    let current_dir = index.complete(&trigger, &context);
    let current_titles: Vec<_> = current_dir.iter().map(|c| c.title.as_str()).collect();
    assert!(current_titles.contains(&"指南"));
    assert!(current_titles.contains(&"guide"));
    assert!(current_titles.contains(&"notes"));
    assert!(!current_titles.contains(&"nested"));
    assert!(!current_titles.contains(&"index"));
    assert!(
        current_dir
            .iter()
            .any(|candidate| candidate.insert_text == "./notes%20%28draft%29.md")
    );
    assert!(current_dir.iter().all(|c| !c.insert_text.contains("/sub/")));
    assert!(
        current_dir
            .iter()
            .all(|c| c.kind == StandardLinkCandidateKind::File)
    );

    let trigger = trigger_at_end("[链接](../");
    let parent_context = StandardLinkCompletionContext {
        current_file: &root.join("sub").join("guide.md"),
        current_headings: &[],
        target_headings: &[],
    };
    let parent_dir = index.complete(&trigger, &parent_context);
    assert!(parent_dir.iter().any(|c| c.insert_text == "../notes.txt"));
    assert!(parent_dir.iter().any(|c| c.insert_text == "../指南.md"));
    assert!(
        parent_dir
            .iter()
            .all(|c| !c.insert_text.contains("../sub/"))
    );
    for candidate in &parent_dir {
        let parsed = parse_link_destination(&candidate.insert_text);
        let resolved = resolve_relative_workspace_path(
            &root,
            &root.join("sub").join("guide.md"),
            &parsed.raw_path,
        )
        .expect("parent destination resolves");
        assert_eq!(
            resolved.as_path(),
            candidate.path.as_deref().expect("parent path")
        );
    }

    let trigger = trigger_at_end("[链接](../../");
    assert!(
        index.complete(&trigger, &parent_context).is_empty(),
        "parent traversal above workspace root must not produce candidates"
    );

    let outside_context = StandardLinkCompletionContext {
        current_file: Path::new("/outside/doc.md"),
        current_headings: &[],
        target_headings: &[],
    };
    assert!(
        index
            .complete(&trigger_at_end("[链接]("), &outside_context)
            .is_empty()
    );
    assert!(
        index
            .complete(&trigger_at_end("[链接](./"), &outside_context)
            .is_empty()
    );

    let trigger = trigger_at_end("[链接](./assets/");
    let assets = index.complete(&trigger, &context);
    let asset_titles: Vec<_> = assets.iter().map(|c| c.title.as_str()).collect();
    assert!(asset_titles.contains(&"space name"));
    assert!(asset_titles.contains(&"hash#tag"));
    assert!(asset_titles.contains(&"100%"));
}

/// 当前文档标题索引沿用实际跳转的 slugify 与同名计数，并跳过代码围栏和行内标记。
#[test]
fn heading_index_computes_navigation_anchors_and_skips_code_fences() {
    let source = concat!(
        "# 标题一\n\n",
        "```md\n# 代码内标题\n```\n\n",
        "~~~\n## 也是代码\n~~~\n\n",
        "## 标题一\n\n",
        "Setext 标题\n====\n\n",
        "副标题\n----\n\n",
        "### **粗体** 与 [链接](https://example.test) 和 `code`\n\n",
        "#### API_Reference\n\n",
        "# !!!\n\n",
        "# 闭合标题 ###\n\n",
        "# 属性标题 {#custom .wide}\n"
    );
    let headings = index_markdown_headings(source);
    let anchors: Vec<_> = headings.iter().map(|h| h.anchor.as_str()).collect();
    assert_eq!(
        anchors,
        vec![
            "标题一",
            "标题一-1",
            "setext-标题",
            "副标题",
            "粗体-与-链接-和-code",
            "api_reference",
            "section",
            "闭合标题",
            "属性标题",
        ]
    );
    let levels: Vec<_> = headings.iter().map(|h| h.level).collect();
    assert_eq!(levels, vec![1, 2, 1, 2, 3, 4, 1, 1, 1]);
    assert_eq!(headings[8].title, "属性标题");
    assert_eq!(headings[5].title, "API_Reference");
    assert_eq!(
        headings
            .iter()
            .find(|h| h.anchor == "标题一-1")
            .expect("duplicate heading anchor")
            .title,
        "标题一"
    );

    let computed = compute_heading_anchors([
        (2, "Repeat".to_owned()),
        (2, "Repeat".to_owned()),
        (2, "Repeat".to_owned()),
    ]);
    let anchors: Vec<_> = computed.iter().map(|h| h.anchor.as_str()).collect();
    assert_eq!(anchors, vec!["repeat", "repeat-1", "repeat-2"]);

    let slug_cases = [
        ("Hello World", "hello-world"),
        ("API_Reference v2", "api_reference-v2"),
        ("中文 标题", "中文-标题"),
        ("!!!", "section"),
    ];
    for (title, expected) in slug_cases {
        let computed = compute_heading_anchors([(1, title.to_owned())]);
        assert_eq!(computed[0].anchor, expected, "title={title}");
    }
}

/// 当前标题与显式目标文档标题补全要输出可直接跳转的锚点，并区分重复标题。
#[test]
fn heading_completion_ranks_current_and_explicit_target_with_duplicates() {
    let (_dir, root) = index_fixture();
    fs::write(
        root.join("docs").join("指南 指南.md"),
        "# 概述\n\n## 详细 说明\n\n## 详细 说明\n",
    )
    .expect("write target document");
    let files = workspace_files(&root);
    let index = WorkspaceLinkIndex::new(&root, files);
    let current = root.join("index.md");
    let current_headings = index_markdown_headings(
        "# 指南\n\n## 指南\n\n## **Bold** 标题\n\n## API_Reference\n\n### 指南\n",
    );
    let context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &current_headings,
        target_headings: &[],
    };

    let trigger = trigger_at_end("[章节](#");
    let candidates = index.complete(&trigger, &context);
    let anchors: Vec<_> = candidates
        .iter()
        .filter_map(|c| c.anchor.as_deref())
        .collect();
    assert_eq!(
        anchors,
        vec!["指南", "指南-1", "bold-标题", "api_reference", "指南-2"]
    );
    assert!(
        candidates
            .iter()
            .all(|c| c.kind == StandardLinkCandidateKind::Heading)
    );
    assert_eq!(candidates[0].insert_text, "指南");
    assert_eq!(candidates[0].destination, "#指南");
    assert_eq!(candidates[0].display_label(), "指南 (#指南)");
    assert_eq!(candidates[1].display_label(), "指南 (#指南-1)");
    assert_eq!(candidates[4].display_label(), "指南 (#指南-2)");
    assert!(candidates[0].disambiguate);
    assert!(!candidates[2].disambiguate);
    for candidate in &candidates {
        let parsed = parse_link_destination(&candidate.destination);
        let decoded_anchor = parsed.decoded_anchor.expect("heading anchor");
        assert_eq!(
            gmark_markdown::slugify(&decoded_anchor),
            candidate.anchor.as_deref().expect("candidate anchor")
        );
    }

    let trigger = trigger_at_end("[章节](#zn");
    let candidates = index.complete(&trigger, &context);
    assert!(
        candidates
            .iter()
            .any(|c| c.anchor.as_deref() == Some("指南"))
    );
    assert!(candidates.iter().all(|c| c.anchor.is_some()));

    let trigger = trigger_at_end("[章节](#指南-1");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(candidates[0].anchor.as_deref(), Some("指南-1"));

    let trigger = trigger_at_end("[章节](docs/指南 指南.md#");
    let target_headings = index_markdown_headings("# 概述\n\n## 详细 说明\n\n## 详细 说明\n");
    assert_eq!(
        index.resolve_target_document_path(&current, &trigger),
        Some(root.join("docs").join("指南 指南.md"))
    );
    let target_context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &target_headings,
    };
    let candidates = index.complete(&trigger, &target_context);
    let anchors: Vec<_> = candidates
        .iter()
        .filter_map(|c| c.anchor.as_deref())
        .collect();
    assert_eq!(anchors, vec!["概述", "详细-说明", "详细-说明-1"]);
    assert_eq!(candidates[1].destination, "docs/指南 指南.md#详细-说明");
    assert_eq!(candidates[1].insert_text, "详细-说明");

    let encoded_trigger = trigger_at_end("[章节](docs/%E6%8C%87%E5%8D%97%20%E6%8C%87%E5%8D%97.md#");
    assert_eq!(
        index.resolve_target_document_path(&current, &encoded_trigger),
        Some(root.join("docs").join("指南 指南.md"))
    );
    let encoded_candidates = index.complete(&encoded_trigger, &target_context);
    assert_eq!(
        encoded_candidates
            .iter()
            .find(|candidate| candidate.anchor.as_deref() == Some("详细-说明"))
            .expect("encoded target heading candidate")
            .destination,
        "docs/%E6%8C%87%E5%8D%97%20%E6%8C%87%E5%8D%97.md#详细-说明",
        "already encoded target must not be percent-escaped twice"
    );

    let trigger = trigger_at_end("[章节](docs/指南 指南.md#详");
    let candidates = index.complete(&trigger, &target_context);
    assert_eq!(candidates[0].anchor.as_deref(), Some("详细-说明"));

    let literal_percent_trigger = trigger_at_end("[章节](literal%20name.md#");
    assert_eq!(
        index.resolve_target_document_path(&current, &literal_percent_trigger),
        Some(root.join("literal%20name.md"))
    );

    let target_trigger = trigger_at_end("[章节](docs/指南 指南.md#");
    let loaded = index
        .read_target_headings_for_trigger(&current, &target_trigger, 1024)
        .expect("read target headings")
        .expect("target headings present");
    assert_eq!(
        loaded
            .iter()
            .map(|heading| heading.anchor.as_str())
            .collect::<Vec<_>>(),
        vec!["概述", "详细-说明", "详细-说明-1"]
    );

    let missing_trigger = trigger_at_end("[章节](docs/missing.md#");
    let missing_context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &target_headings,
    };
    assert!(
        index
            .complete(&missing_trigger, &missing_context)
            .is_empty(),
        "explicit target must exist in workspace index before offering headings"
    );

    let escape_trigger = trigger_at_end("[章节](../outside.md#");
    assert_eq!(
        index.resolve_target_document_path(&current, &escape_trigger),
        None
    );
    assert!(index.complete(&escape_trigger, &missing_context).is_empty());
}

/// 显式目标标题读取只消费有界前缀，跨过读取上限的标题不得进入结果，I/O 错误要显式返回。
#[test]
fn bounded_target_heading_reader_stops_at_limit_and_reports_io_errors() {
    let dir = TempDir::new("bounded");
    let path = dir.path().join("large.md");
    let mut content = String::from("# First\n\n## Second\n\n");
    content.push_str(&"filler paragraph line\n\n".repeat(100));
    content.push_str("## Beyond Limit\n");
    fs::write(&path, &content).expect("write large markdown");

    let headings = read_target_headings_bounded(&path, 64).expect("bounded read");
    let anchors: Vec<_> = headings.iter().map(|h| h.anchor.as_str()).collect();
    assert_eq!(anchors, vec!["first", "second"]);
    assert!(!anchors.contains(&"beyond-limit"));

    let bytes = b"# First\n\n## SecondLongHeading\n";
    let max = 15usize;
    let mut reader = CountingReader::new(bytes);
    let headings = read_target_headings_from_reader(&mut reader, max).expect("reader read");
    assert_eq!(
        headings
            .iter()
            .map(|h| h.anchor.as_str())
            .collect::<Vec<_>>(),
        vec!["first"],
        "a truncated trailing line must not be parsed as a heading"
    );
    assert!(reader.read_bytes <= max, "read {} bytes", reader.read_bytes);

    let missing = dir.path().join("missing.md");
    assert!(matches!(
        read_target_headings_bounded(&missing, 64),
        Err(HeadingReadError::Io(_))
    ));

    let empty = dir.path().join("empty.md");
    fs::write(&empty, "# Empty\n").expect("write empty fixture");
    assert!(
        read_target_headings_bounded(&empty, 0)
            .expect("zero limit")
            .is_empty()
    );

    let cap = read_target_headings_bounded(&path, usize::MAX).expect("hard cap");
    assert!(cap.iter().any(|h| h.anchor == "beyond-limit"));
}

/// 确认回写只替换 query 范围并补齐唯一右括号；文本或范围过期时拒绝修改。
#[test]
fn completion_edit_revalidates_trigger_and_appends_single_closing_paren() {
    let (_dir, root) = index_fixture();
    let index = WorkspaceLinkIndex::new(&root, workspace_files(&root));
    let current = root.join("index.md");
    let headings = index_markdown_headings("# 指南\n");
    let context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &headings,
        target_headings: &headings,
    };

    let text = "[指南](gu";
    let trigger = trigger_at_end(text);
    let candidates = index.complete(&trigger, &context);
    let candidate = candidates
        .iter()
        .find(|c| c.insert_text == "./guide.md")
        .expect("guide candidate");
    let edit: StandardLinkCompletionEdit =
        apply_standard_link_completion(text, &trigger, candidate).expect("edit");
    assert_eq!(edit.range, trigger.replace_range);
    assert_eq!(
        format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.replacement,
            &text[edit.range.end..]
        ),
        "[指南](./guide.md)"
    );

    let text = "[指南](gu)";
    let caret = text.find(')').expect("closing paren");
    let trigger = detect_standard_link_trigger(text, caret).expect("trigger inside existing link");
    let edit = apply_standard_link_completion(text, &trigger, candidate).expect("edit");
    assert_eq!(edit.replacement, "./guide.md)");
    assert_eq!(
        format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.replacement,
            &text[edit.range.end..]
        ),
        "[指南](./guide.md)"
    );

    let text = "[章节](#zn";
    let trigger = trigger_at_end(text);
    let candidates = index.complete(&trigger, &context);
    let anchor = candidates
        .iter()
        .find(|c| c.insert_text == "指南")
        .expect("anchor candidate");
    let edit = apply_standard_link_completion(text, &trigger, anchor).expect("heading edit");
    assert_eq!(
        format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.replacement,
            &text[edit.range.end..]
        ),
        "[章节](#指南)"
    );

    let text = "[章节](docs/指南 指南.md#详";
    let trigger = trigger_at_end(text);
    let target_headings = index_markdown_headings("# 详细 说明\n");
    let target_context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &target_headings,
    };
    let candidates = index.complete(&trigger, &target_context);
    let anchor = candidates.first().expect("target anchor");
    let edit = apply_standard_link_completion(text, &trigger, anchor).expect("target edit");
    assert_eq!(
        format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.replacement,
            &text[edit.range.end..]
        ),
        "[章节](docs/指南 指南.md#详细-说明)"
    );

    let stale_text = "[章节](#zN";
    let stale_trigger =
        detect_standard_link_trigger(stale_text, stale_text.len()).expect("stale trigger shape");
    assert!(
        apply_standard_link_completion(stale_text, &trigger, anchor).is_none(),
        "original trigger query must still match before writing"
    );
    assert!(apply_standard_link_completion("", &stale_trigger, anchor).is_none());
    assert!(!trigger.revalidate("changed"));

    let text = "[指南](gu";
    let trigger = trigger_at_end(text);
    let candidates = index.complete(&trigger, &context);
    let candidate = candidates
        .iter()
        .find(|c| c.insert_text == "./guide.md")
        .expect("guide candidate");
    assert!(
        apply_standard_link_completion("[章节](gu", &trigger, candidate).is_none(),
        "changed link label must invalidate a stale trigger"
    );
}

/// 候选结果上限与同分排序必须稳定；空查询按相对路径排序，重名文件始终可区分。
#[test]
fn index_limits_results_and_sorts_deterministically() {
    let dir = TempDir::new("limit");
    let root = dir.path().to_path_buf();
    let mut files = vec![root.join("index.md")];
    for index in 0..60 {
        files.push(root.join(format!("{index:02}.md")));
    }
    let index = WorkspaceLinkIndex::new(&root, files);
    let current = root.join("index.md");
    let context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &[],
    };
    let trigger = trigger_at_end("[x](");
    let candidates = index.complete(&trigger, &context);
    assert_eq!(candidates.len(), MAX_STANDARD_LINK_RESULTS);
    let relative_paths: Vec<_> = candidates
        .iter()
        .map(|c| c.relative_workspace_path.as_deref().unwrap_or_default())
        .collect();
    let mut sorted = relative_paths.clone();
    sorted.sort_by_key(|path| path.to_lowercase());
    assert_eq!(relative_paths, sorted);
    assert_eq!(relative_paths[0], "00.md");
    assert_eq!(relative_paths[49], "49.md");

    let duplicate_root = dir.path().join("dup");
    let files = vec![
        duplicate_root.join("a").join("guide.md"),
        duplicate_root.join("b").join("guide.md"),
        duplicate_root.join("index.md"),
    ];
    let dup_index = WorkspaceLinkIndex::new(&duplicate_root, files);
    let current = duplicate_root.join("index.md");
    let context = StandardLinkCompletionContext {
        current_file: &current,
        current_headings: &[],
        target_headings: &[],
    };
    let candidates = dup_index.complete(&trigger_at_end("[x](guide"), &context);
    assert_eq!(candidates.len(), 2);
    let labels: Vec<_> = candidates.iter().map(|c| c.display_label()).collect();
    assert_eq!(
        labels,
        vec![
            "guide (a/guide.md)".to_owned(),
            "guide (b/guide.md)".to_owned()
        ]
    );
}

/// 维护中的 `pinyin` 依赖提供全拼/首字母与多音字组合，不再内嵌自制词表。
#[test]
fn pinyin_supports_initials_full_readings_and_heteronyms() {
    let keys = pinyin_search_keys("指南");
    assert!(
        keys.iter()
            .any(|key| key.full == "zhinan" && key.initials == "zn")
    );
    assert!(
        pinyin_search_keys("表格")
            .iter()
            .any(|key| key.full == "biaoge" && key.initials == "bg")
    );
    assert!(
        pinyin_search_keys("中文标题")
            .iter()
            .any(|key| key.full == "zhongwenbiaoti")
    );
    assert!(
        pinyin_search_keys("重庆")
            .iter()
            .any(|key| key.full == "chongqing" && key.initials == "cq")
    );
    assert!(
        pinyin_search_keys("银行")
            .iter()
            .any(|key| key.full == "yinhang")
    );
    assert!(
        pinyin_search_keys("行长")
            .iter()
            .any(|key| key.full == "hangzhang")
    );
    assert!(
        pinyin_search_keys("重置")
            .iter()
            .any(|key| key.full == "chongzhi")
    );
    assert!(
        pinyin_search_keys("上传")
            .iter()
            .any(|key| key.full == "shangchuan")
    );
    let keys = pinyin_search_keys("Guide 指南");
    assert!(
        keys.iter()
            .any(|key| key.full == "guidezhinan" && key.initials == "gzn")
    );
}

/// 索引代次必须由工作区快照确定：同一文件集合换序不换代，新增文件或换根才换代。
#[test]
fn workspace_index_generation_tracks_snapshot_identity() {
    let (_dir, root) = index_fixture();
    let files = workspace_files(&root);
    let index = WorkspaceLinkIndex::new(&root, files.clone());
    let expected = WorkspaceLinkIndex::snapshot_generation(&root, &files);
    assert_eq!(index.generation(), expected);

    let mut reordered = files.clone();
    reordered.reverse();
    let reordered_index = WorkspaceLinkIndex::new(&root, reordered);
    assert_eq!(reordered_index.generation(), expected);

    let mut changed = files.clone();
    changed.push(root.join("extra.md"));
    assert_ne!(
        WorkspaceLinkIndex::snapshot_generation(&root, &changed),
        expected
    );
    assert_ne!(
        WorkspaceLinkIndex::snapshot_generation(&root.join("nested"), &files),
        expected
    );
    assert!(same_workspace_file_path(
        &root.join("sub").join("Guide.md"),
        &root.join("sub").join("guide.md")
    ));
}
