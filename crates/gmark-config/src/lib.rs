// @author kongweiguang

//! GPUI-independent contracts for Gmark configuration, preferences and workspace session persistence.

#![forbid(unsafe_code)]

mod default_modes;
mod dirs;
pub mod editor_settings;
pub mod export_contract;
mod installation_id;
mod media_and_theme;
mod pack_id;
mod plugin_preferences;
mod preferences;
mod preferences_storage;
mod preferences_toml;
mod recent_files;
mod snippets;
mod typography;
mod workspace_codec;
mod workspace_session;

pub use default_modes::{
    DEFAULT_FOUR_MODE_OPEN, DEFAULT_SVG_OPEN, DEFAULT_TYPST_OPEN, FormatDefaultModes,
};
pub use dirs::AppDirs;
pub use editor_settings::{
    EditorSettingsState, StatusBarSettingsState, normalize_markdown_style_id,
};
pub use installation_id::{
    load_or_create_installation_id, load_or_create_installation_id_with_dirs,
};
pub use media_and_theme::{
    AttachmentDisplayMode, DEFAULT_MARKDOWN_STYLE_ID, ImageDisplayMode, MediaDisplayPreferences,
    ThemePreferences, parse_toml_str,
};
pub use pack_id::{
    MAX_PACK_BYTES, MAX_PACK_ID_BYTES, PACK_SCHEMA_VERSION, PackKey, PackKind,
    atomic_write_pack_file, has_allowed_pack_extension, is_windows_reserved_stem,
    sanitize_pack_stem, validate_pack_id,
};
pub use plugin_preferences::{
    CORE_PLUGIN_IDS, OPEN_FAILURE_PLUGIN_ID, OPTIONAL_PLUGIN_IDS, PluginPreferences,
    is_core_plugin, is_optional_plugin, normalize_disabled_plugins,
};
pub use preferences::{
    AccessibilityOverride, AppPreferences, AutoSavePreference, DEFAULT_LANGUAGE_ID,
    DocumentLoadingPreferences, ExportEnginePreference, ExportPreferences, ImagePasteBehavior,
    NewFileFormatPreference, Preferences, ResolvedVisualPreferences, ResourceInsertBehavior,
    ShortcutConfig, StartupOpenPreference, StatusBarButton, StatusBarPreferences,
    SystemVisualPreferences, ThemeAppearance, ThemePalette, TypstCompileMode, TypstPaperSize,
    TypstPreferences, TypstPreviewAppearance, TypstPreviewFitPreference, TypstSandboxMode,
    VisualAccessibilityPreferences,
};
pub use preferences_storage::{
    load_or_create_app_preferences, load_or_create_app_preferences_with_dirs, read_app_preferences,
    read_app_preferences_with_dirs, save_app_preferences, save_app_preferences_with_dirs,
};
pub use recent_files::{
    RECENT_FILES_LIMIT, RECENT_FILES_MAX_BYTES, read_recent_files, read_recent_files_with_dirs,
    record_recent_file, record_recent_file_with_dirs, remove_recent_file,
    remove_recent_file_with_dirs,
};
pub use snippets::*;
pub use typography::{
    DEFAULT_EDITOR_CONTENT_WIDTH, DEFAULT_EDITOR_FONT_SIZE, DEFAULT_EDITOR_LINE_HEIGHT_PERCENT,
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_FONT_SIZE_STEP, EDITOR_LINE_HEIGHT_STEP, EditorFontStack,
    MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_FAMILY_CHARS, MAX_EDITOR_FONT_SIZE,
    MAX_EDITOR_LINE_HEIGHT_PERCENT, MIN_EDITOR_CONTENT_WIDTH, MIN_EDITOR_FONT_SIZE,
    MIN_EDITOR_LINE_HEIGHT_PERCENT, ResolvedFontSpec, normalize_editor_content_width,
    normalize_editor_font_family, normalize_editor_font_size, normalize_editor_line_height_percent,
};
/// Atomically persists configuration data through `kong-core` `ConfigStrict` (Bug #3 fix:
/// never reopens the destination for write after rename and retries Windows sharing violations).
pub(crate) fn atomic_write(path: &std::path::Path, contents: &[u8]) -> anyhow::Result<()> {
    kong_core::atomic_write_with_policy(
        path,
        contents,
        &kong_core::AtomicWriteOptions::config_strict(),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

/// Atomically persists sensitive state with owner-only permissions (`0600` on Unix).
pub(crate) fn atomic_write_private(path: &std::path::Path, contents: &[u8]) -> anyhow::Result<()> {
    kong_core::atomic_write_with_policy(
        path,
        contents,
        &kong_core::AtomicWriteOptions::config_strict().with_owner_only(true),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

pub use workspace_session::{
    SessionAnchor, SessionSelection, WORKSPACE_SESSION_VERSION, WorkspaceSession,
    WorkspaceSessionAffinity, WorkspaceSessionDocumentRef, WorkspaceSessionHistoryEntry,
    WorkspaceSessionMarkdownFold, WorkspaceSessionPane, WorkspaceSessionPaneId,
    WorkspaceSessionPaneNode, WorkspaceSessionPaneTree, WorkspaceSessionPaneViewState,
    WorkspaceSessionReadingAnchor, WorkspaceSessionReadingPosition, WorkspaceSessionSelection,
    WorkspaceSessionSplitAxis, WorkspaceSessionStore, WorkspaceSessionTab,
    WorkspaceSessionTableLayout, WorkspaceSessionWindow, WorkspaceSessionWindowState,
    read_workspace_sessions, remove_paths_from_workspace_sessions, remove_workspace_session,
    upsert_workspace_session,
};
