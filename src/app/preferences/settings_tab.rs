// @author kongweiguang

//! The host of the Tab page (`SettingsView`) is equipped with a single-instance opening route.
//!
//! Combine `Ctrl+,`, the "Preferences" option in the application menu, and the "Open Settings"
//! command panel into `Workbench::open_or_focus_singleton_item("settings", ...)`. This will
//! completely replace the old separate pop-ups.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gmark_plugin_settings::{
    SETTINGS_SINGLETON_KEY, SettingsHostHooks, SettingsView, create_settings_pane_item,
};
use gmark_ui::theme::{ThemeAppearance, ThemePackAppearance};
use gmark_workbench::{NoticeLevel, Workbench};
use gpui::{
    App, BorrowAppContext as _, Context, PathPromptOptions, SharedString, WeakEntity, Window,
};

use crate::composition::DesktopComposition;
use crate::preferences::{apply_preferences_live, read_app_preferences, save_app_preferences};
use crate::theme::{ThemeManager, sync_current_gpui_kit_theme};
use crate::updater::UpdateCoordinator;
use gmark_config::AppDirs;
use gmark_updater::transport::CheckOrigin;

/// Open or focus the only "Settings" tab in the specified workbench window, and navigate to the "Plugins and Extensions" section.
pub(crate) fn open_plugins_settings_tab_in_workbench(
    wb: &mut Workbench,
    plugin_id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Result<()> {
    let weak_wb = cx.entity().downgrade();
    let hooks = build_settings_host_hooks(weak_wb, cx);
    let initial_preferences = cx
        .try_global::<gmark_ui::extensions::PreferencesStore>()
        .map(|store| store.current().clone())
        .unwrap_or_else(|| read_app_preferences().unwrap_or_default());
    let tab_ref = wb.open_or_focus_singleton_item(
        SETTINGS_SINGLETON_KEY,
        move |window, cx| {
            let (_view, item) = create_settings_pane_item(initial_preferences, hooks, window, cx)?;
            Ok(item)
        },
        window,
        cx,
    )?;
    let (pane_id, tab_id) = tab_ref;
    if let Some(entry) = wb.pane_tree().tab(pane_id, tab_id) {
        let cmd = match plugin_id {
            Some(id) if !id.is_empty() => format!("settings:focus_plugins:{id}"),
            _ => "settings:focus_plugins".to_owned(),
        };
        let _ =
            entry
                .item
                .dispatch_command(gmark_workbench::DocumentCommand::Custom(cmd), window, cx);
    }
    Ok(())
}

/// Open or focus the only "Settings" tab in the designated workbench window.
pub(crate) fn open_settings_tab_in_workbench(
    wb: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Result<()> {
    let weak_wb = cx.entity().downgrade();
    let hooks = build_settings_host_hooks(weak_wb, cx);
    let initial_preferences = cx
        .try_global::<gmark_ui::extensions::PreferencesStore>()
        .map(|store| store.current().clone())
        .unwrap_or_else(|| read_app_preferences().unwrap_or_default());
    wb.open_or_focus_singleton_item(
        SETTINGS_SINGLETON_KEY,
        move |window, cx| {
            let (_view, item) = create_settings_pane_item(initial_preferences, hooks, window, cx)?;
            Ok(item)
        },
        window,
        cx,
    )?;
    Ok(())
}

/// Open or focus the settings tab in the currently active workbench window (if there is no window, create a new blank workbench window first).
pub(crate) fn open_settings_tab(cx: &mut App) -> Result<()> {
    let target = cx
        .active_window()
        .and_then(|window| window.downcast::<Workbench>())
        .or_else(|| {
            cx.window_stack().and_then(|stack| {
                stack
                    .into_iter()
                    .find_map(|window| window.downcast::<Workbench>())
            })
        })
        .or_else(|| {
            cx.windows()
                .into_iter()
                .rev()
                .find_map(|window| window.downcast::<Workbench>())
        });

    if let Some(window) = target {
        match window.update(cx, |wb, window, cx| {
            window.activate_window();
            open_settings_tab_in_workbench(wb, window, cx)
        }) {
            Ok(result) => return result,
            Err(_) => {
                // When `Ctrl+,` bubbles from the window focus tree to the global level, the current
                // window is still in the state of borrowing resources. After being delayed by
                // `cx.defer`, it will be opened on the original workbench or the focus will be set
                // to a single instance, and the tab related to that instance will be displayed
                // immediately after the stack is popped.
                cx.defer(move |cx| {
                    let _ = window.update(cx, |wb, window, cx| {
                        window.activate_window();
                        if let Err(error) = open_settings_tab_in_workbench(wb, window, cx) {
                            eprintln!("failed to open settings tab: {error}");
                        }
                    });
                });
                return Ok(());
            }
        }
    }

    let handle = crate::app_menu::open_editor_window(cx, String::new(), None)?;
    handle
        .update(cx, |wb, window, cx| {
            window.activate_window();
            open_settings_tab_in_workbench(wb, window, cx)
        })
        .context("failed to open settings tab in new workbench window")??;
    Ok(())
}

/// To construct a complete set of host callbacks for page view settings (effective immediately, atomic persistence to disk, theme/style import/export, and plugin directories).
pub(crate) fn build_settings_host_hooks(
    weak_wb: WeakEntity<Workbench>,
    cx: &App,
) -> SettingsHostHooks {
    let themes_dir = AppDirs::from_system().ok().map(|dirs| dirs.themes_dir());
    let plugins = cx
        .try_global::<DesktopComposition>()
        .map(|comp| crate::builtin_plugins::builtin_settings_plugins(comp.plugins()))
        .unwrap_or_else(|| {
            crate::builtin_plugins::builtin_settings_plugins(
                &crate::builtin_plugins::builtin_plugin_registry(),
            )
        });

    let wb_import_theme = weak_wb.clone();
    let wb_export_theme = weak_wb.clone();
    let wb_import_style = weak_wb.clone();
    let wb_export_style = weak_wb.clone();
    let ext_hooks =
        crate::composition::extensions_wiring::build_extension_settings_hooks(weak_wb.clone());

    SettingsHostHooks {
        apply_preferences: Arc::new(apply_preferences_live),
        persist_preferences: Arc::new(|prefs| save_app_preferences(&prefs)),
        themes_dir,
        import_theme: Some(Arc::new(move |weak_view, _window, cx| {
            prompt_import_theme(wb_import_theme.clone(), weak_view, cx);
        })),
        export_theme: Some(Arc::new(move |_window, cx| {
            prompt_export_theme(wb_export_theme.clone(), cx);
        })),
        open_themes_dir: Some(Arc::new(|_window, _cx| {
            let dirs = AppDirs::from_system()?;
            let dir = dirs.themes_dir();
            dirs.ensure_config_parent(&dir.join(".gmark-themes-root"))?;
            open_folder_in_explorer(&dir)
        })),
        reload_packs: Some(Arc::new(|cx| {
            if cx.try_global::<ThemeManager>().is_none() {
                return Ok(false);
            }
            let changed =
                cx.update_global::<ThemeManager, _>(|manager, _cx| manager.reload_user_packs());
            sync_current_gpui_kit_theme(cx);
            cx.refresh_windows();
            Ok(changed)
        })),
        import_style: Some(Arc::new(move |weak_view, _window, cx| {
            prompt_import_style(wb_import_style.clone(), weak_view, cx);
        })),
        export_style: Some(Arc::new(move |_window, cx| {
            prompt_export_style(wb_export_style.clone(), cx);
        })),
        open_styles_dir: Some(Arc::new(|_window, _cx| {
            let dirs = AppDirs::from_system()?;
            let dir = dirs.styles_dir();
            dirs.ensure_config_parent(&dir.join(".gmark-styles-root"))?;
            open_folder_in_explorer(&dir)
        })),
        import_language: Some(Arc::new(|weak_view, _window, cx| {
            crate::app_menu::prompt_and_import_language_config_public(Some(weak_view), cx);
        })),
        toggle_plugin: Some(ext_hooks.toggle_plugin),
        import_pack: Some(ext_hooks.import_pack),
        export_pack: Some(ext_hooks.export_pack),
        delete_pack: Some(ext_hooks.delete_pack),
        open_pack_dir: Some(ext_hooks.open_pack_dir),
        reload_all_packs: Some(ext_hooks.reload_all_packs),
        check_updates: Some(Arc::new(|_window, cx| {
            if cx.try_global::<UpdateCoordinator>().is_some() {
                UpdateCoordinator::check(CheckOrigin::Manual, cx);
            }
        })),
        open_crash_reports: Some(Arc::new(|_window, _cx| {
            crate::crash_report::open_reports_directory()
        })),
        app_version: SharedString::from(env!("CARGO_PKG_VERSION")),
        plugins,
        event_sink: Some(Arc::new(move |event, window, cx| {
            Workbench::enqueue_item_event(weak_wb.clone(), event, window, cx);
        })),
        ..SettingsHostHooks::default()
    }
}

fn prompt_import_theme(
    weak_wb: WeakEntity<Workbench>,
    weak_view: WeakEntity<SettingsView>,
    cx: &mut App,
) {
    let zh = is_zh_ui(cx);
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(SharedString::from(if zh {
            "导入主题包（.json / .toml）"
        } else {
            "Import Theme Pack (.json / .toml)"
        })),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = prompt.await
            && let Some(src) = paths.into_iter().next()
        {
            cx.update(move |cx| {
                let result = AppDirs::from_system().and_then(|dirs| {
                    let themes_dir = dirs.themes_dir();
                    dirs.ensure_config_parent(&themes_dir.join(".gmark-themes-root"))?;
                    // It prefers to import from already opened SettingsView. This ensures that
                    // memory preferences, palette cache, polarity, and debounce are updated
                    // uniformly. This prevents silent rollback of the recently imported theme when
                    // other settings are modified later.
                    if let Some(view) = weak_view.upgrade() {
                        let summary = view.update(cx, |settings, cx| {
                            settings.import_theme_from_path(&src, &themes_dir, cx)
                        })?;
                        return Ok(summary.name);
                    }
                    let summary = cx.update_global::<ThemeManager, _>(|manager, _cx| {
                        manager.import_theme_file(&src, &themes_dir)
                    })?;
                    let appearance = match summary.appearance {
                        ThemePackAppearance::Light => ThemeAppearance::Light,
                        ThemePackAppearance::Dark => ThemeAppearance::Dark,
                    };
                    if cx
                        .try_global::<gmark_ui::extensions::PreferencesStore>()
                        .is_some()
                    {
                        let id = summary.id.clone();
                        let prefs =
                            gmark_ui::extensions::PreferencesStore::mutate_normalized_and_schedule(
                                cx,
                                |p| {
                                    p.custom_theme_id = Some(id);
                                    p.theme_appearance = appearance;
                                },
                            );
                        apply_preferences_live(&prefs, cx);
                    } else {
                        let mut prefs = read_app_preferences().unwrap_or_default();
                        prefs.custom_theme_id = Some(summary.id.clone());
                        prefs.theme_appearance = appearance;
                        apply_preferences_live(&prefs, cx);
                        save_app_preferences(&prefs)?;
                    }
                    Ok(summary.name)
                });
                notify_workbench(
                    &weak_wb,
                    result,
                    if is_zh_ui(cx) {
                        "已导入主题"
                    } else {
                        "Imported theme"
                    },
                    cx,
                );
            });
        }
    })
    .detach();
}

