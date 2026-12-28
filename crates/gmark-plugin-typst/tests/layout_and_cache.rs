// @author kongweiguang

//! External unit tests for Typst layout, content-hash VRAM cache, state codec, modes, and hooks.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentMode, DocumentViewId};
use gmark_plugin_typst::{
    MAX_ZOOM, MIN_ZOOM, PAGE_GAP, PAGE_MARGIN, PT_TO_LPX, PageCacheKey, TYPST_STATE_PLUGIN_ID,
    TypstCompileCadence, TypstDefaultFit, TypstFitMode, TypstHostHooks, TypstPageCache,
    TypstPreviewLayout, TypstRuntimePreferences, TypstSandboxPolicy, TypstSnippetKind,
    TypstToolbarTier, TypstViewMode, TypstViewState, decode_view_state, encode_view_state,
    sanitize_zoom, toolbar_tier_for_width,
};
use gmark_typst::{RenderedPageBgra, TypstPageMeta, TypstPreviewTone};

fn sample_pages(count: usize) -> Vec<TypstPageMeta> {
    (0..count)
        .map(|i| TypstPageMeta {
            index: i,
            width_pt: 595.0,
            height_pt: 842.0,
            content_hash: (i as u64).wrapping_add(100),
        })
        .collect()
}

fn synthetic_bgra(width: u32, height: u32, fill: u8) -> RenderedPageBgra {
    RenderedPageBgra {
        width,
        height,
        bgra: vec![fill; (width as usize) * (height as usize) * 4],
    }
}

#[test]
fn layout_visible_pages_binary_search_and_prefetch() {
    let mut layout = TypstPreviewLayout::new();
    layout.set_viewport(800.0, 900.0);
    layout.apply_initial_zoom(TypstFitMode::Manual, 1.0);
    layout.set_pages(sample_pages(20));

    let vis_top = layout.visible_pages(0.0, 900.0);
    assert_eq!(vis_top, 0..1);
    assert_eq!(layout.current_page(), 0);

    let prefetch_down = layout.prefetch_pages(true);
    assert!(prefetch_down.end > vis_top.end);

    layout.scroll_to_page(10);
    assert_eq!(layout.current_page(), 10);
    let vis_mid = layout.visible_pages(layout.scroll_y(), 900.0);
    assert!(vis_mid.contains(&10));
}

#[test]
fn layout_fit_modes_cursor_zoom_and_hit_test() {
    let mut layout = TypstPreviewLayout::new();
    layout.set_viewport(900.0, 700.0);
    layout.set_pages(sample_pages(3));

    // Default FitMode::Width fits 595pt page inside (900 - 48)px.
    assert_eq!(layout.fit_mode(), TypstFitMode::Width);
    let expected_w_zoom = (900.0 - 2.0 * PAGE_MARGIN) / (595.0 * PT_TO_LPX);
    assert!((layout.zoom() - expected_w_zoom).abs() < 0.01);

    // Switch to FitMode::Page fits height (842pt) inside (700 - 48)px.
    layout.set_fit_mode(TypstFitMode::Page);
    assert_eq!(layout.fit_mode(), TypstFitMode::Page);
    let expected_p_zoom = (700.0 - 2.0 * PAGE_MARGIN) / (842.0 * PT_TO_LPX);
    assert!((layout.zoom() - expected_p_zoom).abs() < 0.01);

    // Zoom clamping bounds [25%, 400%].
    layout.set_manual_zoom(10.0);
    assert!((layout.zoom() - MAX_ZOOM).abs() < 1e-4);
    layout.set_manual_zoom(0.05);
    assert!((layout.zoom() - MIN_ZOOM).abs() < 1e-4);

    // Hit-test maps viewport coordinates back into Typst page points.
    layout.set_manual_zoom(1.0);
    layout.set_scroll(0.0, 0.0);
    let rect0 = layout.page_rect(0).expect("page 0 rect");
    let hit = layout.hit_test_page(rect0.x + 100.0, (rect0.y as f32) + 200.0);
    let (page, x_pt, y_pt) = hit.expect("hit inside page 0");
    assert_eq!(page, 0);
    assert!((x_pt - 100.0 / PT_TO_LPX).abs() < 0.5);
    assert!((y_pt - 200.0 / PT_TO_LPX).abs() < 0.5);

    // Cursor-anchored zoom keeps document point stable under the cursor.
    let anchor = (rect0.x + 120.0, (rect0.y as f32) + 150.0);
    let before = layout
        .hit_test_page(anchor.0, anchor.1)
        .expect("before zoom");
    layout.zoom_at(2.0, anchor);
    let after = layout
        .hit_test_page(anchor.0, anchor.1)
        .expect("after zoom");
    assert_eq!(before.0, after.0);
    assert!((before.1 - after.1).abs() < 1.5);
    assert!((before.2 - after.2).abs() < 1.5);

    // Page gap invariant between page 0 and page 1.
    let r0 = layout.page_rect(0).expect("r0");
    let r1 = layout.page_rect(1).expect("r1");
    assert!(((r1.y - (r0.y + f64::from(r0.height))) - f64::from(PAGE_GAP)).abs() < 0.1);
}

