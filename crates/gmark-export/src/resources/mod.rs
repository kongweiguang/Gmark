// @author kongweiguang

//! Standard-Markdown media/resource projection, copy-on-export, and cleanup ownership.

mod assets;
mod render;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::anyhow;
use gmark_markdown::{ResourceLocation, StandardMediaKind};

use crate::chromium::normalize_export_base_dir;
use crate::images::resolve_local_image_path_with_root;
use crate::markup::{is_closing_fence, opening_fence};
use crate::{ExportCancellation, ExportLocale, ExportMediaDisplay, ExportMediaMode, ExportOptions};

use assets::{
    cleanup_created_resources, ensure_export_asset_directory, public_export_asset_path,
    relative_export_asset_href, select_export_asset_target, validate_export_asset_target,
};
use render::{
    render_inline_media_html, render_prepared_inline_media_markdown, render_resource_card_html,
    render_standard_link_html, render_standard_link_markdown,
};

pub use assets::copy_export_asset_cancellable;
pub(crate) use render::{is_file_uri_destination, is_safe_export_url, standalone_media_line};

/// The source projection and filesystem objects created beside an HTML export.
/// Existing matching resources are deliberately not owned by this value.
#[derive(Debug)]
pub struct PreparedHtmlResources {
    /// Markdown with standalone media/file links rewritten to reference copied export assets.
    pub markdown: String,
    /// Files created during this export; callers may inspect these for progress
    /// or remove them after a failed atomic document write.
    pub created_files: Vec<PathBuf>,
    /// Directory created exclusively for this export, when applicable.
    pub created_asset_dir: Option<PathBuf>,
    owned_files: Vec<PathBuf>,
    owned_asset_dir: Option<PathBuf>,
}

impl PreparedHtmlResources {
    /// Removes only resources created for this export. Pre-existing identical
    /// resources remain untouched, and directory removal succeeds only when it
    /// became empty after owned files were removed.
    pub fn cleanup_created(&self) {
        cleanup_created_resources(&self.owned_files, self.owned_asset_dir.as_deref());
    }
}

/// Copies local standalone media/file targets beside `export_path` using [`ExportOptions::default`].
pub fn prepare_html_resources<C: ExportCancellation + ?Sized>(
    markdown: &str,
    source_base_dir: Option<&Path>,
    export_path: &Path,
    cancelled: &C,
) -> anyhow::Result<PreparedHtmlResources> {
    prepare_html_resources_with_options(
        markdown,
        source_base_dir,
        export_path,
        cancelled,
        None,
        &ExportOptions::default(),
    )
}

/// Resource-copy variant with an optional completed-local-resource counter using default options.
pub fn prepare_html_resources_with_progress<C: ExportCancellation + ?Sized>(
    markdown: &str,
    source_base_dir: Option<&Path>,
    export_path: &Path,
    cancelled: &C,
    completed: Option<&AtomicUsize>,
) -> anyhow::Result<PreparedHtmlResources> {
    prepare_html_resources_with_options(
        markdown,
        source_base_dir,
        export_path,
        cancelled,
        completed,
        &ExportOptions::default(),
    )
}

/// Copies local standalone media/file targets beside `export_path` according to `options`.
///
/// Images in [`ExportMediaMode::Inline`] remain untouched so HTML rendering inlines them as
/// data URIs; all other managed local links (including standard `[label](clip.mp4)`,
/// `[label](./doc.pdf)`, and legacy `"gmark:resource"` samples) are copied into `<stem>.assets`
/// and rewritten according to [`ExportOptions::media_display`].
pub fn prepare_html_resources_with_options<C: ExportCancellation + ?Sized>(
    markdown: &str,
    source_base_dir: Option<&Path>,
    export_path: &Path,
    cancelled: &C,
    completed: Option<&AtomicUsize>,
    options: &ExportOptions,
) -> anyhow::Result<PreparedHtmlResources> {
    prepare_html_resources_with_locale(
        markdown,
        source_base_dir,
        export_path,
        cancelled,
        completed,
        options,
        options.locale,
    )
}

