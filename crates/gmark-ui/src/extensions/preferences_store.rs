// @author kongweiguang

//! Single authoritative process-wide preference state and serialized debounced
//! CAS persistence coordinator.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use gmark_config::{
    AppDirs, AppPreferences, normalize_editor_content_width, normalize_editor_font_family,
    normalize_editor_font_size, normalize_editor_line_height_percent,
    read_app_preferences_with_dirs, save_app_preferences_with_dirs,
};
use gpui::{App, BorrowAppContext as _, Global};

/// Default debounce delay before flushing mutated preferences to disk.
pub const PREFERENCES_DEBOUNCE_DELAY: Duration = Duration::from_millis(250);

const MAX_RECENT_EDITING_COMMANDS: usize = 5;

type PersistCallback = Arc<dyn Fn(&AppPreferences) -> Result<()> + Send + Sync>;
type ApplyListener = Box<dyn Fn(&AppPreferences, u64)>;

#[derive(Default)]
struct SerialWriteState {
    last_written_revision: u64,
    last_error: Option<String>,
    latest_dirty: Option<(u64, AppPreferences)>,
}

/// Coordinates serialized disk writes across UI synchronous flushes, background
/// debounce tasks, and detached [`PreferencesFlushHandle`]s.
///
/// Lock ordering: `write_lock` may be held across disk I/O and may briefly
/// acquire `state` or `writer` (never nested with each other). `state` and
/// `writer` are never held across disk I/O so UI mutations never block on writes.
struct PersistCoordinator {
    state: Mutex<SerialWriteState>,
    write_lock: Mutex<()>,
    writer: Mutex<PersistCallback>,
}

impl PersistCoordinator {
    fn new(writer: PersistCallback) -> Self {
        Self {
            state: Mutex::new(SerialWriteState::default()),
            write_lock: Mutex::new(()),
            writer: Mutex::new(writer),
        }
    }
}

/// Cloneable synchronous flush handle backed by the same serialized write lock
/// and revision state as [`PreferencesStore`].
///
/// Intended for lifecycle hooks (such as `SettingsPaneItemHandle::can_detach`
/// or `Drop`) that must persist dirty preferences without access to `&mut App`.
#[derive(Clone)]
pub struct PreferencesFlushHandle {
    coordinator: Arc<PersistCoordinator>,
}

impl PreferencesFlushHandle {
    /// Synchronously flushes the latest dirty preferences snapshot, if newer
    /// than the last revision confirmed persisted.
    pub fn flush_now(&self) -> Result<()> {
        flush_serialized(&self.coordinator, None).map(|_| ())
    }

    /// Attempts a serialized CAS write of `(revision, snapshot)`, returning
    /// `Ok(true)` when persisted and `Ok(false)` when skipped because a newer
    /// or equal revision was already written.
    pub fn flush_snapshot(&self, revision: u64, snapshot: AppPreferences) -> Result<bool> {
        flush_serialized(&self.coordinator, Some((revision, snapshot))).map(|rev| rev.is_some())
    }

    /// Returns the highest revision confirmed written through the coordinator.
    #[must_use]
    pub fn last_written_revision(&self) -> u64 {
        lock_unpoisoned(&self.coordinator.state).last_written_revision
    }

    /// Returns the error message from the most recent failed flush, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        lock_unpoisoned(&self.coordinator.state).last_error.clone()
    }

    /// Returns `true` when an unpersisted snapshot newer than
    /// `last_written_revision` is queued for writing.
    #[must_use]
    pub fn has_dirty(&self) -> bool {
        let state = lock_unpoisoned(&self.coordinator.state);
        state
            .latest_dirty
            .as_ref()
            .is_some_and(|(dirty_rev, _)| *dirty_rev > state.last_written_revision)
    }
}

/// Authoritative GPUI global store coordinating in-memory preference edits and
/// revision-checked (CAS) persistence so concurrent Settings edits and command
/// MRU patches never clobber one another.
pub struct PreferencesStore {
    current: AppPreferences,
    revision: u64,
    persisted_revision: u64,
    dirty: bool,
    save_in_flight: bool,
    last_error: Option<String>,
    dirs: Option<AppDirs>,
    persist_fn: Option<PersistCallback>,
    coordinator: Arc<PersistCoordinator>,
    debounce_generation: u64,
    next_listener_id: u64,
    apply_listeners: Vec<(u64, ApplyListener)>,
}

impl Global for PreferencesStore {}

impl Default for PreferencesStore {
    fn default() -> Self {
        Self::new(AppPreferences::default(), None)
    }
}

