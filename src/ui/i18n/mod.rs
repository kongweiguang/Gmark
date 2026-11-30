// @author kongweiguang

//! Thin root-package facade forwarding localization types to `gmark_ui::i18n`.

pub use gmark_ui::i18n::{
    I18nManager, I18nStrings, LanguageCatalogEntry, language_id_for_locale_preferences,
};
