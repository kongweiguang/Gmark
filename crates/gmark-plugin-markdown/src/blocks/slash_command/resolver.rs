// @author kongweiguang

use super::snippets::{boundary_available_index, selected_available_index, slash_menu_child_index};
use super::*;

pub(super) fn slash_menu_surface_bounds(
    kind: &BlockKind,
    text_bounds: Option<Bounds<Pixels>>,
    visual_bounds: Option<Bounds<Pixels>>,
) -> Option<(Bounds<Pixels>, bool)> {
    // In Mermaid's Source/Split, after generating a text layout, the Preview may still retain the
    // lastBounds. Block operations are performed on the entire workbench, and it is essential to
    // anchor the visual shell firmly in place. The cursor cannot drift to the bottom of the block
    // along with the old caret.
    if kind == &BlockKind::MermaidBlock
        && let Some(bounds) = visual_bounds
    {
        return Some((bounds, true));
    }
    if let Some(bounds) = text_bounds {
        return Some((bounds, false));
    }
    None
}

pub(super) fn block_gutter_container_inset(
    in_callout: bool,
    in_footnote: bool,
    rendered_content_inset: f32,
    callout_shell_inset: f32,
    footnote_shell_inset: f32,
) -> f32 {
    let callout_inset = if in_callout {
        rendered_content_inset + callout_shell_inset
    } else {
        0.0
    };
    let footnote_inset = if in_footnote {
        rendered_content_inset + footnote_shell_inset
    } else {
        0.0
    };
    callout_inset + footnote_inset
}

pub(super) fn block_gutter_represents_semantic_block(
    kind: &BlockKind,
    in_callout: bool,
    in_footnote: bool,
) -> bool {
    if in_footnote {
        kind.is_footnote_definition()
    } else if in_callout {
        kind.is_callout()
    } else {
        true
    }
}

impl Block {
    pub fn dismiss_slash_menu(&mut self) -> bool {
        let Some(state) = self.slash_menu.take() else {
            return false;
        };
        self.slash_menu_dismissed_query = Some(state.query);
        true
    }

    pub fn editing_command_context(&self) -> EditingContext {
        let block = if self.is_table_cell() {
            EditingBlockContext::TableCell
        } else {
            match self.kind() {
                BlockKind::Paragraph
                | BlockKind::Heading { .. }
                | BlockKind::HeadingListItem { .. }
                | BlockKind::BulletedListItem
                | BlockKind::NumberedListItem
                | BlockKind::TaskListItem { .. }
                | BlockKind::Quote
                | BlockKind::Callout(_)
                | BlockKind::FootnoteDefinition => EditingBlockContext::RichText,
                BlockKind::RawMarkdown | BlockKind::Comment | BlockKind::HtmlBlock => {
                    EditingBlockContext::Raw
                }
                BlockKind::CodeBlock { .. } => EditingBlockContext::Code,
                BlockKind::MathBlock | BlockKind::MermaidBlock => EditingBlockContext::Math,
                BlockKind::Table | BlockKind::Separator => EditingBlockContext::Structural,
            }
        };
        let selection = if self.editor_selection_range.is_some() {
            EditingSelectionContext::AcrossBlocks
        } else if self.selected_range.is_empty() {
            EditingSelectionContext::None
        } else {
            EditingSelectionContext::WithinBlock
        };
        EditingContext {
            view_mode: EditingViewMode::Rendered,
            block,
            selection,
            read_only: self.is_read_only(),
            sibling_index: self.structural_sibling_index,
            sibling_count: self.structural_sibling_count,
        }
    }

    pub fn supports_slash_commands(&self) -> bool {
        !self.is_read_only()
            && !self.uses_raw_text_editing()
            && !self.is_table_cell()
            && matches!(
                self.kind(),
                BlockKind::Paragraph
                    | BlockKind::Heading { .. }
                    | BlockKind::HeadingListItem { .. }
                    | BlockKind::BulletedListItem
                    | BlockKind::NumberedListItem
                    | BlockKind::TaskListItem { .. }
                    | BlockKind::Quote
                    | BlockKind::Callout(_)
            )
    }

