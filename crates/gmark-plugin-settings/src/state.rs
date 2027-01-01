// @author kongweiguang

//! Settings page state machine, instant-apply scheduling, and `edit_generation` CAS debounced single-flight autosave.
//!
//! - Every control change immediately syncs into runtime state (theme/style/language/editor settings/accessibility), enabling split-view live preview;
//! - When the global `PreferencesStore` is mounted, debounced single-flight CAS persistence is uniformly delegated to that authoritative coordinator;
//! - Standalone headless tests without `PreferencesStore` smoothly fall back to the built-in `AutosaveCoordinator`,
//!   continuously catching up the latest generation under failure and concurrent-edit races, and handing off non-blocking flushing to a background thread pool on `Drop`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gmark_application::settings::{
    MAX_EDITOR_FONT_FAMILY_CHARS, MAX_EDITOR_FONT_SIZE, MIN_EDITOR_FONT_SIZE,
    normalize_editor_content_width, normalize_editor_font_family,
    normalize_editor_line_height_percent,
};
use gmark_config::{
    AppPreferences, NewFileFormatPreference, OPEN_FAILURE_PLUGIN_ID, PackKey, PackKind,
};
use gmark_plugin_sdk::{NoticeLevel, PaneItemId};
use gmark_ui::{
    actions::ShortcutPlatform,
    extensions::{
        ExportTemplateManager, OpenPolicyGlobal, PreferencesStore, SnippetManager,
        preferences_store::PreferencesFlushHandle,
    },
    i18n::I18nManager,
    text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions, TextInputSlot},
    theme::{ThemeFamily, ThemeManager, ThemeSummary},
};
use gpui::{
    App, AppContext as _, BackgroundExecutor, BorrowAppContext as _, Context, Entity, FocusHandle,
    Focusable, Pixels, ScrollHandle, ScrollStrategy, SharedString, Size, Subscription, Task,
    UniformListScrollHandle, Window, prelude::*, px, svg,
};

use crate::autosave::AutosaveCoordinator;
use crate::hooks::SettingsHostHooks;
use crate::i18n::SettingsI18n;
use crate::model::{SettingsSection, collect_matching_sections};
use crate::ui_select::SelectMeasurement;

/// Default debounce autosave delay (250ms), balancing rapid-click coalescing with timely persistence.
pub const DEFAULT_AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(250);

/// Duration of the temporary highlight for plugin deep-link jumps.
const PLUGIN_HIGHLIGHT_DURATION: Duration = Duration::from_secs(2);

/// Each trigger records its own bounds and on-demand measured text width during layout/render, for overlay positioning and zero repeated shaping.
type SelectMeasurements = BTreeMap<String, SelectMeasurement>;