impl PreferencesStore {
    /// Creates a store initialized with `initial` preferences and optional target [`AppDirs`].
    #[must_use]
    pub fn new(initial: AppPreferences, dirs: Option<AppDirs>) -> Self {
        Self::build(initial, dirs, None)
    }

    /// Creates a store backed by a custom persistence callback for isolated tests or custom sinks.
    #[must_use]
    pub fn with_persist_callback(
        initial: AppPreferences,
        persist: impl Fn(&AppPreferences) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self::build(initial, None, Some(Arc::new(persist)))
    }

    fn build(
        initial: AppPreferences,
        dirs: Option<AppDirs>,
        persist_fn: Option<PersistCallback>,
    ) -> Self {
        let writer = make_persist_callback(persist_fn.clone(), dirs.clone());
        Self {
            current: initial,
            revision: 0,
            persisted_revision: 0,
            dirty: false,
            save_in_flight: false,
            last_error: None,
            dirs,
            persist_fn,
            coordinator: Arc::new(PersistCoordinator::new(writer)),
            debounce_generation: 0,
            next_listener_id: 1,
            apply_listeners: Vec::new(),
        }
    }

    /// Loads preferences from `dirs`, falling back to defaults on unreadable or missing files.
    #[must_use]
    pub fn load_from_dirs(dirs: AppDirs) -> Self {
        let prefs = read_app_preferences_with_dirs(&dirs).unwrap_or_default();
        Self::new(prefs, Some(dirs))
    }

    /// Installs a [`PreferencesStore`] into GPUI's global state.
    pub fn init(cx: &mut App, initial: AppPreferences, dirs: Option<AppDirs>) {
        cx.set_global(Self::new(initial, dirs));
    }

    /// Returns a cloneable [`PreferencesFlushHandle`] sharing the serialized
    /// write mutex and revision state with this store.
    #[must_use]
    pub fn flush_handle(&self) -> PreferencesFlushHandle {
        PreferencesFlushHandle {
            coordinator: Arc::clone(&self.coordinator),
        }
    }

    /// Returns a borrow of the authoritative in-memory preferences.
    #[must_use]
    pub fn current(&self) -> &AppPreferences {
        &self.current
    }

    /// Returns a cloned snapshot of the current preferences.
    #[must_use]
    pub fn snapshot(&self) -> AppPreferences {
        self.current.clone()
    }

    /// Returns the monotonic mutation revision counter.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the highest revision confirmed persisted.
    #[must_use]
    pub fn persisted_revision(&self) -> u64 {
        let shared_written = lock_unpoisoned(&self.coordinator.state).last_written_revision;
        self.persisted_revision.max(shared_written)
    }

