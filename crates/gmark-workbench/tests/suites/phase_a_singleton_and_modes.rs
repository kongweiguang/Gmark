// @author kongweiguang

//! Phase A external tests: `Workbench::open_or_focus_singleton_item`, non-persistence strategies (`SingletonTool`/`Ephemeral`),
//! tab context-menu split disabling, `FormatId::SETTINGS` hiding the top format menu, and the status bar dynamically consuming `item.available_modes(cx)`.

#[allow(dead_code)]
use crate::common;

use std::borrow::Cow;
use std::path::PathBuf;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PaneItemId, PanePersistencePolicy,
    PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    i18n::I18nStrings,
};
use gmark_workbench::{
    CloseRequestOutcome, PaneSplitDirection, Workbench,
    chrome::{build_format_top_level_menu, build_view_mode_picker_overlay_localized},
    overlay::TransientOverlayState,
};
use gpui::{
    AnyView, App, AppContext as _, EmptyView, Entity, FocusHandle, Focusable as _, SharedString,
    TestAppContext, Window, point, px,
};

use common::{MockDocData, MockPaneItem, init_test_app};

struct ToolPaneView {
    focus: FocusHandle,
}

impl gpui::Render for ToolPaneView {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
    }
}

impl gpui::Focusable for ToolPaneView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

struct PolicyPaneItem {
    item_id: PaneItemId,
    format_id: FormatId,
    title: SharedString,
    policy: PanePersistencePolicy,
    capabilities: DocumentCapabilities,
    modes: Vec<DocumentModeOption>,
    active_mode: Option<DocumentMode>,
    view: Entity<ToolPaneView>,
}

impl PolicyPaneItem {
    fn build(
        format_id: FormatId,
        title: &'static str,
        policy: PanePersistencePolicy,
        capabilities: DocumentCapabilities,
        modes: Vec<DocumentModeOption>,
        active_mode: Option<DocumentMode>,
        cx: &mut App,
    ) -> AnyPaneItem {
        let view = cx.new(|cx| ToolPaneView {
            focus: cx.focus_handle(),
        });
        AnyPaneItem::new(Self {
            item_id: PaneItemId::new(),
            format_id,
            title: title.into(),
            policy,
            capabilities,
            modes,
            active_mode,
            view,
        })
    }
}

impl PaneItemHandle for PolicyPaneItem {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }
    fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }
    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        None
    }
    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }
    fn title(&self, _cx: &App) -> SharedString {
        self.title.clone()
    }
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }
    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        self.capabilities
    }
    fn available_modes(&self, _cx: &App) -> Vec<DocumentModeOption> {
        self.modes.clone()
    }
    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        self.active_mode
    }
    fn persistence_policy(&self) -> PanePersistencePolicy {
        self.policy.clone()
    }
    fn dispatch_command(
        &self,
        _cmd: DocumentCommand,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        CommandDispatchResult::Ignored
    }
    fn can_detach(&self, _cx: &App) -> DetachGuard {
        DetachGuard::Allowed
    }
    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id.clone(),
            file_path: None,
            shared_document_id: None,
            dirty: false,
            view_state: self.serialize_view_state(cx),
        }
    }
    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> Result<AnyPaneItem> {
        anyhow::bail!("tool item cannot fork")
    }
    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<PreparedSave> {
        Ok(PreparedSave::Unsupported("tool".to_owned()))
    }
    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }
    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }
    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }
    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        StatusBarContribution::default()
    }
    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }
    fn accessibility_snapshot(&self, _cx: &App) -> PaneAccessibilitySnapshot {
        PaneAccessibilitySnapshot::default()
    }
    fn dispatch_accessibility_action(
        &self,
        _action: PaneAccessibilityAction,
        _window: &mut Window,
        _cx: &mut App,
    ) -> bool {
        false
    }
    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState::default()
    }
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }
    fn view(&self) -> AnyView {
        self.view.clone().into()
    }
}

