// @author kongweiguang

use std::path::Path;

#[cfg(feature = "code-highlight-core")]
pub(crate) use crate::language_grammars::tree_sitter_language;

/// Source-language identity shared by detection, folding, highlighting, and outlines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SourceLanguage {
    Rust,
    JavaScript,
    JavaScriptJsx,
    TypeScript,
    TypeScriptTsx,
    Json,
    JsonLines,
    Markdown,
    Bash,
    C,
    Cpp,
    CSharp,
    Css,
    Go,
    Html,
    Java,
    Php,
    Python,
    Ruby,
    Yaml,
    Toml,
    Sql,
    Lua,
    Swift,
    PowerShell,
    Containerfile,
    Mermaid,
    Typst,
    Kotlin,
    Zig,
    Scala,
    Protobuf,
    GraphQL,
    Diff,
    Xml,
    Scss,
    Vue,
    Svelte,
    Nix,
    Batch,
    Ini,
    /// Unknown input deliberately has no semantic tokens.
    #[default]
    PlainText,
}

pub use crate::language_catalog::ALL_SOURCE_LANGUAGES;

impl SourceLanguage {
    /// Detects a language from a path without reading the file.
    pub fn for_path(path: &Path) -> Self {
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            let lower = name.to_ascii_lowercase();
            match lower.as_str() {
                "cargo.lock" | ".editorconfig" => return Self::Toml,
                "dockerfile" | "containerfile" => return Self::Containerfile,
                "makefile" | "gnumakefile" | "justfile" | "cmakelists.txt" | ".env"
                | ".gitignore" | ".dockerignore" | ".bashrc" | ".zshrc" | ".bash_profile"
                | ".zprofile" | ".profile" | ".zshenv" => return Self::Bash,
                _ => {
                    if lower.starts_with(".env.") {
                        return Self::Bash;
                    }
                }
            }
        }
        path.extension()
            .and_then(|value| value.to_str())
            .map_or(Self::PlainText, Self::from_extension)
    }

    /// Detects from an extension, accepting an optional leading dot and ASCII case variants.
    pub fn from_extension(extension: &str) -> Self {
        let normalized = extension.strip_prefix('.').unwrap_or(extension);
        match normalized.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "js" | "mjs" | "cjs" => Self::JavaScript,
            "jsx" => Self::JavaScriptJsx,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::TypeScriptTsx,
            "json" | "jsonc" | "geojson" => Self::Json,
            "jsonl" | "ndjson" => Self::JsonLines,
            "md" | "markdown" => Self::Markdown,
            "bash" | "sh" | "zsh" | "env" | "mk" | "cmake" => Self::Bash,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hxx" => Self::Cpp,
            "cs" => Self::CSharp,
            "css" => Self::Css,
            "scss" | "sass" | "less" => Self::Scss,
            "go" => Self::Go,
            "htm" | "html" | "svg" => Self::Html,
            "xml" | "xsd" | "xsl" | "xslt" | "plist" | "csproj" | "pom" | "props" | "targets" => {
                Self::Xml
            }
            "vue" => Self::Vue,
            "svelte" => Self::Svelte,
            "java" => Self::Java,
            "kt" | "kts" => Self::Kotlin,
            "scala" | "sc" => Self::Scala,
            "php" => Self::Php,
            "py" | "pyw" => Self::Python,
            "rb" => Self::Ruby,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "ini" | "properties" | "cfg" | "conf" => Self::Ini,
            "sql" | "ddl" | "dml" | "psql" => Self::Sql,
            "proto" => Self::Protobuf,
            "graphql" | "gql" => Self::GraphQL,
            "diff" | "patch" => Self::Diff,
            "lua" => Self::Lua,
            "swift" => Self::Swift,
            "ps1" | "psm1" | "psd1" => Self::PowerShell,
            "bat" | "cmd" => Self::Batch,
            "nix" => Self::Nix,
            "zig" => Self::Zig,
            "dockerfile" | "containerfile" => Self::Containerfile,
            "mmd" | "mermaid" => Self::Mermaid,
            "typ" | "typst" => Self::Typst,
            _ => Self::PlainText,
        }
    }

    /// Uses a shebang only when the path itself did not identify a language.
    /// Both direct interpreter paths and `env` (including `-S`) are supported.
    pub fn detect_with_content(path: &Path, first_line: Option<&str>) -> Self {
        let detected = Self::for_path(path);
        if detected != Self::PlainText {
            return detected;
        }
        first_line
            .and_then(detect_shebang)
            .unwrap_or(Self::PlainText)
    }

    /// Resolves a fence alias without guessing unknown languages.
    pub fn from_alias(alias: &str) -> Option<Self> {
        let alias = alias.trim();
        if alias.is_empty() {
            return None;
        }
        LANGUAGE_DESCRIPTORS
            .iter()
            .find(|descriptor| {
                descriptor
                    .aliases
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(alias))
            })
            .map(|descriptor| descriptor.language)
    }

    /// Resolves the first whitespace-delimited field of a fence info string.
    pub fn from_fence_info(info: Option<&str>) -> Option<Self> {
        Self::from_alias(info?.split_whitespace().next()?)
    }

    /// Resolves stable canonical names, with a few explicit picker-friendly aliases.
    pub fn from_canonical_name(name: &str) -> Option<Self> {
        let name = name.trim();
        ALL_SOURCE_LANGUAGES
            .iter()
            .copied()
            .find(|language| language.canonical_name().eq_ignore_ascii_case(name))
            .or_else(|| match name.to_ascii_lowercase().as_str() {
                "jsonlines" | "json-lines" => Some(Self::JsonLines),
                "c++" => Some(Self::Cpp),
                "c#" => Some(Self::CSharp),
                "golang" => Some(Self::Go),
                "postgres" | "postgresql" => Some(Self::Sql),
                "shell" | "zsh" => Some(Self::Bash),
                "yml" => Some(Self::Yaml),
                "md" => Some(Self::Markdown),
                "text" | "txt" | "plaintext" => Some(Self::PlainText),
                _ => Self::from_alias(name),
            })
    }

    /// Stable configuration/cache name. JSON Lines retains its historical shared JSON key;
    /// `from_canonical_name("jsonlines")` provides an explicit distinct alias.
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::JavaScript => "javascript",
            Self::JavaScriptJsx => "jsx",
            Self::TypeScript => "typescript",
            Self::TypeScriptTsx => "tsx",
            Self::Json | Self::JsonLines => "json",
            Self::Markdown => "markdown",
            Self::Bash => "bash",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::CSharp => "csharp",
            Self::Css => "css",
            Self::Scss => "scss",
            Self::Go => "go",
            Self::Html => "html",
            Self::Xml => "xml",
            Self::Vue => "vue",
            Self::Svelte => "svelte",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Scala => "scala",
            Self::Php => "php",
            Self::Python => "python",
            Self::Ruby => "ruby",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Ini => "ini",
            Self::Sql => "sql",
            Self::GraphQL => "graphql",
            Self::Protobuf => "protobuf",
            Self::Lua => "lua",
            Self::Swift => "swift",
            Self::PowerShell => "powershell",
            Self::Batch => "batch",
            Self::Nix => "nix",
            Self::Zig => "zig",
            Self::Diff => "diff",
            Self::Containerfile => "dockerfile",
            Self::Mermaid => "mermaid",
            Self::Typst => "typst",
            Self::PlainText => "text",
        }
    }

    /// Human-readable label suitable for a language picker.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::JavaScript => "JavaScript",
            Self::JavaScriptJsx => "JavaScript JSX",
            Self::TypeScript => "TypeScript",
            Self::TypeScriptTsx => "TypeScript TSX",
            Self::Json => "JSON",
            Self::JsonLines => "JSON Lines",
            Self::Markdown => "Markdown",
            Self::Bash => "Bash",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::CSharp => "C#",
            Self::Css => "CSS",
            Self::Scss => "SCSS",
            Self::Go => "Go",
            Self::Html => "HTML",
            Self::Xml => "XML",
            Self::Vue => "Vue",
            Self::Svelte => "Svelte",
            Self::Java => "Java",
            Self::Kotlin => "Kotlin",
            Self::Scala => "Scala",
            Self::Php => "PHP",
            Self::Python => "Python",
            Self::Ruby => "Ruby",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Ini => "INI",
            Self::Sql => "SQL",
            Self::GraphQL => "GraphQL",
            Self::Protobuf => "Protobuf",
            Self::Lua => "Lua",
            Self::Swift => "Swift",
            Self::PowerShell => "PowerShell",
            Self::Batch => "Batch",
            Self::Nix => "Nix",
            Self::Zig => "Zig",
            Self::Diff => "Diff",
            Self::Containerfile => "Containerfile",
            Self::Mermaid => "Mermaid",
            Self::Typst => "Typst",
            Self::PlainText => "Plain Text",
        }
    }

    /// Aliases accepted by Markdown fences and injected grammar names.
    pub fn aliases(self) -> &'static [&'static str] {
        LANGUAGE_DESCRIPTORS
            .iter()
            .find(|descriptor| descriptor.language == self)
            .map_or(&[], |descriptor| descriptor.aliases)
    }

    /// Returns the preferred lowercase file extension (without a leading dot) for save dialogs.
    ///
    /// Uses an explicit exhaustive mapping rather than the first entry of `LANGUAGE_DESCRIPTORS`
    /// because fence aliases prioritize human-readable names (e.g. `"python"`, `"markdown"`,
    /// `"jsonlines"`) that do not match conventional file extensions or round-trip through
    /// [`Self::from_extension`].
    pub const fn preferred_extension(self) -> &'static str {
        match self {
            Self::Rust => "rs",
            Self::JavaScript => "js",
            Self::JavaScriptJsx => "jsx",
            Self::TypeScript => "ts",
            Self::TypeScriptTsx => "tsx",
            Self::Json => "json",
            Self::JsonLines => "jsonl",
            Self::Markdown => "md",
            Self::Bash => "sh",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::CSharp => "cs",
            Self::Css => "css",
            Self::Scss => "scss",
            Self::Go => "go",
            Self::Html => "html",
            Self::Xml => "xml",
            Self::Vue => "vue",
            Self::Svelte => "svelte",
            Self::Java => "java",
            Self::Kotlin => "kt",
            Self::Scala => "scala",
            Self::Php => "php",
            Self::Python => "py",
            Self::Ruby => "rb",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Ini => "ini",
            Self::Sql => "sql",
            Self::GraphQL => "graphql",
            Self::Protobuf => "proto",
            Self::Lua => "lua",
            Self::Swift => "swift",
            Self::PowerShell => "ps1",
            Self::Batch => "bat",
            Self::Nix => "nix",
            Self::Zig => "zig",
            Self::Diff => "diff",
            Self::Containerfile => "dockerfile",
            Self::Mermaid => "mmd",
            Self::Typst => "typ",
            Self::PlainText => "txt",
        }
    }

    /// Plain text and JSON Lines have no cross-line structural folding contract.
    pub const fn supports_folding(self) -> bool {
        !matches!(self, Self::PlainText | Self::JsonLines)
    }
}

