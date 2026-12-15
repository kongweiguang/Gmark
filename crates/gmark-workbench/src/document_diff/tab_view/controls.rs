// @author kongweiguang

use super::*;

/// 构造带稳定焦点环和 Enter/Space 激活的紧凑按钮；统一使用主题 ButtonStyle，
/// 但保留 1px 透明边框以便 Ghost/Primary 在键盘聚焦时也能显示清晰但不刺眼的焦点环。
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
pub(super) fn tab_button(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
    id: &'static str,
    label: Option<SharedString>,
    icon: Option<&'static str>,
    variant: ButtonVariant,
    disabled: bool,
    focus_handle: &FocusHandle,
    tooltip: Option<SharedString>,
    reserve_icon_slot: bool,
    activate: TabAction,
) -> AnyElement {
    let style = button_style(theme, variant, disabled, visual_preferences);
    let height = 28.0;
    let radius = theme.dimensions.menu_item_radius;
    let text_size = (theme.typography.dialog_button_size - 1.0).max(11.0);
    let icon_size = 14.0;
    let border_base = if style.bordered {
        style.border
    } else {
        Hsla {
            h: 0.0,
            s: 0.0,
            l: 0.0,
            a: 0.0,
        }
    };
    let accessible_label = label
        .clone()
        .or_else(|| tooltip.clone())
        .unwrap_or_else(|| SharedString::from(id));
    // 只有显式提供 tooltip 的图标按钮才挂悬浮提示；有可见文字的控件不重复弹同文
    // tooltip，避免悬停提示遮挡选中态或残留到关闭确认弹窗的遮罩上方。
    let tooltip_label = tooltip;
    let has_label = label.is_some();
    let hover_background = style.hover_background;
    let pressed_background = style.pressed_background;
    let focus_ring = style.focus_ring;
    let mut button = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .role(Role::Button)
        .aria_label(accessible_label)
        .h(px(height))
        .when(has_label, |this| this.min_w(px(64.0)).px(px(10.0)))
        .when(!has_label, |this| this.w(px(height)))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .whitespace_nowrap()
        .line_height(relative(1.0))
        .rounded(px(radius))
        .border(px(1.0))
        .border_color(border_base)
        .bg(style.background)
        .text_size(px(text_size))
        .font_weight(theme.typography.dialog_button_weight.to_font_weight())
        .text_color(style.text)
        // 即使按钮当前被禁用也保留焦点绑定，用户焦点落在按钮上时 Tab 仍能从其
        // 所在节点继续循环；禁用态不注册点击、按键激活或可见焦点环。
        .track_focus(focus_handle)
        .when(!disabled, |this| {
            this.cursor_pointer()
                .hover(move |style| style.bg(hover_background))
                .active(move |style| style.bg(pressed_background))
                .tab_index(0)
                .focus(move |style| style.border_color(focus_ring))
        })
        .when(reserve_icon_slot, |this| {
            let mut slot = div()
                .size(px(icon_size))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center();
            if let Some(path) = icon {
                slot = slot.child(svg().path(path).size(px(icon_size)).text_color(style.icon));
            }
            this.child(slot)
        })
        .when(!reserve_icon_slot, |this| {
            this.when_some(icon, |this, path| {
                this.child(svg().path(path).size(px(icon_size)).text_color(style.icon))
            })
        })
        .when_some(label, |this, label| this.child(label))
        .when_some(tooltip_label, |this, label| {
            this.tooltip(move |_window, cx| ui_tooltip(label.clone(), cx))
        });
    if !disabled {
        let click_activate = Rc::clone(&activate);
        let key_activate = activate;
        button = button
            .on_click(move |event: &gpui::ClickEvent, window, cx| {
                if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                    return;
                }
                click_activate(window, cx);
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && !event.keystroke.modifiers.modified()
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    key_activate(window, cx);
                }
            });
    }
    button.into_any_element()
}

/// 按 `SourceLine` 的硬行语义切分展示文本：保留末尾换行产生的空行，
/// 使左右两侧行号与行数一致，不再让左侧少一行导致后续行整体错位。
pub(super) fn display_source_lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// 计算按字节偏移所在的硬行下标；只扫描 UTF-8 字节中的 ASCII 换行，
/// 与 `SourceLine` 的硬行切分一致，兼容中文与 Emoji 前缀。
pub(super) fn line_index_at_offset(text: &str, offset: usize) -> usize {
    let limit = offset.min(text.len());
    text.as_bytes()[..limit]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
}

/// 记录每个硬行起始字节偏移，供差异背景把块范围映射到真实折行矩形。
pub(super) fn display_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// 按当前语言选择短标签，避免为每个 Diff 控件都往共享 i18n 结构里加键。
pub(super) fn pick(zh: bool, chinese: &str, english: &str) -> SharedString {
    SharedString::from(if zh { chinese } else { english })
}

/// 将粘贴文本统一为规范 LF，保持与差异快照/草稿坐标系一致；不破坏用户可见内容。
pub(super) fn normalize_pasted_newlines(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            output.push('\n');
        } else {
            output.push(character);
        }
    }
    output
}

/// 按 UTF-8 字符边界截断预览文本并返回是否截断，避免多字节中文/Emoji 被切坏。
pub(super) fn truncate_preview(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text.get(..end).unwrap_or(""), true)
}

/// 渲染时切行：去掉末尾因换行产生的空哨兵行，但保留中间空行；空文本仍给出一行空行。
pub(super) fn split_render_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push("");
    }
    lines
}

/// 把任意偏移夹到合法字符边界，供程序化选区和撤销/重做后光标定位使用。
pub(super) fn clamp_caret(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 把选区两端夹到合法 UTF-8 边界并保持顺序，避免把无效范围写入 `SourceLine`。
pub(super) fn clamp_selection(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_caret(text, range.start);
    let end = clamp_caret(text, range.end).max(start);
    start..end
}