/// Copies local standalone media/file targets beside `export_path` using explicit `options` and `locale`.
pub fn prepare_html_resources_with_locale<C: ExportCancellation + ?Sized>(
    markdown: &str,
    source_base_dir: Option<&Path>,
    export_path: &Path,
    cancelled: &C,
    completed: Option<&AtomicUsize>,
    options: &ExportOptions,
    locale: ExportLocale,
) -> anyhow::Result<PreparedHtmlResources> {
    let export_directory = export_path
        .parent()
        .ok_or_else(|| anyhow!("HTML export path has no parent directory"))?;
    let export_directory = if export_directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        export_directory
    };
    let stem = export_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("untitled");
    let asset_directory = export_directory.join(format!("{stem}.assets"));
    let normalized_source_base = normalize_export_base_dir(source_base_dir);
    let mut created_files = Vec::new();
    let mut owned_files = Vec::new();
    let mut created_asset_dir = None;
    let mut owned_asset_dir = None;
    let mut prepared_asset_directory = None;
    let mut rewritten = Vec::with_capacity(markdown.lines().count());
    let mut active_fence = None;

    let result = (|| {
        for line in markdown.split('\n') {
            if cancelled.is_cancelled() {
                return Err(anyhow!("export cancelled"));
            }
            if let Some((marker, length)) = active_fence {
                rewritten.push(line.to_owned());
                if is_closing_fence(line, marker, length) {
                    active_fence = None;
                }
                continue;
            }
            if let Some(fence) = opening_fence(line) {
                active_fence = Some(fence);
                rewritten.push(line.to_owned());
                continue;
            }
            let Some((prefix, link)) = standalone_media_line(line, source_base_dir) else {
                rewritten.push(line.to_owned());
                continue;
            };
            let mode = options.media_display.effective_mode(&link);
            if link.is_image_syntax && mode == ExportMediaMode::Inline {
                rewritten.push(line.to_owned());
                continue;
            }

            let allow_mailto = !matches!(
                (link.kind, mode),
                (
                    StandardMediaKind::Video | StandardMediaKind::Audio,
                    ExportMediaMode::Inline
                )
            );
            let (href, status) = match &link.location {
                ResourceLocation::Local(_) if is_file_uri_destination(&link.destination) => {
                    (None, locale.status_unsupported_protocol())
                }
                ResourceLocation::Local(_) => {
                    if let Some(validated_path) = resolve_local_image_path_with_root(
                        &link.destination,
                        normalized_source_base,
                        options.allowed_root.as_deref(),
                    ) {
                        let asset_directory = ensure_export_asset_directory(
                            &mut prepared_asset_directory,
                            export_directory,
                            &asset_directory,
                            &mut created_asset_dir,
                            &mut owned_asset_dir,
                        )?;
                        let file_name = validated_path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .filter(|name| !name.is_empty())
                            .unwrap_or("resource");
                        let (target, reused) = select_export_asset_target(
                            &validated_path,
                            asset_directory,
                            file_name,
                        )?;
                        if !reused {
                            validate_export_asset_target(asset_directory, &target)?;
                            copy_export_asset_cancellable(&validated_path, &target, cancelled)?;
                            owned_files.push(target.clone());
                            created_files.push(public_export_asset_path(asset_directory, &target));
                            asset_directory.ensure_current()?;
                        }
                        let href = relative_export_asset_href(
                            asset_directory
                                .path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("assets"),
                            target
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("resource"),
                        );
                        (Some(href), locale.status_ready())
                    } else {
                        (None, locale.status_missing())
                    }
                }
                ResourceLocation::Url(url)
                    if link.is_unsafe_url() || !is_safe_export_url(url.as_str(), allow_mailto) =>
                {
                    (None, locale.status_unsupported_protocol())
                }
                ResourceLocation::Url(url) => (Some(url.to_string()), locale.status_online()),
            };
            if matches!(link.location, ResourceLocation::Local(_))
                && !is_file_uri_destination(&link.destination)
                && let Some(completed) = completed
            {
                completed.fetch_add(1, Ordering::Release);
            }
            let rendered = match (link.kind, mode) {
                (_, ExportMediaMode::Card)
                | (StandardMediaKind::File | StandardMediaKind::Image, ExportMediaMode::Inline) => {
                    render_resource_card_html(&link, href.as_deref(), status)
                }
                (StandardMediaKind::Video | StandardMediaKind::Audio, ExportMediaMode::Inline) => {
                    match href.as_deref() {
                        Some(target_href) => {
                            render_prepared_inline_media_markdown(&link, target_href)
                        }
                        None => render_resource_card_html(&link, None, status),
                    }
                }
                (_, ExportMediaMode::Link) => match href.as_deref() {
                    Some(target_href) => render_standard_link_markdown(&link, target_href, true),
                    None if status == locale.status_unsupported_protocol() => {
                        render_resource_card_html(&link, None, status)
                    }
                    None if !is_safe_export_url(&link.destination, true) => {
                        render_resource_card_html(&link, None, locale.status_unsupported_protocol())
                    }
                    None => render_standard_link_markdown(&link, &link.destination, true),
                },
            };
            rewritten.push(format!("{prefix}{rendered}"));
        }
        Ok::<(), anyhow::Error>(())
    })();

    if let Err(error) = result {
        cleanup_created_resources(&owned_files, owned_asset_dir.as_deref());
        return Err(error);
    }

    Ok(PreparedHtmlResources {
        markdown: rewritten.join("\n"),
        created_files,
        created_asset_dir,
        owned_files,
        owned_asset_dir,
    })
}

