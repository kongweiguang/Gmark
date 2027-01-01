// @author kongweiguang

//! 声明式扩展、进程级偏好单写入源与插件策略的桌面组合根装配模块。
//!
//! 独立拆分以控制 `src/composition.rs` 规模，集中收口：
//! - `PreferencesStore`、`OpenPolicyGlobal`、`SnippetManager`、`ExportTemplateManager` 初始化；
//! - `EditingCommandHistory` 与 `MarkdownSnippetProvider` / `SourceSnippetProvider` 桥接；
//! - 五类扩展目录统一监听与后台扫描、代次防抖重载协调；
//! - 全窗口命令面板、菜单栏与 macOS 原生菜单策略同步；
//! - 设置页 `SettingsHostHooks` 的扩展包 CRUD 宿主回调及直达插件设置入口。

use std::collections::BTreeSet;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;

use anyhow::{Context as _, Result};
#[cfg(target_os = "macos")]
use gmark_application::DocumentPluginRegistry;
use gmark_application::OpenRouter;
use gmark_config::{
    AppDirs, AppPreferences, PackKey, PackKind, SnippetScope, atomic_write_pack_file,
};
use gmark_document::FormatId;
use gmark_plugin_markdown::blocks::{
    EditingCommandHistory, set_markdown_snippets_callback_with_generation,
};
use gmark_plugin_media::actions::OpenPluginSettingsCallback;
use gmark_plugin_sdk::OpenPolicyGlobal;
use gmark_plugin_settings::{
    DeletePackCallback, ExportPackCallback, ImportPackCallback, OpenPackDirCallback,
    ReloadPacksCallback, TogglePluginCallback,
};
use gmark_plugin_source::SourceSnippetProvider;
use gmark_ui::{
    extensions::{ExportTemplateManager, PreferencesStore, SnippetManager},
    i18n::I18nManager,
    theme::{ThemeManager, sync_current_gpui_kit_theme},
};
use gmark_workbench::chrome::{CommandPaletteView, PaletteAction, PaletteCommandDescriptor};
use gmark_workbench::{
    DocumentCommand, NoticeLevel, PluginContributionRegistry, PluginFactoryRegistry, Workbench,
};
use gpui::{App, BorrowAppContext as _, Entity, PathPromptOptions, SharedString, WeakEntity};

use crate::builtin_plugins::build_plugin_contributions;
use crate::preferences::extension_packs::{
    ExtensionWatchEvent, PackCrudAction, PackCrudOutcome, apply_reload_if_latest,
    ensure_and_open_pack_dir, format_pack_action_message_localized,
    format_pack_key_error_localized,
};
use crate::preferences::{apply_preferences_live, install_extension_pack_watcher};

/// 设置页扩展 CRUD 宿主回调束，供 `settings_tab.rs` 一次性注入 `SettingsHostHooks`。
pub(crate) struct ExtensionSettingsHooks {
    pub(crate) toggle_plugin: TogglePluginCallback,
    pub(crate) import_pack: ImportPackCallback,
    pub(crate) export_pack: ExportPackCallback,
    pub(crate) delete_pack: DeletePackCallback,
    pub(crate) open_pack_dir: OpenPackDirCallback,
    pub(crate) reload_all_packs: ReloadPacksCallback,
}