/// Path-only compatibility entry point.
pub fn detect_language(path: &Path) -> SourceLanguage {
    SourceLanguage::for_path(path)
}

/// Path plus optional first-line content entry point for extensionless scripts.
pub fn detect_language_with_content(path: &Path, first_line: Option<&str>) -> SourceLanguage {
    SourceLanguage::detect_with_content(path, first_line)
}

/// Resolves a fence while preserving `None` for an explicit plain-text choice.
pub fn resolve_fence_language(info: Option<&str>) -> Option<SourceLanguage> {
    SourceLanguage::from_fence_info(info)
}

/// Alias metadata for one language, shared by fences and picker adapters.
#[derive(Clone, Copy, Debug)]
pub struct LanguageDescriptor {
    pub language: SourceLanguage,
    pub aliases: &'static [&'static str],
}

macro_rules! language_descriptor {
    ($language:expr, $aliases:expr) => {
        LanguageDescriptor {
            language: $language,
            aliases: $aliases,
        }
    };
}

/// Single alias source for fences, injections, and picker metadata.
pub const LANGUAGE_DESCRIPTORS: &[LanguageDescriptor] = &[
    language_descriptor!(SourceLanguage::Rust, &["rust", "rs"]),
    language_descriptor!(
        SourceLanguage::JavaScript,
        &["javascript", "js", "mjs", "cjs", "node"]
    ),
    language_descriptor!(SourceLanguage::JavaScriptJsx, &["jsx"]),
    language_descriptor!(
        SourceLanguage::TypeScript,
        &["typescript", "ts", "mts", "cts"]
    ),
    language_descriptor!(SourceLanguage::TypeScriptTsx, &["tsx"]),
    language_descriptor!(
        SourceLanguage::Json,
        &["json", "jsonc", "geojson", "jsonl", "ndjson"]
    ),
    language_descriptor!(SourceLanguage::JsonLines, &["jsonlines", "json-lines"]),
    language_descriptor!(SourceLanguage::Markdown, &["markdown", "md"]),
    language_descriptor!(SourceLanguage::Bash, &["bash", "sh", "shell", "zsh"]),
    language_descriptor!(SourceLanguage::C, &["c", "h"]),
    language_descriptor!(
        SourceLanguage::Cpp,
        &["cpp", "cxx", "cc", "hpp", "hxx", "c++"]
    ),
    language_descriptor!(SourceLanguage::CSharp, &["csharp", "cs", "c#"]),
    language_descriptor!(SourceLanguage::Css, &["css"]),
    language_descriptor!(SourceLanguage::Scss, &["scss", "sass", "less"]),
    language_descriptor!(SourceLanguage::Go, &["go", "golang"]),
    language_descriptor!(SourceLanguage::Html, &["html", "htm", "svg"]),
    language_descriptor!(
        SourceLanguage::Xml,
        &[
            "xml", "xsd", "xsl", "xslt", "plist", "csproj", "pom", "props", "targets"
        ]
    ),
    language_descriptor!(SourceLanguage::Vue, &["vue"]),
    language_descriptor!(SourceLanguage::Svelte, &["svelte"]),
    language_descriptor!(SourceLanguage::Java, &["java"]),
    language_descriptor!(SourceLanguage::Kotlin, &["kotlin", "kt", "kts"]),
    language_descriptor!(SourceLanguage::Scala, &["scala", "sc"]),
    language_descriptor!(SourceLanguage::Php, &["php"]),
    language_descriptor!(SourceLanguage::Python, &["python", "py", "pyw"]),
    language_descriptor!(SourceLanguage::Ruby, &["ruby", "rb"]),
    language_descriptor!(SourceLanguage::Yaml, &["yaml", "yml"]),
    language_descriptor!(SourceLanguage::Toml, &["toml"]),
    language_descriptor!(SourceLanguage::Ini, &["ini", "properties", "cfg", "conf"]),
    language_descriptor!(
        SourceLanguage::Sql,
        &["sql", "mysql", "postgresql", "postgres", "plsql", "sqlite"]
    ),
    language_descriptor!(SourceLanguage::GraphQL, &["graphql", "gql"]),
    language_descriptor!(SourceLanguage::Protobuf, &["protobuf", "proto"]),
    language_descriptor!(SourceLanguage::Lua, &["lua"]),
    language_descriptor!(SourceLanguage::Swift, &["swift"]),
    language_descriptor!(SourceLanguage::PowerShell, &["powershell", "pwsh", "ps1"]),
    language_descriptor!(SourceLanguage::Batch, &["batch", "bat", "cmd", "dosbatch"]),
    language_descriptor!(SourceLanguage::Nix, &["nix"]),
    language_descriptor!(SourceLanguage::Zig, &["zig"]),
    language_descriptor!(SourceLanguage::Diff, &["diff", "patch", "udiff"]),
    language_descriptor!(
        SourceLanguage::Containerfile,
        &["dockerfile", "containerfile", "docker"]
    ),
    language_descriptor!(SourceLanguage::Mermaid, &["mermaid", "mmd"]),
    language_descriptor!(SourceLanguage::Typst, &["typst", "typ"]),
    language_descriptor!(SourceLanguage::PlainText, &["text", "txt", "plain"]),
];

