// @author kongweiguang

//! Pure theme-based rendering assistance for heading labels, built-in commands, and declarative snippet lines in menu grouping.

use gpui::prelude::FluentBuilder;

use super::snippets::snippet_icon_path;
use super::*;
use gmark_config::SnippetEntry;
use gmark_ui::theme::workbench::WorkbenchThemeTokens;

/// Render the heading of the slash menu group.
pub(super) fn render_slash_group_heading(
    label: SharedString,
    theme: &Theme,
    palette: &WorkbenchThemeTokens,
) -> AnyElement {
    let d = &theme.dimensions;
    div()
        .h(px(22.0))
        .px(px(d.menu_item_padding_x))
        .flex()
        .items_center()
        .text_size(px((d.menu_text_size - 2.0).max(10.0)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_tertiary)
        .child(label)
        .into_any_element()
}

/// Share the candidate row layout and interaction parameters, to avoid duplicate transmission of long parameter lists between built-in commands and segment rows.
pub(super) struct SlashRowStyle<'a> {
    pub(super) index: usize,
    pub(super) selected: bool,
    pub(super) available: bool,
    pub(super) trigger_range: std::ops::Range<usize>,
    pub(super) row_bg: Hsla,
    pub(super) theme: &'a Theme,
    pub(super) palette: &'a WorkbenchThemeTokens,
}

