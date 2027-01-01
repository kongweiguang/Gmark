// @author kongweiguang

//! Pure standard CommonMark media and attachments (images/videos/audios/local files) Card and Link renderers.
//!
//! Based on `MarkdownEditorSettings::media_display`, the presentation format is determined in real time:
//! - Image: `Inline` (rendered by `html_media.rs`)/`Card`/`Link`;
//! - Video and Audio: `Card` / `Link`;
//! - Local file attachments: `Card` / `Link`.
//!
//! All icons are explicitly configured with `.text_color(...)`. There are no raw colors used; instead, stable solid colors are utilized for the surfaces.

use std::path::Path;

use gmark_config::{AttachmentDisplayMode, ImageDisplayMode, MediaDisplayPreferences};
use gmark_markdown::{StandardMediaKind, StandardMediaLink};
use gpui::prelude::FluentBuilder;

use super::*;
use crate::markdown::resource::{ResourceLocation, ResourceRecord, ResourceStatus};

pub(super) const MEDIA_IMAGE_ICON: &str = "icon/ui/image.svg";
pub(super) const MEDIA_VIDEO_ICON: &str = "icon/ui/monitor.svg";
pub(super) const MEDIA_AUDIO_ICON: &str = "icon/ui/sliders.svg";
pub(super) const MEDIA_FILE_ICON: &str = "icon/ui/file.svg";
pub(super) const MEDIA_REVEAL_ICON: &str = "icon/workspace/folder.svg";

/// The specific format of the media content after parsing, based on the given standards and current preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedMediaPresentation {
    InlineImage,
    ImageCard,
    ImageLink,
    AttachmentCard(StandardMediaKind),
    AttachmentLink(StandardMediaKind),
}

/// For the pure function parsing standard CommonMark, media links should be presented in the format specified by the current configuration.
#[must_use]
pub fn resolve_media_presentation(
    link: &StandardMediaLink,
    prefs: MediaDisplayPreferences,
) -> ResolvedMediaPresentation {
    match link.kind {
        StandardMediaKind::Image => match prefs.image_mode {
            ImageDisplayMode::Inline => ResolvedMediaPresentation::InlineImage,
            ImageDisplayMode::Card => ResolvedMediaPresentation::ImageCard,
            ImageDisplayMode::Link => ResolvedMediaPresentation::ImageLink,
        },
        kind @ (StandardMediaKind::Video | StandardMediaKind::Audio) => {
            match prefs.video_audio_mode {
                AttachmentDisplayMode::Card => ResolvedMediaPresentation::AttachmentCard(kind),
                AttachmentDisplayMode::Link => ResolvedMediaPresentation::AttachmentLink(kind),
            }
        }
        StandardMediaKind::File => match prefs.file_mode {
            AttachmentDisplayMode::Card => {
                ResolvedMediaPresentation::AttachmentCard(StandardMediaKind::File)
            }
            AttachmentDisplayMode::Link => {
                ResolvedMediaPresentation::AttachmentLink(StandardMediaKind::File)
            }
        },
    }
}

/// Returns the path to the registered UI SVG icons corresponding to the media categories. These icons are all located within the `src/app/bootstrap/assets.rs` registry.
#[must_use]
pub const fn media_icon_path(kind: StandardMediaKind) -> &'static str {
    match kind {
        StandardMediaKind::Image => MEDIA_IMAGE_ICON,
        StandardMediaKind::Video => MEDIA_VIDEO_ICON,
        StandardMediaKind::Audio => MEDIA_AUDIO_ICON,
        StandardMediaKind::File => MEDIA_FILE_ICON,
    }
}

