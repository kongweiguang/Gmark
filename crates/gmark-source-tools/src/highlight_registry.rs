// @author kongweiguang

//! Tree-sitter 高亮注册表与全量捕获名到语义 `TokenClass` 映射。

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::AtomicUsize;

use tree_sitter_highlight::{Highlight, HighlightConfiguration, HighlightEvent, Highlighter};

use crate::SourceLanguage;
use crate::highlight::{HighlightSpan, TokenClass, push_highlight_span};

const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "boolean",
    "character",
    "comment",
    "conditional",
    "constant",
    "constant.builtin",
    "constructor",
    "embedded",
    "field",
    "float",
    "function",
    "function.builtin",
    "keyword",
    "label",
    "method",
    "module",
    "name",
    "number",
    "operator",
    "parameter",
    "preproc",
    "property",
    "property.builtin",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "repeat",
    "storageclass",
    "string",
    "string.special",
    "tag",
    "type",
    "type.builtin",
    "variable",
    "variable.builtin",
    "variable.member",
    "variable.parameter",
    "text.title",
    "text.literal",
    "text.uri",
    "text.reference",
    "text.emphasis",
    "text.strong",
    "string.escape",
    "markup.marker",
];

type LazyHighlightConfig = LazyLock<Option<HighlightConfiguration>>;

pub(crate) struct HighlightRegistry {
    configs: HashMap<SourceLanguage, LazyHighlightConfig>,
    inline_config: LazyHighlightConfig,
}

pub(crate) static CODE_HIGHLIGHT_REGISTRY: LazyLock<HighlightRegistry> =
    LazyLock::new(HighlightRegistry::new);

impl HighlightRegistry {
    /// 首次遇到围栏只登记构造器，避免界面线程同时为所有语言编译查询。
    fn new() -> Self {
        #[cfg(feature = "code-highlight-official")]
        let inline_config: LazyHighlightConfig =
            LazyLock::new(crate::highlight_configs::build_markdown_inline_config);
        #[cfg(not(feature = "code-highlight-official"))]
        let inline_config: LazyHighlightConfig = LazyLock::new(|| None);
        let configs = build_language_configs();
        Self {
            configs,
            inline_config,
        }
    }

    /// 同一语言在并发调用下只编译一次，失败也缓存，纯文本不触发任何语法构建。
    pub(crate) fn config_for(&self, language: SourceLanguage) -> Option<&HighlightConfiguration> {
        LazyLock::force(self.configs.get(&language)?).as_ref()
    }

    fn config_for_injection(&self, language_name: &str) -> Option<&HighlightConfiguration> {
        if language_name.eq_ignore_ascii_case("markdown_inline") {
            return self.inline_config.as_ref();
        }
        SourceLanguage::from_alias(language_name).and_then(|language| self.config_for(language))
    }
}

fn build_language_configs() -> HashMap<SourceLanguage, LazyHighlightConfig> {
    #[cfg(any(
        feature = "code-highlight-official",
        feature = "code-highlight-config",
        feature = "code-highlight-extra"
    ))]
    {
        let mut configs = HashMap::new();
        #[cfg(feature = "code-highlight-official")]
        {
            register_config(
                &mut configs,
                SourceLanguage::Rust,
                crate::highlight_configs::build_rust_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::JavaScript,
                crate::highlight_configs::build_javascript_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::JavaScriptJsx,
                crate::highlight_configs::build_jsx_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::TypeScript,
                crate::highlight_configs::build_typescript_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::TypeScriptTsx,
                crate::highlight_configs::build_tsx_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Json,
                crate::highlight_configs::build_json_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Markdown,
                crate::highlight_configs::build_markdown_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Bash,
                crate::highlight_configs::build_bash_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::C,
                crate::highlight_configs::build_c_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Cpp,
                crate::highlight_configs::build_cpp_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::CSharp,
                crate::highlight_configs::build_csharp_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Css,
                crate::highlight_configs::build_css_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Go,
                crate::highlight_configs::build_go_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Html,
                crate::highlight_configs::build_html_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Java,
                crate::highlight_configs::build_java_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Php,
                crate::highlight_configs::build_php_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Python,
                crate::highlight_configs::build_python_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Ruby,
                crate::highlight_configs::build_ruby_config,
            );
        }
        #[cfg(feature = "code-highlight-config")]
        {
            register_config(
                &mut configs,
                SourceLanguage::Yaml,
                crate::highlight_configs::build_yaml_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Toml,
                crate::highlight_configs::build_toml_config,
            );
        }
        #[cfg(feature = "code-highlight-extra")]
        {
            register_config(
                &mut configs,
                SourceLanguage::Sql,
                crate::highlight_configs::build_sql_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Lua,
                crate::highlight_configs::build_lua_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Swift,
                crate::highlight_configs::build_swift_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::PowerShell,
                crate::highlight_configs::build_powershell_config,
            );
            register_config(
                &mut configs,
                SourceLanguage::Containerfile,
                crate::highlight_configs::build_containerfile_config,
            );
        }
        configs
    }

    #[cfg(not(any(
        feature = "code-highlight-official",
        feature = "code-highlight-config",
        feature = "code-highlight-extra"
    )))]
    {
        HashMap::new()
    }
}

