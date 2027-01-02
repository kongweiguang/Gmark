// @author kongweiguang

//! Custom command dispatch and outline/info helpers for `PdfPaneItemHandle`.

use gmark_plugin_sdk::{CommandDispatchResult, OutlineEntryContribution};
use gpui::{App, SharedString, Window};

use crate::handle::PdfPaneItemHandle;
use crate::viewer::layout::FitMode;

impl PdfPaneItemHandle {
    pub(super) fn dispatch_custom_command(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        match name {
            "pdf.zoom_in" => self.view.update(cx, |v, cx| v.zoom_in(cx)),
            "pdf.zoom_out" => self.view.update(cx, |v, cx| v.zoom_out(cx)),
            "pdf.zoom_reset" | "pdf.actual_size" => self.view.update(cx, |v, cx| v.zoom_reset(cx)),
            "pdf.fit_width" => self
                .view
                .update(cx, |v, cx| v.set_fit_mode(FitMode::Width, cx)),
            "pdf.fit_page" => self
                .view
                .update(cx, |v, cx| v.set_fit_mode(FitMode::Page, cx)),
            "pdf.prev_page" => self.view.update(cx, |v, cx| v.prev_page(cx)),
            "pdf.next_page" => self.view.update(cx, |v, cx| v.next_page(cx)),
            "pdf.copy_selection" => {
                let _ = self.view.update(cx, |v, cx| v.copy_selection(cx));
            }
            "pdf.open_system" => self.view.update(cx, |v, cx| v.open_with_system(window, cx)),
            "pdf.reveal_in_manager" => {
                self.view
                    .update(cx, |v, cx| v.reveal_in_file_manager(window, cx));
            }
            "pdf.retry" => self.view.update(cx, |v, cx| v.reload_from_disk(cx)),
            other => {
                return CommandDispatchResult::Unsupported(format!(
                    "PDF reader does not support command '{other}'"
                ));
            }
        }
        CommandDispatchResult::Handled
    }
}

pub(super) fn info_entry(
    id: &'static str,
    title: impl Into<SharedString>,
) -> OutlineEntryContribution {
    OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    }
}

/// Extracts a 0-based page index from `pdf:page:{page}:{idx}` or falls back to `source_line - 1`.
pub(super) fn parse_pdf_outline_page(entry_id: &str, source_line: usize) -> u32 {
    if let Some(rest) = entry_id.strip_prefix("pdf:page:")
        && let Some((page_str, _)) = rest.split_once(':')
        && let Ok(page) = page_str.parse::<u32>()
    {
        return page;
    }
    u32::try_from(source_line.saturating_sub(1)).unwrap_or(0)
}
