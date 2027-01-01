// @author kongweiguang

use super::*;

fn assert_offset_map_utf8_safe(tree: &InlineTextTree) {
    let map = tree.markdown_offset_map();
    let md = map.markdown();
    let vis = tree.visible_text();

    let mut prev_md = 0usize;
    for v in 0..=vis.len() {
        let m = map.visible_to_markdown_offset(v);
        assert!(m <= md.len(), "mapped md offset {m} > len {}", md.len());
        assert!(
            md.is_char_boundary(m),
            "visible offset {v} mapped to non-UTF-8 boundary {m} in {md:?}"
        );
        assert!(m >= prev_md, "visible_to_markdown not monotonic at {v}");
        prev_md = m;
    }

    let mut prev_vis = 0usize;
    for m in 0..=md.len() {
        let v = map.markdown_to_visible_offset(m);
        assert!(v <= vis.len(), "mapped vis offset {v} > len {}", vis.len());
        assert!(
            vis.is_char_boundary(v),
            "markdown offset {m} mapped to non-UTF-8 boundary {v} in {vis:?}"
        );
        assert!(v >= prev_vis, "markdown_to_visible not monotonic at {m}");
        prev_vis = v;
    }
}

#[test]
fn bug_003_multibyte_footnote_offset_map_never_splits_utf8() {
    let mut tree = InlineTextTree::from_markdown("前文[^注1]与[^注释α]后文");
    tree.apply_footnote_reference_state(|id| match id {
        "注1" => Some((1, 0)),
        "注释α" => Some((12, 0)),
        _ => None,
    });
    assert_offset_map_utf8_safe(&tree);

    let map = tree.markdown_offset_map();
    assert_eq!(map.markdown(), "前文[^注1]与[^注释α]后文");
    assert_eq!(tree.serialize_markdown(), map.markdown());

    // When the selection covers the full superscript, it should map precisely to the full footnote-reference source range.
    let vis = tree.visible_text();
    let sup_start = vis.find('¹').unwrap_or(0);
    let sup_end = sup_start + '¹'.len_utf8();
    let md_range = map.visible_to_markdown_range(sup_start..sup_end);
    assert_eq!(&map.markdown()[md_range], "[^注1]");

    // Unparsed multi-byte footnotes (visible text equals the source) keep a 1:1 valid boundary mapping.
    let unresolved = InlineTextTree::from_markdown("中文[^未定义注]结尾");
    assert_offset_map_utf8_safe(&unresolved);
    assert_eq!(unresolved.serialize_markdown(), "中文[^未定义注]结尾");
}

#[test]
fn serialize_markdown_matches_offset_map_without_extra_maps() {
    let samples = [
        "plain text",
        "**bold** and *italic* and `code`",
        "前文[^注1]与$a+b$及[链接](https://example.com \"t\")",
        "bare https://example.com/a(b)) and ~~del~~ ==hi==",
        "<span>colored</span> text",
    ];
    for sample in samples {
        let tree = InlineTextTree::from_markdown(sample);
        assert_eq!(
            tree.serialize_markdown(),
            tree.markdown_offset_map().markdown()
        );
    }
}

#[test]
fn from_markdown_values_and_back_preserve_ast_directly() {
    let doc = gmark_markdown::parse_markdown("你好 **加粗** *斜体* `code` $x^2$ [^注1]");
    let inlines: &[gmark_markdown::Inline] = match &doc.blocks[0].kind {
        gmark_markdown::BlockKind::Paragraph => doc.blocks[0].inlines.as_slice(),
        _ => &[],
    };
    let tree = InlineTextTree::from_markdown_values(inlines);
    assert_eq!(tree.visible_text(), "你好 加粗 斜体 code $x^2$ [^注1]");
    assert!(
        tree.fragments
            .iter()
            .any(|f| f.style.bold && f.text == "加粗")
    );
    assert!(
        tree.fragments
            .iter()
            .any(|f| f.style.italic && f.text == "斜体")
    );
    assert!(
        tree.fragments
            .iter()
            .any(|f| f.style.code && f.text == "code")
    );
    assert!(tree.fragments.iter().any(|f| f.math.is_some()));
    assert!(tree.fragments.iter().any(|f| f.footnote.is_some()));

    let roundtrip = tree.markdown_values();
    let rebuilt = InlineTextTree::from_markdown_values(&roundtrip);
    assert_eq!(rebuilt.serialize_markdown(), tree.serialize_markdown());
}

#[test]
fn bare_autolink_and_scripts_work_without_unreachable() {
    let url_tree = InlineTextTree::from_markdown("see https://example.com/path), [www.a.com]");
    assert!(
        url_tree
            .fragments
            .iter()
            .any(|f| matches!(f.link, Some(InlineLink::Autolink { .. }))
                && f.text == "https://example.com/path")
    );

    let script_tree = InlineTextTree::from_markdown("x^2^ and H~2~O");
    assert!(
        script_tree
            .fragments
            .iter()
            .any(|f| f.style.script == InlineScript::Superscript && f.text == "2")
    );
    assert!(
        script_tree
            .fragments
            .iter()
            .any(|f| f.style.script == InlineScript::Subscript && f.text == "2")
    );
}
