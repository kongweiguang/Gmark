// @author kongweiguang

//! GPUI global managers for declarative extensions and serialized preference
//! persistence.

pub mod export_templates;
pub mod preferences_store;
pub mod snippets;

pub use export_templates::{ExportTemplateManager, ExportTemplateReloadReport};
pub use preferences_store::{PREFERENCES_DEBOUNCE_DELAY, PreferencesFlushHandle, PreferencesStore};
pub use snippets::SnippetManager;