/// 启动阶段一次性初始化全部声明式扩展全局服务与偏好单写入源。
pub(crate) fn init_extension_globals(
    preferences: &AppPreferences,
    open_router: &Arc<OpenRouter>,
    cx: &mut App,
) {
    let dirs = AppDirs::from_system().ok();
    open_router.update_policy(
        preferences.plugins.disabled.clone(),
        preferences.default_view_modes.clone(),
    );
    cx.set_global(OpenPolicyGlobal::from_snapshot(
        open_router.policy_snapshot(),
    ));

    cx.set_global(PreferencesStore::new(preferences.clone(), dirs.clone()));

    let snippets_dir = dirs.as_ref().map(AppDirs::snippets_dir);
    let templates_dir = dirs.as_ref().map(AppDirs::export_templates_dir);
    cx.set_global(SnippetManager::with_dir(snippets_dir));
    cx.set_global(ExportTemplateManager::with_dir(templates_dir));

    // 将 Markdown Recent 历史收口至唯一 PreferencesStore，彻底消除并发读改写 config.toml。
    EditingCommandHistory::init_with_recent(preferences.recent_editing_commands.clone(), cx);
    EditingCommandHistory::set_persist_callback(
        Arc::new(|recent, cx| {
            if cx.try_global::<PreferencesStore>().is_some() {
                let _ = PreferencesStore::mutate_normalized_and_schedule(cx, |prefs| {
                    prefs.recent_editing_commands = recent;
                });
            }
        }),
        cx,
    );

    // 桥接 Markdown Live Slash（含代次缓存失效）与 Source/Typst 代码片段数据源至唯一 SnippetManager。
    set_markdown_snippets_callback_with_generation(
        Arc::new(|cx| {
            cx.try_global::<SnippetManager>()
                .map(|manager| manager.entries_for_scope(SnippetScope::Markdown, None))
                .unwrap_or_default()
        }),
        Arc::new(|cx| {
            cx.try_global::<SnippetManager>()
                .map(SnippetManager::reload_generation)
                .unwrap_or(0)
        }),
        cx,
    );
    sync_source_snippet_provider(cx);
}

/// 刷新 `SourceSnippetProvider` 运行期快照，使热重载后的片段立即对 Source/Typst 生效。
pub(crate) fn sync_source_snippet_provider(cx: &mut App) {
    let manager = cx
        .try_global::<SnippetManager>()
        .cloned()
        .unwrap_or_default();
    let lookup = manager.clone();
    let provider = SourceSnippetProvider::from_provider_with_lookup(
        Arc::new(move |scope, lang| manager.entries_for_scope(scope, lang)),
        Arc::new(move |qualified_id| lookup.get(qualified_id)),
    );
    cx.set_global(provider);
}

/// 安装五类扩展包目录统一监听，按事件影响集合精确重载对应 Manager 并同步全窗。
pub(crate) fn install_extension_watchers(cx: &mut App) {
    install_extension_pack_watcher(
        |event, cx| {
            let guard = cx
                .try_global::<crate::preferences::ExtensionPackWatchState>()
                .map(crate::preferences::ExtensionPackWatchState::reload_guard);
            if let Some(guard) = guard {
                let generation = guard.current();
                let _ = apply_reload_if_latest(&guard, generation, &event, |ev| {
                    reload_extensions_for_event(ev, cx)
                });
            } else {
                let _ = reload_extensions_for_event(&event, cx);
            }
        },
        cx,
    );
}

/// 延后至顶层 GPUI effect 边界再同步代码片段命令到全部已打开窗口的命令面板，
/// 避免在调用方仍持有焦点窗格实体写锁时触发 `PaneItemHandle` 双重借用 panic。
pub(crate) fn sync_snippets_to_all_windows(cx: &mut App) {
    cx.defer(|cx| {
        let snippet_cmds = build_palette_snippet_commands(cx);
        let palettes = crate::composition::DesktopComposition::all_command_palettes(cx);
        for palette_weak in palettes {
            if let Some(palette) = palette_weak.upgrade() {
                palette.update(cx, |view, cx| {
                    view.set_snippet_commands(snippet_cmds.clone(), cx);
                });
            }
        }
    });
}

/// 延后至顶层 GPUI effect 边界再刷新全部已打开窗口的命令面板列表，
/// 避免在 `SettingsView::mutate_preferences` 等写锁回调内重入读取当前焦点 `PaneItemHandle`。
pub(crate) fn refresh_all_command_palettes(cx: &mut App) {
    cx.defer(|cx| {
        let palettes = crate::composition::DesktopComposition::all_command_palettes(cx);
        for palette_weak in palettes {
            if let Some(palette) = palette_weak.upgrade() {
                palette.update(cx, |view, cx| {
                    view.set_disabled_plugins_provider(Arc::new(current_disabled_plugins));
                    view.refresh_from_focused_pane(cx);
                });
            }
        }
    });
}

