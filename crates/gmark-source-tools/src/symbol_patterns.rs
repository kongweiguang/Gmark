// @author kongweiguang

//! Declaration keyword metadata shared by structural outline extraction.

use crate::SourceLanguage;
use crate::symbols::SymbolKind;

pub(crate) fn pattern_allowed(language: SourceLanguage, keyword: &str) -> bool {
    match keyword {
        "class" => !matches!(
            language,
            SourceLanguage::Rust
                | SourceLanguage::Go
                | SourceLanguage::Zig
                | SourceLanguage::Protobuf
                | SourceLanguage::GraphQL
        ),
        "struct" => matches!(
            language,
            SourceLanguage::Rust
                | SourceLanguage::Go
                | SourceLanguage::C
                | SourceLanguage::Cpp
                | SourceLanguage::CSharp
                | SourceLanguage::Swift
                | SourceLanguage::Zig
        ),
        "enum" => !matches!(
            language,
            SourceLanguage::Python
                | SourceLanguage::Bash
                | SourceLanguage::Ruby
                | SourceLanguage::Lua
                | SourceLanguage::Nix
        ),
        "interface" => matches!(
            language,
            SourceLanguage::TypeScript
                | SourceLanguage::TypeScriptTsx
                | SourceLanguage::JavaScript
                | SourceLanguage::JavaScriptJsx
                | SourceLanguage::Java
                | SourceLanguage::CSharp
                | SourceLanguage::Go
                | SourceLanguage::Scala
                | SourceLanguage::GraphQL
                | SourceLanguage::Kotlin
        ),
        "trait" | "impl" => matches!(
            language,
            SourceLanguage::Rust | SourceLanguage::Scala | SourceLanguage::Php
        ),
        "protocol" => language == SourceLanguage::Swift,
        "mod" => language == SourceLanguage::Rust,
        "module" => matches!(language, SourceLanguage::Ruby | SourceLanguage::Nix),
        "namespace" => matches!(
            language,
            SourceLanguage::TypeScript | SourceLanguage::CSharp | SourceLanguage::Cpp
        ),
        "fn" => matches!(language, SourceLanguage::Rust | SourceLanguage::Zig),
        "fun" => language == SourceLanguage::Kotlin,
        "func" => matches!(language, SourceLanguage::Go | SourceLanguage::Swift),
        "function" => matches!(
            language,
            SourceLanguage::JavaScript
                | SourceLanguage::JavaScriptJsx
                | SourceLanguage::TypeScript
                | SourceLanguage::TypeScriptTsx
                | SourceLanguage::Php
                | SourceLanguage::Lua
                | SourceLanguage::Bash
                | SourceLanguage::Vue
                | SourceLanguage::Svelte
        ),
        "def" => matches!(
            language,
            SourceLanguage::Python | SourceLanguage::Ruby | SourceLanguage::Scala
        ),
        "type" => matches!(
            language,
            SourceLanguage::Rust
                | SourceLanguage::Go
                | SourceLanguage::Scala
                | SourceLanguage::GraphQL
                | SourceLanguage::TypeScript
                | SourceLanguage::TypeScriptTsx
                | SourceLanguage::JavaScript
                | SourceLanguage::JavaScriptJsx
                | SourceLanguage::Vue
                | SourceLanguage::Svelte
        ),
        "typealias" => language == SourceLanguage::Kotlin,
        "const" => matches!(
            language,
            SourceLanguage::Rust
                | SourceLanguage::JavaScript
                | SourceLanguage::JavaScriptJsx
                | SourceLanguage::TypeScript
                | SourceLanguage::TypeScriptTsx
                | SourceLanguage::Go
                | SourceLanguage::Kotlin
                | SourceLanguage::Scala
                | SourceLanguage::Zig
                | SourceLanguage::Php
                | SourceLanguage::Vue
                | SourceLanguage::Svelte
        ),
        "static" => language == SourceLanguage::Rust,
        "val" | "var" => matches!(
            language,
            SourceLanguage::Kotlin
                | SourceLanguage::Scala
                | SourceLanguage::Zig
                | SourceLanguage::Go
                | SourceLanguage::JavaScript
                | SourceLanguage::TypeScript
                | SourceLanguage::Vue
                | SourceLanguage::Svelte
        ),
        "object" => matches!(language, SourceLanguage::Kotlin | SourceLanguage::Scala),
        "message" | "service" | "rpc" => language == SourceLanguage::Protobuf,
        "input" | "scalar" | "schema" | "directive" | "union" => matches!(
            language,
            SourceLanguage::GraphQL | SourceLanguage::Zig | SourceLanguage::Cpp
        ),
        "constructor" => matches!(
            language,
            SourceLanguage::Java | SourceLanguage::CSharp | SourceLanguage::Kotlin
        ),
        _ => false,
    }
}

pub(crate) const DECLARATION_PATTERNS: &[(&str, SymbolKind)] = &[
    ("typealias", SymbolKind::TypeAlias),
    ("interface", SymbolKind::Interface),
    ("protocol", SymbolKind::Trait),
    ("constructor", SymbolKind::Method),
    ("function", SymbolKind::Function),
    ("func", SymbolKind::Function),
    ("fn", SymbolKind::Function),
    ("fun", SymbolKind::Function),
    ("def", SymbolKind::Function),
    ("impl", SymbolKind::Impl),
    ("trait", SymbolKind::Trait),
    ("struct", SymbolKind::Struct),
    ("enum", SymbolKind::Enum),
    ("class", SymbolKind::Class),
    ("module", SymbolKind::Module),
    ("mod", SymbolKind::Module),
    ("namespace", SymbolKind::Module),
    ("object", SymbolKind::Module),
    ("message", SymbolKind::Struct),
    ("service", SymbolKind::Module),
    ("rpc", SymbolKind::Method),
    ("input", SymbolKind::Struct),
    ("scalar", SymbolKind::TypeAlias),
    ("schema", SymbolKind::Section),
    ("directive", SymbolKind::Section),
    ("union", SymbolKind::TypeAlias),
    ("type", SymbolKind::TypeAlias),
    ("const", SymbolKind::Constant),
    ("static", SymbolKind::Constant),
    ("val", SymbolKind::Constant),
    ("var", SymbolKind::Constant),
];