#[cfg(any(
    feature = "code-highlight-official",
    feature = "code-highlight-config",
    feature = "code-highlight-extra"
))]
/// 登记轻量函数指针，保留嵌入语言与独立调用共用同一份查询缓存的契约。
fn register_config(
    configs: &mut HashMap<SourceLanguage, LazyHighlightConfig>,
    language: SourceLanguage,
    build: fn() -> Option<HighlightConfiguration>,
) {
    configs.insert(language, LazyLock::new(build));
}

#[cfg(any(
    feature = "code-highlight-official",
    feature = "code-highlight-config",
    feature = "code-highlight-extra"
))]
pub(crate) fn configure_highlights(
    language: tree_sitter::Language,
    name: &'static str,
    highlights_query: &str,
    injections_query: &str,
    locals_query: &str,
) -> Option<HighlightConfiguration> {
    let mut config = HighlightConfiguration::new(
        language,
        name,
        highlights_query,
        injections_query,
        locals_query,
    )
    .ok()?;
    config.configure(HIGHLIGHT_NAMES);
    Some(config)
}

pub(crate) fn tree_sitter_highlight(
    config: &HighlightConfiguration,
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<HighlightSpan>> {
    let mut highlighter = Highlighter::new();
    let events = highlighter
        .highlight(config, source.as_bytes(), cancellation, |language_name| {
            CODE_HIGHLIGHT_REGISTRY.config_for_injection(language_name)
        })
        .ok()?;
    let mut spans = Vec::new();
    let mut active: Vec<Option<TokenClass>> = Vec::new();
    for event in events {
        match event.ok()? {
            HighlightEvent::Source { start, end } => {
                if let Some(Some(class)) = active.last().copied() {
                    push_highlight_span(&mut spans, source, start, end, class);
                }
            }
            HighlightEvent::HighlightStart(highlight) => {
                active.push(class_for_highlight(highlight));
            }
            HighlightEvent::HighlightEnd => {
                active.pop();
            }
        }
    }
    Some(spans)
}

fn class_for_highlight(highlight: Highlight) -> Option<TokenClass> {
    let name = HIGHLIGHT_NAMES.get(highlight.0)?;
    Some(match *name {
        "comment" => TokenClass::Comment,
        "keyword" | "tag" | "conditional" | "repeat" | "preproc" | "storageclass" => {
            TokenClass::Keyword
        }
        "string" | "string.special" | "string.escape" | "character" | "embedded" => {
            TokenClass::String
        }
        "number" | "float" => TokenClass::Number,
        "type" | "type.builtin" | "module" => TokenClass::Type,
        "function" | "function.builtin" | "method" | "constructor" => TokenClass::Function,
        "constant" | "constant.builtin" | "boolean" | "label" => TokenClass::Constant,
        "variable" | "variable.builtin" | "variable.parameter" | "parameter" | "name" => {
            TokenClass::Variable
        }
        "property" | "property.builtin" | "field" | "variable.member" | "attribute" => {
            TokenClass::Property
        }
        "text.title" | "text.emphasis" | "text.strong" | "markup.marker" => TokenClass::Keyword,
        "text.literal" | "text.uri" => TokenClass::String,
        "text.reference" => TokenClass::Property,
        "operator" => TokenClass::Operator,
        "punctuation" | "punctuation.bracket" | "punctuation.delimiter" | "punctuation.special" => {
            TokenClass::Punctuation
        }
        _ => return None,
    })
}

/// 使用官方 `gmark_typst::highlight_typst` (`typst-syntax`) 生成排序不重叠的语义高亮区间。
pub(crate) fn typst_highlight(
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<HighlightSpan>> {
    if cancellation.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed) != 0) {
        return None;
    }
    let raw_spans = gmark_typst::highlight_typst(source);
    let mut spans = Vec::with_capacity(raw_spans.len());
    for span in raw_spans {
        if cancellation.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed) != 0) {
            return None;
        }
        let class = map_typst_token_kind(span.kind);
        push_highlight_span(&mut spans, source, span.range.start, span.range.end, class);
    }
    Some(spans)
}

fn map_typst_token_kind(kind: gmark_typst::TypstTokenKind) -> TokenClass {
    use gmark_typst::TypstTokenKind;
    match kind {
        TypstTokenKind::Comment => TokenClass::Comment,
        TypstTokenKind::Keyword => TokenClass::Keyword,
        TypstTokenKind::Heading | TypstTokenKind::Function => TokenClass::Function,
        TypstTokenKind::Strong | TypstTokenKind::MathDelimiter => TokenClass::Type,
        TypstTokenKind::Emph
        | TypstTokenKind::Label
        | TypstTokenKind::Ref
        | TypstTokenKind::ListTerm => TokenClass::Property,
        TypstTokenKind::String
        | TypstTokenKind::Raw
        | TypstTokenKind::Link
        | TypstTokenKind::Escape => TokenClass::String,
        TypstTokenKind::Number => TokenClass::Number,
        TypstTokenKind::Interpolated => TokenClass::Variable,
        TypstTokenKind::Operator | TypstTokenKind::MathOperator => TokenClass::Operator,
        TypstTokenKind::ListMarker
        | TypstTokenKind::Punctuation
        | TypstTokenKind::MathGroupingParens => TokenClass::Punctuation,
        // Reserved exclusively for Typst syntax errors (distinct rose/magenta across light & dark themes).
        TypstTokenKind::Error => TokenClass::Constant,
    }
}
