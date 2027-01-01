// @author kongweiguang

use gmark_infrastructure::spellcheck::{HarperSpellchecker, check_spelling};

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
