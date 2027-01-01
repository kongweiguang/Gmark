// @author kongweiguang

//! "Default new file type" end-to-end regression testing:
//! 1. Verify that the shortcut actions for `open_new_untitled_tab` and `NewTab` follow the same rules as the button on the tab bar for `+`, and that they comply with `GlobalEditorSettings`.
//! 2. The verification settings take effect immediately after the change. They overwrite all six built-in formats: Markdown, PlainText, JSON, JSONL, CSV, and TSV.
//! 3. The validation process is linked to `default_view_modes`; the unnamed document `Save` will automatically be extended with the recommended file extension `SaveAsPromptRequest`.
//! 4. When the target format factory is missing, a safe fallback to `FormatId::MARKDOWN` is performed without generating an error message.

use crate::common;

use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, EditorSettingsState};
use gmark_config::{FormatDefaultModes, NewFileFormatPreference};
use gmark_document_core::{DocumentCapabilities, DocumentViewId, FormatId};
use gmark_ui::actions::NewTab;
use gmark_workbench::{
    AnyPaneItem, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory, GlobalEditorSettings,
    PluginFactoryRegistry, SaveAsPromptRequest, Workbench,
};
use gpui::{App, Modifiers, TestAppContext, VisualTestContext, Window, px, size};

use common::{MockDocData, MockPaneItem, init_test_app};

struct MultiFormatTestFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    opened_requests: Arc<Mutex<Vec<DocumentOpenRequest>>>,
}

impl MultiFormatTestFactory {
    fn for_plugin(plugin_id: &str, opened_requests: Arc<Mutex<Vec<DocumentOpenRequest>>>) -> Self {
        let descriptor = DocumentPluginRegistry::builtin_default()
            .get(plugin_id)
            .expect("builtin plugin descriptor")
            .clone();
        let format_ids = descriptor
            .formats
            .iter()
            .map(|fmt| fmt.id.clone())
            .collect();
        Self {
            descriptor,
            format_ids,
            opened_requests,
        }
    }
}

impl DocumentPluginFactory for MultiFormatTestFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        self.opened_requests
            .lock()
            .expect("lock opened requests")
            .push(open.clone());
        let data = MockDocData::new("Untitled", "", open.path.clone(), false);
        Ok(MockPaneItem::create(
            open.format_id,
            DocumentCapabilities::source_text(),
            data,
            "live",
            open.item_id,
            cx,
        )
        .into_any())
    }
}

fn build_all_editable_factories(
    opened_requests: Arc<Mutex<Vec<DocumentOpenRequest>>>,
) -> Arc<PluginFactoryRegistry> {
    let mut reg = PluginFactoryRegistry::new();
    for plugin_id in ["gmark.markdown", "gmark.source", "gmark.structured"] {
        reg.register(Arc::new(MultiFormatTestFactory::for_plugin(
            plugin_id,
            Arc::clone(&opened_requests),
        )))
        .expect("register test factory");
    }
    Arc::new(reg)
}

