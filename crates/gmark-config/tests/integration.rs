// @author kongweiguang

//! Consolidated integration test binary for `gmark-config`.

#[path = "suites/dirs.rs"]
mod dirs;
#[path = "suites/editor_settings.rs"]
mod editor_settings;
#[path = "suites/preferences_and_history.rs"]
mod preferences_and_history;
#[path = "suites/snippets.rs"]
mod snippets;
#[path = "suites/typography_font_stack.rs"]
mod typography_font_stack;
#[path = "suites/workspace_session.rs"]
mod workspace_session;
