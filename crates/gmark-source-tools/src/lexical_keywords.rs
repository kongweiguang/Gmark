// @author kongweiguang

//! Static keyword tables kept separate from the byte scanner to make updates auditable.

use crate::SourceLanguage;

pub(crate) use crate::lexical_keyword_tables::{
    BATCH, COMMON, GO, GRAPHQL, JAVASCRIPT, KOTLIN, NIX, PROTOBUF, PYTHON, RUST, SCALA, SQL, ZIG,
};

pub(crate) fn is_keyword(language: SourceLanguage, word: &str) -> bool {
    keywords(language)
        .iter()
        .any(|candidate| keyword_eq(language, candidate, word))
}

pub(crate) fn is_constant(language: SourceLanguage, word: &str) -> bool {
    let insensitive = matches!(
        language,
        SourceLanguage::Sql | SourceLanguage::Batch | SourceLanguage::PowerShell
    );
    [
        "true",
        "false",
        "null",
        "none",
        "nil",
        "undefined",
        "True",
        "False",
        "None",
    ]
    .iter()
    .any(|candidate| {
        if insensitive {
            candidate.eq_ignore_ascii_case(word)
        } else {
            *candidate == word
        }
    }) || (language == SourceLanguage::Go && word == "iota")
}

pub(crate) fn supports_pascal_types(language: SourceLanguage) -> bool {
    !matches!(
        language,
        SourceLanguage::PlainText
            | SourceLanguage::Diff
            | SourceLanguage::Ini
            | SourceLanguage::Toml
            | SourceLanguage::Yaml
            | SourceLanguage::Batch
            | SourceLanguage::Markdown
            | SourceLanguage::Mermaid
    )
}

fn keyword_eq(language: SourceLanguage, candidate: &str, word: &str) -> bool {
    if matches!(
        language,
        SourceLanguage::Sql | SourceLanguage::Batch | SourceLanguage::PowerShell
    ) {
        candidate.eq_ignore_ascii_case(word)
    } else {
        candidate == word
    }
}

fn keywords(language: SourceLanguage) -> &'static [&'static str] {
    match language {
        SourceLanguage::Rust => RUST,
        SourceLanguage::Python => PYTHON,
        SourceLanguage::JavaScript
        | SourceLanguage::JavaScriptJsx
        | SourceLanguage::TypeScript
        | SourceLanguage::TypeScriptTsx
        | SourceLanguage::Vue
        | SourceLanguage::Svelte => JAVASCRIPT,
        SourceLanguage::Go => GO,
        SourceLanguage::Sql => SQL,
        SourceLanguage::Kotlin => KOTLIN,
        SourceLanguage::Zig => ZIG,
        SourceLanguage::Scala => SCALA,
        SourceLanguage::Protobuf => PROTOBUF,
        SourceLanguage::GraphQL => GRAPHQL,
        SourceLanguage::Batch => BATCH,
        SourceLanguage::Nix => NIX,
        _ => COMMON,
    }
}
