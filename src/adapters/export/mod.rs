// @author kongweiguang

//! Main-package facades adapting GPUI `Theme` values to `gmark-infrastructure::export`.

mod html;
mod image;
mod pdf;

pub(crate) use html::{ExportOptions, export_options_from_media_display};
