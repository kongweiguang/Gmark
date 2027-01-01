// @author kongweiguang

//! `gmark-plugin-pdf` 渲染调度内核契约测试。
//!
//! 覆盖两部分：
//! 1. 不依赖 PDFium 的纯单测（像素换算、位图裁切、盒式降采样、`PageText` 行聚类/选区/搜索/链接）；
//! 2. 真实 PDFium 端到端测试（加载 `sample.pdf`、验证页数/书签/非全白瓦片/正文提取/跨页搜索与损坏文件错误分类）。

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gmark_plugin_pdf::engine::render::{downsample_bitmap, slice_bitmap};
use gmark_plugin_pdf::{
    PageRect, PageSize, PageText, PdfBitmap, PdfEngine, PdfEvent, PdfGlyph, PdfLink, PdfLinkTarget,
    PdfLoadError, PdfWanted, SearchMatch, SelectionGranularity, THUMBNAIL_WIDTH, TileKey,
    page_pixels,
};

fn sample_pdf_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("gmark-docs")
        .join("data")
        .join("pdf")
        .join("sample.pdf")
}

/// 构造一行等宽字形序列（左上原点），方便精确验证行聚类、选区与搜索矩形。
fn make_line_glyphs(text: &str, start_x: f32, y0: f32, char_w: f32, line_h: f32) -> Vec<PdfGlyph> {
    text.chars()
        .enumerate()
        .map(|(i, ch)| {
            let x0 = start_x + (i as f32) * char_w;
            PdfGlyph {
                ch,
                rect: PageRect::new(x0, y0, x0 + char_w, y0 + line_h),
            }
        })
        .collect()
}

/// 构造指定宽高的 BGRA 位图，每个像素由 `(x, y)` 回调生成。
fn make_bitmap(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> PdfBitmap {
    let mut bgra = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for y in 0..height {
        for x in 0..width {
            bgra.extend_from_slice(&pixel(x, y));
        }
    }
    PdfBitmap {
        width,
        height,
        bgra,
    }
}

/// 在限定时间内持续拉取 `PdfEvent`，直到 `predicate` 返回 `Some(T)` 或超时失败。
fn wait_event<T>(
    rx: &mpsc::Receiver<PdfEvent>,
    timeout: Duration,
    mut predicate: impl FnMut(PdfEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("timed out waiting for expected PdfEvent after {timeout:?}");
        };
        match rx.recv_timeout(remaining) {
            Ok(event) => {
                if let Some(found) = predicate(event) {
                    return found;
                }
            }
            Err(err) => panic!("failed receiving PdfEvent before deadline: {err}"),
        }
    }
}

#[test]
fn page_pixels_scales_accurately_and_handles_invalid_inputs() {
    let letter = PageSize::new(612.0, 792.0);
    assert_eq!(page_pixels(letter, 1000), (816, 1056));
    assert_eq!(page_pixels(letter, 1500), (1224, 1584));
    assert_eq!(page_pixels(letter, 2000), (1632, 2112));

    assert_eq!(page_pixels(letter, 0), (0, 0));
    assert_eq!(page_pixels(PageSize::new(0.0, 792.0), 1000), (0, 0));
    assert_eq!(page_pixels(PageSize::new(-10.0, 100.0), 1000), (0, 0));
    assert_eq!(page_pixels(PageSize::new(f32::NAN, 100.0), 1000), (0, 0));
    assert_eq!(
        page_pixels(PageSize::new(100.0, f32::INFINITY), 1000),
        (0, 0)
    );
    assert_eq!(page_pixels(PageSize::new(0.01, 0.01), 1000), (1, 1));
}

#[test]
fn slice_bitmap_copies_exact_subregion_and_clamps_bounds() {
    let src = make_bitmap(4, 4, |x, y| [(x * 10) as u8, (y * 20) as u8, 0xaa, 0xff]);

    let mid = slice_bitmap(&src, 1, 1, 2, 2);
    assert_eq!((mid.width, mid.height), (2, 2));
    assert_eq!(
        mid.bgra,
        vec![
            10, 20, 0xaa, 0xff, 20, 20, 0xaa, 0xff, 10, 40, 0xaa, 0xff, 20, 40, 0xaa, 0xff,
        ]
    );

    let clamped = slice_bitmap(&src, 3, 2, 10, 10);
    assert_eq!((clamped.width, clamped.height), (1, 2));
    assert_eq!(clamped.bgra, vec![30, 40, 0xaa, 0xff, 30, 60, 0xaa, 0xff]);

    let out_of_bounds = slice_bitmap(&src, 4, 0, 2, 2);
    assert_eq!((out_of_bounds.width, out_of_bounds.height), (0, 0));
    assert!(out_of_bounds.bgra.is_empty());
}

