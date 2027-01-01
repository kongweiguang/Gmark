// @author kongweiguang

//! [InlineTextTree] 核心构造、查询、渲染缓存生成与 Markdown 往返序列化。

use std::ops::Range;

use super::*;
use crate::markdown::link::LinkReferenceDefinitions;
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineTextTree {
    pub fragments: Vec<InlineFragment>,
}

impl InlineTextTree {
    pub fn plain(text: impl Into<String>) -> Self {
        Self::from_fragments(vec![InlineFragment {
            text: text.into(),
            style: InlineStyle::default(),
            html_style: None,
            link: None,
            footnote: None,
            math: None,
            image: None,
        }])
    }

    /// Parse marker-based Markdown into the internal fragment representation.
    ///
    /// Markers (`**`, `*`, `<u>`, `<strong>`, `<em>`) are consumed and
    /// converted to [`InlineStyle`] flags on adjacent fragments.  The
    /// markers themselves are never stored — the tree holds only text
    /// content and style attributes.
    pub fn from_markdown(markdown: &str) -> Self {
        Self::from_markdown_with_link_references(markdown, &LinkReferenceDefinitions::default())
    }

    pub fn from_markdown_with_link_references(
        markdown: &str,
        reference_definitions: &LinkReferenceDefinitions,
    ) -> Self {
        let mut tree = Self::plain(markdown)
            .normalize_inline_syntax_with_link_references(reference_definitions)
            .tree;
        tree.normalize_code_spans();
        tree
    }

    /// Replaces one complete inline-math fragment while retaining every other
    /// fragment's style/link/footnote metadata. The replacement is parsed
    /// through the same inline recognizer so its delimiter and body metadata
    /// stay synchronized with the source text.
    pub fn replace_inline_math_source(&mut self, range: Range<usize>, replacement: &str) -> bool {
        let parsed = Self::from_markdown(replacement);
        let math = parsed
            .fragments
            .iter()
            .find_map(|fragment| fragment.math.clone());
        let mut offset = 0usize;
        for fragment in &mut self.fragments {
            let fragment_range = offset..offset + fragment.text.len();
            offset = fragment_range.end;
            if fragment_range != range || fragment.math.is_none() {
                continue;
            }
            let Some(math) = math else {
                return false;
            };
            fragment.text = replacement.to_owned();
            fragment.math = Some(math);
            return true;
        }
        false
    }

    /// Code-span content normalization:
    /// - CRLF/CR line endings are normalized to LF so inline code can render
    ///   across hard lines in the editor.
    /// - If the content is not entirely spaces and both starts AND ends with
    ///   a single space, those two spaces are stripped.
    fn normalize_code_spans(&mut self) {
        for fragment in &mut self.fragments {
            if fragment.style.code && !fragment.text.is_empty() {
                let mut s = fragment.text.replace("\r\n", "\n").replace('\r', "\n");
                let all_space = s.chars().all(|c| c == ' ');
                if !all_space && s.starts_with(' ') && s.ends_with(' ') {
                    s.remove(0);
                    s.pop();
                }
                fragment.text = s;
            }
        }
        self.normalize_fragments();
    }

    pub fn from_fragments(fragments: Vec<InlineFragment>) -> Self {
        let mut tree = Self { fragments };
        tree.normalize_fragments();
        tree
    }

    pub fn visible_text(&self) -> String {
        let mut text = String::new();
        for fragment in &self.fragments {
            text.push_str(&fragment.text);
        }
        text
    }

    pub fn visible_len(&self) -> usize {
        self.fragments
            .iter()
            .map(|fragment| fragment.text.len())
            .sum()
    }

    pub fn has_source_preserving_links(&self) -> bool {
        self.fragments.iter().any(|fragment| {
            fragment
                .link
                .as_ref()
                .is_some_and(InlineLink::is_source_preserving)
                || fragment.footnote.is_some()
                || fragment.math.is_some()
                || fragment.image.is_some()
        })
    }

    /// Whether any fragment carries an inline `[label](url)` link. Unlike
    /// reference/autolink links these are not "source preserving", but their
    /// `[...](...)` markers are still stripped from the fragment text, so an
    /// edit that re-derives the tree from visible text alone would drop them.
    pub fn has_inline_links(&self) -> bool {
        self.fragments
            .iter()
            .any(|fragment| matches!(fragment.link, Some(InlineLink::Inline { .. })))
    }

    pub fn has_mixed_inline_visuals(&self) -> bool {
        self.fragments.iter().any(|fragment| {
            fragment.math.is_some() || fragment.image.is_some() || fragment.style.has_script()
        })
    }

    pub fn has_footnote_references(&self) -> bool {
        self.fragments
            .iter()
            .any(|fragment| fragment.footnote.is_some())
    }

