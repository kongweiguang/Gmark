// @author kongweiguang

//! 设置页状态机、即时生效调度与 `edit_generation` CAS 防抖单飞自动落盘。
//!
//! 借鉴 Kerminal 自动保存设计：
//! - 任意控件变更后立即同步应用至运行态（主题/样式/语言/编辑器设置/无障碍），实现分屏实时预览；
//! - 同步递增 `edit_generation` 并重置 250ms 防抖计时器；
//! - 单飞写盘闭环保证同时最多存在一个后台磁盘写任务，返回后比对 `edit_generation`，
//!   若落盘期间又产生新编辑则自动追写最新快照，杜绝乱序覆盖。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gmark_application::settings::{
    MAX_EDITOR_FONT_SIZE, MIN_EDITOR_FONT_SIZE, normalize_editor_content_width,
    normalize_editor_font_family, normalize_editor_line_height_percent,
};
use gmark_config::{AppPreferences, NewFileFormatPreference};
use gmark_plugin_sdk::{NoticeLevel, PaneItemId};
use gmark_ui::{
    actions::ShortcutPlatform,
    text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions},
    theme::{ThemeFamily, ThemeManager, ThemePackRegistry, ThemeSummary},
};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable, Pixels, ScrollHandle,
    SharedString, Size, Subscription, Task, Window,
};

use crate::autosave::AutosaveCoordinator;
use crate::hooks::SettingsHostHooks;
use crate::i18n::SettingsI18n;
use crate::model::{SettingsSection, collect_matching_sections};
use crate::pack_ops::{ThemeCatalogSignature, capture_theme_catalog_signature};

/// 默认防抖自动落盘延迟（250ms），兼顾快速连点合并与及时持久化。
pub const DEFAULT_AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(250);

/// 每个触发器在布局时记录自身边界和最宽选项，供浮层定位。
type SelectMeasurements = BTreeMap<String, (Bounds<Pixels>, Pixels)>;

