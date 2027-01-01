// @author kongweiguang

//! Contract tests for `gmark-plugin-pdf` layout geometry, VRAM-safe tile cache,
//! session state codec, `PdfPluginFactory`, and `PdfPaneItemHandle`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_application::{DocumentPluginRegistry, OpenEntryPoint};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, DocumentMode, FormatId};
use gmark_plugin_pdf::{
    FitMode, MAX_ZOOM, MIN_ZOOM, PAGE_GAP, PAGE_MARGIN, PDF_PLUGIN_ID, PDF_STATE_PLUGIN_ID,
    PDF_STATE_VERSION, PT_TO_LPX, PageRect, PageSize, PdfBitmap, PdfHostHooks, PdfLayout,
    PdfPluginFactory, PdfSystemActionPort, PdfTileCache, PdfViewState, TileKey, decode_view_state,
    encode_view_state, pdf_plugin_descriptor, sanitize_zoom,
};
use gmark_plugin_sdk::workspace_commands::OUTLINE_JUMP_COMMAND_PREFIX;
use gmark_plugin_sdk::{
    CommandDispatchResult, DetachGuard, DiscardOutcome, DocumentCommand, DocumentOpenRequest,
    DocumentPluginFactory as _, PanePersistencePolicy, PluginFactoryRegistry, PreparedSave,
    SaveMode,
};
use gpui::{Empty, TestAppContext};

fn make_bitmap(w: u32, h: u32, fill_byte: u8) -> PdfBitmap {
    PdfBitmap {
        width: w,
        height: h,
        bgra: vec![fill_byte; (w as usize) * (h as usize) * 4],
    }
}

#[derive(Default)]
struct RecordingSystemActions {
    opened: Mutex<Vec<PathBuf>>,
    revealed: Mutex<Vec<PathBuf>>,
    urls: Mutex<Vec<String>>,
}

