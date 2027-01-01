// @author kongweiguang

//! The workspace sidebar allows for full-text search by file group, highlighting capsule slices and replacement result banners in the render.

use gmark_ui::{controls::ui_tooltip, theme::Theme};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::{current_i18n, is_chinese_strings};

use super::paths::stable_node_hash;
use super::render::{workspace_file_icon_color_for_path, workspace_file_icon_for_path};
use super::search::{WorkspaceSearchFileGroup, WorkspaceSearchMatch};
use super::view::WorkspaceSidebarView;

const SEARCH_TAB_ICON: &str = "icon/ui/search.svg";
const REFRESH_ICON: &str = "icon/ui/refresh.svg";
const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CHECK_ICON: &str = "icon/ui/check.svg";

/// Render the list of search results (in running state, error state, empty state, or foldable result trees grouped by files).
pub(super) fn render_search_results_body(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    shell_text_size: f32,
    small_text_size: f32,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let strings = current_i18n(cx);
    let panel = &view.search_panel;

    if panel.running {
        return render_search_status(
            "wb-search-running",
            REFRESH_ICON,
            &strings.workspace_search_running,
            wb.accent,
            shell_text_size,
        );
    }
    if let Some(error) = panel.error.as_ref() {
        return render_search_status(
            "wb-search-error",
            WARNING_ICON,
            error,
            wb.danger,
            shell_text_size,
        );
    }
    if panel.outcome.groups.is_empty() {
        let msg = if panel.search_input.read(cx).text().is_empty() {
            strings.workspace_search_prompt.as_str()
        } else {
            strings.workspace_search_no_results.as_str()
        };
        return render_search_status(
            "wb-search-empty",
            SEARCH_TAB_ICON,
            msg,
            wb.text_tertiary,
            shell_text_size,
        );
    }

    let mut list = div().w_full().flex().flex_col().gap(px(4.0));
    for (group_idx, group) in panel.outcome.groups.iter().enumerate() {
        list = list.child(render_file_group(
            view,
            group,
            group_idx,
            theme,
            shell_text_size,
            small_text_size,
            cx,
        ));
    }
    list.into_any_element()
}

fn render_file_group(
    view: &WorkspaceSidebarView,
    group: &WorkspaceSearchFileGroup,
    group_idx: usize,
    theme: &Theme,
    shell_text_size: f32,
    small_text_size: f32,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let panel = &view.search_panel;
    let collapsed = panel.collapsed_groups.contains(&group.relative_path);
    let chevron = if collapsed {
        CHEVRON_RIGHT_ICON
    } else {
        CHEVRON_DOWN_ICON
    };
    let file_icon = workspace_file_icon_for_path(&group.path);
    let file_icon_color = workspace_file_icon_color_for_path(&group.path, theme);
    let rel_key = group.relative_path.clone();
    let group_hash = stable_node_hash(&group.relative_path);
    let replace_path = group.path.clone();
    let show_file_replace = panel.replace_expanded && !panel.replace_running;

    // The file name is the only scalable element: Under the narrow sidebar, the file names and
    // directory subtitles are compressed preferentially, without squeezing the chevron/icon/match
    // count/substitution buttons; under the wide sidebar, the file names can be expanded freely to
    // fill the remaining space.
    let full_path_tip: SharedString = group.relative_path.clone().into();
    let header = div()
        .id(("wb-search-group", group_hash))
        .debug_selector(move || format!("wb-search-group-header-{group_idx}"))
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .h(px(26.0))
        .px(px(4.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .cursor_pointer()
        .hover(|s| s.bg(wb.control_hover))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_search_group(&rel_key, cx);
        }))
        .child(
            svg()
                .path(chevron)
                .size(px(12.0))
                .flex_shrink_0()
                .text_color(wb.icon),
        )
        .child(
            svg()
                .path(file_icon)
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(file_icon_color),
        )
        .child(
            div()
                .id(("wb-search-group-filename", group_hash))
                .debug_selector(move || format!("wb-search-group-filename-{group_idx}"))
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .truncate()
                .text_size(px(shell_text_size.clamp(12.0, 13.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(wb.text_primary)
                .tooltip(move |_window, cx| ui_tooltip(full_path_tip.clone(), cx))
                .child(group.file_name.clone()),
        )
        .when(!group.directory.is_empty(), |row| {
            row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .max_w(px(200.0))
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(small_text_size))
                    .text_color(wb.text_tertiary)
                    .child(group.directory.clone()),
            )
        })
        .when(group.directory.is_empty(), |row| {
            row.child(div().flex_1().min_w(px(0.0)))
        })
        .when(show_file_replace, |row| {
            let zh = is_chinese_strings(&current_i18n(cx));
            let file_replace_tip: SharedString = if zh {
                "替换此文件中的匹配"
            } else {
                "Replace matches in this file"
            }
            .into();
            row.child(
                div()
                    .id(("wb-search-group-replace", group_hash))
                    .debug_selector(move || format!("wb-search-group-replace-{group_idx}"))
                    .w(px(20.0))
                    .h(px(20.0))
                    .flex_shrink_0()
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(wb.selection))
                    .tooltip(move |_window, cx| ui_tooltip(file_replace_tip.clone(), cx))
                    .child(
                        svg()
                            .path(CHECK_ICON)
                            .size(px(12.0))
                            .text_color(wb.text_secondary),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_replace_in_file(replace_path.clone(), cx);
                        cx.stop_propagation();
                    })),
            )
        })
        .child(
            div()
                .debug_selector(move || format!("wb-search-group-count-{group_idx}"))
                .px(px(5.0))
                .h(px(16.0))
                .flex_shrink_0()
                .rounded(px(999.0))
                .bg(wb.control_surface)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px((small_text_size - 0.5).clamp(10.5, 11.5)))
                .text_color(wb.text_secondary)
                .child(group.matches.len().to_string()),
        );

    let mut container = div().w_full().flex().flex_col().gap(px(1.0)).child(header);
    if !collapsed {
        for (match_idx, item) in group.matches.iter().enumerate() {
            container = container.child(render_match_row(
                item,
                group_idx * 10_000 + match_idx,
                theme,
                shell_text_size,
                small_text_size,
                cx,
            ));
        }
    }
    container.into_any_element()
}

