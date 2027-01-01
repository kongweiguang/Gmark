// @author kongweiguang

use gmark_plugin_markdown::spellcheck::{HarperSpellchecker, check_spelling};

#[test]
fn reports_utf8_byte_ranges_and_replacements() {
    let text = "中文 sentnce";
    let diagnostics = check_spelling(text);
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| &text[diagnostic.range.clone()] == "sentnce")
        .expect("misspelling should be reported");
    assert!(diagnostic.range.start >= "中文 ".len());
    assert!(
        diagnostic
            .replacements
            .iter()
            .any(|value| value == "sentence")
    );
    assert_eq!(HarperSpellchecker.check_spelling(text), diagnostics);
}

#[test]
fn markdown_free_code_like_identifier_does_not_break_utf8_mapping() {
    let text = "café funciton";
    for diagnostic in check_spelling(text) {
        assert!(text.is_char_boundary(diagnostic.range.start));
        assert!(text.is_char_boundary(diagnostic.range.end));
    }
}

#[test]
fn chinese_only_text_is_left_untouched_by_the_english_dictionary() {
    assert!(check_spelling("这是一个本地优先的中文文档。").is_empty());
}

#[test]
fn unicode_prefix_keeps_replacement_text_and_byte_ranges_stable() {
    let text = "🙂 café sentnce";
    let diagnostic = check_spelling(text)
        .into_iter()
        .find(|diagnostic| diagnostic.original == "sentnce")
        .expect("Harper should report the English misspelling");

    assert_eq!(&text[diagnostic.range.clone()], "sentnce");
    assert!(
        diagnostic
            .replacements
            .iter()
            .any(|value| value == "sentence")
    );
}

// Zero-ML default curated dictionary accepts both US/UK English and `ok`;
// optional `spellcheck-harper` uses upstream `Dialect::American`.
#[cfg(not(feature = "spellcheck-harper"))]
#[test]
fn real_english_markdown_prose_has_zero_false_positives_and_catches_typos() {
    let clean_prose = "\
Hello! This is a real multi-sentence English note that can be edited offline. \
If you are on a small screen, it isn't hard to read what he wrote or what she's saying. \
In fact, we're sure he's already been able to optimize our organization's favourite colour \
catalogue and centre layout under tight constraints. \
I'm glad we've had information from men, women, and children across the community — \
teachers, others, and the president can't complain when everything works as expected. \
I've checked yesterday and tomorrow: I'll keep thanks ready because I'd like to accommodate \
every user, whether they're using US or UK behaviour (e.g. analyse, programme, cancelled, \
labelled, modelled, travelling, grey, etc.). \
We'll share it'll be fine, they'll love it, they've got it, they'd agree, you'll see, \
you'd know, and there's no problem at all — ok, go by me or him or her or us, am I right?";
    let clean_diags = check_spelling(clean_prose);
    assert!(
        clean_diags.is_empty(),
        "expected zero false positives on clean English prose, got: {clean_diags:?}"
    );

    let typo_sample =
        "The sentnce has a funciton that was mispelled, seperate, and definately hard to recieve.";
    let flagged: Vec<String> = check_spelling(typo_sample)
        .into_iter()
        .map(|d| d.original)
        .collect();
    for expected in [
        "sentnce",
        "funciton",
        "mispelled",
        "seperate",
        "definately",
        "recieve",
    ] {
        assert!(
            flagged.iter().any(|word| word == expected),
            "expected typo `{expected}` to be flagged, got: {flagged:?}"
        );
    }
}

// Zero-ML default curated dictionary includes GMark product/doc terms;
// optional `spellcheck-harper` uses upstream `FstDictionary::curated()`.
#[cfg(not(feature = "spellcheck-harper"))]
#[test]
fn gmark_docs_markdown_prose_has_zero_false_positives() {
    let docs_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gmark-docs/markdown");
    let mut entries = std::fs::read_dir(&docs_dir)
        .expect("read gmark-docs/markdown")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect::<Vec<_>>();
    entries.sort();
    assert!(!entries.is_empty(), "expected demo markdown files");

    let mut unexpected = Vec::new();
    for path in entries {
        let raw = std::fs::read_to_string(&path).expect("read demo markdown");
        let prose = extract_markdown_prose(&raw);
        for diag in check_spelling(&prose) {
            unexpected.push((
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                diag.original,
            ));
        }
    }
    assert!(
        unexpected.is_empty(),
        "expected zero false positives across gmark-docs/markdown/*.md, got: {unexpected:?}"
    );

    // Explicit regression check for product names visible in live screenshots.
    assert!(
        check_spelling("Gmark renders Mermaid diagrams and Typst documents with callouts.")
            .is_empty()
    );
}

#[cfg(not(feature = "spellcheck-harper"))]
fn extract_markdown_prose(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_fence = false;
    let mut in_math_block = false;
    let mut in_frontmatter = raw.starts_with("---\n");
    let mut skip_first = in_frontmatter;

    for line in raw.lines() {
        let trimmed = line.trim_start();
        if in_frontmatter {
            if skip_first {
                skip_first = false;
                continue;
            }
            if trimmed == "---" {
                in_frontmatter = false;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("$$") {
            if rest.is_empty() || !rest.contains("$$") {
                in_math_block = !in_math_block;
            }
            continue;
        }
        if in_math_block || trimmed.starts_with("<!--") {
            continue;
        }
        // Strip inline code, inline math, HTML tags, footnote refs, and markdown link targets.
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '`' => {
                    for next in chars.by_ref() {
                        if next == '`' {
                            break;
                        }
                    }
                    out.push(' ');
                }
                '$' => {
                    for next in chars.by_ref() {
                        if next == '$' {
                            break;
                        }
                    }
                    out.push(' ');
                }
                '<' => {
                    for next in chars.by_ref() {
                        if next == '>' {
                            break;
                        }
                    }
                    out.push(' ');
                }
                ']' if chars.peek() == Some(&'(') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == ')' {
                            break;
                        }
                    }
                    out.push(' ');
                }
                '[' if chars.peek() == Some(&'^') => {
                    for next in chars.by_ref() {
                        if next == ']' {
                            break;
                        }
                    }
                    out.push(' ');
                }
                _ => out.push(ch),
            }
        }
        out.push('\n');
    }
    out
}