    fn current_slash_query(&self) -> Option<(std::ops::Range<usize>, String)> {
        if !self.supports_slash_commands()
            || self.editor_selection_range.is_some()
            || !self.selected_range.is_empty()
        {
            return None;
        }
        let composing = self.has_ime_composition();
        if !composing && self.marked_range.is_some() {
            return None;
        }
        let text_with_ime = self.display_text_with_ime();
        let text = text_with_ime.as_ref();
        let cursor = if composing {
            self.ime_render_selection(&crate::blocks::BlockImeCompositionOwner::BlockText)
                .map(|(range, _)| range.end.min(text.len()))
                .unwrap_or(text.len())
        } else {
            self.selected_range.end.min(text.len())
        };
        let before_cursor = text.get(..cursor)?;
        let slash = before_cursor.rfind('/')?;
        if slash > 0
            && !before_cursor[..slash]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            return None;
        }
        let query = &before_cursor[slash + 1..];
        if query.len() > MAX_SLASH_QUERY_BYTES || query.contains(['\n', '\r']) {
            return None;
        }
        let trigger_end = if composing {
            self.selected_range.end.min(self.display_text().len())
        } else {
            cursor
        };
        let trigger_start = slash.min(trigger_end);
        Some((trigger_start..trigger_end, query.to_owned()))
    }

    pub fn refresh_slash_menu(&mut self, cx: &App) {
        if self
            .slash_menu
            .as_ref()
            .is_some_and(|state| state.structural_revision != self.structural_context_revision)
        {
            self.slash_menu = None;
            self.slash_menu_dismissed_query = None;
        }
        let snippet_generation = MarkdownSnippetProvider::generation(cx);
        if let Some(state) = self.slash_menu.as_ref()
            && let Some(expected) = state.programmatic_text.as_deref()
        {
            let still_valid = !self.is_read_only()
                && (state.programmatic_allow_raw || !self.uses_raw_text_editing())
                && !self.is_table_cell()
                && self.marked_range.is_none()
                && self.selected_range.is_empty()
                && self.cursor_offset() == state.trigger_range.end
                && self.display_text() == expected;
            if still_valid {
                if state.programmatic_include_snippets
                    && state.snippet_generation != snippet_generation
                {
                    let allow_raw = state.programmatic_allow_raw;
                    let include_recent = state.recent_count > 0;
                    let commands = if allow_raw {
                        &BLOCK_MENU_COMMANDS[..]
                    } else {
                        &SLASH_COMMANDS[..]
                    };
                    self.open_programmatic_command_menu(
                        commands,
                        include_recent,
                        allow_raw,
                        true,
                        cx,
                    );
                }
                return;
            }
            self.slash_menu = None;
        }
        let Some((trigger_range, query)) = self.current_slash_query() else {
            self.slash_menu = None;
            self.slash_menu_dismissed_query = None;
            return;
        };
        if self.slash_menu_dismissed_query.as_deref() == Some(&query) {
            self.slash_menu = None;
            return;
        }
        self.slash_menu_dismissed_query = None;
        if self.slash_menu.as_ref().is_some_and(|state| {
            state.query == query
                && state.trigger_range == trigger_range
                && state.snippet_generation == snippet_generation
        }) {
            return;
        }
        let md_snippets = MarkdownSnippetProvider::markdown_entries(cx);
        let (filtered_commands, filtered_snippets, recent_count) = if query.trim().is_empty() {
            let recent = EditingCommandHistory::recent(cx);
            let commands = recent
                .iter()
                .copied()
                .chain(
                    SLASH_COMMANDS
                        .into_iter()
                        .filter(|cmd| !recent.contains(cmd)),
                )
                .collect::<Vec<_>>();
            (commands, md_snippets, recent.len())
        } else {
            (
                filter_slash_commands(&query),
                snippets::filter_markdown_snippets(&md_snippets, &query),
                0,
            )
        };
        let filtered = filtered_commands
            .iter()
            .copied()
            .map(SlashMenuEntry::BuiltIn)
            .chain(filtered_snippets.into_iter().map(SlashMenuEntry::Snippet))
            .collect::<Vec<_>>();
        let selected =
            boundary_available_index(&filtered, false, self.editing_command_context()).unwrap_or(0);
        self.slash_menu = Some(SlashMenuState {
            filtered,
            filtered_commands,
            query,
            selected,
            trigger_range,
            recent_count,
            programmatic_text: None,
            programmatic_allow_raw: false,
            programmatic_include_snippets: false,
            structural_revision: self.structural_context_revision,
            snippet_generation,
        });
        self.ensure_slash_menu_scroll_handle()
            .set_offset(point(px(0.0), px(0.0)));
    }

    fn open_programmatic_command_menu(
        &mut self,
        commands: &[EditingCommandId],
        include_recent: bool,
        allow_raw_block: bool,
        include_snippets: bool,
        cx: &App,
    ) {
        if self.is_read_only()
            || (!allow_raw_block && self.uses_raw_text_editing())
            || self.is_table_cell()
        {
            return;
        }
        let recent = if include_recent {
            EditingCommandHistory::recent(cx)
        } else {
            Default::default()
        };
        let recent_count = recent.len();
        let filtered_commands = recent
            .iter()
            .copied()
            .chain(commands.iter().copied().filter(|cmd| !recent.contains(cmd)))
            .collect::<Vec<_>>();
        let snippet_generation = MarkdownSnippetProvider::generation(cx);
        let snippet_entries = if include_snippets {
            MarkdownSnippetProvider::markdown_entries(cx)
        } else {
            Vec::new()
        };
        let filtered = filtered_commands
            .iter()
            .copied()
            .map(SlashMenuEntry::BuiltIn)
            .chain(snippet_entries.into_iter().map(SlashMenuEntry::Snippet))
            .collect::<Vec<_>>();
        let cursor = self.cursor_offset();
        let selected =
            boundary_available_index(&filtered, false, self.editing_command_context()).unwrap_or(0);
        self.slash_menu = Some(SlashMenuState {
            query: String::new(),
            filtered,
            filtered_commands,
            selected,
            trigger_range: cursor..cursor,
            recent_count,
            programmatic_text: Some(self.display_text().to_string()),
            programmatic_allow_raw: allow_raw_block,
            programmatic_include_snippets: include_snippets,
            structural_revision: self.structural_context_revision,
            snippet_generation,
        });
        self.ensure_slash_menu_scroll_handle()
            .set_offset(point(px(0.0), px(0.0)));
        self.slash_menu_dismissed_query = None;
    }

    pub fn open_block_action_menu(&mut self, cx: &App) {
        self.open_programmatic_command_menu(&BLOCK_MENU_COMMANDS, false, true, false, cx);
    }

    /// Explicitly activate the `/` menu for insertion and conversion commands (accessible via the left Gutter `+` button, as well as through test mode).
    pub fn open_insert_command_menu(&mut self, cx: &App) {
        self.open_programmatic_command_menu(&SLASH_COMMANDS, true, false, true, cx);
    }

    /// Returns the list of built-in candidate commands after filtering by the current `/` menu (backward compatible with the read-only interface).
    #[must_use]
    pub fn slash_menu_filtered_commands(&self) -> &[SlashCommand] {
        self.slash_menu
            .as_ref()
            .map(|state| state.filtered_commands.as_slice())
            .unwrap_or(&[])
    }

    /// Return all candidate items filtered by the current `/` menu (including built-in commands and declarative fragments).
    #[must_use]
    pub fn slash_menu_filtered_entries(&self) -> &[SlashMenuEntry] {
        self.slash_menu
            .as_ref()
            .map(|state| state.filtered.as_slice())
            .unwrap_or(&[])
    }

    pub fn handle_slash_menu_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        self.refresh_slash_menu(cx);
        let composing = self.has_ime_composition();
        let context = self.editing_command_context();
        let Some(state) = self.slash_menu.as_mut() else {
            return false;
        };
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt || modifiers.function {
            return false;
        }
        let navigated = match event.keystroke.key.as_str() {
            "up" if !state.filtered.is_empty() => {
                state.selected =
                    selected_available_index(&state.filtered, state.selected, -1, context)
                        .unwrap_or(state.selected);
                true
            }
            "down" if !state.filtered.is_empty() => {
                state.selected =
                    selected_available_index(&state.filtered, state.selected, 1, context)
                        .unwrap_or(state.selected);
                true
            }
            "home" if !state.filtered.is_empty() => {
                state.selected = boundary_available_index(&state.filtered, false, context)
                    .unwrap_or(state.selected);
                true
            }
            "end" if !state.filtered.is_empty() => {
                state.selected = boundary_available_index(&state.filtered, true, context)
                    .unwrap_or(state.selected);
                true
            }
            "enter" | "tab" => {
                // During the IME combination period, pressing Enter will trigger submission, thereby avoiding any attempts to preempt the process of selecting a candidate for confirmation.
                if event.keystroke.key == "enter" && composing {
                    return false;
                }
                let entry = state
                    .filtered
                    .get(state.selected)
                    .filter(|entry| entry.is_available(context))
                    .cloned();
                if let Some(entry) = entry {
                    let trigger_range = state.trigger_range.clone();
                    self.choose_slash_entry(entry, trigger_range, cx);
                    return true;
                }
                // If no candidates are available, the menu will be immediately dismissed and the user will be allowed to proceed. Enter/Tab keys will not be ignored, and normal line wraps or indentations will not be discarded.
                self.slash_menu_dismissed_query = Some(state.query.clone());
                self.slash_menu = None;
                cx.notify();
                return false;
            }
            "escape" => {
                self.slash_menu_dismissed_query = Some(state.query.clone());
                self.slash_menu = None;
                false
            }
            _ => return false,
        };
        if navigated && let Some(state) = self.slash_menu.as_ref() {
            let index = slash_menu_child_index(state, state.selected);
            self.ensure_slash_menu_scroll_handle().scroll_to_item(index);
        }
        cx.notify();
        true
    }

    /// GPUI may dispatch Enter as the `Newline` action before the raw key-down
    /// listener. Keep Slash selection on the same command path in both cases.
    pub fn commit_slash_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.has_ime_composition() {
            return false;
        }
        self.refresh_slash_menu(cx);
        let context = self.editing_command_context();
        let Some((entry, trigger_range)) = self.slash_menu.as_ref().and_then(|state| {
            state
                .filtered
                .get(state.selected)
                .filter(|entry| entry.is_available(context))
                .cloned()
                .map(|entry| (entry, state.trigger_range.clone()))
        }) else {
            if self.dismiss_slash_menu() {
                cx.notify();
            }
            return false;
        };
        self.choose_slash_entry(entry, trigger_range, cx);
        true
    }

    pub(super) fn choose_slash_entry(
        &mut self,
        entry: SlashMenuEntry,
        trigger_range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        match entry {
            SlashMenuEntry::BuiltIn(command) => {
                self.choose_slash_command(command, trigger_range, cx)
            }
            SlashMenuEntry::Snippet(snippet) => {
                self.choose_slash_snippet(snippet, trigger_range, cx)
            }
        }
    }

    pub(super) fn choose_slash_command(
        &mut self,
        command: SlashCommand,
        trigger_range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        self.slash_menu = None;
        self.slash_menu_dismissed_query = None;
        cx.emit(BlockEvent::RequestSlashCommand {
            command,
            trigger_range,
        });
        cx.notify();
    }

    pub(super) fn choose_slash_snippet(
        &mut self,
        entry: gmark_config::SnippetEntry,
        trigger_range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        self.slash_menu = None;
        self.slash_menu_dismissed_query = None;
        let Some(latest) = MarkdownSnippetProvider::find_markdown_entry(&entry.qualified_id, cx)
        else {
            cx.notify();
            return;
        };
        cx.emit(BlockEvent::RequestInsertSnippet {
            entry: latest,
            trigger_range,
        });
        cx.notify();
    }
}