/// 根据监听事件或手动「全部重载」请求刷新受影响的扩展包管理器并广播窗口更新。
pub(crate) fn reload_extensions_for_event(event: &ExtensionWatchEvent, cx: &mut App) -> bool {
    let Ok(dirs) = AppDirs::from_system() else {
        return false;
    };
    let mut changed = false;
    let mut menu_needs_refresh = false;

    if event.affects_theme_or_style() && cx.try_global::<ThemeManager>().is_some() {
        let theme_changed =
            cx.update_global::<ThemeManager, _>(|manager, _cx| manager.reload_user_packs());
        if theme_changed {
            sync_current_gpui_kit_theme(cx);
            changed = true;
        }
    }

    if event.affects_languages() && cx.try_global::<I18nManager>().is_some() {
        let lang_dir = dirs.languages_dir();
        let prev_gen = cx.global::<I18nManager>().reload_generation();
        let report = cx.update_global::<I18nManager, _>(|manager, _cx| {
            manager.reload_user_languages(&lang_dir)
        });
        let post_gen = cx.global::<I18nManager>().reload_generation();
        if report.content_changed {
            menu_needs_refresh = true;
            changed = true;
        } else if post_gen != prev_gen {
            changed = true;
        }
    }

    if event.affects_snippets() && cx.try_global::<SnippetManager>().is_some() {
        let snippets_dir = dirs.snippets_dir();
        let prev_gen = cx.global::<SnippetManager>().reload_generation();
        cx.update_global::<SnippetManager, _>(|manager, _cx| {
            let _ = manager.reload_from_dir(&snippets_dir);
        });
        if cx.global::<SnippetManager>().reload_generation() != prev_gen {
            sync_source_snippet_provider(cx);
            sync_snippets_to_all_windows(cx);
            changed = true;
        }
    }

    if event.affects_export_templates() && cx.try_global::<ExportTemplateManager>().is_some() {
        let templates_dir = dirs.export_templates_dir();
        let prev_gen = cx.global::<ExportTemplateManager>().reload_generation();
        cx.update_global::<ExportTemplateManager, _>(|manager, _cx| {
            let _ = manager.reload_from_dir(&templates_dir);
        });
        if cx.global::<ExportTemplateManager>().reload_generation() != prev_gen {
            changed = true;
        }
    }

    if reconcile_active_extension_selections(cx) {
        changed = true;
    }

    if menu_needs_refresh {
        cx.defer(|cx| {
            crate::app_menu::install_menus(cx);
        });
    }
    if changed {
        cx.refresh_windows();
    }
    changed
}

/// 当活动扩展包在外部重载或被删除后失配时，统一将权威 `PreferencesStore` 回退并应用至运行态。
fn reconcile_active_extension_selections(cx: &mut App) -> bool {
    if cx.try_global::<PreferencesStore>().is_none() {
        return false;
    }
    let current = cx.global::<PreferencesStore>().current().clone();
    let clear_theme = current.custom_theme_id.as_deref().is_some_and(|id| {
        cx.try_global::<ThemeManager>().is_some_and(|m| {
            m.available_themes().iter().all(|t| t.id != id) && m.current_theme_id() != id
        })
    });
    let reset_style = current.markdown_style_id != gmark_config::DEFAULT_MARKDOWN_STYLE_ID
        && cx.try_global::<ThemeManager>().is_some_and(|m| {
            m.available_markdown_styles()
                .iter()
                .all(|s| s.id != current.markdown_style_id)
        });
    let reset_language = cx.try_global::<I18nManager>().is_some_and(|m| {
        !m.available_languages()
            .iter()
            .any(|lang| lang.id == current.default_language_id)
    });
    let clear_template = current.export.template_id.as_deref().is_some_and(|id| {
        cx.try_global::<ExportTemplateManager>()
            .is_some_and(|m| m.resolve(Some(id)).is_none())
    });

    if !clear_theme && !reset_style && !reset_language && !clear_template {
        return false;
    }
    let active_theme_palette = cx
        .try_global::<ThemeManager>()
        .map(ThemeManager::selected_palette);
    let active_lang = cx
        .try_global::<I18nManager>()
        .map(|m| m.current_language_id().to_owned());

    let updated = PreferencesStore::mutate_normalized_and_schedule(cx, |prefs| {
        if clear_theme {
            prefs.custom_theme_id = None;
            if let Some(palette) = active_theme_palette {
                prefs.theme_palette = palette;
            }
        }
        if reset_style {
            prefs.markdown_style_id = gmark_config::DEFAULT_MARKDOWN_STYLE_ID.to_owned();
        }
        if reset_language {
            prefs.default_language_id =
                active_lang.unwrap_or_else(|| gmark_config::DEFAULT_LANGUAGE_ID.to_owned());
        }
        if clear_template {
            prefs.export.template_id = None;
        }
    });
    apply_preferences_live(&updated, cx);
    true
}

