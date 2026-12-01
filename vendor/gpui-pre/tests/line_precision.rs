// @author kongweiguang

use gpui::{
    DecorationRun, Styled, TestAppContext, TextAlign, TextRun, UnderlineStyle, black, canvas, font,
    point, px, red, size,
};
use std::{cell::Cell, rc::Rc};

/// Verifies `WrappedLine::with_decoration_runs` preserves shaped geometry and wrap boundaries
/// while replacing decoration runs without reshaping.
#[gpui::test]
fn wrapped_line_with_decoration_runs_preserves_layout_and_wraps(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.draw(point(px(0.0), px(0.0)), size(px(200.0), px(120.0)), |_, _| {
        canvas(
            |_, _, _| (),
            |_, _, window, cx| {
                let text = "fn recolor_without_reshaping(value: usize) -> usize { value + 1 }";
                let base_run = TextRun {
                    len: text.len(),
                    font: font("Segoe UI"),
                    color: black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let lines = window
                    .text_system()
                    .shape_text(text.into(), px(14.0), &[base_run], Some(px(120.0)), None)
                    .expect("shape wrapped text");
                assert_eq!(lines.len(), 1);
                let original = &lines[0];
                let recolored = original.with_decoration_runs([
                    DecorationRun {
                        len: 2,
                        color: red(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    },
                    DecorationRun {
                        len: (text.len() - 2) as u32,
                        color: black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    },
                ]);
                assert_eq!(recolored.text, original.text);
                assert_eq!(recolored.len(), original.len());
                assert_eq!(recolored.wrap_boundaries, original.wrap_boundaries);
                assert_eq!(recolored.width(), original.width());
                recolored
                    .paint(
                        point(px(0.0), px(0.0)),
                        px(20.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .expect("paint recolored wrapped line");
            },
        )
        .w(px(200.0))
        .h(px(120.0))
    });
}

/// Verifies horizontally scrolled long lines project tail underline coordinates directly from
/// visual-line origin without accumulating per-glyph f32 drift.
#[gpui::test]
fn long_negative_origin_keeps_tail_underline_at_shaped_position(cx: &mut TestAppContext) {
    let observed = Rc::new(Cell::new(None));
    let recorded = observed.clone();
    let cx = cx.add_empty_window();

    cx.draw(point(px(0.0), px(0.0)), size(px(800.0), px(64.0)), |_, _| {
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let text = "a".repeat(8_192);
                let runs = [
                    TextRun {
                        len: text.len() - 1,
                        font: font("Segoe UI"),
                        color: black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    },
                    TextRun {
                        len: 1,
                        font: font("Segoe UI"),
                        color: black(),
                        background_color: None,
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(black()),
                            wavy: false,
                        }),
                        strikethrough: None,
                    },
                ];
                let line = window
                    .text_system()
                    .shape_line(text.into(), px(16.0), &runs, None);
                let origin = point(px(48.0) - line.width(), px(12.0));
                let expected_x = f32::from(origin.x + line.x_for_index(line.len() - 1));
                let mut painted_x = None;
                line.paint_with_underline_handler(
                    origin,
                    px(20.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                    |_, underline_origin, _, _, _| {
                        painted_x = Some(f32::from(underline_origin.x));
                    },
                )
                .expect("paint long shifted line");
                recorded.set(Some((painted_x, expected_x)));
            },
        )
        .w(px(800.0))
        .h(px(64.0))
    });

    let (painted_x, expected_x) = observed.get().expect("canvas executed");
    let painted_x = painted_x.expect("tail underline painted");
    assert!(
        (painted_x - expected_x).abs() < 0.5,
        "tail underline began at {painted_x}, expected shaped x {expected_x}"
    );
}

/// Verifies font resolution falls back safely instead of panicking on unknown font families.
#[gpui::test]
fn resolve_font_falls_back_for_unknown_family(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    cx.update(|window, _| {
        let _font_id = window
            .text_system()
            .resolve_font(&font("__gmark_missing_font_family_test__"));
    });
}
