// @author kongweiguang

//! Shortcut capture, conflict checking, and workbench-themed editing controls.

use super::*;

impl PreferencesWindow {
    pub(super) fn format_template(template: &str, key: &str, value: &str) -> String {
        template.replace(key, value)
    }

    pub(super) fn begin_recording_shortcut(
        &mut self,
        command: ShortcutCommand,
        _: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording_shortcut = Some(command);
        self.shortcut_error = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn reset_shortcut(
        &mut self,
        command: ShortcutCommand,
        _: &ClickEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(definition) = shortcut_definitions()
            .iter()
            .find(|definition| definition.command == command)
        {
            self.keybindings.remove(definition.id);
        }
        if self.recording_shortcut == Some(command) {
            self.recording_shortcut = None;
        }
        self.shortcut_error = None;
        cx.notify();
    }

    /// 录制并校验当前平台键位；与平台默认值相同的输入不写入冗余用户覆盖。
    pub(super) fn capture_shortcut_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_shortcut.is_none() {
            let search_focused = self.search_input.focus_handle(cx).is_focused(window);
            let query = self.search_query(cx);
            if !search_focused || query.is_empty() {
                if event.keystroke.key == "escape" {
                    self.restore_saved_visual_accessibility(cx);
                    self.restore_saved_theme(cx);
                    window.remove_window();
                    cx.stop_propagation();
                }
                return;
            }

            let results = {
                let strings = cx.global::<I18nManager>().strings();
                self.preference_search_results(strings, cx)
            };
            match event.keystroke.key.as_str() {
                "up" => {
                    self.search_selected = self.search_selected.saturating_sub(1);
                }
                "down" => {
                    self.search_selected =
                        (self.search_selected + 1).min(results.len().saturating_sub(1));
                }
                "enter" => {
                    if let Some(result) = results.get(self.search_selected) {
                        self.open_search_result(result.nav, window, cx);
                    }
                }
                "escape" => self.clear_search(cx),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        let Some(command) = self.recording_shortcut else {
            return;
        };
        cx.stop_propagation();
        if event.is_held {
            return;
        }

        let key = event
            .keystroke
            .unparse(gmark_ui::actions::host_operating_system());
        if key == "escape" {
            self.recording_shortcut = None;
            self.shortcut_error = None;
            cx.notify();
            return;
        }

        let Some(keys) = normalize_shortcut_keys(std::slice::from_ref(&key)) else {
            let strings = cx.global::<I18nManager>().strings();
            self.shortcut_error = Some(Self::format_template(
                &strings.preferences_shortcut_invalid_template,
                "{shortcut}",
                &key,
            ));
            cx.notify();
            return;
        };

        if let Some(conflict) = shortcut_conflict_for(command, &keys, &self.keybindings) {
            let strings = cx.global::<I18nManager>().strings();
            let label = Self::shortcut_command_label(conflict.command, strings);
            self.shortcut_error = Some(Self::format_template(
                &strings.preferences_shortcut_conflict_template,
                "{command}",
                &label,
            ));
            cx.notify();
            return;
        }

        if let Some(definition) = shortcut_definitions()
            .iter()
            .find(|definition| definition.command == command)
        {
            let defaults = definition
                .default_keys
                .current()
                .iter()
                .map(|key| key.to_string())
                .collect::<Vec<_>>();
            if keys == defaults {
                self.keybindings.remove(definition.id);
            } else {
                self.keybindings.insert(definition.id.to_string(), keys);
            }
        }
        self.recording_shortcut = None;
        self.shortcut_error = None;
        cx.notify();
    }

    /// 使用工作台 `Solid` 材质与输入表面令牌渲染键帽徽章，高对比度下自动切换强边框。
    pub(super) fn shortcut_chip(
        label: &str,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
    ) -> impl IntoElement {
        let wb = &theme.colors.workbench;
        let solid_surface = wb.material(SurfaceKind::Solid, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;
        div()
            .min_w(px(58.0))
            .h(px(24.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px((d.menu_item_radius - 1.0).max(0.0)))
            .border(px(d.dialog_border_width))
            .border_color(solid_surface.border)
            .bg(wb.input_surface)
            .text_size(px((t.dialog_body_size - 1.0).max(10.0)))
            .text_color(wb.text_primary)
            .child(SharedString::from(label.to_string()))
    }

    /// 使用 `WorkbenchThemeTokens::material` 渲染快捷键操作按钮，避免旧 `dialog_secondary_button_*` 颜色回退。
    pub(super) fn shortcut_action_button(
        id: impl Into<ElementId>,
        label: String,
        theme: &Theme,
        on_click: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let wb = &theme.colors.workbench;
        let solid_surface = wb.material(
            SurfaceKind::Solid,
            VisualPreferencesManager::resolved_in(cx),
        );
        let d = &theme.dimensions;
        let t = &theme.typography;
        div()
            .id(id)
            .h(px(28.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px((d.dialog_radius - 5.0).max(0.0)))
            .border(px(d.dialog_border_width))
            .border_color(solid_surface.border)
            .bg(wb.control_surface)
            .hover(|this| this.bg(wb.control_hover))
            .active(|this| this.bg(wb.control_pressed))
            .cursor_pointer()
            .text_size(px((t.dialog_button_size - 1.0).max(10.0)))
            .font_weight(t.dialog_button_weight.to_font_weight())
            .text_color(wb.text_primary)
            .child(label)
            .on_click(cx.listener(on_click))
    }

    /// 渲染单条快捷键配置行，在高对比度模式下为卡片补充显式 `material(Solid).border` 边框。
    pub(super) fn render_shortcut_row(
        &self,
        definition: ShortcutDefinition,
        theme: &Theme,
        strings: &crate::i18n::I18nStrings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let wb = &theme.colors.workbench;
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let solid_surface = wb.material(SurfaceKind::Solid, visual_preferences);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let is_recording = self.recording_shortcut == Some(definition.command);
        let keys = resolved_shortcut_keys(&self.keybindings, definition.command);
        let label = Self::shortcut_command_label(definition.command, strings);
        let command = definition.command;

        let mut chips = div().flex().flex_wrap().gap(px(6.0));
        if is_recording {
            chips = chips.child(Self::shortcut_chip(
                &strings.preferences_shortcut_recording,
                theme,
                visual_preferences,
            ));
        } else {
            for key in keys {
                let display_key = format_shortcut_for_display(&key);
                chips = chips.child(Self::shortcut_chip(&display_key, theme, visual_preferences));
            }
        }

        div()
            .w_full()
            .min_h(px(42.0))
            .px(px(10.0))
            .py(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .rounded(px(d.menu_item_radius))
            .bg(solid_surface.background)
            .when(visual_preferences.high_contrast, |this| {
                this.border(px(d.dialog_border_width))
                    .border_color(solid_surface.border)
            })
            .child(
                div()
                    .min_w(px(144.0))
                    .text_size(px(t.dialog_body_size))
                    .text_color(wb.text_primary)
                    .child(label),
            )
            .child(div().flex_1().child(chips))
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(Self::shortcut_action_button(
                        ("preferences-shortcut-record", definition.command as u32),
                        strings.preferences_shortcut_record.clone(),
                        theme,
                        move |this, event, window, cx| {
                            this.begin_recording_shortcut(command, event, window, cx)
                        },
                        cx,
                    ))
                    .child(Self::shortcut_action_button(
                        ("preferences-shortcut-reset", definition.command as u32),
                        strings.preferences_shortcut_reset.clone(),
                        theme,
                        move |this, event, window, cx| {
                            this.reset_shortcut(command, event, window, cx)
                        },
                        cx,
                    )),
            )
    }

    /// 渲染快捷键分页，分组标题、分隔线与冲突提示全部消费 `WorkbenchThemeTokens` 语义令牌。
    pub(super) fn render_shortcuts_page(
        &self,
        theme: &Theme,
        strings: &crate::i18n::I18nStrings,
        cx: &mut Context<Self>,
    ) -> Div {
        let wb = &theme.colors.workbench;
        let solid_surface = wb.material(
            SurfaceKind::Solid,
            VisualPreferencesManager::resolved_in(cx),
        );
        let d = &theme.dimensions;
        let t = &theme.typography;
        let mut content = div()
            .id("preferences-shortcuts-scroll")
            .debug_selector(|| "preferences-shortcuts-scroll".to_owned())
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .pr(px(4.0));

        let categories = [
            ShortcutCategory::File,
            ShortcutCategory::Edit,
            ShortcutCategory::Navigation,
            ShortcutCategory::Formatting,
            ShortcutCategory::Block,
            ShortcutCategory::Other,
        ];

        for category in categories {
            let mut group = div().w_full().flex().flex_col().gap(px(8.0)).child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(t.dialog_body_size))
                            .font_weight(t.dialog_button_weight.to_font_weight())
                            .text_color(wb.text_primary)
                            .child(Self::shortcut_category_label(category, strings)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(px(d.dialog_border_width.max(1.0)))
                            .bg(solid_surface.border),
                    ),
            );
            for definition in shortcut_definitions()
                .iter()
                .copied()
                .filter(|definition| definition.category == category)
            {
                group = group.child(self.render_shortcut_row(definition, theme, strings, cx));
            }
            content = content.child(group);
        }

        let mut page = div()
            .w_full()
            .h_full()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0));
        if let Some(error) = &self.shortcut_error {
            page = page.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .text_size(px(t.dialog_body_size))
                    .text_color(wb.danger)
                    .child(error.clone()),
            );
        }
        page.child(content)
    }
}