/// 立即重载全部五类声明式扩展包并返回是否有任意内容或诊断变更。
pub(crate) fn reload_all_extension_packs(cx: &mut App) -> bool {
    let mut kinds = BTreeSet::new();
    for kind in PackKind::all() {
        kinds.insert(kind);
    }
    reload_extensions_for_event(&ExtensionWatchEvent::new(kinds), cx)
}

/// 为新窗口的命令面板装配插件命令贡献、实时禁用策略查询与用户片段命令。
pub(crate) fn wire_palette_policy(
    command_palette: &Entity<CommandPaletteView>,
    factories: &PluginFactoryRegistry,
    cx: &mut App,
) {
    let contributions = build_plugin_contributions(factories).unwrap_or_else(|error| {
        eprintln!("failed to aggregate plugin command contributions: {error}");
        PluginContributionRegistry::new()
    });
    let contributions = Arc::new(contributions);
    let snippet_cmds = build_palette_snippet_commands(cx);
    command_palette.update(cx, |palette, cx| {
        palette.set_disabled_plugins_provider(Arc::new(current_disabled_plugins));
        palette.set_contribution_registry(contributions, cx);
        palette.set_snippet_commands(snippet_cmds, cx);
    });
}

/// 返回当前运行态禁用的可选插件集合（供命令面板与菜单栏实时读取）。
#[must_use]
pub(crate) fn current_disabled_plugins(cx: &App) -> BTreeSet<String> {
    cx.try_global::<OpenPolicyGlobal>()
        .map(OpenPolicyGlobal::disabled_plugins)
        .unwrap_or_default()
}

/// 将运行态偏好中的禁用插件与默认视图模式同步至 `OpenRouter` 与 `OpenPolicyGlobal`。
pub(crate) fn sync_policy_to_globals(preferences: &AppPreferences, cx: &mut App) {
    if let Some(composition) = cx.try_global::<crate::composition::DesktopComposition>() {
        let router = composition.open_router();
        router.update_policy(
            preferences.plugins.disabled.clone(),
            preferences.default_view_modes.clone(),
        );
        let snapshot = router.policy_snapshot();
        if cx.try_global::<OpenPolicyGlobal>().is_some() {
            cx.update_global::<OpenPolicyGlobal, _>(|policy, _cx| {
                policy.set_snapshot_if_changed(snapshot);
            });
        } else {
            cx.set_global(OpenPolicyGlobal::from_snapshot(snapshot));
        }
    }
}

/// 从 `SnippetManager` 为每条唯一片段生成带精确作用域与插件归属的命令面板描述符。
fn build_palette_snippet_commands(cx: &App) -> Vec<PaletteCommandDescriptor> {
    let Some(manager) = cx.try_global::<SnippetManager>() else {
        return Vec::new();
    };
    let mut commands = Vec::with_capacity(manager.all_entries().len());
    for entry in manager.all_entries() {
        let mut format_ids = Vec::new();
        let mut includes_typst = false;
        let mut includes_non_typst = false;
        for scope in &entry.spec.scopes {
            match scope {
                SnippetScope::Markdown => {
                    includes_non_typst = true;
                    push_unique_format(&mut format_ids, FormatId::MARKDOWN);
                }
                SnippetScope::Typst => {
                    includes_typst = true;
                    push_unique_format(&mut format_ids, FormatId::TYPST);
                }
                SnippetScope::Source => {
                    includes_non_typst = true;
                    for fmt in [
                        FormatId::PLAIN_TEXT,
                        FormatId::JSON,
                        FormatId::JSON_LINES,
                        FormatId::CSV,
                        FormatId::TSV,
                        FormatId::SVG,
                    ] {
                        push_unique_format(&mut format_ids, fmt);
                    }
                }
            }
        }
        let plugin_id = (includes_typst && !includes_non_typst)
            .then(|| SharedString::from(gmark_plugin_typst::TYPST_PLUGIN_ID));
        let mut keywords = entry.spec.aliases.join(" ");
        if !entry.spec.languages.is_empty() {
            if !keywords.is_empty() {
                keywords.push(' ');
            }
            keywords.push_str(&entry.spec.languages.join(" "));
        }
        commands.push(PaletteCommandDescriptor {
            id: SharedString::from(format!("snippet.{}", entry.qualified_id)),
            label: SharedString::from(entry.spec.title.clone()),
            description: SharedString::from(
                entry
                    .spec
                    .description
                    .clone()
                    .unwrap_or_else(|| entry.pack_name.clone()),
            ),
            keywords: SharedString::from(keywords),
            shortcut: None,
            icon: "icon/ui/code.svg",
            requirement: gmark_workbench::chrome::CommandCapabilityRequirement::Editable,
            action: PaletteAction::Document(DocumentCommand::Custom(format!(
                "source:insert_snippet:{}",
                entry.qualified_id
            ))),
            danger: false,
            plugin_id,
            format_ids,
        });
    }
    commands
}

