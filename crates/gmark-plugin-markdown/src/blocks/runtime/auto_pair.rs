// @author kongweiguang

//! Typora-style bracket, quote, and common Markdown delimiter pairing.

use std::ops::Range;

use gpui::Context;

use super::{Block, CollapsedCaretAffinity};
use crate::blocks::UndoCaptureKind;

#[derive(Clone, Debug, PartialEq, Eq)]
enum AutoPairEdit {
    Replace {
        range: Range<usize>,
        text: String,
        selected_range_relative: Range<usize>,
    },
    MoveTo(usize),
}

impl Block {
    /// Applies one plain keyboard insertion as an atomic pair edit when a rule matches.
    pub fn try_apply_auto_pair_input(
        &mut self,
        visible_range: Range<usize>,
        input: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only()
            || self.marked_range.is_some()
            || self.editor_selection_range.is_some()
            || visible_range != self.selected_range
        {
            return false;
        }
        let normal = crate::settings::MarkdownEditorSettings::auto_pair_brackets(cx);
        let in_code_context = self.is_in_code_auto_pair_context(visible_range.start);
        let markdown =
            !in_code_context && crate::settings::MarkdownEditorSettings::auto_pair_markdown(cx);
        let Some(edit) =
            auto_pair_edit(self.display_text(), visible_range, input, normal, markdown)
        else {
            return false;
        };

        self.apply_auto_pair_edit(edit, UndoCaptureKind::NonCoalescible, cx);
        true
    }

    /// Reuses only the safe bracket auto-pair subset for single-character IME commits
    /// (excluding quotes and Markdown emphasis markers so OS IME smart punctuation never collides).
    pub fn try_apply_ime_auto_pair_input(
        &mut self,
        visible_range: Range<usize>,
        input: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only()
            || self.editor_selection_range.is_some()
            || !is_ime_safe_auto_pair_punctuation(input)
        {
            return false;
        }
        if !crate::settings::MarkdownEditorSettings::auto_pair_brackets(cx) {
            return false;
        }
        let Some(edit) = auto_pair_edit(self.display_text(), visible_range, input, true, false)
        else {
            return false;
        };

        self.apply_auto_pair_edit(edit, UndoCaptureKind::ImeCompositionCommit, cx);
        true
    }

    fn apply_auto_pair_edit(
        &mut self,
        edit: AutoPairEdit,
        undo_kind: UndoCaptureKind,
        cx: &mut Context<Self>,
    ) {
        match edit {
            AutoPairEdit::Replace {
                range,
                text,
                selected_range_relative,
            } => {
                // The paired characters and the selected package must share the same historical boundary, otherwise, subsequent text input cannot be undone independently.
                self.prepare_undo_capture(undo_kind, cx);
                self.replace_text_in_visible_range(
                    range,
                    &text,
                    Some(selected_range_relative),
                    false,
                    cx,
                );
            }
            AutoPairEdit::MoveTo(offset) => {
                self.assign_collapsed_selection_offset(
                    offset,
                    CollapsedCaretAffinity::Default,
                    None,
                );
                cx.notify();
            }
        }
    }

    fn is_in_code_auto_pair_context(&self, offset: usize) -> bool {
        if self.kind().is_code_block() || self.uses_raw_text_editing() {
            return true;
        }
        if self
            .inline_spans()
            .iter()
            .any(|span| span.style.code && span.range.start <= offset && offset <= span.range.end)
        {
            return true;
        }
        has_unclosed_backtick_on_line(self.display_text(), offset)
    }

    /// Deletes both sides only while the caret is inside an empty generated pair.
    pub fn try_delete_empty_auto_pair(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_read_only()
            || !self.selected_range.is_empty()
            || self.marked_range.is_some()
            || self.editor_selection_range.is_some()
        {
            return false;
        }
        let normal = crate::settings::MarkdownEditorSettings::auto_pair_brackets(cx);
        let markdown = crate::settings::MarkdownEditorSettings::auto_pair_markdown(cx);
        let Some(range) =
            empty_pair_range(self.display_text(), self.cursor_offset(), normal, markdown)
        else {
            return false;
        };
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.replace_text_in_visible_range(range, "", Some(0..0), false, cx);
        true
    }
}

fn has_unclosed_backtick_on_line(source: &str, offset: usize) -> bool {
    let clamped = offset.min(source.len());
    if !source.is_char_boundary(clamped) {
        return false;
    }
    let line_start = source[..clamped].rfind('\n').map_or(0, |idx| idx + 1);
    let prefix = &source[line_start..clamped];
    let mut backticks = 0usize;
    let mut escaped = false;
    for ch in prefix.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == '`' {
            backticks += 1;
        }
    }
    backticks % 2 == 1
}

fn is_ime_safe_auto_pair_punctuation(input: &str) -> bool {
    matches!(
        input,
        "(" | ")"
            | "["
            | "]"
            | "{"
            | "}"
            | "（"
            | "）"
            | "【"
            | "】"
            | "《"
            | "》"
            | "「"
            | "」"
            | "『"
            | "』"
    )
}

