// @author kongweiguang

//! Content-column sizing shared by editor surfaces.

use crate::theme::ThemeDimensions;

/// Linear interpolation between the full width of the viewport and the focused reading width based on the viewport width.
#[must_use]
pub fn centered_column_ratio(viewport_width: f32, dimensions: &ThemeDimensions) -> f32 {
    if viewport_width <= dimensions.centered_shrink_start {
        return 1.0;
    }
    let progress = ((viewport_width - dimensions.centered_shrink_start)
        / (dimensions.centered_shrink_end - dimensions.centered_shrink_start))
        .clamp(0.0, 1.0);
    1.0 - progress * (1.0 - dimensions.centered_min_ratio)
}

/// Calculate the column width of the content shared between the editor, block content, and large source files.
#[must_use]
pub fn centered_column_width(viewport_width: f32, dimensions: &ThemeDimensions) -> f32 {
    let available_content_width = (viewport_width - dimensions.editor_padding * 2.0).max(1.0);
    if dimensions.content_width_unlimited {
        return available_content_width;
    }
    let centered_ratio = centered_column_ratio(viewport_width, dimensions);
    (available_content_width * centered_ratio)
        .max(320.0)
        .min(dimensions.centered_max_width.max(320.0))
        .min(available_content_width)
}
