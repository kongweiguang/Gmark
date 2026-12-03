// @author kongweiguang

//! 客户端窗口边缘缩放命中测试，确保标题栏遮挡时窗口仍可拖拽。

use gpui::{Pixels, Point, ResizeEdge, Size, Tiling, px};

use super::layout::CLIENT_WINDOW_SHADOW_SIZE;

/// 与 gpui-kit 的光标覆盖带共享宽度，避免可点击区域与提示不一致。
pub(super) const RESIZE_HIT_SIZE: Pixels = px(4.0);

/// 使用与窗口组件相同的可见框边界，优先角点且不触及贴靠边。
fn resize_edge(position: Point<Pixels>, size: Size<Pixels>, tiling: Tiling) -> Option<ResizeEdge> {
    let zero = px(0.0);
    let left = if tiling.left {
        zero
    } else {
        CLIENT_WINDOW_SHADOW_SIZE
    };
    let right = size.width
        - if tiling.right {
            zero
        } else {
            CLIENT_WINDOW_SHADOW_SIZE
        };
    let top = if tiling.top {
        zero
    } else {
        CLIENT_WINDOW_SHADOW_SIZE
    };
    let bottom = size.height
        - if tiling.bottom {
            zero
        } else {
            CLIENT_WINDOW_SHADOW_SIZE
        };
    let hit = RESIZE_HIT_SIZE;
    let in_x = position.x >= left - hit && position.x <= right + hit;
    let in_y = position.y >= top - hit && position.y <= bottom + hit;
    let on_left = !tiling.left && in_y && position.x >= left - hit && position.x <= left + hit;
    let on_right = !tiling.right && in_y && position.x >= right - hit && position.x <= right + hit;
    let on_top = !tiling.top && in_x && position.y >= top - hit && position.y <= top + hit;
    let on_bottom =
        !tiling.bottom && in_x && position.y >= bottom - hit && position.y <= bottom + hit;
    match (on_top, on_bottom, on_left, on_right) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (true, _, _, true) => Some(ResizeEdge::TopRight),
        (_, true, true, _) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (true, _, _, _) => Some(ResizeEdge::Top),
        (_, true, _, _) => Some(ResizeEdge::Bottom),
        (_, _, true, _) => Some(ResizeEdge::Left),
        (_, _, _, true) => Some(ResizeEdge::Right),
        _ => None,
    }
}

/// 在鼠标捕获阶段接管真实窗口边缘；普通控件与提示框保留既有事件路由。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub(super) fn resize_capture() -> impl gpui::IntoElement {
    use gpui::{Decorations, DispatchPhase, MouseButton, MouseDownEvent, Styled, canvas};

    canvas(
        |_, _, _| (),
        |_, (), window, _| {
            window.on_mouse_event(|event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || event.button != MouseButton::Left
                    || window.has_active_prompt()
                    || !window.is_resizable()
                    || window.is_maximized()
                    || window.is_fullscreen()
                {
                    return;
                }
                let Decorations::Client { tiling } = window.window_decorations() else {
                    return;
                };
                let size = window.window_bounds().get_bounds().size;
                if let Some(edge) = resize_edge(event.position, size, tiling) {
                    gpui_kit::base::TextSelection::end(window, cx);
                    cx.stop_active_drag(window);
                    cx.stop_propagation();
                    window.start_window_resize(edge);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    /// 靠近可见边框内外侧都要能缩放，角点优先于相邻边。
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
}
