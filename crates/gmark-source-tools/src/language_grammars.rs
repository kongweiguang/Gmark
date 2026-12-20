// @author kongweiguang

//! Optional Tree-sitter grammar selection, kept independent of the language catalog.

use crate::SourceLanguage;

#[cfg(feature = "code-highlight-core")]
pub(crate) fn tree_sitter_language(language: SourceLanguage) -> Option<tree_sitter::Language> {
    match language {
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::JavaScript | SourceLanguage::JavaScriptJsx => {
            Some(tree_sitter_javascript::LANGUAGE.into())
        }
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::TypeScriptTsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Json | SourceLanguage::JsonLines => Some(tree_sitter_json::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Markdown => Some(tree_sitter_md::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Bash => Some(tree_sitter_bash::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::C => Some(tree_sitter_c::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Css => Some(tree_sitter_css::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Go => Some(tree_sitter_go::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Html => Some(tree_sitter_html::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Java => Some(tree_sitter_java::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Php => Some(tree_sitter_php::LANGUAGE_PHP.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Python => Some(tree_sitter_python::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-official")]
        SourceLanguage::Ruby => Some(tree_sitter_ruby::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-config")]
        SourceLanguage::Yaml => Some(tree_sitter_yaml::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-config")]
        SourceLanguage::Toml => Some(tree_sitter_toml::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-extra")]
        SourceLanguage::Sql => Some(tree_sitter_sequel::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-extra")]
        SourceLanguage::Lua => Some(tree_sitter_lua::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-extra")]
        SourceLanguage::Swift => Some(tree_sitter_swift::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-extra")]
        SourceLanguage::PowerShell => Some(tree_sitter_powershell::LANGUAGE.into()),
        #[cfg(feature = "code-highlight-extra")]
        SourceLanguage::Containerfile => Some(tree_sitter_containerfile::LANGUAGE.into()),
        _ => None,
    }
}
