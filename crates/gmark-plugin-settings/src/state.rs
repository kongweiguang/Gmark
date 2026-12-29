// @author kongweiguang

//! 设置页状态机、即时生效调度与 `edit_generation` CAS 防抖单飞自动落盘。
//!
//! - 任意控件变更后立即同步应用至运行态（主题/样式/语言/编辑器设置/无障碍），实现分屏实时预览；
//! - 当全局 `PreferencesStore` 已挂载时，统一委托该权威协调器执行防抖单飞 CAS 落盘；
//! - 独立无头测试未挂载 `PreferencesStore` 时，平滑回退至内置 `AutosaveCoordinator`。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gmark_application::settings::{
    EditorFontStack, MAX_EDITOR_FONT_FAMILY_CHARS, MAX_EDITOR_FONT_SIZE, MIN_EDITOR_FONT_SIZE,
    normalize_editor_content_width, normalize_editor_font_family,
    normalize_editor_line_height_percent,
};
use gmark_config::{AppPreferences, NewFileFormatPreference, PackKey, PackKind};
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
    App, AppContext as _, BorrowAppContext as _, Bounds, Context, Entity, FocusHandle, Focusable,
    Pixels, ScrollHandle, ScrollStrategy, SharedString, Size, Subscription, Task,
    UniformListScrollHandle, Window, prelude::*, px, svg,
};

use crate::autosave::AutosaveCoordinator;
use crate::hooks::SettingsHostHooks;
use crate::i18n::SettingsI18n;
use crate::model::{SettingsSection, collect_matching_sections};

/// 默认防抖自动落盘延迟（250ms），兼顾快速连点合并与及时持久化。
pub const DEFAULT_AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(250);