/// Use backticks exactly as written, to avoid being affected by automatic closing or skipping rules. This ensures that handwritten code and texts of any length can be properly rendered.
fn auto_pair_edit(
    source: &str,
    selection: Range<usize>,
    input: &str,
    normal: bool,
    markdown: bool,
) -> Option<AutoPairEdit> {
    if selection.end > source.len()
        || !source.is_char_boundary(selection.start)
        || !source.is_char_boundary(selection.end)
    {
        return None;
    }

    // At an empty leading `**` pair, Space means a bullet shortcut, not italic text.
    if markdown && input == " " && source == "**" && selection == (1..1) {
        return Some(AutoPairEdit::Replace {
            range: 0..2,
            text: "* ".to_owned(),
            selected_range_relative: 2..2,
        });
    }

    let selected = &source[selection.clone()];
    let collapsed = selection.is_empty();
    let next = source[selection.end..].chars().next();
    let previous = source[..selection.start].chars().next_back();

    if normal {
        if collapsed
            && let Some(close) = closing_normal_marker(input)
            && next == Some(close)
        {
            return Some(AutoPairEdit::MoveTo(selection.end + close.len_utf8()));
        }
        if let Some(close) = opening_normal_marker(input) {
            if matches!(input, "'" | "\"")
                && collapsed
                && previous.is_some_and(char::is_alphanumeric)
            {
                return None;
            }
            return Some(wrap_selection(
                selection,
                input,
                &close.to_string(),
                selected,
            ));
        }
    }

    if !markdown {
        return None;
    }

    if collapsed && markdown_closing_marker(input).is_some_and(|marker| next == Some(marker)) {
        if matches!(input, "*" | "_") && previous == next && selection.start > 0 {
            let marker = input.as_bytes()[0] as char;
            let start = selection.start - marker.len_utf8();
            let end = selection.end + marker.len_utf8();
            return Some(AutoPairEdit::Replace {
                range: start..end,
                text: marker.to_string().repeat(4),
                selected_range_relative: 2..2,
            });
        }
        return Some(AutoPairEdit::MoveTo(selection.end + input.len()));
    }

    match input {
        "*" | "_" | "$" => {
            if collapsed {
                let left_alnum = previous.is_some_and(char::is_alphanumeric);
                let right_blocks_pair = match input {
                    "$" => next.is_some_and(|ch| ch.is_ascii_digit()),
                    "_" => next.is_some_and(char::is_alphanumeric),
                    _ => false,
                };
                if left_alnum || right_blocks_pair {
                    return None;
                }
            }
            Some(wrap_selection(selection, input, input, selected))
        }
        "~" if !collapsed => Some(wrap_selection(selection, "~~", "~~", selected)),
        "^" if !collapsed => Some(wrap_selection(selection, "^", "^", selected)),
        _ => None,
    }
}

fn wrap_selection(range: Range<usize>, open: &str, close: &str, selected: &str) -> AutoPairEdit {
    let mut text = String::with_capacity(open.len() + selected.len() + close.len());
    text.push_str(open);
    text.push_str(selected);
    text.push_str(close);
    AutoPairEdit::Replace {
        range,
        text,
        selected_range_relative: open.len()..open.len() + selected.len(),
    }
}

fn opening_normal_marker(input: &str) -> Option<char> {
    match input {
        "(" => Some(')'),
        "[" => Some(']'),
        "{" => Some('}'),
        "\"" => Some('"'),
        "'" => Some('\''),
        "（" => Some('）'),
        "【" => Some('】'),
        "《" => Some('》'),
        "「" => Some('」'),
        "『" => Some('』'),
        _ => None,
    }
}

fn closing_normal_marker(input: &str) -> Option<char> {
    match input {
        ")" => Some(')'),
        "]" => Some(']'),
        "}" => Some('}'),
        "\"" => Some('"'),
        "'" => Some('\''),
        "）" => Some('）'),
        "】" => Some('】'),
        "》" => Some('》'),
        "」" => Some('」'),
        "』" => Some('』'),
        _ => None,
    }
}

/// Only markers that are automatically paired allow skipping of the closing character; handwritten backticks should not be omitted along with the key presses.
fn markdown_closing_marker(input: &str) -> Option<char> {
    match input {
        "*" => Some('*'),
        "_" => Some('_'),
        "$" => Some('$'),
        _ => None,
    }
}

/// Handwritten backticks will be deleted one by one, and no longer treated as automatically generated empty characters.
fn empty_pair_range(
    source: &str,
    cursor: usize,
    normal: bool,
    markdown: bool,
) -> Option<Range<usize>> {
    if cursor == 0 || cursor >= source.len() || !source.is_char_boundary(cursor) {
        return None;
    }
    let previous = source[..cursor].chars().next_back()?;
    let next = source[cursor..].chars().next()?;
    let matches_normal = normal
        && matches!(
            (previous, next),
            ('(', ')')
                | ('[', ']')
                | ('{', '}')
                | ('"', '"')
                | ('\'', '\'')
                | ('（', '）')
                | ('【', '】')
                | ('《', '》')
                | ('「', '」')
                | ('『', '』')
        );
    let matches_markdown =
        markdown && previous == next && matches!(previous, '*' | '_' | '$' | '~' | '^');
    (matches_normal || matches_markdown)
        .then_some(cursor - previous.len_utf8()..cursor + next.len_utf8())
}