#[test]
fn downsample_bitmap_box_averages_quadrants_and_handles_edge_cases() {
    let src = make_bitmap(4, 4, |x, y| match (x >= 2, y >= 2) {
        (false, false) => [20, 40, 60, 255],
        (true, false) => [80, 100, 120, 255],
        (false, true) => [140, 160, 180, 255],
        (true, true) => [200, 220, 240, 255],
    });

    let down = downsample_bitmap(&src, 2, 2);
    assert_eq!((down.width, down.height), (2, 2));
    assert_eq!(
        down.bgra,
        vec![
            20, 40, 60, 255, 80, 100, 120, 255, 140, 160, 180, 255, 200, 220, 240, 255,
        ]
    );

    let flat = downsample_bitmap(&src, 1, 1);
    assert_eq!((flat.width, flat.height), (1, 1));
    assert_eq!(flat.bgra, vec![110, 130, 150, 255]);

    let same = downsample_bitmap(&src, 4, 4);
    assert_eq!(same, src);

    let empty = downsample_bitmap(&src, 0, 2);
    assert_eq!((empty.width, empty.height), (0, 0));
    assert!(empty.bgra.is_empty());
}

#[test]
fn page_text_clusters_lines_selects_merges_rects_searches_and_hits_links() {
    let mut glyphs = make_line_glyphs("Hello World", 10.0, 20.0, 10.0, 14.0);
    glyphs.extend(make_line_glyphs("Rust PDF", 10.0, 50.0, 10.0, 14.0));

    let page_link = PdfLink {
        rect: PageRect::new(10.0, 20.0, 60.0, 34.0),
        target: PdfLinkTarget::Page(2),
    };
    let uri_link = PdfLink {
        rect: PageRect::new(10.0, 50.0, 50.0, 64.0),
        target: PdfLinkTarget::Uri("https://example.com".to_owned()),
    };

    let page = PageText::from_glyphs(glyphs, vec![page_link.clone(), uri_link.clone()]);
    assert_eq!(page.lines.len(), 2);
    assert_eq!(page.full_text(), "Hello World\nRust PDF");

    // 字符拖拽选区（支持反向拖拽；起止重合返回 None）
    let char_sel = page.selection_range((72.0, 25.0), (12.0, 25.0), SelectionGranularity::Char);
    assert_eq!(
        char_sel.as_ref().map(|r| page.range_text(r.clone())),
        Some("Hello ".to_owned())
    );
    assert_eq!(
        page.selection_range((12.0, 25.0), (12.0, 25.0), SelectionGranularity::Char),
        None
    );

    // 双击按词选区
    let word_sel = page.selection_range((85.0, 25.0), (85.0, 25.0), SelectionGranularity::Word);
    assert_eq!(
        word_sel.as_ref().map(|r| page.range_text(r.clone())),
        Some("World".to_owned())
    );

    // 三击按行选区（跨两行合并为两个高亮矩形）
    let line_sel = page.selection_range((20.0, 25.0), (20.0, 55.0), SelectionGranularity::Line);
    let Some(line_range) = line_sel else {
        panic!("expected line selection across both lines");
    };
    assert_eq!(page.range_text(line_range.clone()), "Hello World\nRust PDF");
    let merged = page.range_rects(line_range);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0], PageRect::new(10.0, 20.0, 120.0, 34.0));
    assert_eq!(merged[1], PageRect::new(10.0, 50.0, 90.0, 64.0));

    // 大小写不敏感搜索 + 跨行折行虚拟空格匹配
    let hits = page.search(0, "wOrLd rUsT");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page, 0);
    assert_eq!(hits[0].rects.len(), 2);
    assert!(page.search(0, "").is_empty());

    // 链接命中测试
    assert_eq!(page.hit_link(25.0, 25.0), Some(&page_link));
    assert_eq!(page.hit_link(25.0, 55.0), Some(&uri_link));
    assert_eq!(page.hit_link(200.0, 200.0), None);
}

