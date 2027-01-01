// @author kongweiguang

//! Regression tests for same-format language switching of untitled documents, multi-pane recovery rebinding, and lease rollback.

use super::*;

/// Same-format fast path: switching `PLAIN_TEXT` source language and back to plain text does not trigger a rebuild, and the workbench commits canonical recovery metadata exactly once.
#[gpui::test]
fn same_format_fast_path_updates_language_without_rebuilding_views(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "fn main() {}");
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let (item_id, state) = vcx.update(|_window, cx| {
        let item = TxTestPaneItem::new(
            FormatId::PLAIN_TEXT,
            Arc::clone(&doc),
            lease,
            "text",
            false,
            cx,
        );
        let id = item.item_id();
        let state = Arc::clone(&item.state);
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open");
        });
        (id, state)
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                        gmark_source_tools::SourceLanguage::Rust
                    )),
                    window,
                    cx,
                ),
                gmark_workbench::CommandDispatchResult::Handled
            );
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(
                        FormatId::PLAIN_TEXT
                    )),
                    window,
                    cx,
                ),
                gmark_workbench::CommandDispatchResult::Handled
            );
        });
    });

    vcx.read(|cx| {
        assert_eq!(
            wb.read(cx).focused_item().expect("focused").item_id(),
            item_id
        );
        let lang_calls = state.lock().expect("state").lang_calls.clone();
        assert_eq!(
            lang_calls,
            vec![("rust".to_owned(), true), ("text".to_owned(), true)]
        );
        let commits = doc.lock().expect("doc").recovery_commits.clone();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].1.as_deref(), Some("rust"));
        assert_eq!(commits[1].1.as_deref(), Some("text"));
    });
}

/// Explicitly selecting an auto-detected language (e.g. shebang Python) must not be skipped; it must lock `manual = true` and write the recovery record.
#[gpui::test]
fn explicitly_selecting_auto_detected_language_marks_manual(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "#!/usr/bin/python3\nprint('hi')\n");
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let state = vcx.update(|_window, cx| {
        let item = TxTestPaneItem::new(
            FormatId::PLAIN_TEXT,
            Arc::clone(&doc),
            lease,
            "python",
            false,
            cx,
        );
        let state = Arc::clone(&item.state);
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open");
        });
        state
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                        gmark_source_tools::SourceLanguage::Python
                    )),
                    window,
                    cx,
                ),
                gmark_workbench::CommandDispatchResult::Handled
            );
        });
    });

    vcx.read(|cx| {
        let st = state.lock().expect("state");
        assert_eq!(st.source_lang, "python");
        assert!(st.source_manual, "explicit pick must lock manual = true");
        assert_eq!(st.lang_calls, vec![("python".to_owned(), true)]);
        let commits = doc.lock().expect("doc").recovery_commits.clone();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].1.as_deref(), Some("python"));
        let _ = cx;
    });
}