/// 工作台标签页内设置主视图实体。
pub struct SettingsView {
    item_id: PaneItemId,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) preferences: AppPreferences,
    pub(crate) hooks: SettingsHostHooks,
    pub(crate) active_section: SettingsSection,
    pub(crate) open_select_id: Option<SharedString>,
    pub(crate) select_bounds: Rc<RefCell<SelectMeasurements>>,
    pub(crate) select_focus: RefCell<BTreeMap<String, FocusHandle>>,
    pub(crate) select_cursor: usize,
    pub(crate) select_scroll: ScrollHandle,
    pub(crate) select_viewport: Size<Pixels>,
    pub(crate) shortcut_platform: ShortcutPlatform,
    pub(crate) search_input: Entity<TextInput>,
    pub(crate) search_query: String,
    pub(crate) font_family_input: Entity<TextInput>,
    pub(crate) max_resident_input: Entity<TextInput>,
    pub(crate) swatch_registry: ThemePackRegistry,
    pub(crate) last_theme_catalog_signature: ThemeCatalogSignature,
    pub(crate) swatch_disk_sync_count: usize,
    pub(crate) diagnostics_expanded: bool,
    pub(crate) confirm_reset_pending: bool,
    pub(crate) status_notice: Option<(NoticeLevel, SharedString)>,
    pub(crate) save_error: Option<SharedString>,
    autosave: Arc<AutosaveCoordinator>,
    save_in_flight: bool,
    autosave_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    /// 以初始偏好快照和宿主钩子构建单实例设置页视图。
    pub fn new(
        initial_preferences: AppPreferences,
        hooks: SettingsHostHooks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let i18n = SettingsI18n::current(cx);
        let search_placeholder: SharedString = i18n.text("search_placeholder").into();
        let font_placeholder: SharedString = i18n.text("placeholder_font_family").into();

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
                    ..TextInputOptions::default()
                },
            );
            input.set_text(initial_font, cx);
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

        let mut swatch_registry = ThemePackRegistry::with_builtins();
        swatch_registry.reload_from_dir(hooks.themes_dir.as_deref());

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this: &mut Self, _input, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Changed(next) => {
                    this.apply_search_query(next.as_ref(), cx);
                }
                TextInputEvent::Cancelled => {
                    this.clear_search(cx);
                }
                TextInputEvent::HostAction(TextInputHostAction::Tab) => window.focus_next(cx),
                TextInputEvent::HostAction(TextInputHostAction::BackTab) => window.focus_prev(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &font_family_input,
            |this: &mut Self, _input, event: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(next) = event {
                    let normalized = normalize_editor_font_family(next.as_ref());
                    if this.preferences.editor_font_family != normalized {
                        this.mutate_preferences(
                            |prefs| {
                                prefs.editor_font_family = normalized;
                            },
                            cx,
                        );
                    }
                }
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

        let last_theme_catalog_signature = capture_theme_catalog_signature(cx);
        subscriptions.push(cx.observe_global::<ThemeManager>(|this: &mut Self, cx| {
            if let Some(manager) = cx.try_global::<ThemeManager>() {
                this.preferences.theme_appearance = manager.selected_appearance();
                this.preferences.theme_palette = manager.selected_palette();
                this.preferences.custom_theme_id = manager.custom_theme_id().map(str::to_owned);
            }
            let next_signature = capture_theme_catalog_signature(cx);
            if next_signature != this.last_theme_catalog_signature {
                this.last_theme_catalog_signature = next_signature;
                this.sync_swatch_registry_from_disk();
            }
            cx.notify();
        }));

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
            select_cursor: 0,
            select_scroll: ScrollHandle::new(),
            select_viewport: gpui::size(gpui::px(0.0), gpui::px(0.0)),
            shortcut_platform: ShortcutPlatform::current(),
            search_input,
            search_query: String::new(),
            font_family_input,
            max_resident_input,
            swatch_registry,
            last_theme_catalog_signature,
            swatch_disk_sync_count: 0,
            diagnostics_expanded: false,
            confirm_reset_pending: false,
            status_notice: None,
            save_error: None,
            autosave,
            save_in_flight: false,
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
    /// 返回自视图创建以来触发磁盘主题色板同步的次数（供性能回归测试验证非主题变更零扫盘）。
    #[must_use]
    pub const fn swatch_disk_sync_count(&self) -> usize {
        self.swatch_disk_sync_count
    }

    /// 切换左侧激活分区并取消未确认的重置提示。
    pub fn select_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.open_select_id = None;
        self.active_section = section;
        self.confirm_reset_pending = false;
        cx.notify();
    }

    /// 返回当前快捷键速查表预览的目标平台（默认为本机平台）。
    #[must_use]
    pub const fn shortcut_platform(&self) -> ShortcutPlatform {
        self.shortcut_platform
    }

    /// 切换快捷键速查表的目标平台展示并即时刷新界面与搜索匹配。
    pub fn set_shortcut_platform(&mut self, platform: ShortcutPlatform, cx: &mut Context<Self>) {
        if self.shortcut_platform != platform {
            self.shortcut_platform = platform;
            cx.notify();
        }
    }

    /// 聚焦顶部实时搜索输入框（响应 `Ctrl+F` 或外部快捷定位）。
    pub fn focus_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search_input.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// 以编程方式设置搜索关键词（同时同步输入框内容与分区命中状态）。
    pub fn set_search_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let query = query.into();
        self.search_input.update(cx, |input, cx| {
            input.set_text(query.clone(), cx);
        });
        self.apply_search_query(&query, cx);
    }

    /// 清空搜索框并回到常规分区展示。
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        if self.search_query.is_empty() {
            return;
        }
        self.open_select_id = None;
        self.search_query.clear();
        self.search_input.update(cx, |input, cx| {
            input.set_text("", cx);
        });
        cx.notify();
    }

    fn apply_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.open_select_id = None;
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

    /// 计算当前搜索词在全部 9 个分区中的命中数量映射。
    #[must_use]
    pub fn matching_sections(&self, cx: &App) -> BTreeMap<SettingsSection, usize> {
        let themes = self.available_themes(cx);
        let i18n = SettingsI18n::current(cx);
        collect_matching_sections(
            &self.search_query,
            &themes,
            &self.hooks.plugins,
            &self.preferences.keybindings,
            self.shortcut_platform,
            &i18n,
        )
    }

    /// 获取当前所有可用主题（内置 + 用户目录）。
    #[must_use]
    pub fn available_themes(&self, cx: &App) -> Vec<ThemeSummary> {
        cx.try_global::<ThemeManager>()
            .map(ThemeManager::available_themes)
            .unwrap_or_else(|| self.swatch_registry.summaries())
    }

    /// 获取按调色板家族合并后的可用主题列表（5 原生族 → 内置包族 → 用户族）。
    #[must_use]
    pub fn available_theme_families(&self, cx: &App) -> Vec<ThemeFamily> {
        cx.try_global::<ThemeManager>()
            .map(ThemeManager::available_theme_families)
            .unwrap_or_else(|| self.swatch_registry.families())
    }

    /// 唯一偏好变更入口：立即同步运行态，递增 `edit_generation`，启动防抖单飞 CAS 自动落盘。
    pub fn mutate_preferences(
        &mut self,
        mutate: impl FnOnce(&mut AppPreferences),
        cx: &mut Context<Self>,
    ) {
        mutate(&mut self.preferences);
        self.preferences.editor_font_size = self
            .preferences
            .editor_font_size
            .clamp(MIN_EDITOR_FONT_SIZE, MAX_EDITOR_FONT_SIZE);
        self.preferences.editor_line_height_percent =
            normalize_editor_line_height_percent(self.preferences.editor_line_height_percent);
        self.preferences.editor_content_width =
            normalize_editor_content_width(self.preferences.editor_content_width);
        self.preferences.default_view_modes = self.preferences.default_view_modes.normalized();
        self.confirm_reset_pending = false;
        self.save_error = None;

        (self.hooks.apply_preferences)(&self.preferences, cx);

        self.autosave.record_edit(self.preferences.clone());
        self.schedule_autosave(self.hooks.autosave_debounce, cx);
        cx.notify();
    }

    /// 更新新建未命名标签页的默认文档格式（即时生效并触发防抖落盘）。
    pub fn set_default_new_file_format(
        &mut self,
        format: NewFileFormatPreference,
        cx: &mut Context<Self>,
    ) {
        self.mutate_preferences(|prefs| prefs.default_new_file_format = format, cx);
    }

    /// 按开放格式标识更新该格式的默认打开视图模式（自动归一化、即时生效并触发防抖落盘）。
    ///
    /// SVG 与 Typst 仅支持 `preview` / `source` / `split`，传入非法值（含 `live`）将经
    /// `FormatDefaultModes::normalized()` 自动安全回退至对应格式默认值（SVG 为 `preview`，Typst 为 `split`）。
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

    /// 立即跳过防抖等待并触发一次单飞落盘（如响应 `Ctrl+S` 或测试显式刷新）。
    pub fn flush_pending_save_now(&mut self, cx: &mut Context<Self>) {
        self.autosave.clear_failed_marker();
        if self.autosave.saved_generation() == self.autosave.edit_generation() {
            return;
        }
        self.schedule_autosave(Duration::ZERO, cx);
    }

    /// 在关闭或卸载设置页前同步串行刷盘，确保未到期防抖或写盘在途期间的最新编辑永不丢失。
    pub fn flush_pending_save_on_close(&self) {
        self.autosave.flush_on_close();
    }

    fn schedule_autosave(&mut self, delay: Duration, cx: &mut Context<Self>) {
        // 单飞保护：若已有后台写盘任务在飞，不重复拉起第二个任务；
        // 共享协调器内部循环会在当前写盘完成后自动追写最新快照。
        if self.save_in_flight {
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
                            false
                        } else {
                            view.save_in_flight = true;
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
                                cx.notify();
                                false
                            }
                        }
                        Err(error) => {
                            view.save_in_flight = false;
                            view.save_error = Some(SharedString::from(error));
                            cx.notify();
                            false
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
        // 取消防抖异步任务句柄避免回调悬挂，并经共享串行写锁将未落盘最新快照安全刷盘。
        self.autosave_task.take();
        self.autosave.flush_on_close();
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
