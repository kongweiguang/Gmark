// @author kongweiguang

//! UI-runtime-independent language catalogs, translation fallback, and external language pack loading.

#![forbid(unsafe_code)]

mod builtins;
mod catalog;
mod error;
mod jsonc;
mod locale;
mod pack;
mod pack_io;
mod translation;

pub use builtins::LanguageCatalogEntry;
pub use catalog::{
    I18nCatalog, ImportedLanguagePack, LanguageDirectoryLoad, LanguageDirectoryLoadReport,
    LanguageLoadDiagnostic, LanguagePackRejection, LanguageSelection,
};
pub use error::{I18nError, LanguagePackFormat, Result};
pub use locale::{
    BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, DEFAULT_LANGUAGE_ID,
    is_chinese_language_id, language_id_for_locale_preferences, normalize_locale,
};
pub use pack::{
    CustomLanguagePack, LanguagePack, LanguagePackSummary, MAX_LANGUAGE_PACK_BYTES,
    is_valid_custom_language_id, sanitize_language_file_stem,
};
pub use pack_io::delete_custom_language_from_dir;
pub use translation::{TranslationBundle, interpolate};
