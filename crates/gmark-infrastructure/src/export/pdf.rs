// @author kongweiguang

//! GPUI-free PDF export adapters backed by `gmark-export`.

pub use gmark_export::{
    chromium_pdf_params, file_url_from_path, render_pdf, render_pdf_cancellable,
    render_pdf_cancellable_with_options, render_pdf_request, render_pdf_request_with_backend,
};
