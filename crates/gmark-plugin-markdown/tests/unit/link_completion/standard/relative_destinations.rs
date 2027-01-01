// @author kongweiguang

use super::*;

/// Image triggers only return supported image/graphic resources, and `./`, `../` directory triggers obey workspace access boundaries.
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

/// The current document heading index follows the actual navigation slugify and duplicate counting, skipping code fences and inline markup.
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
            "custom",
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

/// Current-heading and explicit target-document heading completion must output directly navigable anchors and distinguish duplicate headings.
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

/// Explicit target heading reads consume only a bounded prefix; headings past the read cap must not enter results, and I/O errors must be returned explicitly.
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

/// Confirmation write-back only replaces the query range and fills in the single closing parenthesis; stale text or ranges are rejected.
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

/// The candidate result cap and equal-score ordering must be stable; empty queries order by relative path, and duplicate-name files are always distinguishable.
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

/// The maintained `pinyin` dependency provides full spelling/initials and polyphone combinations; the homemade embedded word list is gone.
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

/// Index generation must be determined by the workspace snapshot: reordering the same file set does not bump the generation; adding files or changing the root does.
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