#[test]
fn cache_content_hash_invalidation_stale_fallback_and_vram_drops() {
    let mut cache = TypstPageCache::with_max_bytes(4096);
    cache.set_active_scale(1000);

    let key0 = PageCacheKey::new(0, 111, 1000);
    let key1 = PageCacheKey::new(1, 222, 1000);
    assert!(cache.insert_page(key0, synthetic_bgra(16, 16, 200))); // 1024 B
    assert!(cache.insert_page(key1, synthetic_bgra(16, 16, 180))); // 1024 B
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.pending_drop_count(), 0);

    // Recompile where page 0 is unchanged (hash 111) and page 1 changed (hash 333).
    let updated_pages = vec![
        TypstPageMeta {
            index: 0,
            width_pt: 595.0,
            height_pt: 842.0,
            content_hash: 111,
        },
        TypstPageMeta {
            index: 1,
            width_pt: 595.0,
            height_pt: 842.0,
            content_hash: 333,
        },
    ];
    cache.sync_pages(&updated_pages);

    // Page 0 stays cached without re-render; page 1 evicted from exact cache but preserved as fallback.
    assert!(cache.contains(&key0));
    assert!(!cache.contains(&key1));
    assert!(cache.peek_fallback(1, 333).is_some());

    // Inserting new render for page 1 replaces fallback and queues old texture into pending_drops.
    let key1_new = PageCacheKey::new(1, 333, 1000);
    assert!(cache.insert_page(key1_new, synthetic_bgra(16, 16, 210)));
    let drops = cache.take_pending_drops();
    assert_eq!(drops.len(), 1);

    // Zoom to 1500 retains 1000 as stale scale for zero-flicker fallback.
    cache.set_active_scale(1500);
    assert_eq!(cache.stale_scales(), &[1000]);
    assert!(cache.peek_fallback(0, 111).is_some());

    // Clearing stale scales drops 1000 entries once visible pages at 1500 are ready.
    let key0_z = PageCacheKey::new(0, 111, 1500);
    assert!(cache.insert_page(key0_z, synthetic_bgra(24, 24, 220)));
    cache.clear_stale_scales_if_complete(true);
    assert!(cache.stale_scales().is_empty());
    assert!(!cache.contains(&key0));
    assert!(cache.pending_drop_count() >= 1);
    let _ = cache.take_pending_drops();

    // Budget eviction respects protected keys AND immediately queues evicted textures into pending_drops!
    let mut small = TypstPageCache::with_max_bytes(2048);
    small.set_active_scale(1000);
    let p0 = PageCacheKey::new(0, 1, 1000);
    let p1 = PageCacheKey::new(1, 2, 1000);
    let p2 = PageCacheKey::new(2, 3, 1000);
    assert!(small.insert_page(p0, synthetic_bgra(16, 16, 1)));
    assert!(small.insert_page(p1, synthetic_bgra(16, 16, 2)));
    assert!(small.insert_page(p2, synthetic_bgra(16, 16, 3)));
    assert_eq!(
        small.fallback_count(),
        0,
        "insert_page must not leak into fallback_by_page"
    );
    let mut protected = HashSet::new();
    protected.insert(p2);
    small.evict_over_budget(&protected);
    assert!(small.total_bytes() <= 2048);
    assert!(small.contains(&p2));
    assert!(
        small.pending_drop_count() > 0,
        "evict_over_budget MUST enqueue evicted GPU textures into pending_drops"
    );
    let evicted = small.take_pending_drops();
    assert_eq!(evicted.len(), 1);

    // Clear queues every remaining GPU texture for drop.
    small.clear();
    assert!(small.is_empty());
    assert_eq!(small.pending_drop_count(), 2);
}

