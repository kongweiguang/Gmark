// @author kongweiguang

//! Stable, solid resource-card rendering for the Markdown editor.

use gmark_config::{AttachmentDisplayMode, ImageDisplayMode};
use gmark_markdown::{StandardMediaKind, classify_standard_media_link};

use super::media_cards::{
    MEDIA_REVEAL_ICON, media_extension_badge, media_icon_path, render_media_badge,
};
use super::*;
use crate::markdown::resource::{ResourceKind, ResourceLocation, ResourceRecord, ResourceStatus};

impl Block {
    pub(super) fn render_resource_content(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(fallback) = self
            .record
            .resource
            .as_ref()
            .map(|record| record.with_base_dir(self.image_base_dir()))
        else {
            return div().into_any_element();
        };
        let (record, status) = self
            .resource_runtime()
            .map(|runtime| (runtime.record.clone(), runtime.status.clone()))
            .unwrap_or((fallback, ResourceStatus::Loading));
        let media_kind = classify_standard_media_link(
            &record.source_or_canonical_markdown(),
            self.image_base_dir(),
        )
        .map(|link| link.kind)
        .unwrap_or(match record.kind {
            ResourceKind::Video => StandardMediaKind::Video,
            ResourceKind::File => StandardMediaKind::File,
        });
        let media_prefs = crate::settings::MarkdownEditorSettings::media_display(cx);
        let display_mode = match media_kind {
            StandardMediaKind::Video | StandardMediaKind::Audio => media_prefs.video_audio_mode,
            StandardMediaKind::File => media_prefs.file_mode,
            StandardMediaKind::Image => match media_prefs.image_mode {
                ImageDisplayMode::Link => AttachmentDisplayMode::Link,
                ImageDisplayMode::Inline | ImageDisplayMode::Card => AttachmentDisplayMode::Card,
            },
        };
        if display_mode == AttachmentDisplayMode::Link {
            return self.render_attachment_link(&record, media_kind, &status, theme, cx);
        }
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let typo = &theme.markdown_style.typography;
        let strings = cx.global::<gmark_ui::i18n::I18nManager>().strings();
        let ui = crate::i18n_writing::writing_strings(cx);
        let kind_icon = media_icon_path(media_kind);
        let kind_label = match media_kind {
            StandardMediaKind::Image => ui.media_kind_image.to_owned(),
            StandardMediaKind::Video => {
                resource_text(strings, "resource_kind_video", ui.media_kind_video)
            }
            StandardMediaKind::Audio => ui.media_kind_audio.to_owned(),
            StandardMediaKind::File => {
                resource_text(strings, "resource_kind_file", ui.media_kind_file)
            }
        };
        let badge = media_extension_badge(&record.destination, media_kind);
        let target_tooltip = match &record.location {
            ResourceLocation::Local(path) => path.display().to_string(),
            ResourceLocation::Url(url) => url.to_string(),
        };
        let target = match &record.location {
            ResourceLocation::Local(path) => path
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            ResourceLocation::Url(url) => url
                .host_str()
                .map(str::to_owned)
                .unwrap_or_else(|| url.to_string()),
        };
        let retryable = matches!(
            &status,
            ResourceStatus::Missing | ResourceStatus::PermissionDenied | ResourceStatus::OpenFailed
        );
        let primary_label = if retryable {
            resource_text(strings, "resource_retry", "Retry")
        } else {
            match (&record.location, media_kind) {
                (ResourceLocation::Url(_), _) => {
                    resource_text(strings, "resource_open_link", ui.media_open_link)
                }
                (ResourceLocation::Local(_), StandardMediaKind::Video | StandardMediaKind::Audio) => {
                    resource_text(strings, "resource_play", ui.media_play)
                }
                (ResourceLocation::Local(_), StandardMediaKind::File | StandardMediaKind::Image) => {
                    resource_text(strings, "resource_open", ui.media_open)
                }
            }
        };
        let reveal_path = record.local_path().map(std::path::Path::to_path_buf);
        let reveal_label = SharedString::from(ui.media_reveal);
        let button_record = record.clone();
        let keyboard_record = record.clone();
        let primary_enabled = !record.is_unsafe_url();
        let primary_tooltip = if primary_enabled {
            primary_label.clone()
        } else {
            resource_text(
                strings,
                "resource_disabled_unsafe_scheme",
                "This address uses a blocked scheme",
            )
        };
        // A truncated card must still expose both the complete author-facing
        // title and the resolved target without widening the content column.
        let tooltip = format!("{}\n{}", record.label, target_tooltip);
        let selected = self.resource_selected;
        let status_text = resource_status_text(&status, &record, strings);
        let status_color = match status {
            ResourceStatus::Missing
            | ResourceStatus::PermissionDenied
            | ResourceStatus::UnsafeScheme
            | ResourceStatus::OpenFailed => wb.danger,
            ResourceStatus::Loading => wb.text_tertiary,
            ResourceStatus::Ready { .. } => wb.text_tertiary,
        };

        div()
            .id(ElementId::Name(
                format!("resource-card-{}", self.record.id).into(),
            ))
            .debug_selector(|| "resource-card".to_owned())
            .w_full()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(d.block_padding_x))
            .py(px(8.0))
            .rounded(px(8.0))
            .border(px(1.0))
            .border_color(if selected {
                wb.accent
            } else {
                wb.border_subtle
            })
            .bg(wb.solid_surface)
            .hover(|this| {
                this.border_color(wb.accent.opacity(0.45))
                    .bg(wb.elevated_surface)
            })
            .text_size(px(typo.text_size))
            .text_color(wb.text_primary)
            .cursor_pointer()
            .tab_index(0)
            .track_focus(&self.focus_handle)
            .focus(|this| this.border_color(wb.focus_ring))
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
            .child(
                div()
                    .id(ElementId::Name(
                        format!("resource-kind-icon-{}", self.record.id).into(),
                    ))
                    .flex_shrink_0()
                    .w(px(32.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .bg(wb.control_surface)
                    .tooltip(move |_window, cx| gmark_ui::ui_tooltip(kind_label.clone(), cx))
                    .child(svg().path(kind_icon).size(px(18.0)).text_color(wb.accent)),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_grow_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .overflow_hidden()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(record.label)),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .truncate()
                            .whitespace_nowrap()
                            .text_size(px((typo.text_size - 2.0).max(11.0)))
                            .text_color(wb.text_tertiary)
                            .child(SharedString::from(target)),
                    ),
            )
            .child(render_media_badge(&badge, theme))
            .child(
                div()
                    .id(ElementId::Name(
                        format!("resource-primary-action-{}", self.record.id).into(),
                    ))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(wb.control_surface)
                    .text_size(px((typo.text_size - 2.0).max(11.0)))
                    .text_color(if primary_enabled && !retryable {
                        wb.text_primary
                    } else {
                        status_color
                    })
                    .debug_selector(|| "resource-primary-action".to_owned())
                    .tooltip({
                        move |_window, cx| gmark_ui::ui_tooltip(primary_tooltip.clone(), cx)
                    })
                    .child(SharedString::from(primary_label))
                    .when(primary_enabled, |button| {
                        button
                            .hover(|this| this.bg(wb.control_hover))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |block, _event, _window, cx| {
                                cx.stop_propagation();
                                if retryable {
                                    block.retry_resource_probe(cx);
                                } else {
                                    block.request_resource_open(&button_record, cx);
                                }
                            }))
                    }),
            )
            .when_some(reveal_path, |card, path| {
                card.child(
                    div()
                        .id(ElementId::Name(
                            format!("resource-reveal-action-{}", self.record.id).into(),
                        ))
                        .debug_selector(|| "resource-reveal-action".to_owned())
                        .flex_shrink_0()
                        .size(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .bg(wb.control_surface)
                        .hover(|this| this.bg(wb.control_hover))
                        .cursor_pointer()
                        .tooltip(move |_window, cx| {
                            gmark_ui::ui_tooltip(reveal_label.clone(), cx)
                        })
                        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(move |_event, _window, cx| {
                            cx.stop_propagation();
                            let _ = gmark_infrastructure::resource_io::reveal_local_resource(&path);
                        })
                        .child(
                            svg()
                                .path(MEDIA_REVEAL_ICON)
                                .size(px(14.0))
                                .text_color(wb.icon),
                        ),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px((typo.text_size - 2.0).max(11.0)))
                    .text_color(status_color)
                    .child(SharedString::from(status_text)),
            )
            .on_key_down(
                cx.listener(move |block, event: &KeyDownEvent, _window, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" => {
                            if retryable {
                                block.retry_resource_probe(cx);
                            } else {
                                block.request_resource_open(&keyboard_record, cx);
                            }
                            cx.stop_propagation();
                        }
                        "space" => {
                            block.resource_selected = true;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        _ => {}
                    }
                }),
            )
            .into_any_element()
    }

    pub fn request_resource_open(&mut self, record: &ResourceRecord, cx: &mut Context<Self>) {
        if record.is_unsafe_url() {
            return;
        }
        match &record.location {
            ResourceLocation::Local(path) => {
                if gmark_infrastructure::resource_io::open_local_resource(path).is_err() {
                    self.mark_resource_open_failed(cx);
                }
            }
            ResourceLocation::Url(url) => cx.emit(BlockEvent::RequestOpenLink {
                prompt_target: record.destination.clone(),
                open_target: url.to_string(),
            }),
        }
    }
}