/// Canonical values displayed by the built-in fence language menu.
pub const FENCE_LANGUAGE_MENU_ITEMS: &[&str] = &[
    "text",
    "rust",
    "javascript",
    "jsx",
    "typescript",
    "tsx",
    "json",
    "jsonlines",
    "markdown",
    "bash",
    "c",
    "cpp",
    "csharp",
    "css",
    "scss",
    "go",
    "html",
    "xml",
    "vue",
    "svelte",
    "java",
    "kotlin",
    "scala",
    "php",
    "python",
    "ruby",
    "yaml",
    "toml",
    "ini",
    "sql",
    "graphql",
    "protobuf",
    "lua",
    "swift",
    "powershell",
    "batch",
    "nix",
    "zig",
    "diff",
    "dockerfile",
    "mermaid",
    "typst",
];

/// Interpret the interpreter token in a shebang, ignoring env assignments/options.
fn detect_shebang(first_line: &str) -> Option<SourceLanguage> {
    let line = first_line.trim_end_matches(['\r', '\n']);
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let rest = line.strip_prefix("#!")?.trim_start();
    let mut words = rest.split_whitespace();
    let first = words.next()?;
    let mut interpreter = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .trim_matches(['"', '\'']);
    if interpreter.eq_ignore_ascii_case("env") {
        let mut saw_split = false;
        for word in words {
            let word = word.trim_matches(['"', '\'']);
            if word == "-S" || word == "--split-string" {
                saw_split = true;
                continue;
            }
            if word.starts_with('-') || word.contains('=') {
                continue;
            }
            interpreter = word.rsplit(['/', '\\']).next().unwrap_or(word);
            break;
        }
        if interpreter.eq_ignore_ascii_case("env") && !saw_split {
            return None;
        }
    }
    let lower = interpreter.to_ascii_lowercase();
    let base = lower
        .split(|character: char| character.is_ascii_digit() || character == '.')
        .next()
        .unwrap_or(lower.as_str());
    match base {
        "python" | "pythonw" => Some(SourceLanguage::Python),
        "node" | "nodejs" | "deno" | "bun" => Some(SourceLanguage::JavaScript),
        "sh" | "bash" | "zsh" | "ksh" | "dash" => Some(SourceLanguage::Bash),
        "ruby" => Some(SourceLanguage::Ruby),
        "lua" => Some(SourceLanguage::Lua),
        "pwsh" | "powershell" => Some(SourceLanguage::PowerShell),
        "php" => Some(SourceLanguage::Php),
        "perl" => Some(SourceLanguage::PlainText),
        _ => None,
    }
}
