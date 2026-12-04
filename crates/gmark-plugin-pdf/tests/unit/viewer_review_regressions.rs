// @author kongweiguang

//! 加载、焦点和混合页面尺寸的回归。

use super::{FitMode, PdfDocInfo, PdfEvent, PdfViewerView};
use crate::engine::PageSize;
use crate::viewer::state_codec::{PdfViewState, decode_view_state, encode_view_state};
use gpui::{Bounds, Focusable as _, TestAppContext, point, px, size};
use std::path::PathBuf;

/// 提供可控的已加载状态，避免依赖 PDFium 后台线程的执行时序。
fn opened(view: &mut PdfViewerView, pages: Vec<PageSize>, cx: &mut gpui::Context<PdfViewerView>) {
    view.apply_engine_events(
        vec![PdfEvent::Opened(PdfDocInfo {
            id: view.doc_id,
            path: view.path.clone(),
            title: None,
            pages,
            outline: vec![],
            file_size: 0,
        })],
        cx,
    );
}

/// 重载尚未得到新页数时不能用旧文件末页限制用户排队的页码。
#[gpui::test]
fn reload_queues_navigation_against_new_document(cx: &mut TestAppContext) {
    let (view, visual) =
        cx.add_window_view(|_, cx| PdfViewerView::new(PathBuf::from("reload.pdf"), None, cx));
    visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.sync_canvas_bounds(
                Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
                1.,
            );
            opened(v, vec![PageSize::new(612., 792.); 2], cx);
            v.go_to_page(1, cx);
            v.reload_from_disk(cx);
            v.next_page(cx);
            assert_eq!(v.pending_restore.as_ref().map(|s| s.page), Some(2));
            opened(v, vec![PageSize::new(612., 792.); 4], cx);
            assert_eq!(v.layout.current_page(), 2);
        })
    });
}

/// 恢复未落位前的序列化必须保留旧会话和随后排队的交互选择。
#[gpui::test]
fn pending_restore_survives_serialization_before_first_frame(cx: &mut TestAppContext) {
    let initial = encode_view_state(&PdfViewState::new(5, 1.5, FitMode::Manual, 0., 0.));
    let (view, visual) = cx
        .add_window_view(|_, cx| PdfViewerView::new(PathBuf::from("fork.pdf"), Some(&initial), cx));
    visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            assert_eq!(decode_view_state(Some(&v.serialize_view_state())).page, 5);
            v.next_page(cx);
            v.zoom_in(cx);
            let state = decode_view_state(Some(&v.serialize_view_state()));
            assert_eq!(state.page, 6);
            assert!(state.zoom > 1.5);
        })
    });
}

/// 跨不同纸张尺寸的显式跳页应适配目标页而非上一页。
#[gpui::test]
fn fit_page_recomputes_for_target_and_restored_page(cx: &mut TestAppContext) {
    use crate::viewer::layout::{PAGE_MARGIN, PT_TO_LPX, PdfLayout};
    let mut layout = PdfLayout::new();
    layout.set_viewport(800., 600.);
    layout.set_pages(vec![PageSize::new(300., 300.), PageSize::new(600., 1200.)]);
    layout.set_fit_mode(FitMode::Page);
    layout.scroll_to_page(1);
    let expected = (600. - 2. * PAGE_MARGIN) / (1200. * PT_TO_LPX);
    assert!((layout.zoom() - expected).abs() < 0.001);
    let initial = encode_view_state(&PdfViewState::new(1, 1., FitMode::Page, 0., 0.));
    let (view, visual) = cx.add_window_view(|_, cx| {
        PdfViewerView::new(PathBuf::from("mixed.pdf"), Some(&initial), cx)
    });
    visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.sync_canvas_bounds(
                Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
                1.,
            );
            opened(
                v,
                vec![PageSize::new(300., 300.), PageSize::new(600., 1200.)],
                cx,
            );
            assert_eq!(v.layout.current_page(), 1);
            assert!((v.layout.zoom() - expected).abs() < 0.001);
        })
    });
}

/// 重载只回收消失的搜索焦点，不得夺走另一窗格或浮层的焦点。
#[gpui::test]
fn reload_does_not_steal_other_focus_or_open_hidden_page_jump(cx: &mut TestAppContext) {
    let (view, visual) =
        cx.add_window_view(|_, cx| PdfViewerView::new(PathBuf::from("focus.pdf"), None, cx));
    visual.update(|window, cx| {
        let other = cx.focus_handle();
        view.update(cx, |v, cx| {
            v.sync_canvas_bounds(
                Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
                1.,
            );
            opened(v, vec![PageSize::new(612., 792.); 2], cx);
            v.open_find(window, cx);
            window.focus(&other, cx);
            v.reload_from_disk(cx);
            v.open_page_jump(window, cx);
            assert!(!v.is_page_jump_open());
        });
        window.draw(cx).clear(cx);
        assert!(other.is_focused(window));
    });
}

/// 模拟系统拒绝创建线程，并验证视图显示错误与重新启动引擎的重试路径。
#[gpui::test]
fn failed_worker_start_shows_error_and_retry_restarts_worker(cx: &mut TestAppContext) {
    use crate::engine::PdfEngine;
    let (view, visual) =
        cx.add_window_view(|_, cx| PdfViewerView::new(PathBuf::from("retry.pdf"), None, cx));
    visual.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.engine = PdfEngine::failed_for_test();
            (v.doc_id, v.load_state) = PdfViewerView::open_engine(&v.engine, &v.path);
            assert!(v.load_error().is_some());
            v.reload_from_disk(cx);
            assert!(v.engine.startup_error().is_none());
            assert!(v.load_error().is_none());
            assert_ne!(v.doc_id, 0);
        })
    });
}

/// 正在消失的搜索输入持有焦点时归还画布，其他焦点不受影响。
#[gpui::test]
fn reload_returns_focus_only_from_removed_input(cx: &mut TestAppContext) {
    let (view, visual) =
        cx.add_window_view(|_, cx| PdfViewerView::new(PathBuf::from("focus.pdf"), None, cx));
    visual.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sync_canvas_bounds(
                Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
                1.,
            );
            opened(v, vec![PageSize::new(612., 792.)], cx);
            v.open_find(window, cx);
            assert!(v.find.input.read(cx).focus_handle(cx).is_focused(window));
            v.reload_from_disk(cx);
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).focus_handle(cx).is_focused(window));
    });
}
