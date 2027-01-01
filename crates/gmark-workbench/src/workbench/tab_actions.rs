// @author kongweiguang

//! Pane tab strip context menu construction, menu command execution, and the tab drag reorder/cross-pane move closed loop.

use gpui::{ClipboardItem, Context, Pixels, Point, SharedString, Window};
use uuid::Uuid;

use crate::contracts::{DocumentCommand, NoticeLevel, OverlayMenuEntry};
use crate::i18n::{current_i18n, is_chinese_strings};
use crate::overlay::{ContextMenuOverlay, TransientOverlayState};
use crate::pane_tree::{PaneId, PaneSplitDirection, TabId};

use super::Workbench;
use super::close::CloseRequestOutcome;

/// Internal command prefix used by the tab context menu inside `DocumentCommand::Custom`.
pub(super) const TAB_CONTEXT_COMMAND_PREFIX: &str = "wb:tab:";

impl Workbench {
    /// Open the context menu for the given tab, presented through the window-unique `OverlayStack::ContextMenu`.
    pub fn open_tab_context_menu(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(leaf) = self.pane_tree.pane(pane_id) else {
            return false;
        };
        let Some(tab_index) = leaf.tabs().iter().position(|entry| entry.tab_id == tab_id) else {
            return false;
        };
        let total = leaf.tabs().len();
        let has_others = total > 1;
        let has_right = tab_index + 1 < total;
        let tab_item = &leaf.tabs()[tab_index].item;
        let has_path = tab_item.file_path(cx).is_some();
        let is_singleton = tab_item.persistence_policy().singleton_key().is_some();
        let can_split = !is_singleton && tab_item.capabilities(cx).can_split_same_document;

        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let key = format!("{}:{}", pane_id.as_uuid(), tab_id.as_uuid());

        let item = |id: &'static str, label: String, action: &'static str, disabled: bool| {
            OverlayMenuEntry {
                id: id.into(),
                label: label.into(),
                shortcut: None,
                disabled,
                danger: false,
                command: (!disabled).then(|| {
                    DocumentCommand::Custom(format!("{TAB_CONTEXT_COMMAND_PREFIX}{action}:{key}"))
                }),
            }
        };

        let items = vec![
            item(
                "tab-ctx-close",
                strings.menu_close_tab.clone(),
                "close",
                false,
            ),
            item(
                "tab-ctx-close-others",
                if zh {
                    "关闭其他标签"
                } else {
                    "Close Other Tabs"
                }
                .to_owned(),
                "close_others",
                !has_others,
            ),
            item(
                "tab-ctx-close-right",
                if zh {
                    "关闭右侧标签"
                } else {
                    "Close Tabs to the Right"
                }
                .to_owned(),
                "close_right",
                !has_right,
            ),
            item(
                "tab-ctx-copy-path",
                if zh {
                    "复制文件路径"
                } else {
                    "Copy File Path"
                }
                .to_owned(),
                "copy_path",
                !has_path,
            ),
            item(
                "tab-ctx-split-right",
                strings.preferences_shortcut_split_right.clone(),
                "split_right",
                !can_split,
            ),
            item(
                "tab-ctx-split-down",
                strings.preferences_shortcut_split_down.clone(),
                "split_down",
                !can_split,
            ),
        ];

        self.open_transient(
            TransientOverlayState::ContextMenu(ContextMenuOverlay {
                title: None,
                anchor_x: f32::from(anchor.x),
                anchor_y: f32::from(anchor.y),
                items,
            }),
            cx,
        )
    }