fn push_unique_format(target: &mut Vec<FormatId>, fmt: FormatId) {
    if !target.contains(&fmt) {
        target.push(fmt);
    }
}

/// 判断给定格式在当前运行态策略下是否处于已启用状态（供 macOS 原生菜单同步使用）。
#[cfg(target_os = "macos")]
#[must_use]
pub(crate) fn is_format_plugin_enabled(format_id: &FormatId, cx: &App) -> bool {
    static REGISTRY: OnceLock<DocumentPluginRegistry> = OnceLock::new();
    let registry = REGISTRY.get_or_init(DocumentPluginRegistry::builtin_default);
    let normalized = if format_id.as_str().eq_ignore_ascii_case("jsonl") {
        FormatId::JSON_LINES
    } else {
        format_id.clone()
    };
    let disabled = current_disabled_plugins(cx);
    registry
        .plugin_for_format(&normalized)
        .is_none_or(|plugin| !disabled.contains(plugin.id.as_ref()))
}

/// 构造 `OpenFailureView` 「打开插件设置」按钮宿主回调，直达设置页并聚焦「插件与扩展」。
pub(crate) fn build_open_plugin_settings_hook(
    workbench: WeakEntity<Workbench>,
) -> OpenPluginSettingsCallback {
    Arc::new(
        move |plugin_id: &str, window: &mut gpui::Window, cx: &mut App| {
            let plugin_owned = plugin_id.to_owned();
            let wb = workbench.clone();
            window.defer(cx, move |window, cx| {
                let _ = wb.update(cx, |this, cx| {
                    if let Err(error) = crate::preferences::open_plugins_settings_tab_in_workbench(
                        this,
                        Some(plugin_owned),
                        window,
                        cx,
                    ) {
                        eprintln!("failed to open plugins settings tab: {error:#}");
                    }
                });
            });
        },
    )
}

/// 构造注入 `SettingsHostHooks` 的全部 6 个统一扩展管理回调。
pub(crate) fn build_extension_settings_hooks(
    weak_wb: WeakEntity<Workbench>,
) -> ExtensionSettingsHooks {
    let wb_import = weak_wb.clone();
    let wb_export = weak_wb.clone();
    let wb_delete = weak_wb;

    ExtensionSettingsHooks {
        toggle_plugin: Arc::new(|_plugin_id, _enabled, cx| {
            #[cfg(target_os = "macos")]
            crate::app_menu::schedule_native_menu_sync(cx);
            cx.refresh_windows();
            Ok(())
        }),
        import_pack: Arc::new(move |kind, _window, cx| {
            prompt_import_pack(wb_import.clone(), kind, cx);
            Ok(false)
        }),
        export_pack: Arc::new(move |key, _window, cx| {
            prompt_export_pack(wb_export.clone(), key, cx);
            Ok(false)
        }),
        delete_pack: Arc::new(move |key, cx| match delete_pack_impl(&key, cx) {
            Ok(deleted) => Ok(deleted),
            Err(error) => {
                let zh = is_zh_ui(cx);
                let msg = format_pack_key_error_localized(PackCrudAction::Delete, &key, &error, zh);
                let wb_err = wb_delete.clone();
                cx.defer(move |cx| {
                    let _ = wb_err.update(cx, |wb, cx| {
                        wb.show_notice(NoticeLevel::Error, msg, cx);
                    });
                });
                Err(error)
            }
        }),
        open_pack_dir: Arc::new(|kind, _cx| {
            let dirs = AppDirs::from_system()?;
            let _ = ensure_and_open_pack_dir(&dirs, kind)?;
            Ok(())
        }),
        reload_all_packs: Arc::new(|cx| Ok(reload_all_extension_packs(cx))),
    }
}