fn render_match_row(
    item: &WorkspaceSearchMatch,
    row_id: usize,
    theme: &Theme,
    shell_text_size: f32,
    small_text_size: f32,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let matched = item.clone();
    let preview_el = render_highlighted_preview(
        &item.preview,
        item.preview_match_range.clone(),
        theme,
        shell_text_size.clamp(12.0, 12.5),
    );

    div()
        .id(("wb-search-hit", row_id))
        .debug_selector(move || format!("wb-search-hit-row-{row_id}"))
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .pl(px(20.0))
        .pr(px(6.0))
        .py(px(4.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .hover(|s| s.bg(wb.control_hover))
        .child(
            div()
                .min_w(px(24.0))
                .flex_shrink_0()
                .text_size(px(small_text_size))
                .text_color(wb.text_tertiary)
                .child(item.line.to_string()),
        )
        .child(preview_el)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_search_match(&matched, window, cx);
        }))
        .into_any_element()
}

/// Split the preview text into `[before, highlighted_match, after]` segments for render.
fn render_highlighted_preview(
    preview: &str,
    range: std::ops::Range<usize>,
    theme: &Theme,
    font_size: f32,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let valid = range.start < range.end
        && range.end <= preview.len()
        && preview.is_char_boundary(range.start)
        && preview.is_char_boundary(range.end);

    if !valid {
        return div()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .truncate()
            .text_size(px(font_size))
            .text_color(wb.text_secondary)
            .child(preview.to_owned())
            .into_any_element();
    }

    let before = &preview[..range.start];
    let hit = &preview[range.start..range.end];
    let after = &preview[range.end..];

    div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .flex()
        .items_center()
        .text_size(px(font_size))
        .when(!before.is_empty(), |row| {
            row.child(
                div()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(wb.text_secondary)
                    .child(before.to_owned()),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .px(px(2.0))
                .rounded(px(3.0))
                .bg(theme.colors.find_match_bg)
                .text_color(wb.text_primary)
                .child(hit.to_owned()),
        )
        .when(!after.is_empty(), |row| {
            row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(wb.text_secondary)
                    .child(after.to_owned()),
            )
        })
        .into_any_element()
}

fn render_search_status(
    id: &'static str,
    icon: &'static str,
    message: &str,
    color: Hsla,
    font_size: f32,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .py(px(12.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(font_size))
        .text_color(color)
        .child(
            svg()
                .path(icon)
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(color),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(message.to_owned()),
        )
        .into_any_element()
}
