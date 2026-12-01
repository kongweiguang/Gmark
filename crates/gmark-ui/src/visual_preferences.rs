// @author kongweiguang

//! Runtime bridge from persisted accessibility overrides to resolved values.
//!
//! `gmark-ui` stays strictly platform-agnostic: OS accessibility probes are
//! injected at startup via [`SystemVisualPreferencesProvider`].

use std::cell::Cell;
use std::sync::Arc;

use gmark_config::{
    ResolvedVisualPreferences, SystemVisualPreferences, VisualAccessibilityPreferences,
};
use gpui::{App, Global};

thread_local! {
    static NEXT_VISUAL_PREFERENCES_INSTANCE: Cell<u64> = const { Cell::new(1) };
    static ACTIVE_VISUAL_PREFERENCES: Cell<(Option<u64>, ResolvedVisualPreferences)> =
        Cell::new((None, ResolvedVisualPreferences::default()));
}

/// Platform-agnostic callback for reading operating-system visual accessibility settings.
pub trait SystemVisualPreferencesProvider: Send + Sync + 'static {
    /// Reads the current system reduced-motion, reduced-transparency, and high-contrast flags.
    fn read(&self) -> SystemVisualPreferences;
}

/// Default provider used in headless tests or before a platform adapter is installed.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultSystemVisualPreferencesProvider;

impl SystemVisualPreferencesProvider for DefaultSystemVisualPreferencesProvider {
    fn read(&self) -> SystemVisualPreferences {
        SystemVisualPreferences::default()
    }
}

/// Single global source of truth for material and motion accessibility.
pub struct VisualPreferencesManager {
    instance_id: u64,
    preferences: VisualAccessibilityPreferences,
    system: SystemVisualPreferences,
    resolved: ResolvedVisualPreferences,
    provider: Arc<dyn SystemVisualPreferencesProvider>,
}

impl Global for VisualPreferencesManager {}

impl Drop for VisualPreferencesManager {
    fn drop(&mut self) {
        let instance_id = self.instance_id;
        ACTIVE_VISUAL_PREFERENCES.with(|slot| {
            let (active_id, _) = slot.get();
            if active_id == Some(instance_id) {
                slot.set((None, ResolvedVisualPreferences::default()));
            }
        });
    }
}

impl VisualPreferencesManager {
    /// Installs the manager with [`DefaultSystemVisualPreferencesProvider`].
    pub fn init(cx: &mut App, preferences: VisualAccessibilityPreferences) {
        Self::init_with_provider(
            cx,
            preferences,
            Arc::new(DefaultSystemVisualPreferencesProvider),
        );
    }

    /// Installs the manager using a platform-supplied [`SystemVisualPreferencesProvider`].
    pub fn init_with_provider(
        cx: &mut App,
        preferences: VisualAccessibilityPreferences,
        provider: Arc<dyn SystemVisualPreferencesProvider>,
    ) {
        let instance_id = NEXT_VISUAL_PREFERENCES_INSTANCE.with(|counter| {
            let id = counter.get();
            counter.set(id.wrapping_add(1).max(1));
            id
        });
        let system = provider.read();
        let resolved = preferences.resolve(system);
        cx.set_global(Self {
            instance_id,
            preferences,
            system,
            resolved,
            provider,
        });
        ACTIVE_VISUAL_PREFERENCES.with(|slot| slot.set((Some(instance_id), resolved)));
        if let Some(theme) = cx
            .try_global::<crate::theme::ThemeManager>()
            .map(crate::theme::ThemeManager::current_arc)
        {
            crate::theme::kit::sync_gpui_kit_theme(&theme, resolved, cx);
        }
    }

    /// Returns the resolved accessibility preferences for the active render frame.
    #[must_use]
    pub const fn current(&self) -> ResolvedVisualPreferences {
        self.resolved
    }

    /// Reads the active resolved preferences from GPUI globals, falling back to defaults.
    #[must_use]
    pub fn resolved_in(cx: &App) -> ResolvedVisualPreferences {
        cx.try_global::<Self>()
            .map(Self::current)
            .unwrap_or_default()
    }

    /// Reads the thread-local mirror of the active GPUI thread's resolved preferences.
    ///
    /// Used only by legacy stateless builder helpers that do not accept `&App`;
    /// new controls resolve preferences directly from `cx` via [`Self::resolved_in`].
    #[must_use]
    pub fn thread_current() -> ResolvedVisualPreferences {
        ACTIVE_VISUAL_PREFERENCES.with(|slot| slot.get().1)
    }

    /// Updates user accessibility overrides and returns `true` when resolved output changes.
    pub fn set_preferences(&mut self, preferences: VisualAccessibilityPreferences) -> bool {
        self.preferences = preferences;
        self.recompute()
    }

    /// Re-reads system preferences through the injected provider and returns `true` on change.
    pub fn refresh_system(&mut self) -> bool {
        self.system = self.provider.read();
        self.recompute()
    }

    fn recompute(&mut self) -> bool {
        let resolved = self.preferences.resolve(self.system);
        if resolved == self.resolved {
            return false;
        }
        self.resolved = resolved;
        let instance_id = self.instance_id;
        ACTIVE_VISUAL_PREFERENCES.with(|slot| slot.set((Some(instance_id), resolved)));
        true
    }
}