impl PdfSystemActionPort for RecordingSystemActions {
    fn open_with_system(&self, path: &Path) -> Result<()> {
        if let Ok(mut g) = self.opened.lock() {
            g.push(path.to_path_buf());
        }
        Ok(())
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<()> {
        if let Ok(mut g) = self.revealed.lock() {
            g.push(path.to_path_buf());
        }
        Ok(())
    }

    fn open_external_url(&self, url: &str) -> Result<()> {
        if let Ok(mut g) = self.urls.lock() {
            g.push(url.to_owned());
        }
        Ok(())
    }
}

#[test]
fn layout_mixed_page_sizes_offsets_and_binary_search_visibility() {
    let mut layout = PdfLayout::new();
    layout.apply_initial_zoom(FitMode::Manual, 1.0);
    layout.set_viewport(1000.0, 700.0);

    let pages = vec![
        PageSize::new(612.0, 792.0),  // US Letter portrait
        PageSize::new(842.0, 595.0),  // A4 landscape
        PageSize::new(400.0, 1200.0), // Tall narrow page
    ];
    layout.set_pages(pages);

    let r0 = layout.page_rect(0).expect("page 0 rect");
    let r1 = layout.page_rect(1).expect("page 1 rect");
    let r2 = layout.page_rect(2).expect("page 2 rect");

    assert!((r0.y - f64::from(PAGE_MARGIN)).abs() < 1e-3);
    assert!((r1.y - (r0.y + f64::from(r0.height) + f64::from(PAGE_GAP))).abs() < 1e-3);
    assert!((r2.y - (r1.y + f64::from(r1.height) + f64::from(PAGE_GAP))).abs() < 1e-3);
    // Narrower page is horizontally centered relative to wider landscape page.
    assert!(r2.x > r1.x);

    assert_eq!(layout.visible_pages(0.0, 700.0), 0..1);
    assert_eq!(layout.visible_pages(r1.y - 50.0, 700.0), 0..2);
    assert_eq!(layout.visible_pages(r2.y + 10.0, 700.0), 2..3);

    // 1000+ pages binary search stays accurate at arbitrary deep scroll offsets.
    let mut big = PdfLayout::new();
    big.apply_initial_zoom(FitMode::Manual, 1.0);
    big.set_viewport(900.0, 600.0);
    big.set_pages(vec![PageSize::new(600.0, 800.0); 1200]);
    let target = big.page_rect(750).expect("page 750");
    let vis = big.visible_pages(target.y + 5.0, 600.0);
    assert!(vis.contains(&750));
    assert!(vis.len() <= 2);
}

#[test]
fn layout_current_page_35_percent_rule_and_reveal_rect() {
    let mut layout = PdfLayout::new();
    layout.apply_initial_zoom(FitMode::Manual, 1.0);
    layout.set_viewport(900.0, 600.0);
    layout.set_pages(vec![PageSize::new(600.0, 600.0); 5]);

    assert_eq!(layout.current_page(), 0);

    let r1 = layout.page_rect(1).expect("page 1");
    // Place scroll so 35% probe (scroll_y + 210) crosses into page 1.
    layout.set_scroll(0.0, r1.y - 200.0);
    assert_eq!(layout.current_page(), 1);

    // Just before 35% threshold still resolves to page 0.
    layout.set_scroll(0.0, r1.y - 230.0);
    assert_eq!(layout.current_page(), 0);

    layout.scroll_to_page(3);
    assert_eq!(layout.current_page(), 3);

    layout.reveal_rect(4, PageRect::new(100.0, 400.0, 220.0, 440.0));
    assert_eq!(layout.current_page(), 4);
}

#[test]
fn layout_fit_width_clamps_small_pages_and_fit_page_fits_both_axes() {
    let mut tiny = PdfLayout::new();
    tiny.set_viewport(1200.0, 800.0);
    tiny.set_pages(vec![PageSize::new(200.0, 300.0)]);
    // Raw width fit would exceed 1.5x; policy clamps to 1.25x.
    assert!((tiny.zoom() - 1.25).abs() < 1e-4);

    let mut standard = PdfLayout::new();
    standard.set_viewport(900.0, 700.0);
    standard.set_pages(vec![PageSize::new(612.0, 792.0)]);
    let expected_w = (900.0 - 2.0 * PAGE_MARGIN) / (612.0 * PT_TO_LPX);
    assert!((standard.zoom() - expected_w).abs() < 1e-3);

    standard.set_fit_mode(FitMode::Page);
    let expected_h = (700.0 - 2.0 * PAGE_MARGIN) / (792.0 * PT_TO_LPX);
    assert!((standard.zoom() - expected_h.min(expected_w)).abs() < 1e-3);
}

#[test]
fn layout_zoom_at_keeps_cursor_anchor_stationary() {
    let mut layout = PdfLayout::new();
    layout.apply_initial_zoom(FitMode::Manual, 1.0);
    layout.set_viewport(800.0, 600.0);
    layout.set_pages(vec![PageSize::new(612.0, 792.0); 4]);
    layout.set_scroll(0.0, 320.0);

    let cursor = (420.0, 260.0);
    let (page_before, x_before, y_before) = layout
        .hit_test_page(cursor.0, cursor.1)
        .expect("cursor inside page before zoom");

    layout.zoom_at(2.0, cursor);
    assert_eq!(layout.fit_mode(), FitMode::Manual);
    assert!((layout.zoom() - 2.0).abs() < 1e-4);

    let (page_after, x_after, y_after) = layout
        .hit_test_page(cursor.0, cursor.1)
        .expect("cursor inside page after zoom");
    assert_eq!(page_before, page_after);
    assert!((x_before - x_after).abs() < 1.5);
    assert!((y_before - y_after).abs() < 1.5);
}

#[test]
fn tile_cache_stale_scales_budget_eviction_and_pending_drops() {
    let mut cache = PdfTileCache::new();
    cache.set_active_scale(1000);
    let k1 = TileKey::new(0, 1000, 0, 0);
    assert!(cache.insert_tile(k1, make_bitmap(128, 128, 0xff)));
    assert_eq!(cache.tile_bytes(), 128 * 128 * 4);

    // Replacing same key drops previous GPU texture.
    assert!(cache.insert_tile(k1, make_bitmap(128, 128, 0xee)));
    assert_eq!(cache.pending_drop_count(), 1);
    assert_eq!(cache.take_pending_drops().len(), 1);

    // Switching scales keeps up to 3 stale scales; 4th drops oldest scale tiles.
    cache.set_active_scale(1250);
    let k2 = TileKey::new(0, 1250, 0, 0);
    cache.insert_tile(k2, make_bitmap(64, 64, 0xdd));
    cache.set_active_scale(1500);
    cache.set_active_scale(1750);
    assert_eq!(cache.stale_scales(), &[1500, 1250, 1000]);

    cache.set_active_scale(2000);
    assert_eq!(cache.stale_scales(), &[1750, 1500, 1250]);
    assert!(cache.peek_tile(&k1).is_none());
    assert!(cache.pending_drop_count() >= 1);
    let _ = cache.take_pending_drops();

    // Completing visible pages at active scale clears all stale scales and queues their textures.
    cache.clear_stale_scales_when_complete(true);
    assert!(cache.stale_scales().is_empty());
    assert!(cache.peek_tile(&k2).is_none());
    assert_eq!(cache.take_pending_drops().len(), 1);

    // Explicit eviction over budget protects visible keys and drops older unprotected tiles.
    let k_old = TileKey::new(1, 2000, 0, 0);
    let k_keep = TileKey::new(2, 2000, 0, 0);
    cache.insert_tile(k_old, make_bitmap(100, 100, 0xaa));
    cache.insert_tile(k_keep, make_bitmap(100, 100, 0xbb));
    let protected: HashSet<TileKey> = [k_keep].into_iter().collect();
    cache.evict_over_budget(100 * 100 * 4, &protected);
    assert!(cache.peek_tile(&k_old).is_none());
    assert!(cache.peek_tile(&k_keep).is_some());
    assert_eq!(cache.take_pending_drops().len(), 1);

    // `clear` drains all remaining tiles and thumbnails into `pending_drops`.
    cache.insert_thumbnail(0, make_bitmap(32, 48, 0xcc));
    cache.clear();
    assert_eq!(cache.tile_count(), 0);
    assert_eq!(cache.tile_bytes(), 0);
    assert_eq!(cache.take_pending_drops().len(), 2);
}

#[test]
fn state_codec_roundtrip_and_invalid_json_fallback() {
    let original = PdfViewState::new(7, 1.75, FitMode::Page, 42.5, 1980.0);
    let encoded = encode_view_state(&original);
    assert_eq!(encoded.view_mode.as_deref(), Some("preview"));
    let table_layout = encoded.table_layout.as_ref().expect("table_layout payload");
    assert_eq!(
        table_layout.get("plugin").and_then(|v| v.as_str()),
        Some(PDF_STATE_PLUGIN_ID)
    );
    assert_eq!(
        table_layout.get("version").and_then(|v| v.as_u64()),
        Some(u64::from(PDF_STATE_VERSION))
    );

    let decoded = decode_view_state(Some(&encoded));
    assert_eq!(decoded, original);

    // Foreign plugin payload safely falls back to defaults while preserving finite scroll.
    let foreign = WorkspaceSessionPaneViewState {
        scroll_x: Some(12.0),
        scroll_y: Some(88.0),
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.media",
            "version": 1,
            "zoom": 3.0
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    let fallback = decode_view_state(Some(&foreign));
    assert_eq!(fallback.page, 0);
    assert_eq!(fallback.fit_mode, FitMode::Width);
    assert!((fallback.zoom - 1.0).abs() < 1e-6);
    assert!((fallback.scroll_x - 12.0).abs() < 1e-6);
    assert!((fallback.scroll_y - 88.0).abs() < 1e-6);

    // Malformed / wrong-type JSON payload and non-finite numbers never panic.
    let corrupt = WorkspaceSessionPaneViewState {
        scroll_x: Some(f32::NAN),
        scroll_y: Some(f32::INFINITY),
        table_layout: Some(serde_json::json!("not-an-object")),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(decode_view_state(Some(&corrupt)), PdfViewState::default());
    assert!((sanitize_zoom(f32::NAN) - 1.0).abs() < 1e-6);
    assert!((sanitize_zoom(0.01) - MIN_ZOOM).abs() < 1e-6);
    assert!((sanitize_zoom(99.0) - MAX_ZOOM).abs() < 1e-6);
}

#[test]
fn pdf_plugin_descriptor_registers_cleanly_in_factory_registry() {
    let desc = pdf_plugin_descriptor();
    assert_eq!(desc.id.as_ref(), PDF_PLUGIN_ID);
    assert_eq!(desc.capabilities, DocumentCapabilities::read_only_pdf());

    let mut plugins = DocumentPluginRegistry::new();
    plugins.register(desc).expect("register pdf descriptor");

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(PdfPluginFactory::new()))
        .expect("register pdf factory");
    factories
        .validate_content_factories(&plugins)
        .expect("validate PDF factory coverage");
}

/// Ensure PDF hands document info commands it does not own back to the host, letting the host display the generic info dialog.
#[gpui::test]
fn factory_and_handle_contracts_cover_commands_chrome_and_fork(cx: &mut TestAppContext) {
    let recorder = Arc::new(RecordingSystemActions::default());
    let factory = PdfPluginFactory::with_hooks(PdfHostHooks {
        system_actions: recorder.clone(),
        event_sink: None,
        on_retry: None,
    });
    assert_eq!(factory.format_ids(), &[FormatId::PDF]);

    let (_, visual) = cx.add_window_view(|_, _| Empty);
    let sample_path = PathBuf::from("sample-contract.pdf");

    visual.update(|window, cx| {
        // Rejects non-PDF format and missing path cleanly.
        assert!(
            factory
                .create_item(DocumentOpenRequest::new_untitled(FormatId::PDF), window, cx)
                .is_err()
        );
        assert!(
            factory
                .create_item(
                    DocumentOpenRequest::for_path(
                        FormatId::IMAGE,
                        sample_path.clone(),
                        OpenEntryPoint::WorkspaceTree
                    ),
                    window,
                    cx
                )
                .is_err()
        );

        let initial_state =
            encode_view_state(&PdfViewState::new(0, 1.5, FitMode::Manual, 0.0, 0.0));
        let mut req = DocumentOpenRequest::for_path(
            FormatId::PDF,
            sample_path.clone(),
            OpenEntryPoint::WorkspaceTree,
        );
        req.view_state = Some(initial_state);

        let item = factory
            .create_item(req, window, cx)
            .expect("create PDF pane item");
        assert_eq!(item.format_id(), FormatId::PDF);
        assert_eq!(item.file_path(cx), Some(sample_path.clone()));
        assert_eq!(item.title(cx).as_ref(), "sample-contract.pdf");
        assert!(!item.is_dirty(cx));
        assert_eq!(
            item.capabilities(cx),
            DocumentCapabilities {
                searchable: false,
                ..DocumentCapabilities::read_only_pdf()
            }
        );
        assert_eq!(item.active_mode(cx), Some(DocumentMode::Preview));
        assert_eq!(item.can_detach(cx), DetachGuard::Allowed);
        assert_eq!(
            item.persistence_policy(),
            PanePersistencePolicy::SessionDocument
        );
        assert!(matches!(
            item.prepare_save(SaveMode::Save, window, cx)
                .expect("prepare_save"),
            PreparedSave::Unsupported(_)
        ));
        assert_eq!(
            item.discard_unsaved(0, cx).expect("discard_unsaved"),
            DiscardOutcome::NotDirty
        );

        let status = item.status_bar_contribution(cx);
        assert!(status.read_only);
        assert_eq!(status.language_label.as_deref(), Some("PDF"));
        assert!(
            status
                .custom_segments
                .iter()
                .any(|s| s.id.as_ref() == "pdf-zoom")
        );

        let outline = item.outline_contribution(cx);
        assert!(outline.entries.iter().any(|e| e.id.as_ref() == "info:name"));
        assert!(outline.entries.iter().any(|e| e.id.as_ref() == "info:path"));

        let menu = item
            .document_menu_contribution(cx)
            .expect("PDF format menu");
        assert_eq!(menu.id.as_ref(), "menu.format.pdf");
        assert_eq!(menu.label.as_ref(), "PDF");

        assert!(matches!(
            item.dispatch_command(DocumentCommand::ShowDocumentInfo, window, cx),
            CommandDispatchResult::Unsupported(_)
        ));

        assert_eq!(
            item.dispatch_command(DocumentCommand::Find, window, cx),
            CommandDispatchResult::Ignored
        );
        assert_eq!(
            item.dispatch_command(
                DocumentCommand::Custom("pdf.zoom_in".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            item.dispatch_command(
                DocumentCommand::Custom(format!("{OUTLINE_JUMP_COMMAND_PREFIX}2:pdf:page:1:0")),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            item.dispatch_command(
                DocumentCommand::Custom("pdf.open_system".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            item.dispatch_command(
                DocumentCommand::Custom("pdf.reveal_in_manager".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            recorder.opened.lock().expect("opened lock").as_slice(),
            std::slice::from_ref(&sample_path)
        );
        assert_eq!(
            recorder.revealed.lock().expect("revealed lock").as_slice(),
            std::slice::from_ref(&sample_path)
        );

        let forked = item.fork_view(window, cx).expect("fork PDF view");
        assert_ne!(forked.item_id(), item.item_id());
        let orig_state = decode_view_state(Some(&item.serialize_view_state(cx)));
        let fork_state = decode_view_state(Some(&forked.serialize_view_state(cx)));
        assert_eq!(fork_state.fit_mode, orig_state.fit_mode);
        assert!((fork_state.zoom - orig_state.zoom).abs() < 1e-4);

        assert_eq!(
            item.dispatch_command(DocumentCommand::GoToLine, window, cx),
            CommandDispatchResult::Ignored
        );
    });
}

#[test]
fn scrollbar_geometry_supports_thumb_drag_and_track_jump_without_drift() {
    use gmark_plugin_pdf::viewer::state_codec::PdfPointerState;

    let mut layout = PdfLayout::new();
    layout.apply_initial_zoom(FitMode::Manual, 1.0);
    layout.set_viewport(900.0, 600.0);
    layout.set_pages(vec![PageSize::new(612.0, 792.0); 5]);

    let geom = layout
        .scrollbar_geometry()
        .expect("scrollable 5-page PDF has scrollbar");
    assert!(geom.hit_thumb(geom.hit_left + 4.0, geom.thumb_top + 5.0));
    assert!(!geom.hit_track(100.0, geom.thumb_top + 5.0));

    let mut pointer = PdfPointerState::default();
    // Clicking halfway down the track jumps immediately and starts dragging.
    let track_mid_y = geom.track_top + geom.track_height * 0.5;
    assert!(
        pointer
            .try_begin_scrollbar_drag((geom.hit_left + 4.0, track_mid_y), &mut layout)
            .is_some()
    );
    assert!(pointer.scrollbar_active());
    assert!(layout.scroll_y() > 0.0);

    // Dragging all the way to the bottom reaches max_scroll_y.
    assert!(
        pointer
            .update_scrollbar_drag(geom.track_top + geom.track_height, &mut layout)
            .is_some()
    );
    assert!((layout.scroll_y() - layout.max_scroll_y()).abs() < 2.0);

    let (dirty, link) = pointer.finish(None);
    assert!(dirty);
    assert!(link.is_none());
    assert!(pointer.scrollbar_drag_offset.is_none());
}

#[test]
fn first_viewport_transition_from_zero_does_not_shift_restored_scroll() {
    let mut layout = PdfLayout::new();
    layout.apply_initial_zoom(FitMode::Width, 1.0);
    layout.set_pages(vec![PageSize::new(612.0, 792.0); 4]);
    // Transitioning from uninitialized (0, 0) viewport must not project a bogus -0.35*vh anchor.
    assert!(layout.set_viewport(800.0, 600.0));
    assert_eq!(layout.scroll_y(), 0.0);
}

#[test]
fn key_classification_never_hijacks_editing_keys_when_text_input_focused() {
    use gmark_plugin_pdf::actions::{PdfKeyAction, classify_pdf_key_action};

    let none = gpui::Modifiers::default();
    let ctrl = gpui::Modifiers {
        control: true,
        ..Default::default()
    };
    let shift = gpui::Modifiers {
        shift: true,
        ..Default::default()
    };

    // While typing in Find or Page Jump input, editing keys pass through untouched.
    for key in ["space", "home", "end", "up", "down", "pageup", "pagedown"] {
        assert_eq!(
            classify_pdf_key_action(key, none, true),
            None,
            "key {key} should not be hijacked"
        );
    }
    assert_eq!(classify_pdf_key_action("a", ctrl, true), None);
    assert_eq!(classify_pdf_key_action("c", ctrl, true), None);
    assert_eq!(
        classify_pdf_key_action("enter", shift, true),
        Some(PdfKeyAction::FindPrev)
    );
    assert_eq!(
        classify_pdf_key_action("f3", none, true),
        Some(PdfKeyAction::FindNext)
    );
    assert_eq!(
        classify_pdf_key_action("g", ctrl, true),
        Some(PdfKeyAction::GoToPage)
    );
    assert_eq!(
        classify_pdf_key_action("escape", none, true),
        Some(PdfKeyAction::Escape)
    );

    // When canvas is focused, navigation and selection shortcuts work normally.
    assert_eq!(
        classify_pdf_key_action("space", none, false),
        Some(PdfKeyAction::HoldSpace)
    );
    assert_eq!(
        classify_pdf_key_action("home", none, false),
        Some(PdfKeyAction::FirstPage)
    );
    assert_eq!(
        classify_pdf_key_action("c", ctrl, false),
        Some(PdfKeyAction::CopySelection)
    );
    assert_eq!(
        classify_pdf_key_action("a", ctrl, false),
        Some(PdfKeyAction::SelectPageText)
    );
    assert_eq!(
        classify_pdf_key_action("g", ctrl, false),
        Some(PdfKeyAction::GoToPage)
    );
}

/// Regression test for BUG-008: continuous pinch-zoom across multiple stale scales
/// must never exceed the strict hard VRAM byte ceiling, evicting oldest stale scales first.
#[test]
fn tile_cache_hard_cap_evicts_oldest_stale_scales_under_continuous_zoom() {
    let tile_bytes = 64 * 64 * 4; // 16 KiB per tile
    let cap = tile_bytes * 3; // 48 KiB strict ceiling
    let mut cache = PdfTileCache::with_hard_cap(cap);
    assert_eq!(cache.hard_cap_bytes(), cap);

    // Simulate continuous zoom: 1000 -> 1100 -> 1200 -> 1300 (each inserts 1 tile).
    let k1000 = TileKey::new(0, 1000, 0, 0);
    let k1100 = TileKey::new(0, 1100, 0, 0);
    let k1200 = TileKey::new(0, 1200, 0, 0);
    let k1300 = TileKey::new(0, 1300, 0, 0);

    cache.set_active_scale(1000);
    assert!(cache.insert_tile(k1000, make_bitmap(64, 64, 0x11)));
    assert!(cache.tile_bytes() <= cap);

    cache.set_active_scale(1100);
    assert!(cache.insert_tile(k1100, make_bitmap(64, 64, 0x22)));
    assert!(cache.tile_bytes() <= cap);

    cache.set_active_scale(1200);
    assert!(cache.insert_tile(k1200, make_bitmap(64, 64, 0x33)));
    assert_eq!(cache.tile_bytes(), cap);

    // 4th scale must evict oldest stale scale (1000) to stay within the hard cap.
    cache.set_active_scale(1300);
    assert!(cache.insert_tile(k1300, make_bitmap(64, 64, 0x44)));
    assert!(cache.tile_bytes() <= cap);
    assert!(cache.peek_tile(&k1000).is_none());
    assert!(cache.peek_tile(&k1100).is_some());
    assert!(cache.peek_tile(&k1200).is_some());
    assert!(cache.peek_tile(&k1300).is_some());

    // `enforce_budget` with huge `needed_bytes` + stale fallback must still stay <= hard cap.
    let protected: HashSet<TileKey> = [k1100, k1200, k1300].into_iter().collect();
    cache.enforce_budget(cap * 10, &protected);
    assert!(cache.tile_bytes() <= cap);

    // Even a large burst of protected + stale tiles stays strictly capped.
    let k1300_b = TileKey::new(1, 1300, 0, 0);
    assert!(cache.insert_tile(k1300_b, make_bitmap(64, 64, 0x55)));
    assert!(cache.tile_bytes() <= cap);
    assert!(cache.peek_tile(&k1100).is_none());
    assert!(cache.peek_tile(&k1300_b).is_some());
    assert!(cache.take_pending_drops().len() >= 2);
}
