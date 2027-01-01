// @author kongweiguang

use super::*;
use gpui::{point, px, size};

/// Resizing must work near both the inside and outside of the visible border, with corners taking priority over adjacent edges.
#[test]
fn resize_capture_covers_all_edges_without_stealing_content() {
    let size = size(px(640.0), px(480.0));
    let cases = [
        (point(px(20.0), px(20.0)), ResizeEdge::TopLeft),
        (point(px(320.0), px(23.0)), ResizeEdge::Top),
        (point(px(620.0), px(20.0)), ResizeEdge::TopRight),
        (point(px(617.0), px(240.0)), ResizeEdge::Right),
        (point(px(620.0), px(460.0)), ResizeEdge::BottomRight),
        (point(px(320.0), px(457.0)), ResizeEdge::Bottom),
        (point(px(20.0), px(460.0)), ResizeEdge::BottomLeft),
        (point(px(23.0), px(240.0)), ResizeEdge::Left),
    ];
    for (position, expected) in cases {
        assert_eq!(
            resize_edge(position, size, Tiling::default()),
            Some(expected)
        );
    }
    assert_eq!(
        resize_edge(point(px(320.0), px(25.0)), size, Tiling::default()),
        None
    );
    assert_eq!(
        resize_edge(
            point(px(320.0), px(20.0)),
            size,
            Tiling {
                top: true,
                ..Tiling::default()
            }
        ),
        None
    );
    assert_eq!(
        resize_edge(point(px(20.0), px(20.0)), size, Tiling::tiled()),
        None
    );
}
