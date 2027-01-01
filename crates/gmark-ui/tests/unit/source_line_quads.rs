// @author kongweiguang

use super::*;
use crate::theme::ThemeManager;
use gpui::TestAppContext;

/// When the font size and number of lines change, there should be enough space on both sides of the separator line. Additionally, the text slots should not be indented within the numbers.
#[test]
fn source_gutter_scales_with_font_and_line_count() {
    use super::super::source_layout::{
        source_line_number_digits_width, source_line_number_gap, source_line_number_gutter_width,
        source_line_separator_text_gap, source_line_separator_x,
    };
    for font_size in [px(14.0), px(32.0), px(64.0)] {
        for lines in [1, 100_000] {
            let gutter = source_line_number_gutter_width(lines, font_size);
            let digits = source_line_number_digits_width(lines, font_size);
            let separator =
                source_line_separator_x(px(0.0), gutter, font_size).expect("完整槽位应显示分隔线");
            assert!(separator + px(0.001) >= digits + px(4.0));
            assert!(
                gutter - separator - px(1.0) + px(0.001)
                    >= source_line_separator_text_gap(font_size)
            );
            assert!(f32::from(gutter - digits - source_line_number_gap(font_size)).abs() < 0.001);
        }
    }
}

/// The separator line cannot be placed next to the main text. Otherwise, zero spacing will occur under all indentation widths.
#[gpui::test]
async fn source_separator_leaves_space_before_text(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(ThemeManager::default()));
    let (source, vcx) = cx.add_window_view(|_window, cx| {
        let mut source = SourceLine::new(String::new(), cx);
        source.set_show_line_numbers(true, cx);
        source
    });
    vcx.update(|window, cx| {
        let source = source.read(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(20.0)));
        let text = Bounds::new(point(px(40.0), px(0.0)), size(px(160.0), px(20.0)));
        let quads = build_line_quads(
            source,
            LineQuadContext {
                theme: &theme,
                lines: &[],
                display_text: "",
                bounds,
                gutter_adjusted: text,
                text_bounds: text,
                line_height: px(20.0),
            },
            window,
        );
        let separator = quads
            .gutter_separator
            .expect("numbered source has a separator");
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        assert!(
            separator.bounds.right() + font_size * 0.3 <= text.left(),
            "separator must leave font-relative space before source text: {:?}, font {:?}",
            separator.bounds,
            font_size
        );
        let narrow_text = Bounds::new(point(px(5.0), px(0.0)), size(px(1.0), px(20.0)));
        let narrow = build_line_quads(
            source,
            LineQuadContext {
                theme: &theme,
                lines: &[],
                display_text: "",
                bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(6.0), px(20.0))),
                gutter_adjusted: narrow_text,
                text_bounds: narrow_text,
                line_height: px(20.0),
            },
            window,
        );
        assert!(
            narrow.gutter_separator.is_none(),
            "窄槽位不应出现挤压正文的分隔线"
        );
    });
}