fn prompt_import_pack(weak_wb: WeakEntity<Workbench>, kind: PackKind, cx: &mut App) {
    let zh = is_zh_ui(cx);
    let prompt_label = if zh {
        format!(
            "导入{}",
            crate::preferences::extension_packs::pack_kind_label_localized(kind, true)
        )
    } else {
        format!(
            "Import {}",
            crate::preferences::extension_packs::pack_kind_label_localized(kind, false)
        )
    };
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(SharedString::from(prompt_label)),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = prompt.await
            && let Some(src) = paths.into_iter().next()
        {
            cx.update(move |cx| {
                let zh = is_zh_ui(cx);
                let result = (|| -> Result<String> {
                    let dirs = AppDirs::from_system()?;
                    let dir = dirs.ensure_pack_dir(kind)?;
                    let id = match kind {
                        PackKind::Theme => {
                            cx.update_global::<ThemeManager, _>(|m, _cx| {
                                m.import_theme_file(&src, &dir)
                            })?
                            .id
                        }
                        PackKind::MarkdownStyle => {
                            cx.update_global::<ThemeManager, _>(|m, _cx| {
                                m.import_style_file(&src, &dir)
                            })?
                            .id
                        }
                        PackKind::Language => {
                            let imported_id = cx.update_global::<I18nManager, _>(|m, _cx| {
                                m.import_language_config_with_dirs(&src, &dirs)
                            })?;
                            if cx.try_global::<PreferencesStore>().is_some() {
                                let lang_owned = imported_id.clone();
                                let prefs =
                                    PreferencesStore::mutate_normalized_and_schedule(cx, |p| {
                                        p.default_language_id = lang_owned;
                                    });
                                apply_preferences_live(&prefs, cx);
                            }
                            imported_id
                        }
                        PackKind::Snippet => {
                            let summary = cx.update_global::<SnippetManager, _>(|m, _cx| {
                                m.import_pack_file(&src, &dir)
                            })?;
                            sync_source_snippet_provider(cx);
                            sync_snippets_to_all_windows(cx);
                            summary.id
                        }
                        PackKind::ExportTemplate => {
                            cx.update_global::<ExportTemplateManager, _>(|m, _cx| {
                                m.import_pack_file(&src, &dir)
                            })?
                            .id
                        }
                    };
                    if matches!(kind, PackKind::Theme | PackKind::MarkdownStyle) {
                        sync_current_gpui_kit_theme(cx);
                    } else if kind == PackKind::Language {
                        cx.defer(|cx| {
                            crate::app_menu::install_menus(cx);
                        });
                    }
                    cx.refresh_windows();
                    Ok(format_pack_action_message_localized(
                        &PackCrudOutcome::imported(PackKey::new(kind, id), src),
                        zh,
                    ))
                })();
                match result {
                    Ok(msg) => {
                        let _ =
                            weak_wb.update(cx, |wb, cx| wb.show_notice(NoticeLevel::Info, msg, cx));
                    }
                    Err(error) => {
                        let _ = weak_wb.update(cx, |wb, cx| {
                            wb.show_notice(NoticeLevel::Error, error.to_string(), cx);
                        });
                    }
                }
            });
        }
    })
    .detach();
}

