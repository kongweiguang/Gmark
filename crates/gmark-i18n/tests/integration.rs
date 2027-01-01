// @author kongweiguang

//! Consolidated integration test binary for `gmark-i18n`.

#[path = "suites/builtins_and_locale.rs"]
mod builtins_and_locale;
#[path = "suites/language_packs.rs"]
mod language_packs;
#[path = "suites/reload_and_validation.rs"]
mod reload_and_validation;
#[path = "suites/translation.rs"]
mod translation;