#[gpui::test]
fn singleton_tool_and_ephemeral_skip_session_and_closed_stack_and_disable_split(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (wb, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    visual_cx.update(|window, cx| {
        let doc = MockDocData::new(
            "README.md",
            "# Hello",
            Some(PathBuf::from("/tmp/README.md")),
            false,
        );
        let doc_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        let doc_tab = wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(doc_item.into_any(), cx)
                .expect("open doc")
        });

        let mut create_count = 0usize;
        let (settings_pane, settings_tab) = wb
            .update(cx, |this, cx| {
                this.open_or_focus_singleton_item(
                    "settings",
                    |_window, cx| {
                        create_count += 1;
                        Ok(PolicyPaneItem::build(
                            FormatId::SETTINGS,
                            "Settings",
                            PanePersistencePolicy::SingletonTool {
                                key: Cow::Borrowed("settings"),
                            },
                            // Intentionally set can_split_same_document=true to prove Workbench
                            // still disables splitting for any SingletonTool policy.
                            DocumentCapabilities {
                                can_split_same_document: true,
                                ..DocumentCapabilities::read_only_media()
                            },
                            Vec::new(),
                            None,
                            cx,
                        ))
                    },
                    window,
                    cx,
                )
            })
            .expect("open settings");
        assert_eq!(create_count, 1);

        // Switching back to README and invoking open_or_focus_singleton_item reuses existing tab.
        wb.update(cx, |this, cx| {
            this.set_active_tab(settings_pane, doc_tab, window, cx)
                .expect("focus doc");
            let (reused_pane, reused_tab) = this
                .open_or_focus_singleton_item(
                    "settings",
                    |_window, _cx| {
                        create_count += 1;
                        anyhow::bail!("factory must not be called when singleton already exists")
                    },
                    window,
                    cx,
                )
                .expect("focus existing settings");
            assert_eq!((reused_pane, reused_tab), (settings_pane, settings_tab));
        });
        assert_eq!(create_count, 1);

        // Also open an Ephemeral tab.
        let ephemeral_tab = wb.update(cx, |this, cx| {
            let item = PolicyPaneItem::build(
                FormatId::from_owned("preview_scratch".to_owned()),
                "Scratch",
                PanePersistencePolicy::Ephemeral,
                DocumentCapabilities::read_only_media(),
                Vec::new(),
                None,
                cx,
            );
            this.open_item_in_focused_pane(item, cx)
                .expect("open ephemeral")
        });

        // Session serialization skips both SingletonTool and Ephemeral, preserving only README.md.
        let session = wb.read(cx).serialize_session(cx);
        let total_persisted_tabs: usize = session.panes.values().map(|p| p.tabs.len()).sum();
        assert_eq!(total_persisted_tabs, 1);
        let persisted_tab = &session.panes.values().next().expect("pane").tabs[0];
        assert_eq!(persisted_tab.id, doc_tab.as_uuid());

        // Tab context menu disables split actions for SingletonTool.
        wb.update(cx, |this, cx| {
            this.set_active_tab(settings_pane, settings_tab, window, cx)
                .expect("activate settings");
            assert!(this.open_tab_context_menu(
                settings_pane,
                settings_tab,
                point(px(20.0), px(20.0)),
                cx,
            ));
            let Some(TransientOverlayState::ContextMenu(menu)) = this.overlays().transient() else {
                panic!("expected context menu");
            };
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "tab-ctx-split-right" && e.disabled)
            );
            assert!(
                menu.items
                    .iter()
                    .any(|e| e.id.as_ref() == "tab-ctx-split-down" && e.disabled)
            );

            // Programmatic fork split on SingletonTool is also rejected.
            assert!(
                this.split_focused(PaneSplitDirection::Right, true, None, window, cx)
                    .is_err()
            );

            // Closing SingletonTool & Ephemeral must NOT push them to closed_tabs.
            assert_eq!(
                this.request_close_tab(settings_pane, settings_tab, window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
            assert_eq!(
                this.request_close_tab(settings_pane, ephemeral_tab, window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
            assert!(this.closed_tabs().is_empty());
        });
    });
}

#[gpui::test]
fn settings_hides_format_menu_and_status_bar_consumes_dynamic_available_modes(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let strings = I18nStrings::en_us();
    assert!(build_format_top_level_menu(Some(FormatId::SETTINGS), None, &strings).is_none());
    assert_eq!(
        build_format_top_level_menu(Some(FormatId::JSON_LINES), None, &strings)
            .expect("jsonl menu")
            .label
            .as_ref(),
        "JSONL"
    );

    let (wb, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|_window, cx| {
        let custom_item = PolicyPaneItem::build(
            FormatId::from_owned("custom_diagram".to_owned()),
            "custom.diag",
            PanePersistencePolicy::SessionDocument,
            DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::source_text()
            },
            vec![
                DocumentModeOption::new(DocumentMode::Source, "Raw DSL"),
                DocumentModeOption::new(DocumentMode::Split, "Dual"),
                DocumentModeOption::new(DocumentMode::Preview, "Rendered"),
            ],
            Some(DocumentMode::Split),
            cx,
        );
        wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(custom_item, cx)
                .expect("open custom item");
        });

        let snapshot = wb.read(cx).chrome_snapshot(cx);
        assert_eq!(snapshot.active_mode, Some(DocumentMode::Split));
        let picker = build_view_mode_picker_overlay_localized(&snapshot, &strings);
        let entries: Vec<(&str, &str, bool)> = picker
            .options
            .iter()
            .map(|e| (e.id.as_ref(), e.label.as_ref(), e.disabled))
            .collect();
        assert_eq!(
            entries,
            vec![
                ("mode-live", "Live", true),
                ("mode-source", "Source", false),
                ("mode-split", "Split", false),
                ("mode-preview", "Preview", false),
            ]
        );
    });
    let _ = EmptyView;
}
