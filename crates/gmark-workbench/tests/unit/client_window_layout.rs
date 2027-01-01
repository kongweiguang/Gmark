// @author kongweiguang

use super::*;
use gpui::{Decorations, Tiling};

/// Near the threshold, the actual free edges must be deducted so a sidebar is not misjudged as docked when the body lacks space.
#[test]
fn client_frame_width_tracks_free_edges_at_compact_breakpoint() {
    let client = |tiling| Decorations::Client { tiling };
    let free = client(Tiling::default());
    let one_tiled = client(Tiling {
        left: true,
        ..Tiling::default()
    });
    let all_tiled = client(Tiling::tiled());
    let layout = |width, decorations| {
        resolve_workbench_layout(
            client_content_width(width, decorations),
            true,
            true,
            false,
            false,
        )
    };
    assert!(layout(920.0, free).is_compact);
    assert!(layout(920.0, one_tiled).is_compact);
    assert!(!layout(921.0, one_tiled).is_compact);
    assert!(!layout(900.0, all_tiled).is_compact);
    assert!(!layout(900.0, Decorations::Server).is_compact);
}

/// The vertical span under different snap states must exclude any present shadows and borders.
#[test]
fn client_frame_height_tracks_free_edges_for_pane_resize() {
    assert_eq!(
        client_content_height(
            800.0,
            Decorations::Client {
                tiling: Tiling::default()
            }
        ),
        758.0
    );
    assert_eq!(
        client_content_height(
            800.0,
            Decorations::Client {
                tiling: Tiling {
                    top: true,
                    ..Tiling::default()
                }
            }
        ),
        779.0
    );
    assert_eq!(
        client_content_height(
            800.0,
            Decorations::Client {
                tiling: Tiling::tiled()
            }
        ),
        800.0
    );
    assert_eq!(client_content_height(800.0, Decorations::Server), 800.0);
}
