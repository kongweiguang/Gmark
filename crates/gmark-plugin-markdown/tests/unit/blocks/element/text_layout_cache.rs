// @author kongweiguang

use super::*;
use gpui::{Hsla, black, px, white};

fn run(len: usize, color: Hsla) -> TextRun {
    TextRun {
        len,
        font: Font::default(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

#[test]
fn paint_color_change_keeps_geometry_version_and_changes_paint_fingerprint() {
    let black_run = run(4, black());
    let white_run = run(4, white());
    let geometry = content_version(7, false, "text", std::slice::from_ref(&black_run));
    let geometry_after_color = content_version(7, false, "text", std::slice::from_ref(&white_run));
    assert_eq!(geometry, geometry_after_color);
    assert_ne!(
        paint_fingerprint(&[black_run]),
        paint_fingerprint(&[white_run])
    );
}

#[test]
fn text_version_and_ime_preedit_change_geometry_version() {
    let text_run = run(4, black());
    let base = content_version(7, false, "text", std::slice::from_ref(&text_run));
    let next_text_version = content_version(8, false, "text", std::slice::from_ref(&text_run));
    let preedit_a = content_version(7, true, "a", std::slice::from_ref(&text_run));
    let preedit_b = content_version(7, true, "b", std::slice::from_ref(&text_run));
    assert_ne!(base, next_text_version);
    assert_ne!(preedit_a, preedit_b);
}

#[test]
fn font_metrics_include_run_font_but_not_text_color() {
    let black_run = run(4, black());
    let white_run = run(4, white());
    let mut bold_run = black_run.clone();
    bold_run.font.weight = gpui::FontWeight::BOLD;
    let base = font_metrics_fingerprint(&Font::default(), &[black_run], px(16.0));
    let color_only = font_metrics_fingerprint(&Font::default(), &[white_run], px(16.0));
    let bold = font_metrics_fingerprint(&Font::default(), &[bold_run], px(16.0));
    assert_eq!(base, color_only);
    assert_ne!(base, bold);
}
