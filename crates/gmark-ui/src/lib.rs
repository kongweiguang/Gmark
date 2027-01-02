// @author kongweiguang

//! Shared GPUI design system, themes, localization, actions, and shell controls.

pub mod accessibility;
pub mod actions;
pub mod code_highlight;
pub mod controls;
pub mod extensions;
pub mod fonts;
pub mod hosts;
pub mod i18n;
pub mod lru;
pub mod motion;
pub mod paged_canvas;
pub mod resize_drag;
pub mod svg_size;
pub mod text;
pub mod text_editing;
pub mod theme;
pub mod transparency_backdrop;
pub mod visual_preferences;
pub mod zoom_gesture;

pub use controls::{centered_column_ratio, centered_column_width, ui_tooltip};
pub use extensions::{
    ExportTemplateManager, ExportTemplateReloadReport, PREFERENCES_DEBOUNCE_DELAY,
    PreferencesFlushHandle, PreferencesStore, SnippetManager,
};
pub use fonts::{
    get_shared_font_database, shared_font_database_or_init, shared_system_font_families,
};
pub use hosts::{FitMode, ZoomLimits, ZoomPanController};
pub use lru::BoundedLru;
pub use paged_canvas::{
    DEFAULT_MAX_PAGED_CACHE_BYTES, PageMetrics, PageRect, PagedCacheKey, PagedCacheStats,
    PagedLayout, PagedTextureCache,
};
pub use resize_drag::{ResizeDragCoordinator, ResizeDragToken};
pub use text::{
    HighlightCancellation, ImeCompositionOwner, ImeCompositionState, LineEdit, LineOperation,
    SourceLayoutCacheKey, SourceLayoutIdentity, SourceLayoutMeasurement, SourceLine,
    SourceLineDecorationCache, SourceLineEvent, SourceLineHostAction, TextInput, TextInputEvent,
    TextInputHostAction, TextInputOptions, TextInputSlot, decorate_source_line,
    plan_line_operation, source_line_decorations, source_line_number_digits_width, text_input_host,
};
pub use kong_gpui_primitives::{
    EscStack, HostPlatform, ModalBoundary, WindowCaptionButtons, WindowCloseRegistry,
};
pub use kong_gpui_theme::{
    DEFAULT_MAX_THEME_FILE_BYTES, ThemeLoadError, assert_wcag_contrast, load_theme_config_bounded,
    resolve_font_family_safe,
};
pub use transparency_backdrop::transparency_backdrop_canvas;