#[test]
fn cache_caps_stale_scales_and_releases_offscreen_fallbacks() {
    let mut cache = TypstPageCache::with_max_bytes(16 * 1024);
    cache.set_active_scale(1000);
    assert!(cache.insert_page(PageCacheKey::new(0, 10, 1000), synthetic_bgra(16, 16, 1)));
    assert!(cache.insert_page(PageCacheKey::new(1, 20, 1000), synthetic_bgra(16, 16, 2)));

    // Zoom twice: only 1 stale scale may be retained; older scale 1000 must drop into pending_drops.
    cache.set_active_scale(1250);
    assert_eq!(cache.stale_scales(), &[1000]);
    assert!(cache.insert_page(PageCacheKey::new(0, 10, 1250), synthetic_bgra(16, 16, 3)));
    cache.set_active_scale(1500);
    assert_eq!(cache.stale_scales(), &[1250]);
    assert_eq!(cache.take_pending_drops().len(), 2);

    // Trigger cross-revision fallback on page 0 and page 1, then scroll so only page 1 is visible.
    cache.set_active_scale(1250);
    assert!(cache.insert_page(PageCacheKey::new(1, 20, 1250), synthetic_bgra(16, 16, 4)));
    cache.sync_pages(&[
        TypstPageMeta {
            index: 0,
            width_pt: 595.0,
            height_pt: 842.0,
            content_hash: 99,
        },
        TypstPageMeta {
            index: 1,
            width_pt: 595.0,
            height_pt: 842.0,
            content_hash: 88,
        },
    ]);
    assert_eq!(cache.fallback_count(), 2);
    assert_eq!(cache.total_bytes(), 2048);

    // Retaining visible range 1..2 immediately drops off-screen fallback for page 0.
    cache.retain_visible_fallbacks(1..2);
    assert_eq!(cache.fallback_count(), 1);
    assert_eq!(cache.total_bytes(), 1024);
    assert_eq!(cache.take_pending_drops().len(), 1);
}