fn resource_status_text(
    status: &ResourceStatus,
    record: &ResourceRecord,
    strings: &gmark_ui::i18n::I18nStrings,
) -> String {
    match status {
        ResourceStatus::Loading => resource_text(strings, "resource_status_loading", "Loading"),
        ResourceStatus::Ready { size } => match size {
            Some(size) => format_size(*size),
            None if record.is_local() => resource_text(strings, "resource_status_ready", "Ready"),
            None => resource_text(strings, "resource_status_online", "Online"),
        },
        ResourceStatus::Missing => {
            resource_text(strings, "resource_status_missing", "File Missing")
        }
        ResourceStatus::PermissionDenied => resource_text(
            strings,
            "resource_status_permission_denied",
            "Permission Denied",
        ),
        ResourceStatus::UnsafeScheme => resource_text(
            strings,
            "resource_status_unsafe_scheme",
            "Unsupported Scheme",
        ),
        ResourceStatus::OpenFailed => {
            resource_text(strings, "resource_status_open_failed", "Open Failed")
        }
    }
}

fn resource_text(
    strings: &gmark_ui::i18n::I18nStrings,
    key: &str,
    english_fallback: &str,
) -> String {
    strings
        .slash_commands
        .get(key)
        .cloned()
        .unwrap_or_else(|| english_fallback.to_owned())
}

fn format_size(size: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = size as f64;
    let mut index = 0usize;
    while value >= 1024.0 && index + 1 < UNITS.len() {
        value /= 1024.0;
        index += 1;
    }
    if index == 0 {
        format!("{} {}", size, UNITS[index])
    } else {
        format!("{value:.1} {}", UNITS[index])
    }
}
