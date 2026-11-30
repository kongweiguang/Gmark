// @author kongweiguang

//! Thin root-package facade forwarding visual preferences state to `gmark_ui::visual_preferences`
//! and bridging OS accessibility probes from `crate::platform::visual_preferences`.

use std::sync::Arc;

use gmark_config::{SystemVisualPreferences, VisualAccessibilityPreferences};
use gpui::App;

pub(crate) use gmark_ui::visual_preferences::{
    DefaultSystemVisualPreferencesProvider, SystemVisualPreferencesProvider,
    VisualPreferencesManager,
};

/// Platform-backed provider reading Windows/macOS/Linux system visual accessibility settings.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PlatformSystemVisualPreferencesProvider;

impl SystemVisualPreferencesProvider for PlatformSystemVisualPreferencesProvider {
    fn read(&self) -> SystemVisualPreferences {
        crate::platform::visual_preferences::read_system_visual_preferences()
    }
}

/// Initializes [`VisualPreferencesManager`] with the host OS accessibility provider.
///
/// 生产应用启动期必须走该入口注入平台回调，确保 `init` 与后续 `refresh_system()` 真实读取系统设置，
/// 同时保持 `crates/gmark-ui` 对平台层零反向依赖。
pub(crate) fn init_platform(cx: &mut App, preferences: VisualAccessibilityPreferences) {
    VisualPreferencesManager::init_with_provider(
        cx,
        preferences,
        Arc::new(PlatformSystemVisualPreferencesProvider),
    );
}