#[test]
fn state_codec_round_trip_and_sanitization() {
    let original = TypstViewState::new(3, 1.5, TypstFitMode::Page, 12.0, 420.5);
    let encoded = encode_view_state(&original);
    let decoded = decode_view_state(Some(&encoded));
    assert_eq!(decoded, original);

    // Foreign plugin payloads are safely ignored while keeping scroll offsets.
    let foreign = WorkspaceSessionPaneViewState {
        scroll_x: Some(15.0),
        scroll_y: Some(80.0),
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.other",
            "version": 1,
            "page": 99,
            "zoom": 3.0
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    let decoded_foreign = decode_view_state(Some(&foreign));
    assert_eq!(decoded_foreign.page, 0);
    assert_eq!(decoded_foreign.fit_mode, TypstFitMode::Width);
    assert!((decoded_foreign.scroll_y - 80.0).abs() < 0.01);

    // Corrupt / non-finite values sanitize cleanly.
    assert!((sanitize_zoom(f32::NAN) - 1.0).abs() < 1e-4);
    assert!((sanitize_zoom(-5.0) - 1.0).abs() < 1e-4);
    assert!((sanitize_zoom(99.0) - MAX_ZOOM).abs() < 1e-4);
    assert_eq!(TYPST_STATE_PLUGIN_ID, "gmark.typst");
}

#[test]
fn typst_view_mode_rejects_live_and_resolves_defaults() {
    assert_eq!(TypstViewMode::default(), TypstViewMode::Split);
    assert_eq!(
        TypstViewMode::from_mode_str("source"),
        Some(TypstViewMode::Source)
    );
    assert_eq!(
        TypstViewMode::from_mode_str("split"),
        Some(TypstViewMode::Split)
    );
    assert_eq!(
        TypstViewMode::from_mode_str("preview"),
        Some(TypstViewMode::Preview)
    );
    assert_eq!(
        TypstViewMode::from_mode_str("typst-preview"),
        Some(TypstViewMode::Preview)
    );
    assert_eq!(TypstViewMode::from_mode_str("live"), None);
    assert_eq!(TypstViewMode::from_mode_str("rendered"), None);
    assert_eq!(
        TypstViewMode::from_document_view_id(&DocumentViewId::typst_preview()),
        TypstViewMode::Preview
    );
    assert_eq!(
        TypstViewMode::from_document_view_id(&DocumentViewId::split()),
        TypstViewMode::Split
    );
    assert_eq!(
        TypstViewMode::mode_capabilities().default_mode,
        DocumentMode::Split
    );
}

#[test]
fn host_hooks_root_dir_resolution_respects_untitled_and_workspace_root() {
    let hooks = TypstHostHooks::default();
    assert_eq!(hooks.resolve_root_dir(None), None);
    let file_path = Path::new("C:/docs/notes/paper.typ");
    assert_eq!(
        hooks.resolve_root_dir(Some(file_path)).as_deref(),
        Some(Path::new("C:/docs/notes"))
    );

    let ws_hooks = TypstHostHooks {
        workspace_root: Some(Path::new("C:/docs").to_path_buf()),
        ..TypstHostHooks::default()
    };
    assert_eq!(
        ws_hooks.resolve_root_dir(Some(file_path)).as_deref(),
        Some(Path::new("C:/docs"))
    );

    // CurrentFileOnly sandbox forbids all external local reads by returning root_dir = None.
    let restricted = TypstHostHooks {
        workspace_root: Some(Path::new("C:/docs").to_path_buf()),
        runtime_preferences: TypstRuntimePreferences {
            compile_cadence: TypstCompileCadence::Balanced,
            default_fit: TypstDefaultFit::FitPage,
            sandbox: TypstSandboxPolicy::CurrentFileOnly,
            allow_package_downloads: false,
            preview_appearance:
                gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::FollowTheme,
        },
        ..TypstHostHooks::default()
    };
    assert_eq!(restricted.resolve_root_dir(Some(file_path)), None);

    // Dynamic workspace_root_provider overrides static workspace_root.
    let provider_hooks = TypstHostHooks {
        workspace_root_provider: Some(Arc::new(|| Some(Path::new("C:/docs").to_path_buf()))),
        ..TypstHostHooks::default()
    };
    assert_eq!(
        provider_hooks.resolve_root_dir(Some(file_path)).as_deref(),
        Some(Path::new("C:/docs"))
    );
    assert_eq!(provider_hooks.resolve_root_dir(None), None);
}

#[test]
fn toolbar_tiers_and_snippets() {
    assert_eq!(toolbar_tier_for_width(0.0), TypstToolbarTier::Full);
    assert_eq!(toolbar_tier_for_width(600.0), TypstToolbarTier::Full);
    assert_eq!(toolbar_tier_for_width(580.0), TypstToolbarTier::Full);
    assert_eq!(toolbar_tier_for_width(532.0), TypstToolbarTier::Compact);
    assert_eq!(toolbar_tier_for_width(430.0), TypstToolbarTier::Compact);
    assert_eq!(toolbar_tier_for_width(429.0), TypstToolbarTier::Narrow);
    assert_eq!(toolbar_tier_for_width(380.0), TypstToolbarTier::Narrow);
    assert_eq!(toolbar_tier_for_width(300.0), TypstToolbarTier::Narrow);
    assert_eq!(toolbar_tier_for_width(299.0), TypstToolbarTier::Minimal);
    assert_eq!(toolbar_tier_for_width(220.0), TypstToolbarTier::Minimal);
    assert_eq!(toolbar_tier_for_width(160.0), TypstToolbarTier::Minimal);

    // Snippets expand both empty selections and wrapped selections cleanly.
    let (bold_empty, bold_sel) = TypstSnippetKind::Bold.expand("");
    assert_eq!(bold_empty, "*bold*");
    assert_eq!(&bold_empty[bold_sel], "bold");

    let (bold_wrap, wrap_sel) = TypstSnippetKind::Bold.expand("Typst");
    assert_eq!(bold_wrap, "*Typst*");
    assert_eq!(&bold_wrap[wrap_sel], "Typst");

    let (math, math_sel) = TypstSnippetKind::DisplayMath.expand("a^2 + b^2");
    assert_eq!(math, "$ a^2 + b^2 $");
    assert_eq!(&math[math_sel], "a^2 + b^2");
}

#[test]
fn cache_keys_isolate_preview_tones_and_clear_releases_old_tone_vram() {
    let mut cache = TypstPageCache::with_max_bytes(16 * 1024);
    let key_paper = PageCacheKey::with_tone(0, 777, 1000, TypstPreviewTone::Paper);
    let key_dark = PageCacheKey::with_tone(0, 777, 1000, TypstPreviewTone::DarkInvert);
    assert_ne!(key_paper, key_dark);

    assert!(cache.insert_page(key_paper, synthetic_bgra(16, 16, 255)));
    assert!(cache.contains(&key_paper));
    assert!(!cache.contains(&key_dark));

    // Switching preview tone clears old-tone textures into pending_drops immediately.
    cache.clear();
    assert_eq!(cache.take_pending_drops().len(), 1);
    assert!(cache.insert_page(key_dark, synthetic_bgra(16, 16, 32)));
    assert!(cache.contains(&key_dark));
    assert!(!cache.contains(&key_paper));
}
