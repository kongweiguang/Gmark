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

/// 适配器可映射到主题色的稳定语义 token 类别。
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

/// 一个按源码 UTF-8 byte range 定位的语义高亮 token。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: ByteRange,
    pub class: TokenClass,
}

/// 本次高亮所采用的无副作用引擎路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightEngine {
    /// JSON 使用稳定词法扫描，以支持不完整的可见行片段。
    JsonFallback,
    /// 已成功运行对应 grammar 的 Tree-sitter highlights query。
    TreeSitter,
    /// Typst 使用官方 `typst-syntax` 语法分析器高亮。
    TypstSyntax,
    /// 无 grammar 时使用纯 Rust 词法表高亮，保留注释、字符串和关键字。
    LexicalFallback,
    /// 未启用 grammar、解析失败或语言未知时的安全空 token 回退。
    PlainTextFallback,
}

/// 语义高亮结果；UI 主题、TextRun 等转换由适配器负责。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightResult {
    pub language: SourceLanguage,
    pub spans: Vec<HighlightSpan>,
    pub engine: HighlightEngine,
}

/// 高亮代码围栏；未知或缺失语言明确退回为 plain text。
pub fn highlight_fenced_code(language_info: Option<&str>, source: &str) -> HighlightResult {
    let language =
        SourceLanguage::from_fence_info(language_info).unwrap_or(SourceLanguage::PlainText);
    highlight_source(language, source)
}

/// 高亮已识别的源码。所有输入都返回结果，不能使用 grammar 时不会产生错误或副作用。
pub fn highlight_source(language: SourceLanguage, source: &str) -> HighlightResult {
    highlight_source_inner(language, source, None).unwrap_or(HighlightResult {
        language,
        spans: Vec::new(),
        engine: HighlightEngine::PlainTextFallback,
    })
}

/// 后台源码分析接受调用方取消信号，取消时不发布部分 token 或误报纯文本结果。
pub fn highlight_source_cancellable(
    language: SourceLanguage,
    source: &str,
    cancellation: &AtomicUsize,
) -> Option<HighlightResult> {
    highlight_source_inner(language, source, Some(cancellation))
}

/// 常规与可取消入口共用解析规则，避免后台处理改变着色语义。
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

/// JSON 片段的轻量词法扫描：只识别稳定 token，不要求输入是完整文档。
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