fn prompt_export_theme(weak_wb: WeakEntity<Workbench>, cx: &mut App) {
    let Ok(default_dir) =
        AppDirs::from_system().and_then(|dirs| dirs.ensure_pack_dir(gmark_config::PackKind::Theme))
    else {
        return;
    };
    let suggested = cx
        .try_global::<ThemeManager>()
        .map(|m| format!("{}.json", m.current_theme_id()))
        .unwrap_or_else(|| "gmark-theme.json".to_owned());
    let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(dest))) = prompt.await {
            cx.update(move |cx| {
                let result = cx
                    .global::<ThemeManager>()
                    .export_active_theme_json()
                    .map_err(anyhow::Error::from)
                    .and_then(|json| {
                        gmark_config::atomic_write_pack_file(&dest, json.as_bytes())
                            .with_context(|| format!("failed to write '{}'", dest.display()))?;
                        Ok(dest.display().to_string())
                    });
                notify_workbench(
                    &weak_wb,
                    result,
                    if is_zh_ui(cx) {
                        "已导出主题"
                    } else {
                        "Exported theme"
                    },
                    cx,
                );
            });
        }
    })
    .detach();
}

fn prompt_import_style(
    weak_wb: WeakEntity<Workbench>,
    weak_view: WeakEntity<SettingsView>,
    cx: &mut App,
) {
    let zh = is_zh_ui(cx);
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(SharedString::from(if zh {
            "导入 Markdown 样式（.json / .toml）"
        } else {
            "Import Markdown Style (.json / .toml)"
        })),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = prompt.await
            && let Some(src) = paths.into_iter().next()
        {
            cx.update(move |cx| {
                let result = AppDirs::from_system().and_then(|dirs| {
                    let styles_dir = dirs.styles_dir();
                    dirs.ensure_config_parent(&styles_dir.join(".gmark-styles-root"))?;
                    // Persist to disk the opened SettingsView first, to avoid missing snapshots due to debounce and automatic persist to disk.
                    if let Some(view) = weak_view.upgrade() {
                        let summary = view.update(cx, |settings, cx| {
                            settings.import_style_from_path(&src, &styles_dir, cx)
                        })?;
                        return Ok(summary.name);
                    }
                    let summary = cx.update_global::<ThemeManager, _>(|manager, _cx| {
                        manager.import_style_file(&src, &styles_dir)
                    })?;
                    if cx
                        .try_global::<gmark_ui::extensions::PreferencesStore>()
                        .is_some()
                    {
                        let id = summary.id.clone();
                        let prefs =
                            gmark_ui::extensions::PreferencesStore::mutate_normalized_and_schedule(
                                cx,
                                |p| {
                                    p.markdown_style_id = id;
                                },
                            );
                        apply_preferences_live(&prefs, cx);
                    } else {
                        let mut prefs = read_app_preferences().unwrap_or_default();
                        prefs.markdown_style_id = summary.id.clone();
                        apply_preferences_live(&prefs, cx);
                        save_app_preferences(&prefs)?;
                    }
                    Ok(summary.name)
                });
                notify_workbench(
                    &weak_wb,
                    result,
                    if is_zh_ui(cx) {
                        "已导入样式"
                    } else {
                        "Imported style"
                    },
                    cx,
                );
            });
        }
    })
    .detach();
}

