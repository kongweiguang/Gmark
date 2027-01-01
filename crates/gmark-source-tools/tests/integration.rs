// @author kongweiguang

//! Consolidated integration test suite.

#[path = "suites/folding.rs"]
mod folding;
#[path = "suites/formatting.rs"]
mod formatting;
#[path = "suites/highlighting.rs"]
mod highlighting;
#[path = "suites/language_and_range.rs"]
mod language_and_range;
#[path = "suites/preferred_extension.rs"]
mod preferred_extension;
#[path = "suites/sticky_semantic_scopes.rs"]
mod sticky_semantic_scopes;
#[path = "suites/wave1a_formats.rs"]
mod wave1a_formats;
#[path = "suites/wave1a_language.rs"]
mod wave1a_language;
#[path = "suites/wave1a_reading.rs"]
mod wave1a_reading;
#[path = "suites/wave1a_symbols.rs"]
mod wave1a_symbols;
#[path = "suites/wave4a_scope_headers.rs"]
mod wave4a_scope_headers;
