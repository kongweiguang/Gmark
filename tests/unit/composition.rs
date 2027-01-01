// @author kongweiguang

use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_markdown::{BlockEvent, BlockKind, MarkdownView};
use gmark_workbench::DocumentOpenRequest;
use gpui::{TestAppContext, WindowOptions};
use tempfile::TempDir;

use super::{DesktopComposition, classify_local_link_support};

fn init_desktop_test_globals(cx: &mut gpui::App) {
    cx.set_global(crate::theme::ThemeManager::default());
    cx.set_global(crate::i18n::I18nManager::default());
    gmark_ui::visual_preferences::VisualPreferencesManager::init(cx, Default::default());
    crate::preferences::EditorSettings::init_from_preferences(
        cx,
        &crate::preferences::AppPreferences::default(),
    );
    DesktopComposition::init(cx);
}

#[gpui::test]
fn local_link_support_classifier_distinguishes_supported_docs_from_external_binaries(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let md = dir.path().join("doc.md");
    let json = dir.path().join("data.json");
    let rs = dir.path().join("lib.rs");
    let zip = dir.path().join("archive.zip");
    let mp4 = dir.path().join("clip.mp4");
    let docx = dir.path().join("report.docx");
    let bin = dir.path().join("opaque.bin");
    let sub = dir.path().join("folder");

    std::fs::write(&md, "# Hello\n").expect("write md");
    std::fs::write(&json, "{}\n").expect("write json");
    std::fs::write(&rs, "fn main() {}\n").expect("write rs");
    std::fs::write(&zip, b"PK\x03\x04").expect("write zip");
    std::fs::write(&mp4, b"\x00\x00\x00\x18ftyp").expect("write mp4");
    std::fs::write(&docx, b"PK\x03\x04").expect("write docx");
    std::fs::write(&bin, b"\x00\x01\x02\x03binary\x00").expect("write bin");
    std::fs::create_dir_all(&sub).expect("create dir");

    cx.update(|cx| {
        init_desktop_test_globals(cx);
        let comp = DesktopComposition::ensure(cx);
        let policy = LoadingPolicy::default();
        assert!(
            classify_local_link_support(&md, comp.formats(), comp.open_router().as_ref(), policy).0
        );
        assert!(
            classify_local_link_support(&json, comp.formats(), comp.open_router().as_ref(), policy)
                .0
        );
        assert!(
            classify_local_link_support(&rs, comp.formats(), comp.open_router().as_ref(), policy).0
        );
        assert!(
            !classify_local_link_support(&zip, comp.formats(), comp.open_router().as_ref(), policy)
                .0
        );
        assert!(
            !classify_local_link_support(&mp4, comp.formats(), comp.open_router().as_ref(), policy)
                .0
        );
        assert!(
            !classify_local_link_support(
                &docx,
                comp.formats(),
                comp.open_router().as_ref(),
                policy
            )
            .0
        );
        assert!(
            !classify_local_link_support(&bin, comp.formats(), comp.open_router().as_ref(), policy)
                .0
        );
        assert!(
            !classify_local_link_support(&sub, comp.formats(), comp.open_router().as_ref(), policy)
                .0
        );
    });
}

