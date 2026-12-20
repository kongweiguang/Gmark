// @author kongweiguang

//! Language-specific delimiter recognition for the shared line scanner.

use crate::SourceLanguage;
use crate::lexical_state::{LexicalLineState, LexicalPieceKind};

pub(crate) fn starts_with(bytes: &[u8], index: usize, needle: &[u8]) -> bool {
    bytes
        .get(index..)
        .is_some_and(|tail| tail.starts_with(needle))
}

pub(crate) fn hash_suffix(bytes: &[u8], index: usize, hashes: u8) -> bool {
    let count = usize::from(hashes);
    bytes
        .get(index..index.saturating_add(count))
        .is_some_and(|suffix| suffix.len() == count && suffix.iter().all(|byte| *byte == b'#'))
}

pub(crate) fn is_escaped(bytes: &[u8], index: usize) -> bool {
    let mut slashes = 0;
    let mut cursor = index;
    while cursor > 0 && bytes.get(cursor - 1) == Some(&b'\\') {
        slashes += 1;
        cursor -= 1;
    }
    slashes % 2 == 1
}

pub(crate) fn lua_open_length(bytes: &[u8], index: usize) -> Option<(usize, u8)> {
    if bytes.get(index) != Some(&b'[') {
        return None;
    }
    let mut cursor = index + 1;
    while bytes.get(cursor) == Some(&b'=') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'[') {
        return None;
    }
    let eqs = u8::try_from(cursor - index - 1).ok()?;
    Some((cursor + 1 - index, eqs))
}

pub(crate) fn lua_close_length(bytes: &[u8], index: usize, eqs: u8) -> Option<usize> {
    if bytes.get(index) != Some(&b']') {
        return None;
    }
    let mut cursor = index + 1;
    for _ in 0..eqs {
        if bytes.get(cursor) != Some(&b'=') {
            return None;
        }
        cursor += 1;
    }
    (bytes.get(cursor) == Some(&b']')).then_some(cursor + 1 - index)
}

pub(crate) fn rust_raw_open(bytes: &[u8], index: usize) -> Option<(usize, u8)> {
    let mut cursor = index;
    if matches!(bytes.get(cursor), Some(b'b' | b'c')) {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'r') {
        return None;
    }
    cursor += 1;
    let hash_start = cursor;
    while bytes.get(cursor) == Some(&b'#') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let hashes = u8::try_from(cursor - hash_start).ok()?;
    Some((cursor + 1 - index, hashes))
}

pub(crate) fn block_comment_open(
    language: SourceLanguage,
    bytes: &[u8],
    index: usize,
) -> Option<(usize, LexicalLineState, LexicalPieceKind)> {
    if matches!(
        language,
        SourceLanguage::Html | SourceLanguage::Xml | SourceLanguage::Vue | SourceLanguage::Svelte
    ) && starts_with(bytes, index, b"<!--")
    {
        return Some((4, LexicalLineState::HtmlComment, LexicalPieceKind::Comment));
    }
    if supports_c_block_comments(language) && starts_with(bytes, index, b"/*") {
        return Some((2, LexicalLineState::BlockComment, LexicalPieceKind::Comment));
    }
    // Haskell-style comments are recognized globally for embedded snippets as well.
    if starts_with(bytes, index, b"{-") {
        return Some((
            2,
            LexicalLineState::HaskellBlockComment,
            LexicalPieceKind::Comment,
        ));
    }
    None
}

fn supports_c_block_comments(language: SourceLanguage) -> bool {
    !matches!(
        language,
        SourceLanguage::PlainText
            | SourceLanguage::Markdown
            | SourceLanguage::Diff
            | SourceLanguage::Batch
            | SourceLanguage::Ini
            | SourceLanguage::Toml
            | SourceLanguage::Yaml
            | SourceLanguage::Python
            | SourceLanguage::Bash
            | SourceLanguage::Ruby
            | SourceLanguage::Mermaid
            | SourceLanguage::Typst
    )
}

pub(crate) fn supports_triple_quotes(language: SourceLanguage) -> bool {
    matches!(
        language,
        SourceLanguage::Python
            | SourceLanguage::GraphQL
            | SourceLanguage::Kotlin
            | SourceLanguage::Scala
            | SourceLanguage::Swift
            | SourceLanguage::Zig
    )
}

pub(crate) fn supports_template(language: SourceLanguage) -> bool {
    matches!(
        language,
        SourceLanguage::JavaScript
            | SourceLanguage::JavaScriptJsx
            | SourceLanguage::TypeScript
            | SourceLanguage::TypeScriptTsx
            | SourceLanguage::Vue
            | SourceLanguage::Svelte
    )
}

pub(crate) fn should_start_single_quote(
    language: SourceLanguage,
    line: &str,
    index: usize,
) -> bool {
    if language != SourceLanguage::Rust {
        return true;
    }
    let bytes = line.as_bytes();
    let Some(&next) = bytes.get(index + 1) else {
        return false;
    };
    if next == b'\\' {
        return true;
    }
    // A Rust char literal has its closing quote immediately after one UTF-8 character;
    // a lifetime ('a) does not. This also covers punctuation and Unicode char literals.
    let rest = line.get(index + 1..).unwrap_or_default();
    let Some(first) = rest.chars().next() else {
        return false;
    };
    rest.get(first.len_utf8()..)
        .is_some_and(|tail| tail.starts_with('\''))
}

pub(crate) fn line_comment_length(
    language: SourceLanguage,
    line: &str,
    index: usize,
) -> Option<usize> {
    let bytes = line.as_bytes();
    let rest = &bytes[index..];
    let c_like = matches!(
        language,
        SourceLanguage::Rust
            | SourceLanguage::JavaScript
            | SourceLanguage::JavaScriptJsx
            | SourceLanguage::TypeScript
            | SourceLanguage::TypeScriptTsx
            | SourceLanguage::C
            | SourceLanguage::Cpp
            | SourceLanguage::CSharp
            | SourceLanguage::Css
            | SourceLanguage::Scss
            | SourceLanguage::Go
            | SourceLanguage::Java
            | SourceLanguage::Kotlin
            | SourceLanguage::Scala
            | SourceLanguage::Swift
            | SourceLanguage::Php
            | SourceLanguage::Protobuf
            | SourceLanguage::GraphQL
            | SourceLanguage::Zig
            | SourceLanguage::Nix
            | SourceLanguage::Vue
            | SourceLanguage::Svelte
    );
    if c_like && rest.starts_with(b"//") {
        return Some(2);
    }
    if matches!(
        language,
        SourceLanguage::Python
            | SourceLanguage::Bash
            | SourceLanguage::Ruby
            | SourceLanguage::Yaml
            | SourceLanguage::Toml
            | SourceLanguage::Ini
            | SourceLanguage::GraphQL
            | SourceLanguage::Containerfile
            | SourceLanguage::Nix
            | SourceLanguage::PowerShell
    ) && rest.starts_with(b"#")
    {
        return Some(1);
    }
    if matches!(language, SourceLanguage::Sql | SourceLanguage::Lua) && rest.starts_with(b"--") {
        return Some(2);
    }
    if language == SourceLanguage::Ini && rest.starts_with(b";") {
        return Some(1);
    }
    if language == SourceLanguage::Batch {
        if rest.starts_with(b"::") && line[..index].trim().is_empty() {
            return Some(2);
        }
        if rest.len() >= 4
            && rest[..3].eq_ignore_ascii_case(b"REM")
            && rest[3].is_ascii_whitespace()
            && (index == 0 || bytes[index - 1].is_ascii_whitespace())
        {
            return Some(4);
        }
    }
    None
}
