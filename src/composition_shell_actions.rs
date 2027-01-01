// @author kongweiguang

//! The self-drawn menu bar and command panel emit `shell:*` extended shell commands, as well as switching the appearance polarity.
//!
//! All current window commands triggered within the `App::update_window_erased` frame operate
//! directly on `&mut Window` + `WeakEntity<Workbench>`. Cross-window operations, system file
//! dialogs, or any branches that may invoke `cx.active_window()` are all handled through `cx.defer`
//! to avoid silent errors due to window borrowing conflicts.

use gmark_workbench::{NoticeLevel, Workbench};
use gpui::{App, BorrowAppContext as _, WeakEntity, Window, WindowAppearance};

use crate::i18n::I18nManager;
use crate::theme::{ThemeAppearance, ThemeManager};
use gmark_ui::theme::ThemePalette;

/// Dispatch the `shell:*` extended shell command sent from the menu bar and command panel.
pub(super) fn dispatch_custom_shell_action(
    command: &str,
    weak_wb: &WeakEntity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) {
    use crate::actions::{
        Copy, Cut, NewWindow, OpenCrashReports, OpenFile, OpenPrivacyPolicy, OpenRecentFile,
        OpenSafeSource, Paste, QuitApplication, SelectAll,
    };
    if let Some(path) = command.strip_prefix("shell:open_recent:") {
        let owned = path.to_owned();
        cx.defer(move |cx| {
            crate::app_menu::dispatch_menu_action(&OpenRecentFile { path: owned }, cx);
        });
        return;
    }
    match command {
        "shell:new_file" | "shell:new_tab" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                if let Err(error) = wb.open_new_untitled_tab(None, window, cx) {
                    eprintln!("failed to open new untitled tab: {error:#}");
                    let title = cx
                        .global::<I18nManager>()
                        .strings()
                        .open_failed_title
                        .clone();
                    wb.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
                }
            });
        }
        "shell:new_window" => {
            cx.defer(|cx| crate::app_menu::dispatch_menu_action(&NewWindow, cx));
        }
        "shell:open_file" => {
            cx.defer(|cx| crate::app_menu::dispatch_menu_action(&OpenFile, cx));
        }
        "shell:open_safe_source" => {
            cx.defer(|cx| crate::app_menu::dispatch_menu_action(&OpenSafeSource, cx));
        }
        "shell:open_folder" => {
            crate::app_menu::prompt_open_folder_in_window(window.window_handle().window_id(), cx);
        }
        "shell:close_tab" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                let pane_id = wb.focused_pane_id();
                if let Some(tab_id) = wb
                    .pane_tree()
                    .pane(pane_id)
                    .and_then(|leaf| leaf.active_tab_id())
                {
                    let _ = wb.request_close_tab(pane_id, tab_id, window, cx);
                }
            });
        }
        "shell:close_window" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                let _ = wb.request_close_window(window, cx);
            });
        }
        "shell:reopen_closed_tab" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                crate::app_menu::reopen_closed_tab_on_workbench(wb, window, cx)
            });
        }
        "shell:quit" => crate::app_menu::dispatch_menu_action(&QuitApplication, cx),
        "shell:cut" => dispatch_focused_edit(weak_wb, Box::new(Cut), window, cx),
        "shell:copy" => dispatch_focused_edit(weak_wb, Box::new(Copy), window, cx),
        "shell:paste" => dispatch_focused_edit(weak_wb, Box::new(Paste), window, cx),
        "shell:select_all" => dispatch_focused_edit(weak_wb, Box::new(SelectAll), window, cx),
        "shell:command_palette" => {
            let _ = super::DesktopComposition::open_command_palette_for_window(
                window.window_handle().window_id(),
                window,
                cx,
            );
        }
        "shell:close_pane" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                let pane_id = wb.focused_pane_id();
                let _ = wb.request_close_pane(pane_id, window, cx);
            });
        }
        "shell:theme_system" => apply_theme_appearance(ThemeAppearance::System, window, cx),
        "shell:theme_light" => apply_theme_appearance(ThemeAppearance::Light, window, cx),
        "shell:theme_dark" => apply_theme_appearance(ThemeAppearance::Dark, window, cx),
        "shell:open_crash_reports" => {
            cx.defer(|cx| crate::app_menu::dispatch_menu_action(&OpenCrashReports, cx));
        }
        "shell:open_privacy_policy" => {
            crate::app_menu::dispatch_menu_action(&OpenPrivacyPolicy, cx);
        }
        "shell:about" => {
            let _ = weak_wb.update(cx, |wb, cx| {
                crate::app_menu::show_about_dialog_on_workbench(wb, cx);
            });
        }
        _ => {}
    }
}