#[test]
fn pdfium_opens_sample_renders_tiles_extracts_text_and_searches() {
    let sample_path = sample_pdf_path();
    assert!(
        sample_path.is_file(),
        "missing PDF fixture at {}",
        sample_path.display()
    );

    let (tx, rx) = mpsc::channel::<PdfEvent>();
    let engine = PdfEngine::spawn(move |event| {
        let _ = tx.send(event);
    });

    let doc_id = engine.open(sample_path.clone());
    let info = wait_event(&rx, Duration::from_secs(15), |event| match event {
        PdfEvent::Opened(info) if info.id == doc_id => Some(info),
        PdfEvent::OpenFailed { doc, error, .. } if doc == doc_id => {
            panic!("failed to open sample.pdf with PDFium: {error}");
        }
        _ => None,
    });

    assert_eq!(info.pages.len(), 3, "sample.pdf must report 3 pages");
    assert_eq!(info.outline.len(), 4, "sample.pdf must report 4 bookmarks");
    assert!(info.file_size > 0);
    assert!(info.outline.iter().any(|item| item.depth > 0));

    let scale = 1000_u32;
    let first_tile = TileKey::new(0, scale, 0, 0);
    engine.set_wanted(
        doc_id,
        PdfWanted {
            tiles: vec![first_tile],
            texts: vec![0],
            thumbnails: vec![0],
        },
    );

    let mut tile_bitmap: Option<PdfBitmap> = None;
    let mut thumb_bitmap: Option<PdfBitmap> = None;
    let mut page0_text: Option<String> = None;

    let deadline = Instant::now() + Duration::from_secs(15);
    while tile_bitmap.is_none() || thumb_bitmap.is_none() || page0_text.is_none() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!(
                "timed out waiting for tile/thumb/text (tile={}, thumb={}, text={})",
                tile_bitmap.is_some(),
                thumb_bitmap.is_some(),
                page0_text.is_some(),
            );
        };
        match rx.recv_timeout(remaining) {
            Ok(PdfEvent::Tile { doc, key, bitmap }) if doc == doc_id && key == first_tile => {
                tile_bitmap = Some(bitmap);
            }
            Ok(PdfEvent::Thumbnail {
                doc,
                page: 0,
                bitmap,
            }) if doc == doc_id => {
                thumb_bitmap = Some(bitmap);
            }
            Ok(PdfEvent::Text { doc, page: 0, text }) if doc == doc_id => {
                page0_text = Some(text.full_text());
            }
            Ok(_) => {}
            Err(err) => panic!("error receiving render/text events: {err}"),
        }
    }

    let Some(tile) = tile_bitmap else {
        panic!("expected page 0 tile bitmap");
    };
    let expected_dims = page_pixels(info.pages[0], scale);
    assert_eq!((tile.width, tile.height), expected_dims);
    assert_eq!(
        tile.bgra.len(),
        (tile.width as usize) * (tile.height as usize) * 4
    );
    assert!(
        tile.bgra
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] < 250 || px[1] < 250 || px[2] < 250),
        "rendered page 0 tile should contain non-white ink pixels"
    );

    let Some(thumb) = thumb_bitmap else {
        panic!("expected page 0 thumbnail bitmap");
    };
    assert_eq!(thumb.width, THUMBNAIL_WIDTH);
    assert!(thumb.height > 0);
    assert!(
        thumb
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] < 250 || px[1] < 250 || px[2] < 250),
        "thumbnail should contain non-white ink pixels"
    );

    let Some(text) = page0_text else {
        panic!("expected page 0 extracted text");
    };
    assert!(
        text.contains("GMark PDF Reader Sample"),
        "expected page 1 text to contain fixture heading, got: {text:?}"
    );

    // 全文搜索第 2 页关键词（0-based page == 1）
    let search_id = engine.start_search(doc_id, "Searchable Token Beta".to_owned(), 0);
    let mut all_matches: Vec<SearchMatch> = Vec::new();
    let truncated = wait_event(&rx, Duration::from_secs(15), |event| match event {
        PdfEvent::SearchMatches {
            doc,
            search_id: sid,
            matches,
        } if doc == doc_id && sid == search_id => {
            all_matches.extend(matches);
            None
        }
        PdfEvent::SearchFinished {
            doc,
            search_id: sid,
            truncated,
        } if doc == doc_id && sid == search_id => Some(truncated),
        _ => None,
    });

    assert!(!truncated);
    assert!(
        all_matches
            .iter()
            .any(|m| m.page == 1 && !m.rects.is_empty()),
        "expected search hit on page 2 (index 1), got: {all_matches:?}"
    );

    engine.close();
}

#[test]
fn pdfium_reports_invalid_or_corrupted_for_broken_file() {
    let mut temp = match tempfile::NamedTempFile::new() {
        Ok(file) => file,
        Err(err) => panic!("failed to create temp file: {err}"),
    };
    if let Err(err) = temp.write_all(b"this is definitely not a valid PDF document") {
        panic!("failed to write corrupted fixture: {err}");
    }
    if let Err(err) = temp.flush() {
        panic!("failed to flush corrupted fixture: {err}");
    }

    let (tx, rx) = mpsc::channel::<PdfEvent>();
    let engine = PdfEngine::spawn(move |event| {
        let _ = tx.send(event);
    });

    let doc_id = engine.open(temp.path().to_path_buf());
    let err = wait_event(&rx, Duration::from_secs(15), |event| match event {
        PdfEvent::OpenFailed { doc, error, .. } if doc == doc_id => Some(error),
        PdfEvent::Opened(info) if info.id == doc_id => {
            panic!("corrupted file unexpectedly opened cleanly: {info:?}");
        }
        _ => None,
    });

    assert!(
        matches!(err, PdfLoadError::InvalidOrCorrupted { .. }),
        "expected PdfLoadError::InvalidOrCorrupted, got: {err:?}"
    );
}