/// Same-format switching across multiple splits commits the recovery rebind exactly once, and on rebind failure all panes' languages and manual bits fully roll back.
#[gpui::test]
fn multi_pane_same_format_switch_commits_once_and_rolls_back_on_failure(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "fn main() {}");
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));
    let fail_commit = Arc::new(std::sync::atomic::AtomicBool::new(true));

    let (s1, s2) = vcx.update(|window, cx| {
        let item1 = TxTestPaneItem::new_with_fail_flag(
            FormatId::PLAIN_TEXT,
            Arc::clone(&doc),
            lease,
            "rust",
            true,
            Arc::clone(&fail_commit),
            cx,
        );
        let s1 = Arc::clone(&item1.state);
        let p1 = wb.read(cx).focused_pane_id();
        wb.update(cx, |wb, cx| {
            wb.open_item_in_pane(p1, item1.into_any(), true, cx)
                .expect("open p1");
        });
        let (p2, t2_opt) = wb.update(cx, |wb, cx| {
            wb.split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split")
        });
        let t2 = t2_opt.expect("t2");
        let item2 = wb
            .read(cx)
            .pane_tree()
            .tab(p2, t2)
            .expect("tab2")
            .item
            .clone();
        let s2 = item2.source_language_state(cx);
        assert_eq!(s2, Some(("rust".to_owned(), true)));
        (s1, (p2, t2))
    });

    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let res = wb.dispatch_document_command(
                DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                    gmark_source_tools::SourceLanguage::Yaml,
                )),
                window,
                cx,
            );
            assert_eq!(res, gmark_workbench::CommandDispatchResult::Ignored);
            assert_eq!(
                wb.last_notice().map(|(l, _)| *l),
                Some(NoticeLevel::Warning)
            );
        });
    });

    vcx.read(|cx| {
        assert_eq!(s1.lock().expect("s1").source_lang, "rust");
        assert!(s1.lock().expect("s1").source_manual);
        let p2_state = wb
            .read(cx)
            .pane_tree()
            .tab(s2.0, s2.1)
            .expect("t2")
            .item
            .source_language_state(cx);
        assert_eq!(p2_state, Some(("rust".to_owned(), true)));
        assert!(doc.lock().expect("doc").recovery_commits.is_empty());
    });

    fail_commit.store(false, Ordering::Release);
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            let res = wb.dispatch_document_command(
                DocumentCommand::SetUntitledTarget(UntitledTarget::SourceLanguage(
                    gmark_source_tools::SourceLanguage::Yaml,
                )),
                window,
                cx,
            );
            assert_eq!(res, gmark_workbench::CommandDispatchResult::Handled);
        });
    });

    vcx.read(|cx| {
        assert_eq!(s1.lock().expect("s1").source_lang, "yaml");
        let p2_state = wb
            .read(cx)
            .pane_tree()
            .tab(s2.0, s2.1)
            .expect("t2")
            .item
            .source_language_state(cx);
        assert_eq!(p2_state, Some(("yaml".to_owned(), true)));
        assert_eq!(
            doc.lock().expect("doc").recovery_commits.len(),
            1,
            "multi-pane same-format switch must emit exactly one recovery commit"
        );
    });
}

/// After a cross-format switch fails during recovery rebinding, candidate leases must be returned synchronously so an immediate retry does not falsely report a cross-window block.
#[gpui::test]
fn cross_format_rollback_releases_leases_for_immediate_retry(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (doc, lease) = make_shared_doc("Untitled", "{\"ok\":true}");
    let (factories, _) = build_factories(Arc::clone(&doc), None);
    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));
    let fail_commit = Arc::new(std::sync::atomic::AtomicBool::new(true));

    vcx.update(|_window, cx| {
        let item = TxTestPaneItem::new_with_fail_flag(
            FormatId::MARKDOWN,
            Arc::clone(&doc),
            lease,
            "markdown",
            false,
            Arc::clone(&fail_commit),
            cx,
        );
        wb.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open");
        });
    });

    // The first switch fails at the commit_recovery_format_rebind stage and must release the candidate lease and roll back the underlying format.
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                    window,
                    cx,
                ),
                gmark_workbench::CommandDispatchResult::Ignored
            );
        });
    });
    assert_eq!(
        doc.lock().expect("doc").handle.lease_count(),
        1,
        "failed cross-format rollback must release candidate lease synchronously"
    );

    // The immediate retry must succeed, never falsely reporting "already open in another window" due to GPUI's deferred reclamation.
    fail_commit.store(false, Ordering::Release);
    vcx.update(|window, cx| {
        wb.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(
                    DocumentCommand::SetUntitledTarget(UntitledTarget::Format(FormatId::JSON)),
                    window,
                    cx,
                ),
                gmark_workbench::CommandDispatchResult::Handled
            );
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            wb.read(cx).focused_item().expect("focused").format_id(),
            FormatId::JSON
        );
    });
}

struct TxTestState {
    source_lang: String,
    source_manual: bool,
    view_mode: String,
    lang_calls: Vec<(String, bool)>,
    selection: Option<gmark_document_core::SourceSelection>,
}

struct TxTestView {
    focus_handle: gpui::FocusHandle,
}

impl gpui::Focusable for TxTestView {
    fn focus_handle(&self, _cx: &gpui::App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

impl gpui::Render for TxTestView {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div().track_focus(&self.focus_handle)
    }
}

#[derive(Clone)]
struct TxTestPaneItem {
    item_id: gmark_plugin_sdk::PaneItemId,
    format_id: FormatId,
    doc: Arc<Mutex<fixture::SwitchableSharedState>>,
    state: Arc<Mutex<TxTestState>>,
    lease: Arc<Mutex<Option<gmark_document_runtime::DocumentLease>>>,
    fail_commit: Arc<std::sync::atomic::AtomicBool>,
    view: gpui::Entity<TxTestView>,
}

impl TxTestPaneItem {
    fn new(
        format_id: FormatId,
        doc: Arc<Mutex<fixture::SwitchableSharedState>>,
        lease: gmark_document_runtime::DocumentLease,
        lang: &str,
        manual: bool,
        cx: &mut gpui::App,
    ) -> Self {
        Self::new_with_fail_flag(
            format_id,
            doc,
            lease,
            lang,
            manual,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cx,
        )
    }

