// @author kongweiguang

use crate::{ByteRange, SourceLanguage};
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(any(
    feature = "code-highlight-official",
    feature = "code-highlight-config",
    feature = "code-highlight-extra"
))]
pub(crate) use crate::highlight_registry::configure_highlights;
#[cfg(feature = "code-highlight-core")]
use crate::highlight_registry::{CODE_HIGHLIGHT_REGISTRY, tree_sitter_highlight, typst_highlight};

/// The adapter can be mapped to a stable semantic token category with a theme color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TokenClass {
    Comment,
    Keyword,
    String,
    Number,
    Type,
    Function,
    Constant,
    Variable,
    Property,
    Operator,
    Punctuation,
}

/// A semantic-highlighted token that is positioned based on the UTF-8 byte range of the source code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: ByteRange,
    pub class: TokenClass,
}

/// The engine path used for highlighting this time has no side effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightEngine {
    /// JSON uses a robust lexical scanning mechanism to handle cases where the visible lines are incomplete.
    JsonFallback,
    /// Tree-sitter has successfully executed the query based on the specified grammar.
    TreeSitter,
    /// Typst uses the official `typst-syntax` syntax analyzer for highlighting purposes.
    TypstSyntax,
    /// When no grammar rules are applied, the pure Rust syntax is highlighted. Comments, strings, and keywords are also retained as such.
    LexicalFallback,
    /// Fallback for security purposes when grammar is not enabled, parsing fails, or the language is unknown.
    PlainTextFallback,
}

/// Semantic highlighting results; conversions for UI themes, TextRuns, etc. are handled by the adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightResult {
    pub language: SourceLanguage,
    pub spans: Vec<HighlightSpan>,
    pub engine: HighlightEngine,
}

/// Highlighted code sections; languages that are unknown or missing are displayed as plain text.
pub fn highlight_fenced_code(language_info: Option<&str>, source: &str) -> HighlightResult {
    let language =
        SourceLanguage::from_fence_info(language_info).unwrap_or(SourceLanguage::PlainText);
    highlight_source(language, source)
}

/// The identified source code is highlighted. All inputs return results, and no errors or side effects occur when the grammar cannot be used.
pub fn highlight_source(language: SourceLanguage, source: &str) -> HighlightResult {
    highlight_source_inner(language, source, None).unwrap_or(HighlightResult {
        language,
        spans: Vec::new(),
        engine: HighlightEngine::PlainTextFallback,
    })
}

/// The backend source code analysis receives a cancel signal from the caller. When canceling, some tokens may not be released, or pure text results may be reported incorrectly.
pub fn highlight_source_cancellable(
    language: SourceLanguage,
    source: &str,
    cancellation: &AtomicUsize,
) -> Option<HighlightResult> {
    highlight_source_inner(language, source, Some(cancellation))
}

/// Regular and cancelable entries share the same resolution rules, preventing changes in shading semantics during backend processing.
fn highlight_source_inner(
    language: SourceLanguage,
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<HighlightResult> {
    if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0) {
        return None;
    }
    if matches!(language, SourceLanguage::Json | SourceLanguage::JsonLines) {
        let spans = json_highlight_fallback(source);
        if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0) {
            return None;
        }
        return Some(HighlightResult {
            language,
            spans,
            engine: HighlightEngine::JsonFallback,
        });
    }

    #[cfg(feature = "code-highlight-core")]
    if language == SourceLanguage::Typst {
        let spans = typst_highlight(source, cancellation)?;
        return Some(HighlightResult {
            language,
            spans,
            engine: HighlightEngine::TypstSyntax,
        });
    }

    #[cfg(feature = "code-highlight-core")]
    if let Some(config) = CODE_HIGHLIGHT_REGISTRY.config_for(language)
        && let Some(spans) = tree_sitter_highlight(config, source, cancellation)
    {
        return Some(HighlightResult {
            language,
            spans,
            engine: HighlightEngine::TreeSitter,
        });
    }

    if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0) {
        return None;
    }
    if crate::lexical_fallback::supports_lexical_fallback(language) {
        let spans =
            crate::lexical_fallback::highlight_lexical_cancellable(language, source, cancellation)?;
        return Some(HighlightResult {
            language,
            spans,
            engine: HighlightEngine::LexicalFallback,
        });
    }
    Some(HighlightResult {
        language,
        spans: Vec::new(),
        engine: HighlightEngine::PlainTextFallback,
    })
}

/// Lightweight lexical scanning of JSON fragments: Only stable tokens are recognized; it is not required that the input be a complete document.
fn json_highlight_fallback(source: &str) -> Vec<HighlightSpan> {
    let bytes = source.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                let start = index;
                index += 2;
                while bytes.get(index).is_some_and(|byte| *byte != b'\n') {
                    index += 1;
                }
                push_highlight_span(&mut spans, source, start, index, TokenClass::Comment);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let start = index;
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = index.saturating_add(2).min(bytes.len());
                push_highlight_span(&mut spans, source, start, index, TokenClass::Comment);
            }
            b'"' => {
                let start = index;
                index += 1;
                let mut escaped = false;
                while let Some(&byte) = bytes.get(index) {
                    index += 1;
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        break;
                    }
                }
                let mut next = index;
                while bytes
                    .get(next)
                    .is_some_and(|byte| byte.is_ascii_whitespace())
                {
                    next += 1;
                }
                let class = if bytes.get(next) == Some(&b':') {
                    TokenClass::Property
                } else {
                    TokenClass::String
                };
                push_highlight_span(&mut spans, source, start, index, class);
            }
            b'-' | b'0'..=b'9' => {
                let start = index;
                index += 1;
                while bytes.get(index).is_some_and(|byte| {
                    matches!(*byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                }) {
                    index += 1;
                }
                push_highlight_span(&mut spans, source, start, index, TokenClass::Number);
            }
            b't' if source
                .get(index..)
                .is_some_and(|tail| tail.starts_with("true")) =>
            {
                push_highlight_span(&mut spans, source, index, index + 4, TokenClass::Constant);
                index += 4;
            }
            b'f' if source
                .get(index..)
                .is_some_and(|tail| tail.starts_with("false")) =>
            {
                push_highlight_span(&mut spans, source, index, index + 5, TokenClass::Constant);
                index += 5;
            }
            b'n' if source
                .get(index..)
                .is_some_and(|tail| tail.starts_with("null")) =>
            {
                push_highlight_span(&mut spans, source, index, index + 4, TokenClass::Constant);
                index += 4;
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                push_highlight_span(
                    &mut spans,
                    source,
                    index,
                    index + 1,
                    TokenClass::Punctuation,
                );
                index += 1;
            }
            _ => index += 1,
        }
    }
    spans
}

pub(crate) fn push_highlight_span(
    spans: &mut Vec<HighlightSpan>,
    source: &str,
    start: usize,
    end: usize,
    class: TokenClass,
) {
    if start >= end {
        return;
    }
    let Ok(range) = ByteRange::from_source_offsets(source, start, end) else {
        return;
    };
    if let Some(last) = spans.last_mut()
        && last.class == class
        && last.range.end() == range.start()
    {
        last.range = ByteRange::new(last.range.start(), range.end()).unwrap_or(last.range);
        return;
    }
    spans.push(HighlightSpan { range, class });
}
