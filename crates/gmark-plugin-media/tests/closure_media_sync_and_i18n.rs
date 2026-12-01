// @author kongweiguang

//! End-to-end regression tests for `document:save_as_path:<path>`, workspace
//! `path_renamed` / `path_deleted` synchronization, visible error handling, and
//! complete `zh-CN` / `en-US` media plugin localization.

#[allow(dead_code)]
mod common;

use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_document_core::{LoadingPolicy, TextEncoding};
use gmark_document_runtime::DocumentStore;
use gmark_plugin_media::{
    ImagePreviewView, MediaHostHooks, MediaLocale, MediaPaneItemHandle, MediaPluginFactory,
    MediaRouteOpenResult, MediaStrings, OpenFailureKind, OpenFailureView,
    SAVE_AS_PATH_COMMAND_PREFIX, SvgPreviewView,
};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gmark_workbench::workspace::{build_path_deleted_command, build_path_renamed_command};
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent, PaneItemHandle, PaneItemId,
};
use gpui::{AppContext as _, EmptyView, TestAppContext};

#[gpui::test]
async fn save_as_and_workspace_rename_delete_sync_work_end_to_end_for_svg_and_image(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let svg_path = dir.path().join("origin.svg");
    let svg_save_as_path = dir.path().join("nested").join("saved_copy.svg");
    let svg_renamed_path = dir.path().join("renamed.svg");
    let png_path = dir.path().join("origin.png");
    let png_copy_path = dir.path().join("exports").join("copy.png");
    let png_renamed_path = dir.path().join("renamed.png");

    std::fs::write(&svg_path, common::transparent_svg_bytes()).expect("write svg");
    common::write_opaque_png(&png_path);

    let events: Arc<Mutex<Vec<PaneItemEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let hooks = MediaHostHooks {
        event_sink: Some(Arc::new(move |event, _window, _cx| {
            if let Ok(mut guard) = events_sink.lock() {
                guard.push(event);
            }
        })),
        ..MediaHostHooks::default()
    };

    let router = common::build_test_open_router(None);
    let policy = LoadingPolicy::default();
    let factory = MediaPluginFactory::with_hooks(hooks);

    let svg_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &svg_path, policy);
    let png_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &png_path, policy);

    let (svg_handle, image_handle, visual) = {
        let mut svg_slot: Option<MediaPaneItemHandle> = None;
        let mut img_slot: Option<MediaPaneItemHandle> = None;
        let (_, visual) = cx.add_window_view(|_window, cx| {
            let MediaRouteOpenResult::Opened(svg_h) =
                factory.open_from_route(svg_outcome, None, None, cx)
            else {
                panic!("expected svg");
            };
            let MediaRouteOpenResult::Opened(img_h) =
                factory.open_from_route(png_outcome, None, None, cx)
            else {
                panic!("expected image");
            };
            svg_slot = Some(svg_h);
            img_slot = Some(img_h);
            EmptyView
        });
        (
            svg_slot.expect("svg handle"),
            img_slot.expect("img handle"),
            visual,
        )
    };

    // Dirty the shared SVG backing text as if edited in Source mode.
    let updated_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="48"><rect width="96" height="48" fill="#16a34a"/></svg>"##;
    visual.update(|_window, cx| {
        let svg_view = svg_handle.svg_view().expect("svg view");
        let (lease, _) = svg_view
            .read(cx)
            .fork_shared_lease()
            .expect("shared SVG lease");
        let handle = lease.handle();
        let mut controller = handle.lock().expect("lock controller");
        let session = controller.session_mut();
        if let DocumentStore::Resident(resident) = &mut session.store {
            let len = resident.len();
            resident
                .replace_text(0..len, updated_svg)
                .expect("replace SVG text");
            session.dirty = true;
        }
        drop(controller);
        assert!(svg_handle.is_dirty(cx));
    });

    // 1. SVG SaveAs command writes updated SVG, rebinds path/title, clears dirty, emits notice.
    visual.update(|window, cx| {
        let cmd = DocumentCommand::Custom(format!(
            "{SAVE_AS_PATH_COMMAND_PREFIX}{}",
            svg_save_as_path.display()
        ));
        assert_eq!(
            svg_handle.dispatch_command(cmd, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(svg_handle.file_path(cx), Some(svg_save_as_path.clone()));
        assert_eq!(svg_handle.title(cx).as_ref(), "saved_copy.svg");
        assert!(!svg_handle.is_dirty(cx));
    });
    visual.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&svg_save_as_path).expect("read saved svg"),
        updated_svg
    );
    {
        let recorded = events.lock().expect("lock events");
        assert!(
            recorded
                .iter()
                .any(|ev| matches!(ev, PaneItemEvent::DirtyChanged { dirty: false, .. })),
            "SVG SaveAs must emit DirtyChanged(false)"
        );
        assert!(
            recorded.iter().any(|ev| matches!(
                ev,
                PaneItemEvent::TitleChanged { title, .. } if title.as_ref() == "saved_copy.svg"
            )),
            "SVG SaveAs must emit TitleChanged"
        );
        assert!(
            recorded.iter().any(|ev| matches!(
                ev,
                PaneItemEvent::Notice {
                    level: NoticeLevel::Info,
                    ..
                }
            )),
            "SVG SaveAs must emit localized success notice"
        );
    }

    // 2. Raster image SaveAs copies bytes cleanly; empty path produces Error notice.
    events.lock().expect("lock events").clear();
    visual.update(|window, cx| {
        let cmd = DocumentCommand::Custom(format!(
            "{SAVE_AS_PATH_COMMAND_PREFIX}{}",
            png_copy_path.display()
        ));
        assert_eq!(
            image_handle.dispatch_command(cmd, window, cx),
            CommandDispatchResult::Handled
        );
        let empty_cmd = DocumentCommand::Custom(format!("{SAVE_AS_PATH_COMMAND_PREFIX}   "));
        assert_eq!(
            image_handle.dispatch_command(empty_cmd, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual.run_until_parked();
    assert_eq!(
        std::fs::read(&png_copy_path).expect("read copied png"),
        std::fs::read(&png_path).expect("read original png")
    );
    {
        let recorded = events.lock().expect("lock events");
        assert!(recorded.iter().any(|ev| matches!(
            ev,
            PaneItemEvent::Notice {
                level: NoticeLevel::Info,
                ..
            }
        )));
        assert!(recorded.iter().any(|ev| matches!(
            ev,
            PaneItemEvent::Notice {
                level: NoticeLevel::Error,
                ..
            }
        )));
    }

    // 3. Workspace rename updates path & title on both SVG and Image.
    events.lock().expect("lock events").clear();
    visual.update(|window, cx| {
        assert_eq!(
            svg_handle.dispatch_command(
                build_path_renamed_command(&svg_save_as_path, &svg_renamed_path),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(svg_handle.file_path(cx), Some(svg_renamed_path.clone()));
        assert_eq!(svg_handle.title(cx).as_ref(), "renamed.svg");

        assert_eq!(
            image_handle.dispatch_command(
                build_path_renamed_command(&png_path, &png_renamed_path),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(image_handle.file_path(cx), Some(png_renamed_path.clone()));
        assert_eq!(image_handle.title(cx).as_ref(), "renamed.png");
    });
    visual.run_until_parked();

    // 4. Workspace delete marks deleted state, adds status badge, and emits warning notice.
    events.lock().expect("lock events").clear();
    visual.update(|window, cx| {
        assert_eq!(
            svg_handle.dispatch_command(
                build_path_deleted_command(&svg_renamed_path),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert!(
            svg_handle
                .svg_view()
                .expect("svg")
                .read(cx)
                .is_deleted_from_disk()
        );
        assert!(
            svg_handle
                .status_bar_contribution(cx)
                .custom_segments
                .iter()
                .any(|seg| seg.id.as_ref() == "media-deleted")
        );

        assert_eq!(
            image_handle.dispatch_command(
                build_path_deleted_command(&png_renamed_path),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert!(
            image_handle
                .image_view()
                .expect("img")
                .read(cx)
                .is_deleted_from_disk()
        );
        assert!(
            image_handle
                .status_bar_contribution(cx)
                .custom_segments
                .iter()
                .any(|seg| seg.id.as_ref() == "media-deleted")
        );
    });
    visual.run_until_parked();
    {
        let recorded = events.lock().expect("lock events");
        let warning_count = recorded
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    PaneItemEvent::Notice {
                        level: NoticeLevel::Warning,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            warning_count, 2,
            "both SVG and Image must emit visible warning notices on workspace deletion"
        );
    }

    // 5. Reload failure on missing standalone SVG must record localized error rather than swallowing.
    let missing_svg = dir.path().join("does_not_exist.svg");
    visual.update(|_window, cx| {
        let standalone = cx.new(|cx| {
            SvgPreviewView::from_bytes(
                PaneItemId::new(),
                Some(missing_svg.clone()),
                common::transparent_svg_bytes(),
                1,
                None,
                MediaHostHooks::default(),
                cx,
            )
        });
        let err = standalone.update(cx, |v, cx| v.reload_from_disk(cx));
        assert!(err.is_err());
        assert!(standalone.read(cx).last_error().is_some());
    });
}

#[gpui::test]
async fn media_chrome_and_notices_are_fully_localized_in_zh_cn_and_en_us(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let png_path = dir.path().join("sample.png");
    let svg_path = dir.path().join("sample.svg");
    common::write_opaque_png(&png_path);
    std::fs::write(&svg_path, common::transparent_svg_bytes()).expect("write svg");

    let (svg_handle, img_handle, failure_handle) = cx.update(|cx| {
        let svg_view = cx.new(|cx| {
            SvgPreviewView::from_bytes(
                PaneItemId::new(),
                Some(svg_path.clone()),
                common::transparent_svg_bytes(),
                1,
                None,
                MediaHostHooks::default(),
                cx,
            )
        });
        let img_view = cx.new(|cx| ImagePreviewView::new(png_path.clone(), None, cx));
        let failure_view = cx.new(|cx| {
            OpenFailureView::new(
                PaneItemId::new(),
                dir.path().join("missing.bin"),
                OpenFailureKind::NotFound,
                "missing".to_owned(),
                MediaHostHooks::default(),
                cx,
            )
        });
        (
            MediaPaneItemHandle::svg(PaneItemId::new(), svg_view),
            MediaPaneItemHandle::image(PaneItemId::new(), img_view),
            MediaPaneItemHandle::open_failure(PaneItemId::new(), failure_view),
        )
    });

    // Switch to zh-CN and verify every status bar, toolbar, accessibility, and helper string is Chinese.
    cx.update(|cx| {
        cx.global_mut::<I18nManager>().set_language_by_id("zh-CN");
        let zh = MediaStrings::for_app(cx);
        assert_eq!(zh.locale(), MediaLocale::ZhCn);
        assert_eq!(zh.actual_size_tooltip().as_ref(), "实际大小 (100%)");
        assert!(zh.saved_notice(&svg_path).contains("已保存"));
        assert!(zh.saved_as_notice(&svg_path).contains("已另存为"));
        assert!(zh.save_failed_notice("disk full").contains("保存失败"));
        assert!(zh.file_deleted_notice(&svg_path).contains("已从磁盘删除"));
        assert_eq!(zh.encoding_confirmation_notice(&TextEncoding::Utf16Le).as_ref(), "保存前请先确认将编码（UTF-16 LE）转换为 UTF-8。");
        assert_eq!(zh.encoding_confirmation_notice(&TextEncoding::Legacy("GBK".to_owned())).as_ref(), "保存前请先确认将编码（GBK）转换为 UTF-8。");
        assert_eq!(zh.save_as_path_required_notice().as_ref(), "请指定另存为目标路径。");
        assert!(zh.source_image_missing_detail(&png_path).contains("原图片文件不存在"));

        let svg_status = svg_handle.status_bar_contribution(cx);
        assert_eq!(svg_status.mode_label.as_deref(), Some("SVG 预览"));
        assert_eq!(
            svg_status.custom_segments[0].tooltip.as_deref(),
            Some("缩放比例")
        );

        let svg_toolbar = svg_handle.toolbar_contribution(cx);
        let labels: Vec<&str> = svg_toolbar
            .items
            .iter()
            .map(|item| item.label.as_ref())
            .collect();
        assert_eq!(labels, vec!["缩小", "100%", "放大", "适配画布", "源码"]);

        let img_status = img_handle.status_bar_contribution(cx);
        assert_eq!(img_status.mode_label.as_deref(), Some("图片"));
        assert!(
            img_handle
                .accessibility_snapshot(cx)
                .status
                .contains("图片预览")
        );

        let fail_status = failure_handle.status_bar_contribution(cx);
        assert_eq!(fail_status.mode_label.as_deref(), Some("打开失败"));
        assert_eq!(fail_status.custom_segments[0].label.as_ref(), "文件不存在");
        let fail_toolbar = failure_handle.toolbar_contribution(cx);
        let fail_labels: Vec<&str> = fail_toolbar
            .items
            .iter()
            .map(|item| item.label.as_ref())
            .collect();
        assert_eq!(fail_labels, vec!["重试", "关闭"]);
    });

    // Switch back to en-US and verify English strings match cleanly.
    cx.update(|cx| {
        cx.global_mut::<I18nManager>().set_language_by_id("en-US");
        let en = MediaStrings::for_locale(MediaLocale::EnUs, Arc::new(I18nStrings::en_us()));
        assert_eq!(en.actual_size_tooltip().as_ref(), "Actual Size (100%)");
        assert!(en.saved_as_notice(&svg_path).contains("Saved as"));

        let svg_status = svg_handle.status_bar_contribution(cx);
        assert_eq!(svg_status.mode_label.as_deref(), Some("SVG Preview"));
        assert_eq!(
            svg_status.custom_segments[0].tooltip.as_deref(),
            Some("Zoom")
        );

        let svg_toolbar = svg_handle.toolbar_contribution(cx);
        let labels: Vec<&str> = svg_toolbar
            .items
            .iter()
            .map(|item| item.label.as_ref())
            .collect();
        assert_eq!(
            labels,
            vec!["Zoom Out", "100%", "Zoom In", "Fit Canvas", "Source"]
        );

        let fail_status = failure_handle.status_bar_contribution(cx);
        assert_eq!(fail_status.mode_label.as_deref(), Some("Open Failed"));
        assert_eq!(fail_status.custom_segments[0].label.as_ref(), "Not Found");
    });

    // Verify named SVG SaveAs and missing-source Image SaveAs emit localized zh-CN notices.
    let notices: Arc<Mutex<Vec<(NoticeLevel, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let notices_sink = Arc::clone(&notices);
    let hooks = MediaHostHooks {
        event_sink: Some(Arc::new(move |event, _window, _cx| {
            if let PaneItemEvent::Notice { level, message, .. } = event
                && let Ok(mut guard) = notices_sink.lock()
            {
                guard.push((level, message.to_string()));
            }
        })),
        ..MediaHostHooks::default()
    };
    let missing_img = dir.path().join("vanished.png");
    let target_copy = dir.path().join("out.png");
    let (_, visual) = cx.add_window_view(|_window, _cx| EmptyView);
    visual.update(|window, cx| {
        cx.global_mut::<I18nManager>().set_language_by_id("zh-CN");
        let named_svg = cx.new(|cx| {
            SvgPreviewView::from_bytes(
                PaneItemId::new(),
                Some(svg_path.clone()),
                common::transparent_svg_bytes(),
                1,
                None,
                hooks.clone(),
                cx,
            )
        });
        let named_handle = MediaPaneItemHandle::svg(PaneItemId::new(), named_svg);
        assert_eq!(
            named_handle.dispatch_command(DocumentCommand::SaveAs, window, cx),
            CommandDispatchResult::Handled
        );

        let missing_view = cx.new(|cx| {
            ImagePreviewView::with_hooks(PaneItemId::new(), missing_img, None, hooks, cx)
        });
        let missing_handle = MediaPaneItemHandle::image(PaneItemId::new(), missing_view);
        let cmd = DocumentCommand::Custom(format!(
            "{SAVE_AS_PATH_COMMAND_PREFIX}{}",
            target_copy.display()
        ));
        assert_eq!(
            missing_handle.dispatch_command(cmd, window, cx),
            CommandDispatchResult::Handled
        );
    });
    visual.run_until_parked();
    let recorded = notices.lock().expect("lock notices");
    assert!(recorded.iter().any(|(lvl, msg)| *lvl == NoticeLevel::Info && msg == "请指定另存为目标路径。"));
    assert!(recorded.iter().any(|(lvl, msg)| *lvl == NoticeLevel::Error && msg.contains("原图片文件不存在")));
}