/// Render a single built-in slash command candidate line.
pub(super) fn render_builtin_slash_row(
    command: EditingCommandId,
    style: SlashRowStyle<'_>,
    strings: &I18nStrings,
    ui: crate::i18n::WritingUiStrings,
    cx: &mut Context<Block>,
) -> AnyElement {
    let SlashRowStyle {
        index,
        selected,
        available,
        trigger_range,
        row_bg,
        theme,
        palette,
    } = style;
    let d = &theme.dimensions;
    let t = &theme.typography;
    let descriptor = command.descriptor();
    let hint = slash_command_hint(command, ui);
    let syntax_hint = markdown_syntax_hint(command)
        .map(SharedString::from)
        .or_else(|| descriptor.shortcut.map(super::format_slash_shortcut_hint));
    let title = strings
        .slash_commands
        .get(descriptor.localization_key)
        .cloned()
        .unwrap_or_else(|| descriptor.localization_key.to_owned());
    let icon_color = if selected {
        palette.accent
    } else {
        palette.icon
    };
    let row = div()
        .id(SharedString::from(format!("slash-command-{command:?}")))
        .min_h(px(d.menu_item_height.max(38.0)))
        .px(px(d.menu_item_padding_x))
        .py(px(4.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .rounded(px(d.menu_item_radius))
        .opacity(if available { 1.0 } else { 0.45 })
        .bg(row_bg)
        .when(available, |row| {
            row.hover(|this| this.bg(palette.control_hover))
                .on_hover(cx.listener(move |block, hovered: &bool, _window, cx| {
                    if *hovered
                        && let Some(state) = block.slash_menu.as_mut()
                        && state.selected != index
                    {
                        state.selected = index;
                        cx.notify();
                    }
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |block, _event, _window, cx| {
                    block.choose_slash_command(command, trigger_range.clone(), cx);
                }))
        });
    row.child(
        div()
            .debug_selector(move || format!("slash-command-icon-{}", descriptor.localization_key))
            .w(px(26.0))
            .h(px(26.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(if selected {
                palette.accent.opacity(0.16)
            } else {
                palette.control_surface
            })
            .text_color(icon_color)
            .child(
                svg()
                    .path(descriptor.icon_path)
                    .size(px(15.0))
                    .text_color(icon_color),
            ),
    )
    .child(
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .overflow_hidden()
            .child(
                div()
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(d.menu_text_size))
                    .font_weight(t.dialog_body_weight.to_font_weight())
                    .text_color(palette.text_primary)
                    .child(title),
            )
            .child(
                div()
                    .overflow_hidden()
                    .truncate()
                    .text_size(px((d.menu_text_size - 2.0).max(10.0)))
                    .text_color(palette.text_tertiary)
                    .child(hint),
            ),
    )
    .when_some(syntax_hint, |row, syntax| {
        row.child(
            div()
                .debug_selector(|| "slash-command-syntax-hint".to_owned())
                .flex_shrink_0()
                .px(px(6.0))
                .py(px(1.5))
                .rounded(px(4.0))
                .bg(palette.control_surface.opacity(0.75))
                .text_size(px(10.0))
                .text_color(palette.text_tertiary)
                .child(syntax),
        )
    })
    .into_any_element()
}

/// Render a single declarative Markdown segment as a candidate line (fully reuse the theme token, with zero hard-coded colors).
pub(super) fn render_snippet_slash_row(
    entry: SnippetEntry,
    style: SlashRowStyle<'_>,
    cx: &mut Context<Block>,
) -> AnyElement {
    let SlashRowStyle {
        index,
        selected,
        available,
        trigger_range,
        row_bg,
        theme,
        palette,
    } = style;
    let d = &theme.dimensions;
    let t = &theme.typography;
    let title = SharedString::from(entry.spec.title.clone());
    let subtitle = SharedString::from(
        entry
            .spec
            .description
            .clone()
            .unwrap_or_else(|| entry.pack_name.clone()),
    );
    let badge = SharedString::from(
        entry
            .spec
            .aliases
            .first()
            .cloned()
            .unwrap_or_else(|| entry.spec.id.clone()),
    );
    let icon_path = snippet_icon_path(entry.spec.icon.as_deref());
    let icon_color = if selected {
        palette.accent
    } else {
        palette.icon
    };
    let row_id = SharedString::from(format!("slash-snippet-{}", entry.qualified_id));
    let qualified_id_for_debug = entry.qualified_id.clone();
    let click_entry = entry;

    let row = div()
        .id(row_id)
        .min_h(px(d.menu_item_height.max(38.0)))
        .px(px(d.menu_item_padding_x))
        .py(px(4.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .rounded(px(d.menu_item_radius))
        .opacity(if available { 1.0 } else { 0.45 })
        .bg(row_bg)
        .when(available, |row| {
            row.hover(|this| this.bg(palette.control_hover))
                .on_hover(cx.listener(move |block, hovered: &bool, _window, cx| {
                    if *hovered
                        && let Some(state) = block.slash_menu.as_mut()
                        && state.selected != index
                    {
                        state.selected = index;
                        cx.notify();
                    }
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |block, _event, _window, cx| {
                    block.choose_slash_snippet(click_entry.clone(), trigger_range.clone(), cx);
                }))
        });

    row.child(
        div()
            .debug_selector(move || format!("slash-snippet-icon-{qualified_id_for_debug}"))
            .w(px(26.0))
            .h(px(26.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(if selected {
                palette.accent.opacity(0.16)
            } else {
                palette.control_surface
            })
            .text_color(icon_color)
            .child(svg().path(icon_path).size(px(15.0)).text_color(icon_color)),
    )
    .child(
        div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .overflow_hidden()
            .child(
                div()
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(d.menu_text_size))
                    .font_weight(t.dialog_body_weight.to_font_weight())
                    .text_color(palette.text_primary)
                    .child(title),
            )
            .child(
                div()
                    .overflow_hidden()
                    .truncate()
                    .text_size(px((d.menu_text_size - 2.0).max(10.0)))
                    .text_color(palette.text_tertiary)
                    .child(subtitle),
            ),
    )
    .child(
        div()
            .debug_selector(|| "slash-snippet-alias-hint".to_owned())
            .flex_shrink_0()
            .max_w(px(88.0))
            .overflow_hidden()
            .truncate()
            .px(px(6.0))
            .py(px(1.5))
            .rounded(px(4.0))
            .bg(palette.control_surface.opacity(0.75))
            .text_size(px(10.0))
            .text_color(palette.text_tertiary)
            .child(badge),
    )
    .into_any_element()
}
