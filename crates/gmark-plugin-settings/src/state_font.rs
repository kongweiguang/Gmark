// @author kongweiguang

//! 设置页编辑器字体回退链与系统字体选择器状态操作。
//!
//! 从 `state.rs` 拆出以满足单文件 800 行质量门禁，集中维护字体栈归一化、去重排序、
//! 超限警示与选择器开关生命周期。

use std::collections::HashSet;

use gmark_application::settings::EditorFontStack;
use gmark_plugin_sdk::NoticeLevel;
use gpui::{Context, Focusable as _, ScrollStrategy, SharedString, Window};

use crate::i18n::SettingsI18n;
use crate::state::SettingsView;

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

impl SettingsView {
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
}
