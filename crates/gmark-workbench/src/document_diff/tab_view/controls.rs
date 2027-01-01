// @author kongweiguang

use super::*;

/// Builds a compact button with a stable focus ring and Enter/Space activation; uniformly uses the themed
/// ButtonStyle, but keeps a 1px transparent border so Ghost/Primary variants can still show a clear yet
/// unobtrusive focus ring when keyboard-focused.
// Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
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
    // Only icon buttons with an explicitly provided tooltip get a hover hint; controls with visible text do
    // not repeat the same text in a tooltip, avoiding hover hints covering the selected state or lingering above
    // the scrim of the close-confirmation dialog.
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
        // Keep the focus binding even when the button is disabled, so Tab can still continue cycling from the
        // node it lives on when focus lands there; the disabled state registers no click, key activation, or
        // visible focus ring.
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

/// Splits display text by `SourceLine`'s hard-line semantics: keeps the empty trailing line produced by a final
/// newline, so line numbers and line counts match on both sides and the left side no longer falls one line
/// short, shifting all following lines out of alignment.
pub(super) fn display_source_lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// Computes the hard-line index containing a byte offset; scans only ASCII newlines in the UTF-8 bytes,
/// consistent with `SourceLine`'s hard-line splitting and compatible with Chinese and Emoji prefixes.
pub(super) fn line_index_at_offset(text: &str, offset: usize) -> usize {
    let limit = offset.min(text.len());
    text.as_bytes()[..limit]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
}

/// Records the starting byte offset of each hard line, letting the diff background map block ranges onto real wrapped-line rectangles.
pub(super) fn display_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// Picks a short label by current language, avoiding adding a key to the shared i18n structure for every Diff control.
pub(super) fn pick(zh: bool, chinese: &str, english: &str) -> SharedString {
    SharedString::from(if zh { chinese } else { english })
}

/// Normalizes pasted text to canonical LF, keeping it consistent with the diff snapshot/draft coordinate system; visible user content is not altered.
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

/// Truncates preview text at UTF-8 character boundaries and reports whether truncation happened, avoiding cutting multi-byte Chinese/Emoji in half.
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

/// Splits lines for rendering: drops the trailing empty sentinel line produced by a final newline but keeps interior blank lines; empty text still yields one empty line.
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

/// Clamps an arbitrary offset to a valid character boundary, used for programmatic selections and caret positioning after undo/redo.
pub(super) fn clamp_caret(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Clamps both ends of a selection to valid UTF-8 boundaries preserving order, avoiding writing invalid ranges into `SourceLine`.
pub(super) fn clamp_selection(text: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_caret(text, range.start);
    let end = clamp_caret(text, range.end).max(start);
    start..end
}