#[gpui::test]
async fn new_tab_button_action_and_api_follow_default_format_hot_update_and_save_as(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let opened_requests = Arc::new(Mutex::new(Vec::<DocumentOpenRequest>::new()));
    let factories = build_all_editable_factories(Arc::clone(&opened_requests));
    let save_as_requests = Arc::new(Mutex::new(Vec::<SaveAsPromptRequest>::new()));
    let save_as_capture = Arc::clone(&save_as_requests);

    let handle = cx.add_window(|_window, cx| {
        let mut wb = Workbench::with_factories(Arc::clone(&factories), cx);
        wb.set_on_save_as_request(Arc::new(move |req, _window, _cx| {
            save_as_capture.lock().expect("lock save_as").push(req);
        }));
        wb
    });
    cx.run_until_parked();

    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.simulate_resize(size(px(960.0), px(640.0)));

    // 1. By default, Markdown must be created. (No explicit modifications are required.)
    let initial_pane = handle
        .update(&mut visual, |wb, window, cx| {
            let (pane_id, _) = wb
                .open_new_untitled_tab(None, window, cx)
                .expect("open default untitled tab");
            let focused = wb.pane_tree().focused_item().expect("focused item");
            assert_eq!(focused.format_id(), FormatId::MARKDOWN);
            pane_id
        })
        .expect("default open");

    // 2. Switched between all 6 preferences, and verified the effective changes after the updates. Also confirmed the proper linkage between the default view mode and the "SaveAs" extension file name.
    let cases = [
        (
            NewFileFormatPreference::PlainText,
            FormatId::PLAIN_TEXT,
            "Untitled.txt",
        ),
        (
            NewFileFormatPreference::Json,
            FormatId::JSON,
            "Untitled.json",
        ),
        (
            NewFileFormatPreference::JsonLines,
            FormatId::JSON_LINES,
            "Untitled.jsonl",
        ),
        (NewFileFormatPreference::Csv, FormatId::CSV, "Untitled.csv"),
        (NewFileFormatPreference::Tsv, FormatId::TSV, "Untitled.tsv"),
        (
            NewFileFormatPreference::Markdown,
            FormatId::MARKDOWN,
            "Untitled.md",
        ),
    ];
    for (pref, expected_format, expected_filename) in cases {
        visual.update(|_window, cx| {
            GlobalEditorSettings::set(
                EditorSettingsState {
                    default_new_file_format: pref,
                    default_view_modes: FormatDefaultModes {
                        json: "split".to_owned(),
                        ..FormatDefaultModes::default()
                    },
                    ..EditorSettingsState::default()
                },
                cx,
            );
        });

        handle
            .update(&mut visual, |wb, window, cx| {
                wb.open_new_untitled_tab(Some(initial_pane), window, cx)
                    .expect("open configured untitled tab");
                let focused = wb.pane_tree().focused_item().expect("focused item");
                assert_eq!(focused.format_id(), expected_format);
                let _ = wb.dispatch_document_command(DocumentCommand::Save, window, cx);
            })
            .expect("open and trigger save");
        visual.run_until_parked();

        let last_save_req = save_as_requests
            .lock()
            .expect("lock save_as")
            .last()
            .cloned()
            .expect("save_as request must be emitted for untitled doc");
        assert_eq!(last_save_req.suggested_name, expected_filename);
        if pref == NewFileFormatPreference::Json {
            let last_open = opened_requests
                .lock()
                .expect("lock opened")
                .last()
                .cloned()
                .expect("open request");
            assert_eq!(last_open.initial_view, Some(DocumentViewId::split()));
        }
    }

    // 3. It has been verified that both the Ctrl+N action and clicking on the `+` button in the Tab bar follow the latest preferences defined in the TSV file.
    visual.update(|_window, cx| {
        GlobalEditorSettings::set(
            EditorSettingsState {
                default_new_file_format: NewFileFormatPreference::Tsv,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();

    visual.update(|window, cx| {
        window.dispatch_action(Box::new(NewTab), cx);
    });
    visual.run_until_parked();
    handle
        .update(&mut visual, |wb, _window, _cx| {
            let focused = wb.pane_tree().focused_item().expect("focused after NewTab");
            assert_eq!(focused.format_id(), FormatId::TSV);
        })
        .expect("verify NewTab created TSV tab");

    visual.update(|_window, cx| {
        GlobalEditorSettings::set(
            EditorSettingsState {
                default_new_file_format: NewFileFormatPreference::Csv,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.run_until_parked();

    let new_tab_selector: &'static str =
        Box::leak(format!("wb-pane-new-tab-{}", initial_pane.as_uuid()).into_boxed_str());
    let btn_bounds = visual
        .debug_bounds(new_tab_selector)
        .expect("pane + button must render");
    visual.simulate_click(btn_bounds.center(), Modifiers::none());
    visual.run_until_parked();

    handle
        .update(&mut visual, |wb, _window, _cx| {
            let focused = wb
                .pane_tree()
                .focused_item()
                .expect("focused after clicking + button");
            assert_eq!(focused.format_id(), FormatId::CSV);
        })
        .expect("verify + button created CSV tab");
}

#[gpui::test]
async fn missing_factory_for_preferred_format_safely_falls_back_to_markdown(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let opened_requests = Arc::new(Mutex::new(Vec::<DocumentOpenRequest>::new()));
    let mut reg = PluginFactoryRegistry::new();
    reg.register(Arc::new(MultiFormatTestFactory::for_plugin(
        "gmark.markdown",
        Arc::clone(&opened_requests),
    )))
    .expect("register markdown-only factory");
    let factories = Arc::new(reg);

    cx.update(|cx| {
        GlobalEditorSettings::set(
            EditorSettingsState {
                default_new_file_format: NewFileFormatPreference::Json,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });

    let handle = cx.add_window(|_window, cx| Workbench::with_factories(factories, cx));
    cx.run_until_parked();

    handle
        .update(cx, |wb, window, cx| {
            wb.open_new_untitled_tab(None, window, cx)
                .expect("must fall back to markdown instead of failing");
            let focused = wb
                .pane_tree()
                .focused_item()
                .expect("focused fallback item");
            assert_eq!(focused.format_id(), FormatId::MARKDOWN);
        })
        .expect("verify fallback");
}

#[gpui::test]
async fn empty_workbench_primary_action_label_and_icon_reflect_default_new_file_format(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let cases = [
        (NewFileFormatPreference::Markdown, "New Markdown"),
        (NewFileFormatPreference::PlainText, "New Plain Text"),
        (NewFileFormatPreference::Json, "New JSON"),
        (NewFileFormatPreference::JsonLines, "New JSONL"),
        (NewFileFormatPreference::Csv, "New CSV"),
        (NewFileFormatPreference::Tsv, "New TSV"),
    ];
    for (pref, expected_label) in cases {
        cx.update(|cx| {
            GlobalEditorSettings::set(
                EditorSettingsState {
                    default_new_file_format: pref,
                    ..EditorSettingsState::default()
                },
                cx,
            );
            let model = gmark_workbench::EmptyWorkbenchView::build_model(false, &[], cx);
            let primary = model.actions.first().expect("primary empty action");
            assert_eq!(primary.label.as_ref(), expected_label);
            assert_eq!(primary.icon, "icon/ui/plus.svg");
        });
    }
}
