// @author kongweiguang

//! BUG-07 表现层闭环与底部状态栏集成测试：
//! - 多窗格共享同一文档但各自持有独立视图模式、光标与行尾元数据，状态栏随焦点窗格实时切换；
//! - 共享文档视图计数唯一落位于底部状态栏，Tab 栏与正文之间绝不插入常驻条；
//! - 模式切换与行尾选择器统一经 `OverlayStack` 触发（互斥、Escape 收起并恢复原焦点）。

mod common;

use std::path::PathBuf;

use anyhow::Result;
use gmark_application::workflows::CloseTargetScope;
use gmark_config::{ResolvedVisualPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gmark_document_runtime::DocumentId;
use gmark_ui::{
    accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot},
    i18n::I18nStrings,
    theme::ThemeManager,
};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, ModalDialogState, OutlineContribution, OverlayDismissOutcome, PaneItemHandle,
    PaneItemId, PaneSplitDirection, PreparedSave, SaveMode, StatusBarContribution,
    StatusBarSegment, TransientOverlayState, UnsavedChangesModal, Workbench,
    chrome::{
        StandardChromeSlot, open_line_ending_picker, open_view_mode_picker,
        status_bar_surface_style, summarize_status_bar_localized,
    },
    pane_tab_strip_metrics,
};
use gpui::{AnyView, App, FocusHandle, Focusable, SharedString, TestAppContext, Window};

use common::{MockDocData, MockPaneItem, init_test_app};

/// 包装 `MockPaneItem` 并提供自定义完整 `StatusBarContribution` 的测试适配器。
#[derive(Clone)]
struct StatusOverridePaneItem {
    inner: MockPaneItem,
    contribution: StatusBarContribution,
}

impl PaneItemHandle for StatusOverridePaneItem {
    fn item_id(&self) -> PaneItemId {
        self.inner.item_id()
    }

    fn format_id(&self) -> FormatId {
        self.inner.format_id()
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.inner.file_path(cx)
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.inner.shared_document_id(cx)
    }

    fn title(&self, cx: &App) -> SharedString {
        self.inner.title(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.inner.is_dirty(cx)
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.inner.capabilities(cx)
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.inner.dispatch_command(cmd, window, cx)
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.inner.can_detach(cx)
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        self.inner.detach_state(cx)
    }

    fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        self.inner.fork_view(window, cx)
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.inner.prepare_save(mode, window, cx)
    }

    fn discard_unsaved(&self, leases: usize, cx: &mut App) -> Result<DiscardOutcome> {
        self.inner.discard_unsaved(leases, cx)
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.inner.checkpoint_discarded_recovery(cx)
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.inner.reload_from_disk(cx)
    }

    fn status_bar_contribution(&self, _cx: &App) -> StatusBarContribution {
        self.contribution.clone()
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.inner.outline_contribution(cx)
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        self.inner.accessibility_snapshot(cx)
    }

    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.inner.dispatch_accessibility_action(action, window, cx)
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.inner.serialize_view_state(cx)
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.inner.focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.inner.view()
    }
}