fn prompt_export_pack(weak_wb: WeakEntity<Workbench>, key: PackKey, cx: &mut App) {
    let Ok(dirs) = AppDirs::from_system() else {
        return;
    };
    let Ok(default_dir) = dirs.ensure_pack_dir(key.kind) else {
        return;
    };
    let suggested = format!("{}.json", key.id);
    let prompt = cx.prompt_for_new_path(&default_dir, Some(&suggested));
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(dest))) = prompt.await {
            cx.update(move |cx| {
                let zh = is_zh_ui(cx);
                let result = (|| -> Result<String> {
                    let content = match key.kind {
                        PackKind::Theme => cx
                            .global::<ThemeManager>()
                            .export_theme_json_by_id(&key.id)
                            .map_err(anyhow::Error::from)?,
                        PackKind::MarkdownStyle => cx
                            .global::<ThemeManager>()
                            .export_style_json_by_id(&key.id)
                            .map_err(anyhow::Error::from)?,
                        PackKind::Language => cx
                            .global::<I18nManager>()
                            .export_language_json(&key.id)
                            .map_err(anyhow::Error::from)?,
                        PackKind::Snippet => {
                            cx.global::<SnippetManager>().export_pack_json(&key.id)?
                        }
                        PackKind::ExportTemplate => cx
                            .global::<ExportTemplateManager>()
                            .export_pack_json(&key.id)?,
                    };
                    atomic_write_pack_file(&dest, content.as_bytes())
                        .with_context(|| format!("failed to write '{}'", dest.display()))?;
                    Ok(format_pack_action_message_localized(
                        &PackCrudOutcome::exported(key.clone(), dest),
                        zh,
                    ))
                })();
                match result {
                    Ok(msg) => {
                        let _ =
                            weak_wb.update(cx, |wb, cx| wb.show_notice(NoticeLevel::Info, msg, cx));
                    }
                    Err(error) => {
                        let _ = weak_wb.update(cx, |wb, cx| {
                            wb.show_notice(NoticeLevel::Error, error.to_string(), cx);
                        });
                    }
                }
            });
        }
    })
    .detach();
}

fn delete_pack_impl(key: &PackKey, cx: &mut App) -> Result<bool> {
    let dirs = AppDirs::from_system()?;
    let dir = key.kind.resolve_dir(&dirs);
    let deleted = match key.kind {
        PackKind::Theme => cx
            .update_global::<ThemeManager, _>(|m, _cx| m.delete_theme_pack(&key.id, &dir))
            .map_err(anyhow::Error::from)?,
        PackKind::MarkdownStyle => cx
            .update_global::<ThemeManager, _>(|m, _cx| m.delete_style_pack(&key.id, &dir))
            .map_err(anyhow::Error::from)?,
        PackKind::Language => {
            cx.update_global::<I18nManager, _>(|m, _cx| m.delete_language_pack(&key.id, &dir))?
        }
        PackKind::Snippet => {
            let removed =
                cx.update_global::<SnippetManager, _>(|m, _cx| m.delete_pack(&key.id, &dir))?;
            if removed {
                sync_source_snippet_provider(cx);
                sync_snippets_to_all_windows(cx);
            }
            removed
        }
        PackKind::ExportTemplate => {
            cx.update_global::<ExportTemplateManager, _>(|m, _cx| m.delete_pack(&key.id, &dir))?
        }
    };
    if deleted {
        let reconciled = reconcile_active_extension_selections(cx);
        if matches!(key.kind, PackKind::Theme | PackKind::MarkdownStyle) {
            sync_current_gpui_kit_theme(cx);
        } else if key.kind == PackKind::Language && !reconciled {
            cx.defer(|cx| {
                crate::app_menu::install_menus(cx);
            });
        }
        cx.refresh_windows();
    }
    Ok(deleted)
}

fn is_zh_ui(cx: &App) -> bool {
    cx.try_global::<I18nManager>()
        .is_some_and(|m| m.current_language_id().starts_with("zh"))
}

/// 在应用关闭或窗口退出前立即将 `PreferencesStore` 中的未落盘偏好刷入磁盘，并记录失败日志。
pub(crate) fn flush_preferences_store_now(cx: &mut App) {
    if cx.try_global::<PreferencesStore>().is_some()
        && let Err(error) = cx.update_global::<PreferencesStore, _>(|store, _cx| store.flush_now())
    {
        eprintln!("failed to flush preferences store: {error:#}");
    }
}