    pub fn apply_footnote_reference_state(
        &mut self,
        mut resolve: impl FnMut(&str) -> Option<(usize, usize)>,
    ) {
        for fragment in &mut self.fragments {
            let Some(footnote) = fragment.footnote.as_mut() else {
                continue;
            };
            if let Some((ordinal, occurrence_index)) = resolve(&footnote.id) {
                footnote.ordinal = Some(ordinal);
                footnote.occurrence_index = occurrence_index;
                fragment.text = superscript_ordinal(ordinal);
            } else {
                footnote.ordinal = None;
                footnote.occurrence_index = 0;
                fragment.text = footnote.raw_markdown();
            }
        }
        self.normalize_fragments();
    }

    pub fn render_cache(&self) -> InlineRenderCache {
        InlineRenderCache::from_tree(self)
    }

    /// Serialize fragments back to Markdown text with optimal delimiter choices.
    ///
    /// Each fragment's style flags determine which markers surround its text.
    /// This is the export side of the I/O boundary; the internal fragment
    /// representation never stores raw marker characters.
    pub fn serialize_markdown(&self) -> String {
        if self.fragments.is_empty() {
            return String::new();
        }

        let mut output = String::with_capacity(self.visible_len());
        let mut index = 0usize;
        while index < self.fragments.len() {
            if let Some(footnote) = self.fragments[index].footnote.as_ref() {
                output.push_str(&footnote.raw_markdown());
                index += 1;
                continue;
            }

            if let Some(math) = self.fragments[index].math.as_ref() {
                output.push_str(&math.source);
                index += 1;
                continue;
            }

            let link = self.fragments[index].link.as_ref();
            let mut end = index + 1;
            while end < self.fragments.len()
                && self.fragments[end].link.as_ref() == link
                && self.fragments[end].footnote.is_none()
                && self.fragments[end].math.is_none()
            {
                end += 1;
            }

            if let Some(link) = link {
                output.push_str(link.open_marker());
                serialize_fragment_run_markdown_into(&self.fragments[index..end], &mut output);
                if let Some(middle_marker) = link.middle_marker() {
                    output.push_str(middle_marker);
                }
                if let Some(editable_text) = link.editable_text() {
                    output.push_str(&editable_text);
                }
                output.push_str(link.close_marker());
            } else {
                serialize_fragment_run_markdown_into(&self.fragments[index..end], &mut output);
            }

            index = end;
        }

        output
    }

    pub fn markdown_offset_map(&self) -> InlineMarkdownOffsetMap {
        if self.fragments.is_empty() {
            return InlineMarkdownOffsetMap {
                markdown: String::new(),
                visible_to_markdown: vec![0],
                markdown_to_visible: vec![0],
            };
        }

        let mut output = String::new();
        let mut visible_to_markdown = vec![0; self.visible_len() + 1];
        let mut markdown_to_visible = vec![0];
        let mut visible_cursor = 0usize;
        let mut index = 0usize;
        while index < self.fragments.len() {
            if let Some(footnote) = self.fragments[index].footnote.clone() {
                let raw_markdown = footnote.raw_markdown();
                let visible_text = self.fragments[index].text.as_str();
                write_source_preserving_offset_map(
                    visible_text,
                    &raw_markdown,
                    visible_cursor,
                    &mut output,
                    &mut visible_to_markdown,
                    &mut markdown_to_visible,
                );
                visible_cursor += visible_text.len();
                index += 1;
                continue;
            }

            if let Some(math) = self.fragments[index].math.clone() {
                let raw_markdown = math.source;
                let visible_text = self.fragments[index].text.as_str();
                write_source_preserving_offset_map(
                    visible_text,
                    &raw_markdown,
                    visible_cursor,
                    &mut output,
                    &mut visible_to_markdown,
                    &mut markdown_to_visible,
                );
                visible_cursor += visible_text.len();
                index += 1;
                continue;
            }

            let link = self.fragments[index].link.clone();
            let mut end = index + 1;
            while end < self.fragments.len()
                && self.fragments[end].link == link
                && self.fragments[end].footnote.is_none()
                && self.fragments[end].math.is_none()
            {
                end += 1;
            }

            let run_map =
                serialize_fragment_run_markdown_with_offset_map(&self.fragments[index..end]);
            if let Some(link) = link {
                let run_visible_len = run_map.visible_to_markdown.len().saturating_sub(1);
                let link_start = output.len();
                let editable_text = link.editable_text();
                output.push_str(link.open_marker());
                output.push_str(run_map.markdown());
                if let Some(middle_marker) = link.middle_marker() {
                    output.push_str(middle_marker);
                }
                if let Some(editable_text) = editable_text.as_deref() {
                    output.push_str(editable_text);
                }
                output.push_str(link.close_marker());
                let link_end = output.len();
                let label_markdown_start = link_start + link.open_marker().len();

                for local_visible in 0..=run_visible_len {
                    visible_to_markdown[visible_cursor + local_visible] =
                        label_markdown_start + run_map.visible_to_markdown_offset(local_visible);
                }

                markdown_to_visible.resize(link_end + 1, visible_cursor);
                for local in 0..=link.open_marker().len() {
                    markdown_to_visible[link_start + local] = visible_cursor;
                }
                for local_markdown in 0..run_map.markdown().len() {
                    markdown_to_visible[label_markdown_start + local_markdown] =
                        visible_cursor + run_map.markdown_to_visible_offset(local_markdown);
                }

                let label_markdown_end = label_markdown_start + run_map.markdown().len();
                markdown_to_visible[label_markdown_end] = visible_cursor + run_visible_len;

                let suffix_start = label_markdown_end;
                let suffix_len = link.middle_marker().map(str::len).unwrap_or(0)
                    + editable_text.as_ref().map(String::len).unwrap_or(0)
                    + link.close_marker().len();
                for local in 0..=suffix_len {
                    markdown_to_visible[suffix_start + local] = visible_cursor + run_visible_len;
                }
                visible_cursor += run_visible_len;
            } else {
                let run_start = output.len();
                output.push_str(run_map.markdown());
                let run_end = output.len();

                let run_visible_len = run_map.visible_to_markdown.len().saturating_sub(1);
                for local_visible in 0..=run_visible_len {
                    visible_to_markdown[visible_cursor + local_visible] =
                        run_start + run_map.visible_to_markdown_offset(local_visible);
                }

                markdown_to_visible.resize(run_end + 1, visible_cursor);
                for local_markdown in 0..=run_map.markdown().len() {
                    markdown_to_visible[run_start + local_markdown] =
                        visible_cursor + run_map.markdown_to_visible_offset(local_markdown);
                }
                visible_cursor += run_visible_len;
            }

            index = end;
        }

        InlineMarkdownOffsetMap {
            markdown: output,
            visible_to_markdown,
            markdown_to_visible,
        }
    }
}