#[test]
fn range_text_strips_embedded_cr_lf_without_duplicating_line_breaks() {
    use gmark_plugin_pdf::engine::text::{PageRect, PageText, PdfGlyph};

    let glyphs = vec![
        PdfGlyph {
            ch: 'H',
            rect: PageRect::new(0.0, 10.0, 8.0, 22.0),
        },
        PdfGlyph {
            ch: 'i',
            rect: PageRect::new(8.0, 10.0, 14.0, 22.0),
        },
        PdfGlyph {
            ch: '\r',
            rect: PageRect::new(0.0, 0.0, 0.0, 0.0),
        },
        PdfGlyph {
            ch: '\n',
            rect: PageRect::new(0.0, 0.0, 0.0, 0.0),
        },
        PdfGlyph {
            ch: 'O',
            rect: PageRect::new(0.0, 30.0, 8.0, 42.0),
        },
        PdfGlyph {
            ch: 'K',
            rect: PageRect::new(8.0, 30.0, 16.0, 42.0),
        },
    ];
    let text = PageText::from_glyphs(glyphs, Vec::new());
    let extracted = text.full_text();
    assert!(
        !extracted.contains('\r'),
        "extracted text should not contain CR: {extracted:?}"
    );
    assert!(
        extracted.contains("Hi") && extracted.contains("OK"),
        "got: {extracted:?}"
    );
}

#[test]
fn downsample_bitmap_matches_naive_box_average_for_non_divisible_sizes() {
    let src = make_bitmap(17, 13, |x, y| {
        [
            ((x * 37 + y * 13) % 256) as u8,
            ((x * 11 + y * 29) % 256) as u8,
            ((x * 53 + y * 7) % 256) as u8,
            ((x * 19 + y * 41) % 256) as u8,
        ]
    });
    let (dst_w, dst_h) = (5_u32, 4_u32);
    let fast = downsample_bitmap(&src, dst_w, dst_h);
    assert_eq!((fast.width, fast.height), (dst_w, dst_h));

    for dy in 0..dst_h {
        let sy0 = ((u64::from(dy) * 13) / u64::from(dst_h)) as usize;
        let sy1 = (((u64::from(dy) + 1) * 13) / u64::from(dst_h))
            .max(sy0 as u64 + 1)
            .min(13) as usize;
        for dx in 0..dst_w {
            let sx0 = ((u64::from(dx) * 17) / u64::from(dst_w)) as usize;
            let sx1 = (((u64::from(dx) + 1) * 17) / u64::from(dst_w))
                .max(sx0 as u64 + 1)
                .min(17) as usize;
            let mut sum = [0_u64; 4];
            let mut count = 0_u64;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let off = (sy * 17 + sx) * 4;
                    for c in 0..4 {
                        sum[c] += u64::from(src.bgra[off + c]);
                    }
                    count += 1;
                }
            }
            let off = ((dy * dst_w + dx) * 4) as usize;
            for c in 0..4 {
                assert_eq!(fast.bgra[off + c], ((sum[c] + count / 2) / count) as u8);
            }
        }
    }
}

#[test]
fn page_text_search_lowercase_matches_search_without_relowercasing() {
    let mut glyphs = make_line_glyphs("Alpha Beta", 0.0, 0.0, 8.0, 12.0);
    glyphs.extend(make_line_glyphs("GAMMA alpha", 0.0, 20.0, 8.0, 12.0));
    let page = PageText::from_glyphs(glyphs, Vec::new());

    assert_eq!(page.search_lowercase(2, "alpha"), page.search(2, "AlPhA"));
    assert_eq!(
        page.search_lowercase(2, "beta gamma"),
        page.search(2, "BETA GaMmA")
    );
    assert!(page.search_lowercase(2, "").is_empty());
}

#[test]
fn worker_pool_shares_bounded_threads_across_many_engines() {
    use gmark_plugin_pdf::engine::{PDF_WORKER_POOL_SIZE, worker_pool_thread_count};

    let engines: Vec<PdfEngine> = (0..8).map(|_| PdfEngine::spawn(|_event| {})).collect();
    assert!(worker_pool_thread_count() >= 1);
    assert!(worker_pool_thread_count() <= PDF_WORKER_POOL_SIZE);
    for engine in &engines {
        assert!(engine.startup_error().is_none());
        engine.close();
    }
    drop(engines);
}
