// @author kongweiguang

//! GPUI global managers for declarative extensions, open policy snapshots, and
//! serialized preference persistence.

pub mod export_templates;
pub mod open_policy;
pub mod preferences_store;
pub mod snippets;

pub use export_templates::{ExportTemplateManager, ExportTemplateReloadReport};
pub use open_policy::OpenPolicyGlobal;
pub use preferences_store::{PREFERENCES_DEBOUNCE_DELAY, PreferencesFlushHandle, PreferencesStore};
pub use snippets::SnippetManager;