/// The main settings view entity inside the workbench tab.
pub struct SettingsView {
    item_id: PaneItemId,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) preferences: AppPreferences,
    pub(crate) hooks: SettingsHostHooks,
    pub(crate) active_section: SettingsSection,
    pub(crate) open_select_id: Option<SharedString>,
    pub(crate) select_bounds: Rc<RefCell<SelectMeasurements>>,
    pub(crate) select_focus: RefCell<BTreeMap<String, FocusHandle>>,
    pub(crate) select_option_shapes: Cell<u64>,
    pub(crate) select_active_shapes: Cell<u64>,
    pub(crate) select_cursor: usize,
    pub(crate) select_scroll: ScrollHandle,
    pub(crate) select_viewport: Size<Pixels>,
    pub(crate) content_scroll_handle: ScrollHandle,
    pub(crate) highlighted_plugin_id: Option<SharedString>,
    pub(crate) pending_scroll_to_plugin: Rc<RefCell<Option<SharedString>>>,
    highlight_clear_task: Option<Task<()>>,
    pub(crate) shortcut_platform: ShortcutPlatform,
    pub(crate) search_input: Entity<TextInput>,
    pub(crate) search_query: String,
    pub(crate) font_family_input: Entity<TextInput>,
    pub(crate) font_picker_open: bool,
    pub(crate) font_picker_search_input: Entity<TextInput>,
    pub(crate) font_picker_query: String,
    pub(crate) font_picker_scroll_handle: UniformListScrollHandle,
    pub(crate) installed_fonts_cache: Option<Vec<SharedString>>,
    pub(crate) installed_fonts_loading: bool,
    pub(crate) installed_fonts_task: Option<Task<()>>,
    pub(crate) font_family_exists_cache: RefCell<HashMap<String, bool>>,
    pub(crate) max_resident_input: Entity<TextInput>,
    pub(crate) last_theme_reload_generation: Option<u64>,
    pub(crate) last_i18n_reload_generation: Option<u64>,
    pub(crate) last_snippet_reload_generation: Option<u64>,
    pub(crate) last_export_template_reload_generation: Option<u64>,
    pub(crate) last_open_policy_revision: Option<u64>,
    pub(crate) last_preferences_revision: Option<u64>,
    pub(crate) expanded_pack_kinds: BTreeSet<PackKind>,
    pub(crate) pending_delete_pack: Option<PackKey>,
    pub(crate) diagnostics_expanded: bool,
    pub(crate) plugin_diagnostics_expanded: bool,
    pub(crate) confirm_reset_pending: bool,
    pub(crate) status_notice: Option<(NoticeLevel, SharedString)>,
    pub(crate) save_error: Option<SharedString>,
    preferences_flush_handle: Option<PreferencesFlushHandle>,
    background_executor: BackgroundExecutor,
    autosave: Arc<AutosaveCoordinator>,
    save_in_flight: bool,
    autosave_rerun_requested: bool,
    autosave_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    /// Builds the singleton settings page view with an initial preferences snapshot and host hooks.
    pub fn new(
        initial_preferences: AppPreferences,
        hooks: SettingsHostHooks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let i18n = SettingsI18n::current(cx);
        let search_placeholder: SharedString = i18n.text("search_placeholder").into();
        let font_placeholder: SharedString = i18n.text("placeholder_font_family").into();
        let font_picker_placeholder: SharedString =
            i18n.text("font_stack_search_placeholder").into();

        let search_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: search_placeholder,
                    ..TextInputOptions::default()
                },
            )
        });

        let initial_font = initial_preferences.editor_font_family.clone();
        let font_family_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: font_placeholder,
                    max_len: Some(MAX_EDITOR_FONT_FAMILY_CHARS),
                    ..TextInputOptions::default()
                },
            );
            input.set_text(initial_font, cx);
            input
        });

        let font_picker_search_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: font_picker_placeholder,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(
                Some(TextInputSlot::Element(Arc::new(|_window, cx| {
                    let icon_color = cx
                        .global::<ThemeManager>()
                        .current_arc()
                        .colors
                        .workbench
                        .icon;
                    svg()
                        .path("icon/ui/search.svg")
                        .size(px(13.0))
                        .flex_shrink_0()
                        .text_color(icon_color)
                        .into_any_element()
                }))),
                cx,
            );
            input
        });

        let initial_mib = initial_preferences
            .document_loading
            .effective_max_resident_mib()
            .to_string();
        let max_resident_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: SharedString::from("4"),
                    monospace: true,
                    max_len: None,
                    ..TextInputOptions::default()
                },
            );
            input.set_text(initial_mib, cx);
            input
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this: &mut Self, _input, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Changed(next) => this.apply_search_query(next.as_ref(), cx),
                TextInputEvent::Cancelled => this.clear_search(cx),
                TextInputEvent::HostAction(TextInputHostAction::Tab) => window.focus_next(cx),
                TextInputEvent::HostAction(TextInputHostAction::BackTab) => window.focus_prev(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &font_family_input,
            |this: &mut Self, _input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed(next) => {
                    let normalized = normalize_editor_font_family(next.as_ref());
                    if this.preferences.editor_font_family != normalized {
                        this.mutate_preferences(|p| p.editor_font_family = normalized, cx);
                    }
                }
                TextInputEvent::Submitted(_) | TextInputEvent::FocusLost => {
                    this.sync_font_family_input_silent(cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &font_picker_search_input,
            window,
            |this: &mut Self, _input, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Changed(next) => {
                    this.font_picker_query = next.to_string();
                    this.font_picker_scroll_handle
                        .scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
                TextInputEvent::Cancelled => this.close_font_picker(cx),
                TextInputEvent::HostAction(TextInputHostAction::Tab) => window.focus_next(cx),
                TextInputEvent::HostAction(TextInputHostAction::BackTab) => window.focus_prev(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &max_resident_input,
            |this: &mut Self, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed(next) => {
                    if let Ok(value) = next.trim().parse::<u64>()
                        && (1..=1024).contains(&value)
                    {
                        this.apply_resident_value(value, cx);
                    }
                }
                TextInputEvent::Submitted(next) => this.commit_resident_input(next.as_ref(), cx),
                TextInputEvent::FocusLost | TextInputEvent::Cancelled => {
                    let text = input.read(cx).text().to_owned();
                    this.commit_resident_input(&text, cx);
                }
                _ => {}
            },
        ));

        let last_theme_reload_generation = cx
            .try_global::<ThemeManager>()
            .map(ThemeManager::reload_generation);
        let last_i18n_reload_generation = cx
            .try_global::<I18nManager>()
            .map(I18nManager::reload_generation);
        let last_snippet_reload_generation = cx
            .try_global::<SnippetManager>()
            .map(SnippetManager::reload_generation);
        let last_export_template_reload_generation = cx
            .try_global::<ExportTemplateManager>()
            .map(ExportTemplateManager::reload_generation);
        let last_open_policy_revision = cx
            .try_global::<OpenPolicyGlobal>()
            .map(OpenPolicyGlobal::revision);
        let (last_preferences_revision, preferences_flush_handle, save_error) = cx
            .try_global::<PreferencesStore>()
            .map(|store| {
                (
                    Some(store.revision()),
                    Some(store.flush_handle()),
                    store.last_save_error().map(SharedString::from),
                )
            })
            .unwrap_or((None, None, None));

        subscriptions.extend(Self::register_global_observers(cx));

        let background_executor = cx.background_executor().clone();
        let autosave = Arc::new(AutosaveCoordinator::new(
            initial_preferences.clone(),
            hooks.persist_preferences.clone(),
        ));

        Self {
            item_id: PaneItemId::new(),
            focus_handle: cx.focus_handle(),
            preferences: initial_preferences,
            hooks,
            active_section: SettingsSection::General,
            open_select_id: None,
            select_bounds: Rc::new(RefCell::new(BTreeMap::new())),
            select_focus: RefCell::new(BTreeMap::new()),
            select_option_shapes: Cell::new(0),
            select_active_shapes: Cell::new(0),
            select_cursor: 0,
            select_scroll: ScrollHandle::new(),
            select_viewport: gpui::size(gpui::px(0.0), gpui::px(0.0)),
            content_scroll_handle: ScrollHandle::new(),
            highlighted_plugin_id: None,
            pending_scroll_to_plugin: Rc::new(RefCell::new(None)),
            highlight_clear_task: None,
            shortcut_platform: ShortcutPlatform::current(),
            search_input,
            search_query: String::new(),
            font_family_input,
            font_picker_open: false,
            font_picker_search_input,
            font_picker_query: String::new(),
            font_picker_scroll_handle: UniformListScrollHandle::new(),
            installed_fonts_cache: None,
            installed_fonts_loading: false,
            installed_fonts_task: None,
            font_family_exists_cache: RefCell::new(HashMap::new()),
            max_resident_input,
            last_theme_reload_generation,
            last_i18n_reload_generation,
            last_snippet_reload_generation,
            last_export_template_reload_generation,
            last_open_policy_revision,
            last_preferences_revision,
            expanded_pack_kinds: BTreeSet::new(),
            pending_delete_pack: None,
            diagnostics_expanded: false,
            plugin_diagnostics_expanded: false,
            confirm_reset_pending: false,
            status_notice: None,
            save_error,
            preferences_flush_handle,
            background_executor,
            autosave,
            save_in_flight: false,
            autosave_rerun_requested: false,
            autosave_task: None,
            _subscriptions: subscriptions,
        }
    }

    #[must_use]
    pub const fn item_id(&self) -> PaneItemId {
        self.item_id
    }
    #[must_use]
    pub fn preferences(&self) -> &AppPreferences {
        &self.preferences
    }
    #[must_use]
    pub const fn active_section(&self) -> SettingsSection {
        self.active_section
    }
    #[must_use]
    pub fn search_query(&self) -> &str {
        &self.search_query
    }
    #[must_use]
    pub fn edit_generation(&self) -> u64 {
        self.autosave.edit_generation()
    }
    #[must_use]
    pub fn saved_generation(&self) -> u64 {
        self.autosave.saved_generation()
    }
    #[must_use]
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }
    #[must_use]
    pub const fn is_reset_confirmation_pending(&self) -> bool {
        self.confirm_reset_pending
    }
    #[must_use]
    pub fn is_pack_kind_expanded(&self, kind: PackKind) -> bool {
        self.expanded_pack_kinds.contains(&kind)
    }
    #[must_use]
    pub fn pending_delete_pack(&self) -> Option<&PackKey> {
        self.pending_delete_pack.as_ref()
    }
    #[must_use]
    pub const fn is_plugin_diagnostics_expanded(&self) -> bool {
        self.plugin_diagnostics_expanded
    }
    /// Returns the plugin ID currently temporarily highlighted due to a deep-link jump.
    #[must_use]
    pub fn highlighted_plugin_id(&self) -> Option<&str> {
        self.highlighted_plugin_id.as_deref()
    }
    /// Returns the unconsumed deep-link scroll-target plugin ID (for tests verifying the scroll request/consume loop).
    #[must_use]
    pub fn pending_plugin_scroll_id(&self) -> Option<String> {
        self.pending_scroll_to_plugin
            .borrow()
            .as_ref()
            .map(|id| id.to_string())
    }
    /// Test-only read of cumulative dropdown text measurement counts `(active_shapes, option_shapes)` for performance regressions.
    #[doc(hidden)]
    #[must_use]
    pub fn select_shape_counts(&self) -> (u64, u64) {
        (
            self.select_active_shapes.get(),
            self.select_option_shapes.get(),
        )
    }

    /// Test-only read of whether async system font enumeration is currently running.
    #[doc(hidden)]
    #[must_use]
    pub const fn is_loading_installed_fonts(&self) -> bool {
        self.installed_fonts_loading
    }

    /// Test-only confirmation that async system font enumeration has populated the cache.
    #[doc(hidden)]
    #[must_use]
    pub const fn has_installed_fonts_cache(&self) -> bool {
        self.installed_fonts_cache.is_some()
    }

    /// Switches the active left section and cancels unconfirmed reset/delete prompts or plugin highlights.
    pub fn select_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.open_select_id = None;
        self.reset_font_picker_state(cx);
        self.active_section = section;
        self.confirm_reset_pending = false;
        self.pending_delete_pack = None;
        self.clear_plugin_highlight();
        cx.notify();
    }

    /// Switches to the "Plugins & Extensions" section, clears the search query, and scrolls to plus temporarily highlights the matching visible plugin.
    pub fn focus_plugin_section(&mut self, plugin_id: Option<&str>, cx: &mut Context<Self>) {
        self.open_select_id = None;
        self.reset_font_picker_state(cx);
        self.active_section = SettingsSection::Plugins;
        self.confirm_reset_pending = false;
        self.pending_delete_pack = None;
        self.clear_plugin_highlight();
        if !self.search_query.is_empty() {
            self.search_query.clear();
            self.search_input.update(cx, |input, cx| {
                input.set_text("", cx);
            });
        }
        if let Some(target_id) = plugin_id.map(str::trim).filter(|id| !id.is_empty())
            && self.hooks.plugins.iter().any(|plugin| {
                plugin.id.as_ref() == target_id && plugin.id.as_ref() != OPEN_FAILURE_PLUGIN_ID
            })
        {
            let target = SharedString::from(target_id.to_owned());
            self.highlighted_plugin_id = Some(target.clone());
            *self.pending_scroll_to_plugin.borrow_mut() = Some(target.clone());
            self.highlight_clear_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(PLUGIN_HIGHLIGHT_DURATION)
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.highlighted_plugin_id.as_ref() == Some(&target) {
                        view.highlighted_plugin_id = None;
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    fn clear_plugin_highlight(&mut self) {
        self.highlighted_plugin_id = None;
        *self.pending_scroll_to_plugin.borrow_mut() = None;
        self.highlight_clear_task = None;
    }

    /// Returns the target platform of the shortcut cheat-sheet preview (defaults to the host platform).
    #[must_use]
    pub const fn shortcut_platform(&self) -> ShortcutPlatform {
        self.shortcut_platform
    }

    /// Switches the shortcut cheat-sheet target platform display and immediately refreshes the UI and search matches.
    pub fn set_shortcut_platform(&mut self, platform: ShortcutPlatform, cx: &mut Context<Self>) {
        if self.shortcut_platform != platform {
            self.shortcut_platform = platform;
            cx.notify();
        }
    }

    /// Focuses the top live search input (responding to `Ctrl+F` or external quick-locate).
    pub fn focus_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search_input.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Programmatically sets the search query (syncing both input box content and section hit state).
    pub fn set_search_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let query = query.into();
        self.search_input.update(cx, |input, cx| {
            input.set_text(query.clone(), cx);
        });
        self.apply_search_query(&query, cx);
    }

    /// Clears the search box while keeping the current active section.
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        if self.search_query.is_empty() {
            return;
        }
        self.open_select_id = None;
        self.reset_font_picker_state(cx);
        self.search_query.clear();
        self.search_input.update(cx, |input, cx| {
            input.set_text("", cx);
        });
        cx.notify();
    }

    fn apply_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.open_select_id = None;
        self.reset_font_picker_state(cx);
        self.search_query = query.to_owned();
        let counts = self.matching_sections(cx);
        if !self.search_query.trim().is_empty()
            && !counts.contains_key(&self.active_section)
            && let Some((&first_hit, _)) = counts.iter().next()
        {
            self.active_section = first_hit;
        }
        cx.notify();
    }

    /// Computes the hit-count map of the current query across all 10 sections.
    #[must_use]
    pub fn matching_sections(&self, cx: &App) -> BTreeMap<SettingsSection, usize> {
        let i18n = SettingsI18n::current(cx);
        collect_matching_sections(
            &self.search_query,
            &self.hooks.plugins,
            &self.preferences.keybindings,
            self.shortcut_platform,
            &i18n,
            cx,
        )
    }

    /// Gets all currently available themes (built-in + user directory).
    #[must_use]
    pub fn available_themes(&self, cx: &App) -> Vec<ThemeSummary> {
        cx.try_global::<ThemeManager>()
            .map(ThemeManager::available_themes)
            .unwrap_or_default()
    }

    /// Gets the available theme list merged by palette family (native families -> built-in pack families -> user families).
    #[must_use]
    pub fn available_theme_families(&self, cx: &App) -> Vec<ThemeFamily> {
        cx.try_global::<ThemeManager>()
            .map(ThemeManager::available_theme_families)
            .unwrap_or_default()
    }

    /// Sole preferences mutation entry point: immediately syncs runtime state and persists debounced via `PreferencesStore` or the fallback coordinator.
    pub fn mutate_preferences(
        &mut self,
        mutate: impl FnOnce(&mut AppPreferences),
        cx: &mut Context<Self>,
    ) {
        self.confirm_reset_pending = false;
        if cx.has_global::<PreferencesStore>() {
            let normalized = PreferencesStore::mutate_normalized_and_schedule(cx, mutate);
            if let Some(store) = cx.try_global::<PreferencesStore>() {
                self.last_preferences_revision = Some(store.revision());
                self.preferences_flush_handle = Some(store.flush_handle());
                self.save_error = store.last_save_error().map(SharedString::from);
            }
            self.preferences = normalized;
            (self.hooks.apply_preferences)(&self.preferences, cx);
        } else {
            mutate(&mut self.preferences);
            self.preferences.editor_font_size = self
                .preferences
                .editor_font_size
                .clamp(MIN_EDITOR_FONT_SIZE, MAX_EDITOR_FONT_SIZE);
            self.preferences.editor_font_family =
                normalize_editor_font_family(&self.preferences.editor_font_family);
            self.preferences.editor_line_height_percent =
                normalize_editor_line_height_percent(self.preferences.editor_line_height_percent);
            self.preferences.editor_content_width =
                normalize_editor_content_width(self.preferences.editor_content_width);
            self.preferences.default_view_modes = self.preferences.default_view_modes.normalized();
            self.preferences.plugins = self.preferences.plugins.normalized();
            self.save_error = None;
            (self.hooks.apply_preferences)(&self.preferences, cx);
            self.autosave.record_edit(self.preferences.clone());
            self.schedule_autosave(self.hooks.autosave_debounce, cx);
        }
        cx.notify();
    }

    /// Updates the default document format for new untitled tabs (applies instantly and triggers debounced persistence).
    pub fn set_default_new_file_format(
        &mut self,
        format: NewFileFormatPreference,
        cx: &mut Context<Self>,
    ) {
        self.mutate_preferences(|prefs| prefs.default_new_file_format = format, cx);
    }

    /// Updates the default open view mode for the given open-format ID (auto-normalized, applies instantly, triggers debounced persistence).
    pub fn set_format_default_mode(&mut self, format_id: &str, mode: &str, cx: &mut Context<Self>) {
        let mode_owned = mode.to_owned();
        let format_key = format_id.trim().to_ascii_lowercase();
        self.mutate_preferences(
            |prefs| match format_key.as_str() {
                "markdown" => prefs.default_view_modes.markdown = mode_owned,
                "json" => prefs.default_view_modes.json = mode_owned,
                "json_lines" | "jsonl" => prefs.default_view_modes.jsonl = mode_owned,
                "csv" | "tsv" | "csv_tsv" => prefs.default_view_modes.csv_tsv = mode_owned,
                "svg" => prefs.default_view_modes.svg = mode_owned,
                "typst" | "typ" => prefs.default_view_modes.typst = mode_owned,
                _ => {}
            },
            cx,
        );
    }

    /// Immediately skips the debounce wait and triggers one single-flight persist (e.g. responding to `Ctrl+S`, a retry button, or explicit test flush).
    pub fn flush_pending_save_now(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<PreferencesStore>() {
            match cx.update_global::<PreferencesStore, _>(|store, _| store.retry_flush_now()) {
                Ok(()) => self.save_error = None,
                Err(error) => self.save_error = Some(SharedString::from(error.to_string())),
            }
            cx.notify();
            return;
        }
        self.autosave.clear_failed_marker();
        if self.autosave.saved_generation() == self.autosave.edit_generation() {
            return;
        }
        if self.save_in_flight {
            self.autosave_rerun_requested = true;
            return;
        }
        self.schedule_autosave(Duration::ZERO, cx);
    }

    /// Synchronously serial-flushes before explicit tab close, ensuring the latest edits inside a pending debounce or in-flight write are never lost.
    pub fn flush_pending_save_on_close(&self) {
        if let Some(handle) = &self.preferences_flush_handle {
            let _ = handle.flush_now();
        } else {
            self.autosave.flush_on_close();
        }
    }

    /// Hands the `Drop` close-out flush off to a background executor, never synchronously blocking the UI thread on disk I/O or the write lock.
    fn schedule_flush_off_ui_thread(&self) {
        if let Some(handle) = self.preferences_flush_handle.clone() {
            if !handle.has_dirty() {
                return;
            }
            self.background_executor
                .spawn(async move {
                    if let Err(error) = handle.flush_now() {
                        eprintln!("failed to flush preferences store on drop: {error}");
                    }
                })
                .detach();
        } else if self.autosave.has_unattempted_edit() {
            let coordinator = Arc::clone(&self.autosave);
            self.background_executor
                .spawn(async move {
                    coordinator.flush_on_close();
                })
                .detach();
        }
    }

    fn schedule_autosave(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.save_in_flight {
            self.autosave_rerun_requested = true;
            return;
        }
        let coordinator = Arc::clone(&self.autosave);
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            loop {
                let has_pending = this
                    .update(cx, |view, _cx| {
                        if view.autosave.saved_generation() == view.autosave.edit_generation() {
                            view.save_in_flight = false;
                            view.autosave_rerun_requested = false;
                            false
                        } else {
                            view.save_in_flight = true;
                            view.autosave_rerun_requested = false;
                            true
                        }
                    })
                    .unwrap_or(false);
                if !has_pending {
                    break;
                }
                let drain_coordinator = Arc::clone(&coordinator);
                let outcome = cx
                    .background_spawn(async move { drain_coordinator.drain_pending_writes() })
                    .await;
                let should_continue = this
                    .update(cx, |view, cx| match outcome {
                        Ok(_) => {
                            view.save_error = None;
                            if view.autosave.saved_generation() != view.autosave.edit_generation() {
                                true
                            } else {
                                view.save_in_flight = false;
                                view.autosave_rerun_requested = false;
                                cx.notify();
                                false
                            }
                        }
                        Err(error) => {
                            // If a new edit or explicit retry arrives while a failure is in flight, the latest generation is never stranded.
                            if view.autosave.has_unattempted_edit()
                                || std::mem::take(&mut view.autosave_rerun_requested)
                            {
                                view.save_error = None;
                                true
                            } else {
                                view.save_in_flight = false;
                                view.save_error = Some(SharedString::from(error));
                                cx.notify();
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !should_continue {
                    break;
                }
            }
        }));
    }
}

impl Drop for SettingsView {
    fn drop(&mut self) {
        self.autosave_task.take();
        self.highlight_clear_task.take();
        self.installed_fonts_task.take();
        self.schedule_flush_off_ui_thread();
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
