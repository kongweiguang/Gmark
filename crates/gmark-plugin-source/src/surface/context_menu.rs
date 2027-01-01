// @author kongweiguang

//! Right-click context menu builder and overlay request emitter for [`SourceSurfaceView`].
//!
//! Emits declarative `OverlayRequest::OpenContextMenu` payloads through `PaneItemEventSink`
//! so `Workbench` renders and positions the popup menu without coupling `gmark-plugin-source`
//! to shell overlay internals.

use std::collections::BTreeMap;

use gmark_plugin_sdk::{DocumentCommand, OverlayMenuEntry, OverlayRequest, PaneItemEvent};
use gmark_source_tools::SourceLanguage;
use gmark_ui::actions::{
    CodeReadingShortcutCommand, ShortcutCommand, format_shortcut_for_display,
    resolved_active_code_reading_shortcut_keys, resolved_shortcut_keys,
};
use gpui::{App, Context, Pixels, Point, SharedString, Window};

use crate::i18n;

use super::SourceSurfaceView;

/// The unique shortcut value derived from `gmark-ui` is displayed in the right-click menu of the source code, eliminating platform differences and mislabeling.
fn shortcut_label(command: ShortcutCommand) -> Option<SharedString> {
    resolved_shortcut_keys(&BTreeMap::new(), command)
        .first()
        .map(|raw| SharedString::from(format_shortcut_for_display(raw)))
}

/// Resolves code-reading shortcuts through the same active override registry as GPUI actions.
fn code_shortcut_label(cx: &App, command: CodeReadingShortcutCommand) -> Option<SharedString> {
    resolved_active_code_reading_shortcut_keys(cx, command)
        .first()
        .map(|raw| SharedString::from(format_shortcut_for_display(raw)))
}

/// Custom command ID for cutting the active source selection via context menu.
pub const SOURCE_CUT_COMMAND: &str = "source:cut";
/// Custom command ID for copying the active source selection via context menu.
pub const SOURCE_COPY_COMMAND: &str = "source:copy";
/// Custom command ID for pasting clipboard text at the source caret/selection via context menu.
pub const SOURCE_PASTE_COMMAND: &str = "source:paste";
/// Custom command ID for selecting the entire source document via context menu.
pub const SOURCE_SELECT_ALL_COMMAND: &str = "source:select_all";