/// Counts local standalone resources that default HTML export copies into `<stem>.assets`.
pub fn count_local_resource_cards(markdown: &str, source_base_dir: Option<&Path>) -> usize {
    count_local_export_resources(markdown, source_base_dir, &ExportOptions::default())
}

/// Counts local standalone media/file links managed by [`prepare_html_resources_with_options`].
pub fn count_local_export_resources(
    markdown: &str,
    source_base_dir: Option<&Path>,
    options: &ExportOptions,
) -> usize {
    let mut active_fence = None;
    markdown
        .split('\n')
        .filter_map(|line| {
            if let Some((marker, length)) = active_fence {
                if is_closing_fence(line, marker, length) {
                    active_fence = None;
                }
                return None;
            }
            if let Some(fence) = opening_fence(line) {
                active_fence = Some(fence);
                return None;
            }
            let (_, link) = standalone_media_line(line, source_base_dir)?;
            let mode = options.media_display.effective_mode(&link);
            if link.is_image_syntax && mode == ExportMediaMode::Inline {
                return None;
            }
            (matches!(link.location, ResourceLocation::Local(_))
                && !is_file_uri_destination(&link.destination))
            .then_some(())
        })
        .count()
}

/// Rewrites standalone media/file links into HTML or standard links according to `media_display`.
///
/// Called after user-HTML sanitization so GMark-owned `<video>` and `<audio>` elements are
/// never stripped while raw user `<video>`/`<audio>` tags remain blocked.
pub(crate) fn rewrite_standalone_media_blocks(
    markdown: &str,
    base_dir: Option<&Path>,
    media_display: &ExportMediaDisplay,
    locale: ExportLocale,
) -> String {
    let mut active_fence = None;
    let mut rewritten = Vec::with_capacity(markdown.lines().count());
    for line in markdown.split('\n') {
        if let Some((marker, length)) = active_fence {
            rewritten.push(line.to_owned());
            if is_closing_fence(line, marker, length) {
                active_fence = None;
            }
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            active_fence = Some(fence);
            rewritten.push(line.to_owned());
            continue;
        }
        let replacement = standalone_media_line(line, base_dir).and_then(|(prefix, link)| {
            let mode = media_display.effective_mode(&link);
            if link.is_image_syntax && mode == ExportMediaMode::Inline {
                return None;
            }
            let rendered = match (link.kind, mode) {
                (_, ExportMediaMode::Card)
                | (StandardMediaKind::File | StandardMediaKind::Image, ExportMediaMode::Inline) => {
                    let (href, status) = match &link.location {
                        ResourceLocation::Local(_)
                            if is_file_uri_destination(&link.destination) =>
                        {
                            (None, locale.status_unsupported_protocol())
                        }
                        ResourceLocation::Local(path) if path.is_file() => {
                            (None, locale.status_ready())
                        }
                        ResourceLocation::Local(_) => (None, locale.status_missing()),
                        ResourceLocation::Url(url)
                            if link.is_unsafe_url() || !is_safe_export_url(url.as_str(), true) =>
                        {
                            (None, locale.status_unsupported_protocol())
                        }
                        ResourceLocation::Url(url) => {
                            (Some(url.to_string()), locale.status_online())
                        }
                    };
                    render_resource_card_html(&link, href.as_deref(), status)
                }
                (StandardMediaKind::Video | StandardMediaKind::Audio, ExportMediaMode::Inline) => {
                    if link.is_unsafe_url() || !is_safe_export_url(&link.destination, false) {
                        render_resource_card_html(&link, None, locale.status_unsupported_protocol())
                    } else {
                        render_inline_media_html(&link, &link.destination, locale)
                    }
                }
                (_, ExportMediaMode::Link) => {
                    if link.is_unsafe_url() || !is_safe_export_url(&link.destination, true) {
                        render_resource_card_html(&link, None, locale.status_unsupported_protocol())
                    } else if link.is_image_syntax {
                        render_standard_link_html(&link, &link.destination, locale)
                    } else if link.is_legacy_resource_marker {
                        render_standard_link_markdown(&link, &link.destination, false)
                    } else {
                        return None;
                    }
                }
            };
            Some(format!("{prefix}{rendered}"))
        });
        rewritten.push(replacement.unwrap_or_else(|| line.to_owned()));
    }
    rewritten.join("\n")
}