fn prompt_export_style(weak_wb: WeakEntity<Workbench>, cx: &mut App) {
    let Ok(default_dir) = AppDirs::from_system()
        .and_then(|dirs| dirs.ensure_pack_dir(gmark_config::PackKind::MarkdownStyle))
    else {
        return;
    };
    let suggested = cx
        .try_global::<ThemeManager>()
        .map(|m| format!("{}-style.json", m.current_markdown_style_id()))
        .unwrap_or_else(|| "gmark-style.json".to_owned());
    let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(dest))) = prompt.await {
            cx.update(move |cx| {
                let result = cx
                    .global::<ThemeManager>()
                    .export_active_style_json()
                    .map_err(anyhow::Error::from)
                    .and_then(|json| {
                        gmark_config::atomic_write_pack_file(&dest, json.as_bytes())
                            .with_context(|| format!("failed to write '{}'", dest.display()))?;
                        Ok(dest.display().to_string())
                    });
                notify_workbench(
                    &weak_wb,
                    result,
                    if is_zh_ui(cx) {
                        "已导出样式"
                    } else {
                        "Exported style"
                    },
                    cx,
                );
            });
        }
    })
    .detach();
}

fn is_zh_ui(cx: &App) -> bool {
    cx.try_global::<gmark_ui::i18n::I18nManager>()
        .is_some_and(|m| m.current_language_id().starts_with("zh"))
}

fn notify_workbench(
    weak_wb: &WeakEntity<Workbench>,
    result: Result<String>,
    ok_prefix: &str,
    cx: &mut App,
) {
    let (level, msg) = match result {
        Ok(detail) => (NoticeLevel::Info, format!("{ok_prefix}: {detail}")),
        Err(error) => (NoticeLevel::Error, error.to_string()),
    };
    let _ = weak_wb.update(cx, |wb, cx| {
        wb.show_notice(level, msg, cx);
    });
}

fn open_folder_in_explorer(dir: &Path) -> Result<()> {
    if let Ok(dirs) = AppDirs::from_system()
        && dir.starts_with(dirs.config_root())
    {
        dirs.ensure_config_parent(&dir.join(".gmark-dir-check"))?;
    } else {
        fs::create_dir_all(dir)
            .with_context(|| format!("failed to create directory '{}'", dir.display()))?;
    }
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut cmd = std::process::Command::new("explorer");
        cmd.arg(dir);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(dir);
        cmd
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(dir);
        cmd
    };
    command
        .spawn()
        .with_context(|| format!("failed to open directory '{}'", dir.display()))?;
    Ok(())
}