    fn new_with_fail_flag(
        format_id: FormatId,
        doc: Arc<Mutex<fixture::SwitchableSharedState>>,
        lease: gmark_document_runtime::DocumentLease,
        lang: &str,
        manual: bool,
        fail_commit: Arc<std::sync::atomic::AtomicBool>,
        cx: &mut gpui::App,
    ) -> Self {
        let view = cx.new(|cx| TxTestView {
            focus_handle: cx.focus_handle(),
        });
        Self {
            item_id: gmark_plugin_sdk::PaneItemId::new(),
            format_id,
            doc,
            state: Arc::new(Mutex::new(TxTestState {
                source_lang: lang.to_owned(),
                source_manual: manual,
                view_mode: "source".to_owned(),
                lang_calls: Vec::new(),
                selection: None,
            })),
            lease: Arc::new(Mutex::new(Some(lease))),
            fail_commit,
            view,
        }
    }

    fn into_any(self) -> gmark_workbench::AnyPaneItem {
        gmark_workbench::AnyPaneItem::new(self)
    }
}

impl Drop for TxTestPaneItem {
    fn drop(&mut self) {
        if let Ok(mut lease) = self.lease.lock() {
            let _ = lease.take();
        }
    }
}

impl PaneItemHandle for TxTestPaneItem {
    fn item_id(&self) -> gmark_plugin_sdk::PaneItemId {
        self.item_id
    }
    fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }
    fn file_path(&self, _cx: &gpui::App) -> Option<std::path::PathBuf> {
        self.doc.lock().ok().and_then(|d| d.file_path.clone())
    }
    fn shared_document_id(&self, _cx: &gpui::App) -> Option<gmark_document_runtime::DocumentId> {
        self.doc.lock().ok().map(|d| d.doc_id)
    }
    fn shared_text_handle(
        &self,
        _cx: &gpui::App,
    ) -> Option<gmark_document_runtime::DocumentHandle> {
        self.doc.lock().ok().map(|d| d.handle.clone())
    }
    fn current_source_selection(
        &self,
        _cx: &gpui::App,
    ) -> Option<gmark_document_core::SourceSelection> {
        self.state.lock().ok().and_then(|s| s.selection)
    }
    fn restore_source_selection(
        &self,
        selection: gmark_document_core::SourceSelection,
        _cx: &mut gpui::App,
    ) {
        if let Ok(mut s) = self.state.lock() {
            s.selection = Some(selection);
        }
    }
    fn source_language_state(&self, _cx: &gpui::App) -> Option<(String, bool)> {
        if self.format_id != FormatId::PLAIN_TEXT {
            return None;
        }
        let s = self.state.lock().ok()?;
        Some((s.source_lang.clone(), s.source_manual))
    }
    fn apply_source_language_without_recovery(
        &self,
        language: &str,
        manual: bool,
        _window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> gmark_workbench::CommandDispatchResult {
        if self.format_id != FormatId::PLAIN_TEXT {
            return gmark_workbench::CommandDispatchResult::Unsupported(
                "not plain text".to_owned(),
            );
        }
        if let Ok(mut s) = self.state.lock() {
            s.source_lang = language.to_owned();
            s.source_manual = manual;
            s.lang_calls.push((language.to_owned(), manual));
        }
        gmark_workbench::CommandDispatchResult::Handled
    }
    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        _cx: &mut gpui::App,
    ) -> anyhow::Result<()> {
        if self.fail_commit.load(Ordering::Acquire) {
            anyhow::bail!("simulated recovery rebind failure");
        }
        if let Ok(mut d) = self.doc.lock() {
            d.recovery_commits.push((
                format_id.clone(),
                source_language.map(str::to_owned),
                view_mode.to_owned(),
            ));
        }
        Ok(())
    }
    fn release_replaced_lease(&self, _cx: &mut gpui::App) {
        if let Ok(mut lease) = self.lease.lock() {
            let _ = lease.take();
        }
    }
    fn title(&self, _cx: &gpui::App) -> gpui::SharedString {
        "Untitled".into()
    }
    fn is_dirty(&self, _cx: &gpui::App) -> bool {
        true
    }
    fn capabilities(&self, _cx: &gpui::App) -> gmark_document_core::DocumentCapabilities {
        gmark_document_core::DocumentCapabilities::source_text()
    }
    fn active_mode(&self, _cx: &gpui::App) -> Option<gmark_document_core::DocumentMode> {
        Some(gmark_document_core::DocumentMode::Source)
    }
    fn dispatch_command(
        &self,
        _cmd: DocumentCommand,
        _window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> gmark_workbench::CommandDispatchResult {
        gmark_workbench::CommandDispatchResult::Handled
    }
    fn can_detach(&self, _cx: &gpui::App) -> gmark_plugin_sdk::DetachGuard {
        gmark_plugin_sdk::DetachGuard::Allowed
    }
    fn detach_state(&self, cx: &gpui::App) -> gmark_plugin_sdk::DetachedPaneState {
        gmark_plugin_sdk::DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id.clone(),
            file_path: self.file_path(cx),
            shared_document_id: self.shared_document_id(cx),
            dirty: true,
            view_state: self.serialize_view_state(cx),
        }
    }
    fn fork_view(
        &self,
        _window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> anyhow::Result<gmark_workbench::AnyPaneItem> {
        let lease = self.doc.lock().expect("doc").handle.lease();
        let (lang, manual) = {
            let s = self.state.lock().expect("state");
            (s.source_lang.clone(), s.source_manual)
        };
        Ok(Self::new_with_fail_flag(
            self.format_id.clone(),
            Arc::clone(&self.doc),
            lease,
            &lang,
            manual,
            Arc::clone(&self.fail_commit),
            cx,
        )
        .into_any())
    }
    fn prepare_save(
        &self,
        _mode: gmark_plugin_sdk::SaveMode,
        _window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> anyhow::Result<gmark_plugin_sdk::PreparedSave> {
        Ok(gmark_plugin_sdk::PreparedSave::NeedsSaveAs)
    }
    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut gpui::App,
    ) -> anyhow::Result<gmark_plugin_sdk::DiscardOutcome> {
        Ok(gmark_plugin_sdk::DiscardOutcome::NotDirty)
    }
    fn checkpoint_discarded_recovery(&self, _cx: &mut gpui::App) -> anyhow::Result<()> {
        Ok(())
    }
    fn reload_from_disk(&self, _cx: &mut gpui::App) -> anyhow::Result<()> {
        Ok(())
    }
    fn status_bar_contribution(&self, _cx: &gpui::App) -> gmark_plugin_sdk::StatusBarContribution {
        let s = self.state.lock().expect("state");
        gmark_plugin_sdk::StatusBarContribution {
            language_label: Some(gpui::SharedString::from(s.source_lang.clone())),
            can_pick_language: true,
            ..gmark_plugin_sdk::StatusBarContribution::default()
        }
    }
    fn outline_contribution(&self, _cx: &gpui::App) -> gmark_plugin_sdk::OutlineContribution {
        gmark_plugin_sdk::OutlineContribution::default()
    }
    fn accessibility_snapshot(
        &self,
        cx: &gpui::App,
    ) -> gmark_ui::accessibility::PaneAccessibilitySnapshot {
        gmark_ui::accessibility::PaneAccessibilitySnapshot {
            title: self.title(cx).to_string(),
            mode: gmark_ui::accessibility::AccessibilityMode::Source,
            dirty: true,
            ..gmark_ui::accessibility::PaneAccessibilitySnapshot::default()
        }
    }
    fn dispatch_accessibility_action(
        &self,
        _a: gmark_ui::accessibility::PaneAccessibilityAction,
        _w: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> bool {
        true
    }
    fn serialize_view_state(&self, _cx: &gpui::App) -> gmark_config::WorkspaceSessionPaneViewState {
        gmark_config::WorkspaceSessionPaneViewState {
            view_mode: Some(self.state.lock().expect("state").view_mode.clone()),
            ..gmark_config::WorkspaceSessionPaneViewState::default()
        }
    }
    fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.view.read(cx).focus_handle.clone()
    }
    fn view(&self) -> gpui::AnyView {
        self.view.clone().into()
    }
}