    /// Consume the `wb:tab:<action>:<pane_uuid>:<tab_uuid>` directive dispatched by the tab context menu.
    pub(super) fn dispatch_tab_context_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rest) = raw.strip_prefix(TAB_CONTEXT_COMMAND_PREFIX) else {
            return false;
        };
        let mut parts = rest.splitn(3, ':');
        let (Some(action), Some(pane_str), Some(tab_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let (Ok(pane_uuid), Ok(tab_uuid)) = (Uuid::parse_str(pane_str), Uuid::parse_str(tab_str))
        else {
            return false;
        };
        let pane_id = PaneId::from_uuid(pane_uuid);
        let tab_id = TabId::from_uuid(tab_uuid);

        match action {
            "close" => {
                let _ = self.request_close_tab(pane_id, tab_id, window, cx);
                true
            }
            "close_others" => {
                let targets: Vec<TabId> = self
                    .pane_tree
                    .pane(pane_id)
                    .map(|leaf| {
                        leaf.tabs()
                            .iter()
                            .filter(|entry| entry.tab_id != tab_id)
                            .map(|entry| entry.tab_id)
                            .collect()
                    })
                    .unwrap_or_default();
                self.close_tab_batch(pane_id, &targets, window, cx);
                true
            }
            "close_right" => {
                let targets: Vec<TabId> = self
                    .pane_tree
                    .pane(pane_id)
                    .and_then(|leaf| {
                        let idx = leaf
                            .tabs()
                            .iter()
                            .position(|entry| entry.tab_id == tab_id)?;
                        Some(
                            leaf.tabs()[idx + 1..]
                                .iter()
                                .map(|entry| entry.tab_id)
                                .collect(),
                        )
                    })
                    .unwrap_or_default();
                self.close_tab_batch(pane_id, &targets, window, cx);
                true
            }
            "copy_path" => {
                if let Some(path) = self
                    .pane_tree
                    .tab(pane_id, tab_id)
                    .and_then(|entry| entry.item.file_path(cx))
                {
                    let display = path.display().to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(display.clone()));
                    let strings = current_i18n(cx);
                    let msg: SharedString = if is_chinese_strings(&strings) {
                        format!("已复制路径：{display}").into()
                    } else {
                        format!("Copied path: {display}").into()
                    };
                    self.push_notice(NoticeLevel::Info, msg, cx);
                }
                true
            }
            "split_right" => {
                if self.set_active_tab(pane_id, tab_id, window, cx).is_ok() {
                    let _ = self.split_focused(PaneSplitDirection::Right, true, None, window, cx);
                }
                true
            }
            "split_down" => {
                if self.set_active_tab(pane_id, tab_id, window, cx).is_ok() {
                    let _ = self.split_focused(PaneSplitDirection::Down, true, None, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    /// Handle tab drop: reorder within the same pane, or move across panes via `PaneTree::move_tab` ordered by the drop position.
    pub fn handle_tab_drop(
        &mut self,
        source_pane: PaneId,
        tab_id: TabId,
        target_pane: PaneId,
        target_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if source_pane == target_pane {
            let idx = target_index.unwrap_or_else(|| {
                self.pane_tree
                    .pane(target_pane)
                    .map_or(0, |leaf| leaf.len().saturating_sub(1))
            });
            let _ = self.reorder_tab(target_pane, tab_id, idx, cx);
            return;
        }
        match self.move_tab(source_pane, target_pane, tab_id, cx) {
            Ok(()) => {
                if let Some(idx) = target_index {
                    let _ = self.reorder_tab(target_pane, tab_id, idx, cx);
                }
                if let Some(item) = self.pane_tree.focused_item() {
                    let handle = item.focus_handle(cx);
                    window.focus(&handle, cx);
                }
            }
            Err(error) => {
                self.push_notice(
                    NoticeLevel::Warning,
                    SharedString::from(error.to_string()),
                    cx,
                );
            }
        }
    }

    fn close_tab_batch(
        &mut self,
        pane_id: PaneId,
        targets: &[TabId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for &target_tab in targets {
            let outcome = self.request_close_tab(pane_id, target_tab, window, cx);
            if outcome != CloseRequestOutcome::ClosedImmediately {
                break;
            }
        }
    }
}
