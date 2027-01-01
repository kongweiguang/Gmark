// @author kongweiguang

//! Tree-sitter highlights the registry and fully captures names to the semantic `TokenClass` mapping.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use tree_sitter_highlight::{Highlight, HighlightConfiguration, HighlightEvent, Highlighter};
use typst_syntax::{LinkedNode, Tag};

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
    /// This is the first time that we have encountered a situation where the fence only registers the constructor. This helps to prevent interface threads from simultaneously processing queries for all languages.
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

    /// The same language is compiled only once under concurrent calls. Any failures are also cached, and pure text does not trigger any syntax construction.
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
/// Register the lightweight function pointers, ensuring that the embedded language and independent calls share the same query cache contract.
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

thread_local! {
    /// Thread-level reuse of the Highlighter internal query buffer prevents repeated allocation of highlights for each viewport/fence.
    static THREAD_HIGHLIGHTER: RefCell<Highlighter> = RefCell::new(Highlighter::new());
}

/// Reuse of thread-local `Highlighter` to execute Tree-sitter with highlighting; if reentrancy occurs, return to the temporary instance to ensure zero panics.
pub(crate) fn tree_sitter_highlight(
    config: &HighlightConfiguration,
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<HighlightSpan>> {
    THREAD_HIGHLIGHTER.with(|slot| {
        if let Ok(mut highlighter) = slot.try_borrow_mut() {
            run_tree_sitter_highlight(&mut highlighter, config, source, cancellation)
        } else {
            let mut highlighter = Highlighter::new();
            run_tree_sitter_highlight(&mut highlighter, config, source, cancellation)
        }
    })
}

fn run_tree_sitter_highlight(
    highlighter: &mut Highlighter,
    config: &HighlightConfiguration,
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<HighlightSpan>> {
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

/// Use `typst-syntax` directly to generate sorted and non-overlapping semantic highlight regions. This avoids any reverse dependencies involving the complex `gmark-typst`.
pub(crate) fn typst_highlight(
    source: &str,
    cancellation: Option<&AtomicUsize>,
) -> Option<Vec<HighlightSpan>> {
    if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0) {
        return None;
    }
    if source.is_empty() {
        return Some(Vec::new());
    }
    let root = typst_syntax::parse(source);
    let linked = LinkedNode::new(&root);
    let mut spans = Vec::new();
    collect_typst_highlight_spans(source, &linked, None, cancellation, &mut spans)?;
    Some(spans)
}

fn collect_typst_highlight_spans(
    source: &str,
    node: &LinkedNode<'_>,
    inherited: Option<TokenClass>,
    cancellation: Option<&AtomicUsize>,
    out: &mut Vec<HighlightSpan>,
) -> Option<()> {
    if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed) != 0) {
        return None;
    }
    let active = typst_syntax::highlight(node)
        .map(map_typst_tag)
        .or(inherited);
    let mut children = node.children().peekable();
    if children.peek().is_none() {
        if let Some(class) = active {
            let range = node.range();
            if !range.is_empty() {
                push_highlight_span(out, source, range.start, range.end, class);
            }
        }
        return Some(());
    }
    for child in children {
        collect_typst_highlight_spans(source, &child, active, cancellation, out)?;
    }
    Some(())
}

fn map_typst_tag(tag: Tag) -> TokenClass {
    match tag {
        Tag::Comment => TokenClass::Comment,
        Tag::Keyword => TokenClass::Keyword,
        Tag::Heading | Tag::Function => TokenClass::Function,
        Tag::Strong | Tag::MathDelimiter => TokenClass::Type,
        Tag::Emph | Tag::Label | Tag::Ref | Tag::ListTerm => TokenClass::Property,
        Tag::String | Tag::Raw | Tag::Link | Tag::Escape => TokenClass::String,
        Tag::Number => TokenClass::Number,
        Tag::Interpolated => TokenClass::Variable,
        Tag::Operator | Tag::MathOperator => TokenClass::Operator,
        Tag::ListMarker | Tag::Punctuation | Tag::MathGroupingParens => TokenClass::Punctuation,
        // Reserve this space for Typst syntax errors, to avoid confusion with conventional literals/punctuation under shallow and deep themes.
        Tag::Error => TokenClass::Constant,
    }
}