#[gpui::test]
fn bug07_status_bar_tracks_focused_pane_independently_without_secondary_bar(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let shared_doc = MockDocData::new("architecture.md", "# Arch", None, false);
    let (pane_left, pane_right) = visual_cx.update(|window, cx| {
        let slot = StandardChromeSlot::for_workbench(workbench.downgrade());
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(Box::new(slot), cx);
        });

        let left_item = StatusOverridePaneItem {
            inner: MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                shared_doc.clone(),
                "source",
                None,
                cx,
            ),
            contribution: StatusBarContribution {
                mode_label: Some("source".into()),
                cursor_line: Some(4),
                cursor_column: Some(9),
                selection_chars: None,
                encoding_label: Some("UTF-8".into()),
                line_ending_label: Some("LF".into()),
                word_count: Some(128),
                language_label: Some("Markdown".into()),
                read_only: false,
                custom_segments: vec![StatusBarSegment {
                    id: "recovery".into(),
                    label: "Recovered".into(),
                    tooltip: Some("Restored from local recovery snapshot".into()),
                }],
            },
        };
        let right_item = StatusOverridePaneItem {
            inner: MockPaneItem::create(
                FormatId::MARKDOWN,
                DocumentCapabilities::markdown(),
                shared_doc,
                "live",
                None,
                cx,
            ),
            contribution: StatusBarContribution {
                mode_label: Some("live".into()),
                cursor_line: Some(22),
                cursor_column: Some(3),
                selection_chars: Some(14),
                encoding_label: Some("UTF-8".into()),
                line_ending_label: Some("CRLF".into()),
                word_count: Some(128),
                language_label: Some("Markdown".into()),
                read_only: false,
                custom_segments: Vec::new(),
            },
        };

        workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, AnyPaneItem::new(left_item), true, cx)
                .expect("open left");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(right, AnyPaneItem::new(right_item), true, cx)
                .expect("open right");
            (left, right)
        })
    });

    visual_cx.run_until_parked();

    // 聚焦左窗格：验证状态栏独立反映左窗格的源码模式、行尾、光标、恢复段与共享视图数。
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_left, window, cx).expect("focus left");
            let en = I18nStrings::en_us();
            let snapshot = wb.chrome_snapshot(cx);
            let summary = summarize_status_bar_localized(&snapshot, &en);
            assert_eq!(
                summary.mode_label.as_ref().map(AsRef::as_ref),
                Some(en.status_bar_mode_source.as_str())
            );
            assert_eq!(
                summary.cursor_text.as_ref().map(AsRef::as_ref),
                Some("Ln 4, Col 9")
            );
            assert_eq!(
                summary.encoding_label.as_ref().map(AsRef::as_ref),
                Some("UTF-8")
            );
            assert_eq!(
                summary.line_ending_label.as_ref().map(AsRef::as_ref),
                Some("LF")
            );
            assert_eq!(
                summary.word_count_text.as_ref().map(AsRef::as_ref),
                Some("128 chars")
            );
            assert_eq!(
                summary.shared_views_label.as_ref().map(AsRef::as_ref),
                Some("Shared · 2 views")
            );
            assert_eq!(
                summary.custom_segment_labels,
                vec![SharedString::from("Recovered")]
            );

            // 严禁在 Tab 栏与正文之间新增常驻条。
            let left_leaf = wb.pane_tree().pane(pane_left).expect("left leaf");
            let tab_metrics = pane_tab_strip_metrics(left_leaf, cx);
            assert!(!tab_metrics.has_secondary_chrome_bar);
            assert!(!tab_metrics.active_surface_protrudes_into_body);
        });
    });
    visual_cx.run_until_parked();

    // 聚焦右窗格：状态栏切换为右窗格的 Live 模式、CRLF 与选区计数，且不篡改左窗格。
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
            let en = I18nStrings::en_us();
            let snapshot = wb.chrome_snapshot(cx);
            let summary = summarize_status_bar_localized(&snapshot, &en);
            assert_eq!(
                summary.mode_label.as_ref().map(AsRef::as_ref),
                Some(en.status_bar_mode_rendered.as_str())
            );
            assert_eq!(
                summary.cursor_text.as_ref().map(AsRef::as_ref),
                Some("Ln 22, Col 3")
            );
            assert_eq!(
                summary.line_ending_label.as_ref().map(AsRef::as_ref),
                Some("CRLF")
            );
            assert_eq!(
                summary.word_count_text.as_ref().map(AsRef::as_ref),
                Some("14/128 chars")
            );
            assert_eq!(
                summary.shared_views_label.as_ref().map(AsRef::as_ref),
                Some("Shared · 2 views")
            );
            assert!(summary.custom_segment_labels.is_empty());
        });
    });
    visual_cx.run_until_parked();
}

