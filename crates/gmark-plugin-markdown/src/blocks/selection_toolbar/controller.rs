// @author kongweiguang

use super::*;

impl Block {
    pub fn refresh_selection_toolbar(&mut self) {
        let Some(range) = self.selection_toolbar_range() else {
            self.selection_toolbar_dismissed_range = None;
            self.selection_toolbar_keyboard_active = false;
            self.selection_toolbar_overflow_open = false;
            self.selection_toolbar_type_menu_open = false;
            return;
        };
        if self.selection_toolbar_dismissed_range.as_ref() != Some(&range) {
            self.selection_toolbar_dismissed_range = None;
        }
    }

    /// The overlay that hides the pointer during drag selection or IME pre-editing is designed to allow for the completion of selection gestures and combined input operations.
    pub fn selection_toolbar_visible(&self) -> bool {
        if self.is_selecting || self.has_ime_composition() {
            return false;
        }
        let Some(range) = self.selection_toolbar_range() else {
            return false;
        };
        self.selection_toolbar_dismissed_range.as_ref() != Some(&range)
    }

    /// The overlay geometry is used for navigation only when the corresponding viewport has been measured; single contexts without a mount do not depend on the global state of the window.
    pub fn handle_selection_toolbar_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.refresh_selection_toolbar();
        if !self.selection_toolbar_visible() {
            return false;
        }
        if self.selection_toolbar_viewport.is_some() {
            let geometry = self.selection_toolbar_geometry(
                window.viewport_size(),
                cx.global::<I18nManager>().current_language_id(),
            );
            if geometry == SelectionToolbarGeometry::Hidden {
                self.selection_toolbar_keyboard_active = false;
                cx.notify();
                return false;
            }
        }
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key.eq_ignore_ascii_case("f10")
            && modifiers.alt
            && !modifiers.control
            && !modifiers.platform
            && !modifiers.shift
        {
            self.selection_toolbar_keyboard_active = true;
            self.selection_toolbar_keyboard_index = 0;
            cx.notify();
            return true;
        }
        if self.selection_toolbar_keyboard_active {
            let commands = ToolbarCommand::PRIMARY
                .into_iter()
                .filter(|command| {
                    (*command != ToolbarCommand::BlockType || !self.is_table_cell())
                        && self.selection_toolbar_command_available(*command)
                })
                .collect::<Vec<_>>();
            if commands.is_empty() {
                self.selection_toolbar_keyboard_active = false;
                return false;
            }
            self.selection_toolbar_keyboard_index = self
                .selection_toolbar_keyboard_index
                .min(commands.len() - 1);
            match event.keystroke.key.as_str() {
                "left" | "up" => {
                    self.selection_toolbar_keyboard_index =
                        if self.selection_toolbar_keyboard_index == 0 {
                            commands.len() - 1
                        } else {
                            self.selection_toolbar_keyboard_index - 1
                        };
                }
                "right" | "down" => {
                    self.selection_toolbar_keyboard_index =
                        (self.selection_toolbar_keyboard_index + 1) % commands.len();
                }
                "home" => self.selection_toolbar_keyboard_index = 0,
                "end" => self.selection_toolbar_keyboard_index = commands.len() - 1,
                "enter" | "space" => self.invoke_selection_toolbar_command(
                    commands[self.selection_toolbar_keyboard_index],
                    window,
                    cx,
                ),
                "escape" => self.selection_toolbar_keyboard_active = false,
                _ => return false,
            }
            cx.notify();
            return true;
        }
        if event.keystroke.key != "escape" {
            return false;
        }
        let Some(range) = self.selection_toolbar_range() else {
            return false;
        };
        self.selection_toolbar_dismissed_range = Some(range);
        self.selection_toolbar_keyboard_active = false;
        self.selection_toolbar_overflow_open = false;
        self.selection_toolbar_type_menu_open = false;
        cx.notify();
        true
    }

    /// Query whether the inline format of the specified row is activated in the current valid selection (for reuse in floating format bars and regression testing).
    #[must_use]
    pub fn is_selection_format_active(&self, format: InlineFormat) -> bool {
        let command = match format {
            InlineFormat::Bold => ToolbarCommand::Bold,
            InlineFormat::Italic => ToolbarCommand::Italic,
            InlineFormat::Strikethrough => ToolbarCommand::Strikethrough,
            InlineFormat::Underline => ToolbarCommand::Underline,
            InlineFormat::Highlight => ToolbarCommand::Highlight,
            InlineFormat::Superscript => ToolbarCommand::Superscript,
            InlineFormat::Subscript => ToolbarCommand::Subscript,
            InlineFormat::Code => ToolbarCommand::Code,
        };
        self.selection_toolbar_command_active(command)
    }

    /// Check whether the current valid selection contains inline links.
    #[must_use]
    pub fn is_selection_link_active(&self) -> bool {
        self.selection_toolbar_command_active(ToolbarCommand::Link)
    }

    pub(super) fn selection_toolbar_command_active(&self, command: ToolbarCommand) -> bool {
        let Some(range) = self.selection_toolbar_range() else {
            return false;
        };
        match command {
            ToolbarCommand::BlockType => self.selection_toolbar_type_menu_open,
            ToolbarCommand::Bold => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Bold),
            ToolbarCommand::Italic => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Italic),
            ToolbarCommand::Strikethrough => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Strikethrough),
            ToolbarCommand::Code => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Code),
            ToolbarCommand::Underline => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Underline),
            ToolbarCommand::Highlight => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Highlight),
            ToolbarCommand::Superscript => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Superscript),
            ToolbarCommand::Subscript => self
                .record
                .title
                .selection_has_style(range, StyleFlag::Subscript),
            ToolbarCommand::InlineMath => self.render_cache.spans().iter().any(|span| {
                span.math.is_some() && span.range.start < range.end && range.start < span.range.end
            }),
            ToolbarCommand::Link => self.record.title.selection_has_link(range),
            ToolbarCommand::Overflow => self.selection_toolbar_overflow_open,
            ToolbarCommand::ClearFormatting => false,
        }
    }

    pub(super) fn selection_toolbar_command_available(&self, command: ToolbarCommand) -> bool {
        if command == ToolbarCommand::BlockType {
            return self.editor_selection_range.is_none()
                && !self.is_table_cell()
                && EditingCommandId::for_block_kind(&self.kind()).is_some();
        }
        let Some(id) = command.editing_command() else {
            return true;
        };
        if !INLINE_COMMANDS.contains(&id) {
            return false;
        }
        id.is_available(self.editing_command_context())
    }

    pub(super) fn apply_selection_toolbar_command(
        &mut self,
        command: ToolbarCommand,
        cx: &mut Context<Self>,
    ) {
        match command {
            ToolbarCommand::BlockType => {
                self.selection_toolbar_type_menu_open = !self.selection_toolbar_type_menu_open;
                self.selection_toolbar_overflow_open = false;
                cx.notify();
                return;
            }
            ToolbarCommand::Bold => self.toggle_inline_format(InlineFormat::Bold, cx),
            ToolbarCommand::Italic => self.toggle_inline_format(InlineFormat::Italic, cx),
            ToolbarCommand::Strikethrough => {
                self.toggle_inline_format(InlineFormat::Strikethrough, cx)
            }
            ToolbarCommand::Code => self.toggle_inline_format(InlineFormat::Code, cx),
            ToolbarCommand::Link => self.toggle_inline_link(cx),
            ToolbarCommand::Underline => self.toggle_inline_format(InlineFormat::Underline, cx),
            ToolbarCommand::Highlight => self.toggle_inline_format(InlineFormat::Highlight, cx),
            ToolbarCommand::Superscript => self.toggle_inline_format(InlineFormat::Superscript, cx),
            ToolbarCommand::Subscript => self.toggle_inline_format(InlineFormat::Subscript, cx),
            ToolbarCommand::InlineMath => {
                self.insert_inline_math(cx);
            }
            ToolbarCommand::ClearFormatting => self.clear_inline_formatting(cx),
            ToolbarCommand::Overflow => {
                self.selection_toolbar_overflow_open = !self.selection_toolbar_overflow_open;
                self.selection_toolbar_type_menu_open = false;
                cx.notify();
                return;
            }
        }
        self.selection_toolbar_overflow_open = false;
        self.selection_toolbar_type_menu_open = false;
    }

    pub(super) fn invoke_selection_toolbar_command(
        &mut self,
        command: ToolbarCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor_selection_range.is_some()
            && let Some(command_id) = command.editing_command()
            && command_id.is_available(EditingContext {
                selection: EditingSelectionContext::AcrossBlocks,
                ..self.editing_command_context()
            })
        {
            self.selection_toolbar_overflow_open = false;
            self.selection_toolbar_type_menu_open = false;
            cx.emit(BlockEvent::RequestEditingCommand {
                command: command_id,
            });
            cx.notify();
            return;
        }
        if command == ToolbarCommand::Link {
            self.open_selection_link_editor(window, cx);
        } else {
            self.apply_selection_toolbar_command(command, cx);
        }
    }
}