#[gpui::test]
fn desktop_composition_opens_and_reuses_cross_doc_markdown_link_with_anchor(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new().expect("tempdir");
    let index_md = dir.path().join("index.md");
    let guide_md = dir.path().join("guide.md");
    std::fs::write(&index_md, "# Index\n\nSee [Guide](./guide.md#详细-说明)\n")
        .expect("write index");
    std::fs::write(
        &guide_md,
        "# 指南\n\n## 第一章\n\n内容\n\n## 详细 说明\n\n目标节\n\n## 第二章\n\n结尾\n",
    )
    .expect("write guide");

    let window = cx.update(|cx| {
        init_desktop_test_globals(cx);
        let comp = DesktopComposition::ensure(cx);
        comp.open_workbench_window(
            cx,
            WindowOptions::default(),
            LoadingPolicy::default(),
            move |wb, window, cx| {
                wb.open_document(
                    DocumentOpenRequest::for_path(
                        FormatId::MARKDOWN,
                        index_md.clone(),
                        gmark_application::OpenEntryPoint::WorkspaceTree,
                    ),
                    None,
                    window,
                    cx,
                )
                .expect("open index.md");
            },
        )
        .expect("open workbench window")
    });

    let origin_pane = cx.update(|cx| window.read(cx).expect("read wb").focused_pane_id());

    // Initiate cross-doc relative links and Chinese anchor jumps from index.md.
    let _ = window.update(cx, |wb, _window, cx| {
        let md_view = wb
            .focused_item()
            .expect("index item")
            .view()
            .downcast::<MarkdownView>()
            .expect("downcast index view");
        let first_block = md_view.read(cx).tree().visible_blocks()[0].entity.clone();
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "./guide.md#详细-说明".to_owned(),
                open_target: "./guide.md#详细-说明".to_owned(),
            });
        });
    });
    cx.run_until_parked();

    // Verify guide.md opened in the initiating pane and scrolled precisely to the target detailed heading.
    let (tab_count_after_open, guide_active_heading) = cx.update(|cx| {
        let wb = window.read(cx).expect("read wb");
        let tabs = wb
            .pane_tree()
            .pane(origin_pane)
            .expect("origin pane")
            .tabs()
            .len();
        let guide_view = wb
            .focused_item()
            .expect("guide item")
            .view()
            .downcast::<MarkdownView>()
            .expect("downcast guide view");
        let active_id = guide_view.read(cx).active_block_id().expect("active block");
        let title = guide_view
            .read(cx)
            .tree()
            .block_entity_by_id(active_id)
            .map(|blk| {
                assert!(matches!(blk.read(cx).kind(), BlockKind::Heading { .. }));
                blk.read(cx).record.title.visible_text()
            })
            .expect("heading title");
        (tabs, title)
    });
    assert_eq!(tab_count_after_open, 2);
    assert_eq!(guide_active_heading, "详细 说明");

    // Switch back to index.md and click the link to guide.md's second chapter again: must reuse the existing tab and jump to that heading.
    let _ = window.update(cx, |wb, window, cx| {
        let first_tab = wb
            .pane_tree()
            .pane(origin_pane)
            .expect("origin pane")
            .tabs()[0]
            .tab_id;
        wb.set_active_tab(origin_pane, first_tab, window, cx)
            .expect("switch back to index.md");
        let md_view = wb
            .focused_item()
            .expect("index item")
            .view()
            .downcast::<MarkdownView>()
            .expect("downcast index view");
        let first_block = md_view.read(cx).tree().visible_blocks()[0].entity.clone();
        first_block.update(cx, |_blk, cx| {
            cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: "./guide.md#第二章".to_owned(),
                open_target: "./guide.md#第二章".to_owned(),
            });
        });
    });
    cx.run_until_parked();

    let (tab_count_after_reuse, reused_heading) = cx.update(|cx| {
        let wb = window.read(cx).expect("read wb");
        let tabs = wb
            .pane_tree()
            .pane(origin_pane)
            .expect("origin pane")
            .tabs()
            .len();
        let guide_view = wb
            .focused_item()
            .expect("guide item")
            .view()
            .downcast::<MarkdownView>()
            .expect("downcast guide view");
        let active_id = guide_view.read(cx).active_block_id().expect("active block");
        let title = guide_view
            .read(cx)
            .tree()
            .block_entity_by_id(active_id)
            .map(|blk| blk.read(cx).record.title.visible_text())
            .expect("heading title");
        (tabs, title)
    });
    assert_eq!(tab_count_after_reuse, 2, "existing tab must be reused");
    assert_eq!(reused_heading, "第二章");
}