/// Extract the uppercase extension logo from the target path or URL (e.g., `MP4`/`MP3`/`PDF`/`PNG`), with the fallback category label being set to default.
#[must_use]
pub fn media_extension_badge(destination: &str, kind: StandardMediaKind) -> String {
    let stripped = destination
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or(destination);
    Path::new(stripped)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| {
            !ext.is_empty() && ext.len() <= 6 && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .map(|ext| ext.to_ascii_uppercase())
        .unwrap_or_else(|| kind.badge_label().to_owned())
}

impl Block {
    /// When `ImageDisplayMode::Card` is active, independent images will be rendered as delicate and
    /// compact horizontal media cards. If local images fail and there is no last-good option, only
    /// thumbnails will be used to replace the target, while the opening/positioning interface and
    /// layout remain unchanged.
    pub(super) fn render_image_card(
        &self,
        runtime: &ImageRuntime,
        theme: &Theme,
        retry_target: ImageRetryTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let typo = &theme.markdown_style.typography;
        let ui = crate::i18n::writing_strings(cx);
        let label = if runtime.alt.trim().is_empty() {
            image_display_filename(&runtime.src)
        } else {
            runtime.alt.clone()
        };
        let badge = media_extension_badge(&runtime.src, StandardMediaKind::Image);
        let subtitle = match &runtime.resolved_source {
            ImageResolvedSource::Local(path) => path
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| runtime.src.clone()),
            ImageResolvedSource::Remote(uri) => uri.to_string(),
        };
        let tooltip_text = format!("{label}\n{}", runtime.src);
        let open_source = runtime.resolved_source.clone();
        let open_prompt = runtime.src.clone();
        let reveal_path = match &runtime.resolved_source {
            ImageResolvedSource::Local(path) => Some(path.clone()),
            ImageResolvedSource::Remote(_) => None,
        };
        let retry_available = local_image_failure_retryable(runtime);
        let retry_block = cx.entity().downgrade();
        let retry_id = format!("media-image-card-retry-{}", self.record.id);
        let thumb: AnyElement = if let Some(asset) = runtime.asset_state.last_good()
            && let Some(render_image) = asset.render_image()
        {
            div()
                .flex_shrink_0()
                .size(px(40.0))
                .rounded(px(6.0))
                .overflow_hidden()
                .border(px(1.0))
                .border_color(wb.border_subtle)
                .bg(wb.control_surface)
                .child(img(render_image).size_full().object_fit(ObjectFit::Cover))
                .into_any_element()
        } else {
            let icon = || {
                svg()
                    .path(MEDIA_IMAGE_ICON)
                    .size(px(18.0))
                    .text_color(wb.accent)
            };
            if retry_available {
                div()
                    .flex_shrink_0()
                    .size(px(36.0))
                    .rounded(px(6.0))
                    .bg(wb.control_surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .id(ElementId::Name(retry_id.into()))
                    .debug_selector(|| "media-image-card-retry".to_owned())
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_event, _window, cx| {
                        cx.stop_propagation();
                        let target = retry_target.clone();
                        let _ = retry_block.update(cx, |block, cx| {
                            block.request_targeted_image_retry(target, cx);
                        });
                    })
                    .child(icon())
                    .into_any_element()
            } else {
                div()
                    .flex_shrink_0()
                    .size(px(36.0))
                    .rounded(px(6.0))
                    .bg(wb.control_surface)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon())
                    .into_any_element()
            }
        };

        let open_label = SharedString::from(ui.media_open);
        let reveal_label = SharedString::from(ui.media_reveal);
        let selected = self.image_selected && !self.is_read_only();

        div()
            .id(ElementId::Name(
                format!("media-image-card-{}", self.record.id).into(),
            ))
            .debug_selector(|| "media-image-card".to_owned())
            .w_full()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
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
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip_text.clone(), cx))
            .child(thumb)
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
                            .child(SharedString::from(label)),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .truncate()
                            .whitespace_nowrap()
                            .text_size(px((typo.text_size - 2.0).max(11.0)))
                            .text_color(wb.text_tertiary)
                            .child(SharedString::from(subtitle)),
                    ),
            )
            .child(render_media_badge(&badge, theme))
            .child(
                div()
                    .id(ElementId::Name(
                        format!("media-image-open-{}", self.record.id).into(),
                    ))
                    .debug_selector(|| "media-image-open".to_owned())
                    .flex_shrink_0()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(wb.control_surface)
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .text_size(px((typo.text_size - 2.0).max(11.0)))
                    .text_color(wb.text_primary)
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |block, _event, _window, cx| {
                        cx.stop_propagation();
                        block.open_image_resolved_source(&open_source, &open_prompt, cx);
                    }))
                    .child(open_label),
            )
            .when_some(reveal_path, |card, path| {
                card.child(
                    div()
                        .id(ElementId::Name(
                            format!("media-image-reveal-{}", self.record.id).into(),
                        ))
                        .debug_selector(|| "media-image-reveal".to_owned())
                        .flex_shrink_0()
                        .size(px(26.0))
                        .rounded(px(6.0))
                        .bg(wb.control_surface)
                        .hover(|this| this.bg(wb.control_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |_window, cx| gmark_ui::ui_tooltip(reveal_label.clone(), cx))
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
            .into_any_element()
    }

    /// When `ImageDisplayMode::Link` is active, the standalone images are rendered as inline links
    /// with subtle image icons. If there are no local images available, only the icons will be used
    /// to handle retry clicks and prevent bubbling. The semantics of the link text/badges remain
    /// unchanged.
    pub(super) fn render_image_link(
        &self,
        runtime: &ImageRuntime,
        theme: &Theme,
        retry_target: ImageRetryTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let wb = &c.workbench;
        let typo = &theme.markdown_style.typography;
        let label = if runtime.alt.trim().is_empty() {
            image_display_filename(&runtime.src)
        } else {
            runtime.alt.clone()
        };
        let badge = media_extension_badge(&runtime.src, StandardMediaKind::Image);
        let tooltip_text = format!("{label}\n{}", runtime.src);
        let open_source = runtime.resolved_source.clone();
        let open_prompt = runtime.src.clone();
        let retry_available = local_image_failure_retryable(runtime);
        let retry_block = cx.entity().downgrade();
        let retry_id = format!("media-image-link-retry-{}", self.record.id);
        let icon: AnyElement = if retry_available {
            div()
                .id(ElementId::Name(retry_id.into()))
                .debug_selector(|| "media-image-link-retry".to_owned())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                    cx.stop_propagation();
                })
                .on_click(move |_event, _window, cx| {
                    cx.stop_propagation();
                    let target = retry_target.clone();
                    let _ = retry_block.update(cx, |block, cx| {
                        block.request_targeted_image_retry(target, cx);
                    });
                })
                .child(
                    svg()
                        .path(MEDIA_IMAGE_ICON)
                        .size(px(14.0))
                        .text_color(c.text_link),
                )
                .into_any_element()
        } else {
            svg()
                .path(MEDIA_IMAGE_ICON)
                .size(px(14.0))
                .text_color(c.text_link)
                .into_any_element()
        };

        div()
            .id(ElementId::Name(
                format!("media-image-link-{}", self.record.id).into(),
            ))
            .debug_selector(|| "media-image-link".to_owned())
            .w_full()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .child(
                div()
                    .id(ElementId::Name(
                        format!("media-image-link-anchor-{}", self.record.id).into(),
                    ))
                    .max_w(Length::Definite(relative(1.0)))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip_text.clone(), cx))
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |block, _event, _window, cx| {
                        cx.stop_propagation();
                        block.open_image_resolved_source(&open_source, &open_prompt, cx);
                    }))
                    .child(icon)
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(typo.text_size))
                            .line_height(rems(typo.text_line_height))
                            .text_color(c.text_link)
                            .underline()
                            .child(SharedString::from(label)),
                    )
                    .child(render_media_badge(&badge, theme)),
            )
            .into_any_element()
    }

    /// When the preference for audio/video or local file attachments is set to `AttachmentDisplayMode::Link`, the render will override the inline link style.
    pub(super) fn render_attachment_link(
        &self,
        record: &ResourceRecord,
        kind: StandardMediaKind,
        status: &ResourceStatus,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let wb = &c.workbench;
        let typo = &theme.markdown_style.typography;
        let icon_path = media_icon_path(kind);
        let badge = media_extension_badge(&record.destination, kind);
        let primary_enabled = !record.is_unsafe_url();
        let link_color = match status {
            ResourceStatus::Missing
            | ResourceStatus::PermissionDenied
            | ResourceStatus::UnsafeScheme
            | ResourceStatus::OpenFailed => wb.danger,
            _ => c.text_link,
        };
        let target_tooltip = match &record.location {
            ResourceLocation::Local(path) => path.display().to_string(),
            ResourceLocation::Url(url) => url.to_string(),
        };
        let tooltip_text = format!("{}\n{target_tooltip}", record.label);
        let click_record = record.clone();

        div()
            .id(ElementId::Name(
                format!("media-attachment-link-{}", self.record.id).into(),
            ))
            .debug_selector(|| "media-attachment-link".to_owned())
            .w_full()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .child(
                div()
                    .id(ElementId::Name(
                        format!("media-attachment-link-anchor-{}", self.record.id).into(),
                    ))
                    .max_w(Length::Definite(relative(1.0)))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .when(primary_enabled, |el| {
                        el.hover(|this| this.bg(wb.control_hover))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |block, _event, _window, cx| {
                                cx.stop_propagation();
                                block.request_resource_open(&click_record, cx);
                            }))
                    })
                    .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip_text.clone(), cx))
                    .child(svg().path(icon_path).size(px(14.0)).text_color(link_color))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(typo.text_size))
                            .line_height(rems(typo.text_line_height))
                            .text_color(link_color)
                            .underline()
                            .child(SharedString::from(record.label.clone())),
                    )
                    .child(render_media_badge(&badge, theme)),
            )
            .into_any_element()
    }

    fn open_image_resolved_source(
        &mut self,
        source: &ImageResolvedSource,
        prompt_target: &str,
        cx: &mut Context<Self>,
    ) {
        match source {
            ImageResolvedSource::Local(path) => {
                let _ = gmark_infrastructure::resource_io::open_local_resource(path);
            }
            ImageResolvedSource::Remote(uri) => {
                cx.emit(BlockEvent::RequestOpenLink {
                    prompt_target: prompt_target.to_owned(),
                    open_target: uri.to_string(),
                });
            }
        }
    }
}

/// Render compact format logo capsules (such as `MP4` / `MP3` / `PDF` / `PNG`), fully consume theme semantic tokens.
pub(super) fn render_media_badge(badge: &str, theme: &Theme) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .debug_selector(|| "media-format-badge".to_owned())
        .flex_shrink_0()
        .px(px(5.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(wb.control_surface)
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(wb.text_secondary)
        .child(SharedString::from(badge.to_owned()))
        .into_any_element()
}

fn image_display_filename(src: &str) -> String {
    let stripped = src.trim().split(['?', '#']).next().unwrap_or(src);
    Path::new(stripped)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| src.to_owned())
}
