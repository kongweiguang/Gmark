// @author kongweiguang

//! Main-package facades adapting GPUI `Theme` values to `gmark-infrastructure::export`.

mod html;
mod image;
mod pdf;
mod theme;

pub(crate) use gmark_infrastructure::export::ExportFormat;
pub(crate) use html::{
    PreparedHtmlResources, count_local_resource_cards, prepare_html_resources_with_progress,
    render_clipboard_fragment_with_base_dir, render_html_with_base_dir,
};
#[cfg(test)]
pub(crate) use image::render_png;
pub(crate) use image::render_png_cancellable;
#[cfg(test)]
pub(crate) use pdf::render_pdf;
pub(crate) use pdf::render_pdf_cancellable;