    /// Returns `true` when in-memory state is ahead of the last persisted revision.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.revision > self.persisted_revision()
    }

    /// Returns `true` when an asynchronous write is currently in flight.
    #[must_use]
    pub fn is_save_in_flight(&self) -> bool {
        self.save_in_flight
    }

    /// Returns the error message from the most recent failed persistence attempt, if any.
    #[must_use]
    pub fn last_save_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns the configured [`AppDirs`], if any.
    #[must_use]
    pub fn dirs(&self) -> Option<&AppDirs> {
        self.dirs.as_ref()
    }

    /// Updates the target [`AppDirs`] used by subsequent flushes and existing
    /// [`PreferencesFlushHandle`]s.
    pub fn set_dirs(&mut self, dirs: Option<AppDirs>) {
        self.dirs = dirs.clone();
        let writer = make_persist_callback(self.persist_fn.clone(), dirs);
        *lock_unpoisoned(&self.coordinator.writer) = writer;
    }

    /// Registers a listener invoked synchronously after every [`Self::mutate`].
    pub fn add_listener(&mut self, listener: impl Fn(&AppPreferences, u64) + 'static) -> u64 {
        let id = self.next_listener_id;
        self.next_listener_id = self.next_listener_id.wrapping_add(1);
        self.apply_listeners.push((id, Box::new(listener)));
        id
    }

    /// Unregisters a previously registered listener by handle ID.
    pub fn remove_listener(&mut self, id: u64) -> bool {
        if let Some(pos) = self.apply_listeners.iter().position(|(key, _)| *key == id) {
            let _ = self.apply_listeners.remove(pos);
            return true;
        }
        false
    }

    /// Mutates preferences immediately in memory, normalizes bounded fields
    /// using `gmark-config` rules, advances `revision`, marks `dirty`, records
    /// the snapshot in the shared write coordinator, bumps the debounce
    /// generation, and notifies listeners.
    pub fn mutate(&mut self, f: impl FnOnce(&mut AppPreferences)) -> u64 {
        f(&mut self.current);
        normalize_preferences(&mut self.current);
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        self.debounce_generation = self.debounce_generation.wrapping_add(1);
        let revision = self.revision;
        {
            let mut state = lock_unpoisoned(&self.coordinator.state);
            state.latest_dirty = Some((revision, self.current.clone()));
        }
        for (_, listener) in &self.apply_listeners {
            listener(&self.current, revision);
        }
        revision
    }

    /// Applies a single-field patch to `recent_editing_commands` without overwriting
    /// concurrent edits to any other preference field.
    pub fn update_recent_editing_commands(&mut self, recent: Vec<String>) -> u64 {
        let mut normalized = Vec::with_capacity(MAX_RECENT_EDITING_COMMANDS);
        for item in recent {
            let trimmed = item.trim();
            if trimmed.is_empty() || normalized.iter().any(|existing| existing == trimmed) {
                continue;
            }
            normalized.push(trimmed.to_owned());
            if normalized.len() >= MAX_RECENT_EDITING_COMMANDS {
                break;
            }
        }
        self.mutate(|prefs| {
            prefs.recent_editing_commands = normalized;
        })
    }

    /// Begins a serialized CAS flush, returning `(revision, snapshot)` when a write should run.
    pub fn begin_flush(&mut self) -> Option<(u64, AppPreferences)> {
        if !self.is_dirty() || self.save_in_flight {
            return None;
        }
        self.save_in_flight = true;
        Some((self.revision, self.current.clone()))
    }

    /// Completes a flush previously started by [`Self::begin_flush`].
    ///
    /// If another mutation arrived while the write was in flight (`self.revision > flushed_revision`),
    /// `dirty` stays `true` so callers immediately schedule a follow-up flush.
    pub fn complete_flush(&mut self, flushed_revision: u64, succeeded: bool) {
        self.save_in_flight = false;
        if succeeded {
            let mut state = lock_unpoisoned(&self.coordinator.state);
            state.last_written_revision = state.last_written_revision.max(flushed_revision);
            state.last_error = None;
            if state
                .latest_dirty
                .as_ref()
                .is_some_and(|(dirty_rev, _)| *dirty_rev <= flushed_revision)
            {
                state.latest_dirty = None;
            }
            drop(state);
            self.sync_from_coordinator();
        } else {
            self.dirty = true;
            self.sync_from_coordinator();
        }
    }

    /// Synchronously persists the latest preferences snapshot (intended for quit paths and tests).
    ///
    /// Acquires the shared write mutex so an in-flight background write of an older
    /// revision can never overwrite this newer snapshot.
    pub fn flush_now(&mut self) -> Result<()> {
        let persisted = self.persisted_revision();
        let has_pending = self.revision > persisted
            || lock_unpoisoned(&self.coordinator.state)
                .latest_dirty
                .as_ref()
                .is_some_and(|(dirty_rev, _)| *dirty_rev > persisted);
        if !has_pending {
            self.sync_from_coordinator();
            return Ok(());
        }
        let candidate = (self.revision, self.current.clone());
        let result = flush_serialized(&self.coordinator, Some(candidate));
        self.sync_from_coordinator();
        match result {
            Ok(_) => Ok(()),
            Err(error) => {
                self.dirty = true;
                Err(error)
            }
        }
    }

    /// Synchronously retries persisting the latest dirty snapshot, updating
    /// `persisted_revision`, `dirty`, and `last_save_error`.
    pub fn retry_flush_now(&mut self) -> Result<()> {
        self.flush_now()
    }

    /// Mutates the global [`PreferencesStore`] and schedules a debounced background CAS flush.
    pub fn mutate_and_schedule(cx: &mut App, f: impl FnOnce(&mut AppPreferences)) -> u64 {
        let (revision, debounce_generation) = cx.update_global::<Self, _>(|store, _| {
            let rev = store.mutate(f);
            (rev, store.debounce_generation)
        });
        Self::schedule_debounced_flush(cx, debounce_generation);
        revision
    }

    /// Mutates the global [`PreferencesStore`], schedules a debounced background
    /// CAS flush, and returns the normalized authoritative [`AppPreferences`].
    pub fn mutate_normalized_and_schedule(
        cx: &mut App,
        f: impl FnOnce(&mut AppPreferences),
    ) -> AppPreferences {
        let (normalized, debounce_generation) = cx.update_global::<Self, _>(|store, _| {
            let _ = store.mutate(f);
            (store.current.clone(), store.debounce_generation)
        });
        Self::schedule_debounced_flush(cx, debounce_generation);
        normalized
    }

    /// Schedules a debounced background write guarded by `debounce_generation`,
    /// the shared write mutex, and CAS revision checks.
    pub fn schedule_debounced_flush(cx: &mut App, expected_generation: u64) {
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(PREFERENCES_DEBOUNCE_DELAY)
                .await;
            let mut first_iteration = true;
            loop {
                let maybe_job = cx.update(|cx| {
                    let store = cx.try_global::<Self>()?;
                    if first_iteration && store.debounce_generation != expected_generation {
                        return None;
                    }
                    if !store.is_dirty() || store.save_in_flight {
                        return None;
                    }
                    cx.update_global::<Self, _>(|store, _| {
                        let (rev, snapshot) = store.begin_flush()?;
                        let coordinator = Arc::clone(&store.coordinator);
                        Some((rev, snapshot, coordinator))
                    })
                });
                first_iteration = false;
                let Some((rev, snapshot, coordinator)) = maybe_job else {
                    break;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { flush_serialized(&coordinator, Some((rev, snapshot))) })
                    .await;
                let keep_flushing = cx.update(|cx| {
                    if !cx.has_global::<Self>() {
                        return false;
                    }
                    cx.update_global::<Self, _>(|store, _| store.finish_serialized_flush(result))
                });
                if !keep_flushing {
                    break;
                }
            }
        })
        .detach();
    }

    fn finish_serialized_flush(&mut self, result: Result<Option<u64>>) -> bool {
        self.save_in_flight = false;
        self.sync_from_coordinator();
        match result {
            Ok(_) => self.dirty,
            Err(_) => {
                self.dirty = true;
                false
            }
        }
    }

    fn sync_from_coordinator(&mut self) {
        let state = lock_unpoisoned(&self.coordinator.state);
        self.persisted_revision = self.persisted_revision.max(state.last_written_revision);
        self.last_error = state.last_error.clone();
        self.dirty = self.revision > self.persisted_revision;
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn make_persist_callback(
    persist_fn: Option<PersistCallback>,
    dirs: Option<AppDirs>,
) -> PersistCallback {
    if let Some(callback) = persist_fn {
        return callback;
    }
    if let Some(dirs) = dirs {
        return Arc::new(move |snapshot: &AppPreferences| {
            save_app_preferences_with_dirs(snapshot, &dirs)
        });
    }
    Arc::new(|_snapshot: &AppPreferences| Ok(()))
}

fn normalize_preferences(prefs: &mut AppPreferences) {
    prefs.editor_font_family = normalize_editor_font_family(&prefs.editor_font_family);
    prefs.editor_font_size = normalize_editor_font_size(prefs.editor_font_size);
    prefs.editor_line_height_percent =
        normalize_editor_line_height_percent(prefs.editor_line_height_percent);
    prefs.editor_content_width = normalize_editor_content_width(prefs.editor_content_width);
    prefs.default_view_modes = prefs.default_view_modes.normalized();
    prefs.plugins = prefs.plugins.normalized();
}

/// Serializes disk persistence across callers so revision order is strictly
/// preserved and older snapshots can never overwrite newer persisted state.
fn flush_serialized(
    coordinator: &PersistCoordinator,
    candidate: Option<(u64, AppPreferences)>,
) -> Result<Option<u64>> {
    let _write_guard = lock_unpoisoned(&coordinator.write_lock);

    let target = {
        let state = lock_unpoisoned(&coordinator.state);
        let chosen = match (candidate, state.latest_dirty.clone()) {
            (Some((cand_rev, cand_snap)), Some((dirty_rev, dirty_snap))) => {
                if dirty_rev >= cand_rev {
                    (dirty_rev, dirty_snap)
                } else {
                    (cand_rev, cand_snap)
                }
            }
            (Some(cand), None) => cand,
            (None, Some(dirty)) => dirty,
            (None, None) => return Ok(None),
        };
        if chosen.0 <= state.last_written_revision {
            return Ok(None);
        }
        chosen
    };

    let (written_rev, snapshot) = target;
    let writer = lock_unpoisoned(&coordinator.writer).clone();
    match writer(&snapshot) {
        Ok(()) => {
            let mut state = lock_unpoisoned(&coordinator.state);
            state.last_written_revision = state.last_written_revision.max(written_rev);
            state.last_error = None;
            if state
                .latest_dirty
                .as_ref()
                .is_some_and(|(dirty_rev, _)| *dirty_rev <= written_rev)
            {
                state.latest_dirty = None;
            }
            Ok(Some(written_rev))
        }
        Err(err) => {
            let mut state = lock_unpoisoned(&coordinator.state);
            state.last_error = Some(format!("{err:#}"));
            if state
                .latest_dirty
                .as_ref()
                .is_none_or(|(dirty_rev, _)| *dirty_rev < written_rev)
            {
                state.latest_dirty = Some((written_rev, snapshot));
            }
            Err(err)
        }
    }
}