/// 为脚注、公式等保真原子片段写入严格对齐 UTF-8 字符边界的双向偏移映射。
///
/// 可见文本与源码相同时按字符边界 1:1 映射；不同时（如已解析脚注显示为上标 `¹` 而源码为 `[^注1]`），
/// 严禁做字节比例插值（会落入多字节 UTF-8 字符内部引发切片 panic），改为将整个片段视为原子令牌：
/// 起点与内部偏移映射到起点，终点映射到终点，保持单调且不拆裂源码语法。
fn write_source_preserving_offset_map(
    visible_text: &str,
    raw_markdown: &str,
    visible_cursor: usize,
    output: &mut String,
    visible_to_markdown: &mut [usize],
    markdown_to_visible: &mut Vec<usize>,
) {
    let raw_len = raw_markdown.len();
    let run_visible_len = visible_text.len();
    let run_start = output.len();
    output.push_str(raw_markdown);
    let run_end = output.len();
    markdown_to_visible.resize(run_end + 1, visible_cursor);

    if visible_text == raw_markdown {
        for local_visible in 0..=run_visible_len {
            visible_to_markdown[visible_cursor + local_visible] =
                run_start + clamp_to_char_boundary(raw_markdown, local_visible);
        }
        for local_markdown in 0..=raw_len {
            markdown_to_visible[run_start + local_markdown] =
                visible_cursor + clamp_to_char_boundary(visible_text, local_markdown);
        }
        return;
    }

    for local_visible in 0..=run_visible_len {
        visible_to_markdown[visible_cursor + local_visible] =
            if run_visible_len == 0 || local_visible < run_visible_len {
                run_start
            } else {
                run_end
            };
    }
    for local_markdown in 0..=raw_len {
        markdown_to_visible[run_start + local_markdown] =
            if raw_len == 0 || local_markdown < raw_len {
                visible_cursor
            } else {
                visible_cursor + run_visible_len
            };
    }
}

#[cfg(test)]
mod tests {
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

        // 选区覆盖完整上标时应精准映射到完整 `[^注1]` 源码范围。
        let vis = tree.visible_text();
        let sup_start = vis.find('¹').unwrap_or(0);
        let sup_end = sup_start + '¹'.len_utf8();
        let md_range = map.visible_to_markdown_range(sup_start..sup_end);
        assert_eq!(&map.markdown()[md_range], "[^注1]");

        // 未解析的多字节脚注（可见文本等于源码）保持 1:1 合法边界映射。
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
}