#[gpui::test]
fn status_bar_pickers_route_through_overlay_stack_and_respect_capabilities(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));

    let md_doc = MockDocData::new("guide.md", "# Guide", None, false);
    let img_doc = MockDocData::new("logo.png", "", None, false);

    let (pane_md, pane_img, md_focus) = visual_cx.update(|window, cx| {
        let md_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            md_doc,
            "live",
            None,
            cx,
        );
        let img_item = MockPaneItem::create(
            FormatId::IMAGE,
            DocumentCapabilities::read_only_media(),
            img_doc,
            "preview",
            None,
            cx,
        );
        let md_focus = md_item.view_entity.focus_handle(cx);
        let (pane_md, pane_img) = workbench.update(cx, |wb, cx| {
            let pane_md = wb.focused_pane_id();
            wb.open_item_in_pane(pane_md, md_item.into_any(), true, cx)
                .expect("open md");
            let (pane_img, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_item_in_pane(pane_img, img_item.into_any(), true, cx)
                .expect("open img");
            wb.focus_pane(pane_md, window, cx).expect("focus md");
            (pane_md, pane_img)
        });
        (pane_md, pane_img, md_focus)
    });

    visual_cx.update(|window, cx| {
        // 1. 聚焦 Markdown 窗格：打开模式选择器 -> 经 OverlayStack 注册 StatusPicker("view_mode")。
        workbench.update(cx, |wb, cx| {
            assert!(open_view_mode_picker(wb, cx));
            match wb.overlays().transient() {
                Some(TransientOverlayState::StatusPicker(picker)) => {
                    assert_eq!(picker.category.as_ref(), "view_mode");
                    assert_eq!(picker.options.len(), 4);
                }
                other => panic!("expected view_mode status picker, got {other:?}"),
            }

            // 2. 打开行尾选择器 -> 自动互斥替换为 StatusPicker("line_ending")。
            assert!(open_line_ending_picker(wb, cx));
            match wb.overlays().transient() {
                Some(TransientOverlayState::StatusPicker(picker)) => {
                    assert_eq!(picker.category.as_ref(), "line_ending");
                    assert_eq!(picker.options.len(), 3);
                }
                other => panic!("expected line_ending status picker, got {other:?}"),
            }

            // 3. 按 Escape 关闭浮层并恢复焦点到 Markdown 窗格。
            assert_eq!(
                wb.dismiss_escape(window, cx),
                OverlayDismissOutcome::DismissedTransient
            );
            assert!(md_focus.is_focused(window));

            // 4. 模态激活期拒绝状态栏选择器覆盖其上。
            wb.open_modal(
                ModalDialogState::UnsavedChanges(UnsavedChangesModal {
                    scope: CloseTargetScope::Window,
                    target_pane_tab: None,
                    dirty_count: 1,
                    summary: "Pending".into(),
                }),
                cx,
            );
            assert!(!open_view_mode_picker(wb, cx));
            assert!(!open_line_ending_picker(wb, cx));
            let _ = wb.dismiss_escape(window, cx);

            // 5. 切到只读 Image 窗格：模式与行尾选择器均不可打开。
            wb.focus_pane(pane_img, window, cx).expect("focus img");
            assert!(!open_view_mode_picker(wb, cx));
            assert!(!open_line_ending_picker(wb, cx));

            // 切回 Markdown 检查高对比度材质。
            wb.focus_pane(pane_md, window, cx).expect("focus md");
        });

        let theme = cx.global::<ThemeManager>().current_arc();
        let high_contrast = status_bar_surface_style(
            &theme,
            ResolvedVisualPreferences {
                reduced_motion: false,
                reduced_transparency: false,
                high_contrast: true,
            },
        );
        assert_eq!(
            high_contrast.material.background,
            theme.colors.workbench.navigation_surface
        );
        assert_eq!(
            high_contrast.material.border,
            theme.colors.workbench.border_strong
        );
    });
}

#[gpui::test]
fn non_multi_mode_tabs_omit_misleading_pencil_mode_button_in_status_bar(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let slot = StandardChromeSlot::for_workbench(cx.entity().downgrade());
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });

    // 1. OpenFailure 标签页（带 mode_label="打开失败" 但 supports_view_modes=false）不得渲染模式图标按钮。
    visual_cx.update(|_window, cx| {
        let fail_item = StatusOverridePaneItem {
            inner: MockPaneItem::create(
                FormatId::OPEN_FAILURE,
                DocumentCapabilities::read_only_media(),
                MockDocData::new("gmark-docs", "", None, false),
                "打开失败",
                None,
                cx,
            ),
            contribution: StatusBarContribution {
                mode_label: Some("打开失败".into()),
                read_only: true,
                custom_segments: vec![StatusBarSegment {
                    id: "open-failure-kind".into(),
                    label: "打开失败".into(),
                    tooltip: Some("cannot open directory as a document file".into()),
                }],
                ..StatusBarContribution::default()
            },
        };
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(AnyPaneItem::new(fail_item), cx)
                .expect("open failure item");
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual_cx.debug_bounds("wb-status-mode-switch").is_none(),
        "OpenFailure tab must not render misleading pencil mode button"
    );
    assert!(
        visual_cx
            .debug_bounds("wb-status-segment-open-failure-kind")
            .is_some()
    );

    // 2. Settings 标签页（带 mode_label="设置" 但 supports_view_modes=false）同样不得渲染模式图标按钮。
    visual_cx.update(|_window, cx| {
        let settings_item = StatusOverridePaneItem {
            inner: MockPaneItem::create(
                FormatId::SETTINGS,
                DocumentCapabilities::default(),
                MockDocData::new("设置", "", None, false),
                "设置",
                None,
                cx,
            ),
            contribution: StatusBarContribution {
                mode_label: Some("设置".into()),
                read_only: false,
                ..StatusBarContribution::default()
            },
        };
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(AnyPaneItem::new(settings_item), cx)
                .expect("open settings item");
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual_cx.debug_bounds("wb-status-mode-switch").is_none(),
        "Settings tab must not render misleading pencil mode button"
    );

    // 3. 切回真正支持多模式切换的 Markdown 标签页：模式按钮必须正常渲染。
    visual_cx.update(|_window, cx| {
        let md_item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            MockDocData::new("README.md", "# Hello", None, false),
            "live",
            None,
            cx,
        );
        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(md_item.into_any(), cx)
                .expect("open markdown item");
        });
    });
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual_cx.debug_bounds("wb-status-mode-switch").is_some(),
        "multi-mode Markdown tab must render mode switch button"
    );
}