fn dispatch_focused_edit(
    weak_wb: &WeakEntity<Workbench>,
    action: Box<dyn gpui::Action>,
    window: &mut Window,
    cx: &mut App,
) {
    if window.focused(cx).is_none()
        && let Some(handle) = weak_wb
            .upgrade()
            .and_then(|wb| wb.read(cx).focused_item().map(|item| item.focus_handle(cx)))
    {
        window.focus(&handle, cx);
    }
    window.dispatch_action(action, cx);
}

/// On the given `ThemeManager`, switch the appearance based on the target brightness polarity.
/// Priority will be given to retaining the selected custom/built package theme family. Only when
/// the target package is missing, will a safe fallback to the built-in palette occur.
pub(super) fn apply_theme_appearance_to_manager(
    manager: &mut ThemeManager,
    appearance: ThemeAppearance,
    platform: WindowAppearance,
    fallback_custom_id: Option<&str>,
) -> (bool, ThemePalette, Option<String>) {
    let platform_changed = manager.update_system_appearance(platform);
    let active_custom = manager.custom_theme_id().map(str::to_owned).or_else(|| {
        fallback_custom_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    });

    if let Some(custom_id) = active_custom {
        let family_candidate = custom_id
            .strip_suffix("-light")
            .or_else(|| custom_id.strip_suffix("-dark"))
            .filter(|base| !base.is_empty())
            .unwrap_or(&custom_id);
        let applied = manager
            .set_theme_by_id(family_candidate, appearance)
            .or_else(|_| manager.set_theme_by_id(&custom_id, appearance));
        if let Ok(changed) = applied {
            return (
                platform_changed || changed,
                manager.selected_palette(),
                manager.custom_theme_id().map(str::to_owned),
            );
        }
    }

    let palette = manager.selected_palette();
    let changed = manager.set_theme_preference(appearance, palette, platform);
    (platform_changed || changed, palette, None)
}

/// The menu should update the running state `ThemeManager` in light/dark colors when the system
/// changes, and persist it to `AppPreferences`. The `custom_theme_id` should be fully retained to
/// prevent the user's selected theme family from being reset.
fn apply_theme_appearance(appearance: ThemeAppearance, window: &Window, cx: &mut App) {
    let fallback_custom = cx
        .try_global::<gmark_ui::extensions::PreferencesStore>()
        .map(|store| store.current().custom_theme_id.clone())
        .or_else(|| {
            crate::preferences::read_app_preferences()
                .ok()
                .map(|prefs| prefs.custom_theme_id)
        })
        .flatten();
    let (changed, palette, custom_theme_id) = cx.update_global::<ThemeManager, _>(|manager, _| {
        apply_theme_appearance_to_manager(
            manager,
            appearance,
            window.appearance(),
            fallback_custom.as_deref(),
        )
    });
    if cx
        .try_global::<gmark_ui::extensions::PreferencesStore>()
        .is_some()
    {
        let _ =
            gmark_ui::extensions::PreferencesStore::mutate_normalized_and_schedule(cx, |prefs| {
                prefs.theme_appearance = appearance;
                prefs.theme_palette = palette;
                prefs.custom_theme_id = custom_theme_id;
            });
    } else if let Ok(mut prefs) = crate::preferences::read_app_preferences() {
        prefs.theme_appearance = appearance;
        prefs.theme_palette = palette;
        prefs.custom_theme_id = custom_theme_id;
        if let Err(error) = crate::preferences::save_app_preferences(&prefs) {
            eprintln!("failed to persist menu theme appearance: {error:#}");
        }
    }
    if changed {
        crate::theme::sync_current_gpui_kit_theme(cx);
        crate::app_menu::install_menus(cx);
        cx.refresh_windows();
    }
}

#[cfg(test)]
#[path = "../tests/unit/composition_shell_actions.rs"]
mod tests;