/// 归一化系统已安装字体列表：剔除 Windows 竖排别名（`@` 前缀）、按 ASCII 大小写无关去重
/// （保留首次出现的大小写写法）并按小写字母序稳定排列，避免选择器出现重复与噪音条目。
pub(crate) fn normalize_installed_font_names(names: Vec<String>) -> Vec<SharedString> {
    let mut seen = HashSet::with_capacity(names.len());
    let mut normalized = Vec::with_capacity(names.len());
    for name in names {
        if name.starts_with('@') {
            continue;
        }
        if seen.insert(name.to_ascii_lowercase()) {
            normalized.push(name);
        }
    }
    normalized.sort_by_cached_key(|name| name.to_lowercase());
    normalized.into_iter().map(SharedString::from).collect()
}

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
    pub(crate) font_picker_open: bool,
    pub(crate) font_picker_search_input: Entity<TextInput>,
    pub(crate) font_picker_query: String,
    pub(crate) font_picker_scroll_handle: UniformListScrollHandle,
    pub(crate) installed_fonts_cache: Option<Vec<SharedString>>,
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
            font_picker_open: false,
            font_picker_search_input,
            font_picker_query: String::new(),
            font_picker_scroll_handle: UniformListScrollHandle::new(),
            installed_fonts_cache: None,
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

    /// 切换左侧激活分区并取消未确认的重置或删除提示。
    pub fn select_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.open_select_id = None;
        self.reset_font_picker_state(cx);
        self.active_section = section;
        self.confirm_reset_pending = false;
        self.pending_delete_pack = None;
        cx.notify();
    }

    /// 切换至「插件与扩展」分区并清空搜索词，供宿主错误提示或命令面板直达插件管理。
    pub fn focus_plugin_section(&mut self, plugin_id: Option<&str>, cx: &mut Context<Self>) {
        let _ = plugin_id;
        self.open_select_id = None;
        self.reset_font_picker_state(cx);
        self.active_section = SettingsSection::Plugins;
        self.confirm_reset_pending = false;
        self.pending_delete_pack = None;
        if !self.search_query.is_empty() {
            self.search_query.clear();
            self.search_input.update(cx, |input, cx| {
                input.set_text("", cx);
            });
        }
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

    /// 清空搜索框并保留当前激活分区。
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

    /// 仅在字体选择器首次打开或显式调用时懒加载系统已安装字体列表，避免拖慢设置页首屏打开。
    pub(crate) fn ensure_installed_fonts_loaded(&mut self, window: &Window) {
        if self.installed_fonts_cache.is_none() {
            let fonts = normalize_installed_font_names(window.text_system().all_font_names());
            self.installed_fonts_cache = Some(fonts);
        }
    }

    /// 仅供集成测试注入模拟已安装字体列表，避免依赖宿主操作系统字体环境。
    #[doc(hidden)]
    pub fn set_installed_fonts_for_test(&mut self, fonts: Vec<SharedString>) {
        self.installed_fonts_cache = Some(fonts);
    }

    /// 静默同步字体族输入框文本与当前偏好，防止 `TextInputEvent::Changed` 触发重入写入。
    pub(crate) fn sync_font_family_input_silent(&mut self, cx: &mut Context<Self>) {
        let target = self.preferences.editor_font_family.clone();
        self.font_family_input.update(cx, |input, cx| {
            if input.text() != target {
                input.set_text_silent(target, cx);
            }
        });
    }

    /// 将结构化字体栈写回偏好并静默同步输入框；超出 256 字符上限时写入警示提示，
    /// 值未变化且未发生截断时跳过落盘避免多余修订号递增。
    pub(crate) fn apply_font_stack(&mut self, stack: EditorFontStack, cx: &mut Context<Self>) {
        let next = stack.to_config_string();
        let truncated = stack.entries().len() > EditorFontStack::parse(&next).entries().len();
        let changed = self.preferences.editor_font_family != next;
        if truncated {
            let notice = SettingsI18n::current(cx).text("font_stack_max_length_notice");
            self.status_notice = Some((NoticeLevel::Warning, SharedString::from(notice)));
        }
        if changed {
            self.mutate_preferences(|p| p.editor_font_family = next, cx);
        } else if truncated {
            cx.notify();
        }
        self.sync_font_family_input_silent(cx);
    }

    /// 向当前字体回退链末尾追加字体族（自动清理引号与控制字符并按大小写无关去重）。
    #[cfg(test)]
    pub(crate) fn append_font_to_stack(&mut self, family: &str, cx: &mut Context<Self>) {
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        entries.push(family.to_owned());
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// 切换指定字体在回退链中的选中状态：已存在（大小写无关）则移除，否则追加至末尾。
    ///
    /// 使用 `from_entries` 构造单条目，避免包含逗号的字体族名被误拆分为多段。
    pub(crate) fn toggle_font_in_stack(&mut self, family: &str, cx: &mut Context<Self>) {
        let normalized_target = EditorFontStack::from_entries([family]);
        let Some(target) = normalized_target.entries().first() else {
            return;
        };
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        if let Some(existing_idx) = entries
            .iter()
            .position(|existing| existing.eq_ignore_ascii_case(target))
        {
            entries.remove(existing_idx);
        } else {
            entries.push(target.clone());
        }
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// 按索引移除字体回退链中的指定条目；越界索引直接忽略。
    pub(crate) fn remove_font_from_stack(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        if index >= entries.len() {
            return;
        }
        entries.remove(index);
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// 按相对偏移移动字体回退链中的指定条目；越界或原地移动直接忽略。
    pub(crate) fn move_font_in_stack(
        &mut self,
        index: usize,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let mut entries = EditorFontStack::parse(&self.preferences.editor_font_family)
            .entries()
            .to_vec();
        if index >= entries.len() {
            return;
        }
        let Some(target) = index.checked_add_signed(delta) else {
            return;
        };
        if target >= entries.len() || target == index {
            return;
        }
        entries.swap(index, target);
        self.apply_font_stack(EditorFontStack::from_entries(entries), cx);
    }

    /// 清空字体回退链，恢复为跟随系统默认字体。
    pub(crate) fn clear_font_stack(&mut self, cx: &mut Context<Self>) {
        self.apply_font_stack(EditorFontStack::default(), cx);
    }

    /// 内部无通知清理字体选择器瞬态状态，供换页、外部同步与互斥浮层复用。
    pub(crate) fn reset_font_picker_state(&mut self, cx: &mut Context<Self>) {
        if self.font_picker_open || !self.font_picker_query.is_empty() {
            self.font_picker_open = false;
            self.font_picker_query.clear();
            self.font_picker_search_input.update(cx, |input, cx| {
                input.set_text_silent("", cx);
            });
        }
    }

    /// 展开或收起系统字体选择器面板；展开时懒加载字体列表并互斥关闭下拉浮层。
    pub(crate) fn toggle_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.font_picker_open {
            self.close_font_picker(cx);
            return;
        }
        self.ensure_installed_fonts_loaded(window);
        self.open_select_id = None;
        self.font_picker_open = true;
        self.font_picker_query.clear();
        self.font_picker_scroll_handle
            .scroll_to_item(0, ScrollStrategy::Top);
        self.font_picker_search_input.update(cx, |input, cx| {
            input.set_text_silent("", cx);
        });
        let focus = self.font_picker_search_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// 收起系统字体选择器面板并重置搜索词。
    pub(crate) fn close_font_picker(&mut self, cx: &mut Context<Self>) {
        if self.font_picker_open {
            self.reset_font_picker_state(cx);
            cx.notify();
        }
    }

    /// 计算当前搜索词在全部 10 个分区中的命中数量映射。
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

    /// 获取当前所有可用主题（内置 + 用户目录）。
    #[must_use]
    pub fn available_themes(&self, cx: &App) -> Vec<ThemeSummary> {
        cx.try_global::<ThemeManager>()
            .map(ThemeManager::available_themes)
            .unwrap_or_default()
    }

    /// 获取按调色板家族合并后的可用主题列表（原生族 → 内置包族 → 用户族）。
    #[must_use]
    pub fn available_theme_families(&self, cx: &App) -> Vec<ThemeFamily> {
        cx.try_global::<ThemeManager>()
            .map(ThemeManager::available_theme_families)
            .unwrap_or_default()
    }

    /// 唯一偏好变更入口：立即同步运行态，并经 `PreferencesStore` 或后备协调器防抖落盘。
    ///
    /// 当全局 `PreferencesStore` 已挂载时，直接把字段级 `mutate` 闭包交给权威存储执行，
    /// 避免整份快照覆写冲掉并发修改（如另一设置标签页或 `recent_editing_commands`）。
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

    /// 更新新建未命名标签页的默认文档格式（即时生效并触发防抖落盘）。
    pub fn set_default_new_file_format(
        &mut self,
        format: NewFileFormatPreference,
        cx: &mut Context<Self>,
    ) {
        self.mutate_preferences(|prefs| prefs.default_new_file_format = format, cx);
    }

    /// 按开放格式标识更新该格式的默认打开视图模式（自动归一化、即时生效并触发防抖落盘）。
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

    /// 立即跳过防抖等待并触发一次单飞落盘（如响应 `Ctrl+S`、重试按钮或测试显式刷新）。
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
        self.schedule_autosave(Duration::ZERO, cx);
    }

    /// 在关闭或卸载设置页前同步串行刷盘，确保未到期防抖或写盘在途期间的最新编辑永不丢失。
    pub fn flush_pending_save_on_close(&self) {
        if let Some(handle) = &self.preferences_flush_handle {
            let _ = handle.flush_now();
        } else {
            self.autosave.flush_on_close();
        }
    }

    fn schedule_autosave(&mut self, delay: Duration, cx: &mut Context<Self>) {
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
        self.autosave_task.take();
        self.flush_pending_save_on_close();
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