impl SourceSurfaceView {
    /// Builds the localized context-menu entries reflecting current selection, read-only,
    /// formatting, and code-folding availability.
    #[must_use]
    pub fn build_context_menu_entries(&self, cx: &App) -> Vec<OverlayMenuEntry> {
        let zh = i18n::is_chinese(cx);
        let read_only = self.is_read_only();
        let has_selection = !self.document.selection().range().is_empty();
        let supports_builtin_format = matches!(
            self.source_language,
            SourceLanguage::Json | SourceLanguage::JsonLines
        );
        let can_format = !read_only && !self.is_paged() && supports_builtin_format;

        let fold_entry = self.build_fold_context_entry(zh);
        let mut entries = if let Some(provider) = &self.extra_context_menu_entries {
            let mut extra = provider(cx);
            extra.reserve(13);
            extra
        } else {
            Vec::with_capacity(13)
        };
        if !read_only {
            entries.push(OverlayMenuEntry {
                id: "source-ctx-undo".into(),
                label: SharedString::from(if zh { "撤销" } else { "Undo" }),
                shortcut: shortcut_label(ShortcutCommand::Undo),
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Undo),
            });
            entries.push(OverlayMenuEntry {
                id: "source-ctx-redo".into(),
                label: SharedString::from(if zh { "重做" } else { "Redo" }),
                shortcut: shortcut_label(ShortcutCommand::Redo),
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Redo),
            });
            entries.push(OverlayMenuEntry {
                id: "source-ctx-cut".into(),
                label: SharedString::from(if zh { "剪切" } else { "Cut" }),
                shortcut: shortcut_label(ShortcutCommand::Cut),
                disabled: !has_selection,
                danger: false,
                command: Some(DocumentCommand::Custom(SOURCE_CUT_COMMAND.to_owned())),
            });
        }
        entries.push(OverlayMenuEntry {
            id: "source-ctx-copy".into(),
            label: SharedString::from(if zh { "复制" } else { "Copy" }),
            shortcut: shortcut_label(ShortcutCommand::Copy),
            disabled: !has_selection,
            danger: false,
            command: Some(DocumentCommand::Custom(SOURCE_COPY_COMMAND.to_owned())),
        });
        if !read_only {
            entries.push(OverlayMenuEntry {
                id: "source-ctx-paste".into(),
                label: SharedString::from(if zh { "粘贴" } else { "Paste" }),
                shortcut: shortcut_label(ShortcutCommand::Paste),
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(SOURCE_PASTE_COMMAND.to_owned())),
            });
        }
        entries.push(OverlayMenuEntry {
            id: "source-ctx-select-all".into(),
            label: SharedString::from(if zh { "全选" } else { "Select All" }),
            shortcut: shortcut_label(ShortcutCommand::SelectAll),
            disabled: false,
            danger: false,
            command: Some(DocumentCommand::Custom(
                SOURCE_SELECT_ALL_COMMAND.to_owned(),
            )),
        });
        if !read_only {
            entries.push(OverlayMenuEntry {
                id: "source-ctx-format-document".into(),
                label: SharedString::from(if zh {
                    "格式化文档"
                } else {
                    "Format Document"
                }),
                shortcut: shortcut_label(ShortcutCommand::FormatDocument),
                disabled: !can_format,
                danger: false,
                command: Some(DocumentCommand::FormatDocument),
            });
        }
        entries.push(OverlayMenuEntry {
            id: "source-ctx-go-to-definition".into(),
            label: SharedString::from(if zh {
                "跳转到定义"
            } else {
                "Go to Definition"
            }),
            shortcut: code_shortcut_label(cx, CodeReadingShortcutCommand::GoToDefinition),
            disabled: self.source_language == SourceLanguage::PlainText,
            danger: false,
            command: Some(DocumentCommand::GoToDefinition),
        });
        entries.push(OverlayMenuEntry {
            id: "source-ctx-find-usages".into(),
            label: SharedString::from(if zh {
                "查找所有引用"
            } else {
                "Find Usages"
            }),
            shortcut: code_shortcut_label(cx, CodeReadingShortcutCommand::FindUsages),
            disabled: self.source_language == SourceLanguage::PlainText,
            danger: false,
            command: Some(DocumentCommand::FindUsages),
        });
        entries.push(OverlayMenuEntry {
            id: "source-ctx-toggle-read-only".into(),
            label: SharedString::from(if zh {
                "切换只读"
            } else {
                "Toggle Read-Only"
            }),
            shortcut: code_shortcut_label(cx, CodeReadingShortcutCommand::ToggleReadOnly),
            disabled: self.encoding_read_only_locked,
            danger: false,
            command: Some(DocumentCommand::ToggleReadOnly),
        });
        entries.push(OverlayMenuEntry {
            id: "source-ctx-toggle-soft-wrap".into(),
            label: SharedString::from(if zh {
                "切换自动换行"
            } else {
                "Toggle Soft Wrap"
            }),
            shortcut: code_shortcut_label(cx, CodeReadingShortcutCommand::ToggleSoftWrap),
            disabled: self.is_paged(),
            danger: false,
            command: Some(DocumentCommand::ToggleSoftWrap),
        });
        entries.push(OverlayMenuEntry {
            id: "source-ctx-go-to-line".into(),
            label: SharedString::from(if zh { "跳至行…" } else { "Go to Line…" }),
            shortcut: shortcut_label(ShortcutCommand::GoToLine),
            disabled: false,
            danger: false,
            command: Some(DocumentCommand::GoToLine),
        });
        entries.push(fold_entry);
        entries
    }

    /// Emits `OverlayRequest::OpenContextMenu` anchored at window coordinates `position`.
    ///
    /// Preserves an existing non-empty selection when right-clicking within it; otherwise moves
    /// the authoritative caret so fold and symbol actions target the clicked row and column.
    pub fn open_context_menu_at(
        &mut self,
        clicked_line: Option<usize>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(line) = clicked_line {
            let preserve_selection = !self.document.selection().range().is_empty()
                && self
                    .selected_lines
                    .as_ref()
                    .is_some_and(|range| range.contains(&line));
            if !preserve_selection {
                let _ = self.move_caret_to_window_position(line, position, window, cx);
            }
        }
        let items = self.build_context_menu_entries(cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenContextMenu {
                    title: None,
                    anchor_x: f32::from(position.x),
                    anchor_y: f32::from(position.y),
                    items,
                },
            },
            window,
            cx,
        );
        cx.notify();
    }

    fn build_fold_context_entry(&self, zh: bool) -> OverlayMenuEntry {
        if !self.folding_enabled {
            return OverlayMenuEntry {
                id: "source-ctx-fold".into(),
                label: SharedString::from(if zh { "折叠" } else { "Fold" }),
                shortcut: None,
                disabled: true,
                danger: false,
                command: Some(DocumentCommand::CollapseFold),
            };
        }
        if let Some(region) = self
            .fold_projection
            .region_at_or_enclosing(self.active_line)
        {
            let collapsed = self.fold_projection.is_collapsed(region.id);
            OverlayMenuEntry {
                id: if collapsed {
                    "source-ctx-unfold".into()
                } else {
                    "source-ctx-fold".into()
                },
                label: SharedString::from(match (zh, collapsed) {
                    (true, true) => "展开折叠",
                    (true, false) => "折叠",
                    (false, true) => "Unfold",
                    (false, false) => "Fold",
                }),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(if collapsed {
                    DocumentCommand::ExpandFold
                } else {
                    DocumentCommand::CollapseFold
                }),
            }
        } else {
            OverlayMenuEntry {
                id: "source-ctx-fold".into(),
                label: SharedString::from(if zh { "折叠" } else { "Fold" }),
                shortcut: None,
                disabled: true,
                danger: false,
                command: Some(DocumentCommand::CollapseFold),
            }
        }
    }
}
