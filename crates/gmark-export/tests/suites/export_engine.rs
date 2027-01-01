// @author kongweiguang

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use gmark_export::{
    ClipboardSelection, ExportCancellation, ExportCancellationHandle, ExportMediaDisplay,
    ExportMediaMode, ExportOptions, ExportTheme, count_local_export_resources,
    count_local_resource_cards, export_clipboard_fragment, prepare_html_resources,
    prepare_html_resources_with_options, render_html, render_html_with_base_dir,
    render_html_with_options, render_pdf_cancellable, render_png_cancellable,
};
use gmark_markdown::parse_markdown;
use uuid::Uuid;

/// Export language metadata must follow the body text, so Chinese documents are not read aloud as English by screen readers.
#[test]
fn html_export_labels_chinese_content_language() {
    let html = render_html(
        "# 中文导出\n\n可分享的文件。",
        &ExportTheme::default(),
        "Doc",
    );
    assert!(html.contains("<html lang=\"zh\">"));
    for (text, language) in [("# 日本語の文書", "ja"), ("# 한글 文書", "ko")] {
        let html = render_html(text, &ExportTheme::default(), "Doc");
        assert!(html.contains(&format!("<html lang=\"{language}\">")));
    }
}

#[test]
fn html_export_projects_toc_math_mermaid_and_safe_html() {
    let html = render_html(
        "[TOC]\n\n# Title\n\n$$\nx^2\n$$\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n<span style=\"color:blue; background-image:url(javascript:bad)\">safe</span>",
        &ExportTheme::default(),
        "Doc",
    );

    assert!(html.contains("<nav class=\"gmark-toc\""));
    assert!(html.contains("<h1 id=\"title\">Title</h1>"));
    assert!(html.contains("class=\"vlt-math\""));
    assert!(html.contains("class=\"vlt-mermaid\""));
    assert!(html.contains("color: rgba(0,0,255,1.000);"));
    assert!(!html.contains("background-image"));
}

#[test]
fn clipboard_and_export_share_the_markdown_visible_text_contract() {
    let markdown =
        "# Title\n\nA **bold** [link](https://example.test)\n\n| A | B |\n|---|---|\n| C | D |";
    let visible = parse_markdown(markdown).visible_text_projection();
    let fragment = export_clipboard_fragment(
        ClipboardSelection::Markdown {
            markdown: markdown.to_owned(),
        },
        &ExportTheme::default(),
        None,
    );
    assert!(visible.text.contains("Title"));
    assert!(fragment.plain_text.contains("bold"));
    assert!(fragment.html.contains("<strong>bold</strong>"));
}

#[test]
fn html_export_projects_unicode_toc_entries_without_frontmatter_or_fence_headings() {
    let html = render_html(
        "[TOC]\n\n---\ntitle: ignored\n---\n\n# 你好 **gmark**\n## 你好 gmark\nTitle\n-----\n~~~md\n# ignored\n~~~",
        &ExportTheme::default(),
        "Doc",
    );

    assert!(html.contains("href=\"#你好-gmark\""));
    assert!(html.contains("href=\"#你好-gmark-1\""));
    assert!(html.contains("href=\"#title\""));
    assert!(!html.contains("href=\"#ignored\""));
}

#[test]
fn html_export_replaces_invalid_mermaid_with_a_safe_error_projection() {
    let html = render_html(
        "~~~mermaid\nnot a real mermaid diagram ::::\n~~~",
        &ExportTheme::default(),
        "Doc",
    );

    assert!(html.contains("vlt-mermaid-error"));
    assert!(!html.contains("<script"));
}

#[test]
fn html_export_sanitizes_raw_html_events_without_stripping_safe_markup_or_the_shell() {
    let html = render_html(
        "before <script>alert('inline')</script> after\n\n<div onclick=\"alert('block')\">block</div>\n\n<a href=\"java&#x73;cript:alert('url')\">unsafe link</a>\n\nprefix <span class=\"safe-inline\" title=\"still safe\">benign</span> suffix",
        &ExportTheme::default(),
        "Doc",
    );
    let lower = html.to_ascii_lowercase();

    assert!(!lower.contains("<script"));
    assert!(!lower.contains("onclick"));
    assert!(!lower.contains("javascript:"));
    assert!(!lower.contains("href=\"java"));
    assert!(html.contains("<span class=\"safe-inline\" title=\"still safe\">benign</span>"));
    assert!(html.contains("<!doctype html>"));
    assert!(html.contains("<style>"));
    assert!(html.contains("<main class=\"vlt-document\">"));
}

#[test]
fn html_export_inlines_local_images() {
    let root = std::env::temp_dir().join(format!("gmark-export-image-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("diagram.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"></svg>",
    )
    .unwrap();

    let html = gmark_export::render_html_with_base_dir(
        "![diagram](diagram.svg)",
        &ExportTheme::default(),
        "Doc",
        Some(&root),
    );
    let _ = fs::remove_dir_all(&root);

    assert!(html.contains("data:image/svg+xml;base64,"));
    assert!(!html.contains("src=\"diagram.svg\""));
}

#[test]
fn resource_cleanup_removes_only_owned_files() {
    let root = std::env::temp_dir().join(format!("gmark-export-resource-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("demo.pdf"), b"fixture").unwrap();
    let output = root.join("note.html");
    let cancelled = AtomicBool::new(false);

    let prepared = prepare_html_resources(
        "[Demo](./demo.pdf \"gmark:resource\")",
        Some(&root),
        &output,
        &cancelled,
    )
    .unwrap();
    assert!(root.join("note.assets/demo.pdf").is_file());
    assert!(prepared.markdown.contains("note.assets/demo.pdf"));

    prepared.cleanup_created();
    assert!(!root.join("note.assets/demo.pdf").exists());
    let _ = fs::remove_dir_all(&root);
}

#[cfg(any(unix, windows))]
#[test]
fn resource_export_rejects_a_precreated_redirected_assets_directory() {
    let root = std::env::temp_dir().join(format!("gmark-export-resource-{}", Uuid::new_v4()));
    let outside = std::env::temp_dir().join(format!("gmark-export-outside-{}", Uuid::new_v4()));
    let assets = root.join("note.assets");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("demo.pdf"), b"fixture").unwrap();
    create_directory_link(&assets, &outside).unwrap();

    let cancelled = AtomicBool::new(false);
    let result = prepare_html_resources(
        "[Demo](./demo.pdf \"gmark:resource\")",
        Some(&root),
        &root.join("note.html"),
        &cancelled,
    );
    let wrote_outside = outside.join("demo.pdf").exists();

    let _ = remove_directory_link(&assets);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&outside);

    assert!(result.is_err());
    assert!(!wrote_outside);
}

#[cfg(unix)]
fn create_directory_link(link: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_directory_link(link: &Path, target: &Path) -> std::io::Result<()> {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "failed to create test junction: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[cfg(unix)]
fn remove_directory_link(link: &Path) -> std::io::Result<()> {
    fs::remove_file(link)
}

#[cfg(windows)]
fn remove_directory_link(link: &Path) -> std::io::Result<()> {
    fs::remove_dir(link)
}

#[test]
fn cancellation_short_circuits_chromium_work_without_launching_a_browser() {
    let cancelled = AtomicBool::new(true);
    let theme = ExportTheme::default();

    assert_eq!(
        render_png_cancellable("# Title", &theme, "Doc", None, &cancelled)
            .unwrap_err()
            .to_string(),
        "export cancelled"
    );
    assert_eq!(
        render_pdf_cancellable("# Title", &theme, "Doc", None, &cancelled)
            .unwrap_err()
            .to_string(),
        "export cancelled"
    );

    let handle = ExportCancellationHandle::default();
    assert!(!handle.is_cancelled());
    handle.cancel();
    assert!(handle.is_cancelled());
}

#[test]
fn export_options_defaults_and_standard_markdown_media_modes_work_without_proprietary_markers() {
    let defaults = ExportOptions::default();
    assert_eq!(
        defaults.media_display,
        ExportMediaDisplay {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Card,
            file: ExportMediaMode::Link,
        }
    );

    let root = std::env::temp_dir().join(format!("gmark-export-std-media-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("diagram.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"></svg>",
    )
    .unwrap();
    fs::write(root.join("clip.mp4"), b"mp4-bytes").unwrap();
    fs::write(root.join("track.mp3"), b"mp3-bytes").unwrap();
    fs::write(root.join("spec.pdf"), b"pdf-bytes").unwrap();
    fs::write(root.join("guide.md"), b"# Guide").unwrap();

    let markdown = concat!(
        "![Diagram](./diagram.svg)\n\n",
        "[Clip](./clip.mp4)\n\n",
        "[Track](./track.mp3)\n\n",
        "[Spec](./spec.pdf)\n\n",
        "[Guide](./guide.md)\n\n",
        "[Web](https://example.test)\n\n",
        "<video src=\"raw.mp4\"></video>"
    );
    let cancelled = AtomicBool::new(false);
    assert_eq!(count_local_resource_cards(markdown, Some(&root)), 3);

    let default_output = root.join("default.html");
    let prepared =
        prepare_html_resources(markdown, Some(&root), &default_output, &cancelled).unwrap();
    assert!(root.join("default.assets/clip.mp4").is_file());
    assert!(root.join("default.assets/track.mp3").is_file());
    assert!(root.join("default.assets/spec.pdf").is_file());
    assert!(!root.join("default.assets/diagram.svg").exists());
    assert!(!root.join("default.assets/guide.md").exists());

    let default_html = render_html_with_base_dir(
        &prepared.markdown,
        &ExportTheme::default(),
        "Default",
        Some(&root),
    );
    assert!(default_html.contains("data:image/svg+xml;base64,"));
    assert!(default_html.contains("gmark-resource-kind\">VIDEO"));
    assert!(default_html.contains("gmark-resource-kind\">AUDIO"));
    assert!(default_html.contains("href=\"./default.assets/spec.pdf\">Spec</a>"));
    assert!(default_html.contains("href=\"./guide.md\">Guide</a>"));
    assert!(!default_html.contains("<video src=\"raw.mp4\">"));
    prepared.cleanup_created();

    let custom = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Link,
            video_audio: ExportMediaMode::Inline,
            file: ExportMediaMode::Card,
        },
        ..ExportOptions::default()
    };
    assert_eq!(
        count_local_export_resources(markdown, Some(&root), &custom),
        4
    );
    let custom_output = root.join("custom.html");
    let prepared_custom = prepare_html_resources_with_options(
        markdown,
        Some(&root),
        &custom_output,
        &cancelled,
        None,
        &custom,
    )
    .unwrap();
    assert!(root.join("custom.assets/diagram.svg").is_file());
    assert!(root.join("custom.assets/clip.mp4").is_file());
    assert!(root.join("custom.assets/track.mp3").is_file());
    assert!(root.join("custom.assets/spec.pdf").is_file());

    let custom_html = render_html_with_options(
        &prepared_custom.markdown,
        &ExportTheme::default(),
        "Custom",
        Some(&root),
        &custom,
    );
    assert!(custom_html.contains("href=\"./custom.assets/diagram.svg\">Diagram</a>"));
    assert!(!custom_html.contains("<img "));
    assert!(custom_html.contains(
        "<video controls preload=\"metadata\" src=\"./custom.assets/clip.mp4\"></video>"
    ));
    assert!(custom_html.contains(
        "<audio controls preload=\"metadata\" src=\"./custom.assets/track.mp3\"></audio>"
    ));
    assert!(custom_html.contains("gmark-resource-kind\">FILE"));
    assert!(custom_html.contains("href=\"./custom.assets/spec.pdf\""));
    assert!(!custom_html.contains("<video src=\"raw.mp4\">"));
    prepared_custom.cleanup_created();

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn export_blocks_smuggled_javascript_vbscript_and_file_schemes_across_all_media_modes() {
    let theme = ExportTheme::default();
    let link_images = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Link,
            video_audio: ExportMediaMode::Inline,
            file: ExportMediaMode::Link,
        },
        ..ExportOptions::default()
    };

    for payload in [
        "![click](< javascript:alert(1)>)",
        "![click](<java&#x09;script:alert(1)>)",
        "![x](file:///etc/passwd)",
        "![x](vbscript:msgbox(1))",
    ] {
        let html = render_html_with_options(payload, &theme, "Sec", None, &link_images);
        let lower = html.to_ascii_lowercase();
        assert!(
            !lower.contains("<a "),
            "unexpected clickable link for {payload}: {html}"
        );
        assert!(
            !lower.contains("href="),
            "unexpected href attribute for {payload}: {html}"
        );
        assert!(
            !lower.contains("src="),
            "unexpected src attribute for {payload}: {html}"
        );
        assert!(
            html.contains("<div class=\"gmark-resource-card\">"),
            "expected inert card for {payload}: {html}"
        );
        assert!(
            html.contains("协议不支持"),
            "expected unsafe status card for {payload}: {html}"
        );
    }

    for media_payload in [
        "[x](< javascript:alert(1).mp4>)",
        "[x](<java&#x09;script:alert(1).mp4>)",
        "[x](<java&#x09;script:alert(1).mp4> \"gmark:resource;type=video\")",
    ] {
        let html = render_html_with_options(media_payload, &theme, "Sec", None, &link_images);
        let lower = html.to_ascii_lowercase();
        assert!(
            !lower.contains("<video"),
            "unexpected <video> for {media_payload}: {html}"
        );
        assert!(
            !lower.contains("src="),
            "unexpected src attribute for {media_payload}: {html}"
        );
    }

    let legacy_vbscript = render_html(
        "[legacy](vbscript:msgbox(1) \"gmark:resource\")",
        &theme,
        "Sec",
    );
    assert!(!legacy_vbscript.contains("<a class=\"gmark-resource-card\""));
    assert!(!legacy_vbscript.to_ascii_lowercase().contains("href="));
    assert!(legacy_vbscript.contains("<div class=\"gmark-resource-card\">"));
    assert!(legacy_vbscript.contains("协议不支持"));
}

#[test]
fn two_stage_inline_export_preserves_extensionless_legacy_explicit_video_links() {
    let root = std::env::temp_dir().join(format!("gmark-export-legacy-vid-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("video.dat"), b"raw-video-bytes").unwrap();
    let output = root.join("inline.html");
    let cancelled = AtomicBool::new(false);
    let options = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Inline,
            file: ExportMediaMode::Link,
        },
        ..ExportOptions::default()
    };
    let markdown = concat!(
        "[Remote](https://example.test/stream \"gmark:resource;type=video\")\n\n",
        "[Local](./video.dat \"gmark:resource;type=video\")"
    );

    let direct_html = render_html_with_options(
        markdown,
        &ExportTheme::default(),
        "Direct",
        Some(&root),
        &options,
    );
    assert!(direct_html.contains(
        "<video controls preload=\"metadata\" src=\"https://example.test/stream\"></video>"
    ));
    assert!(
        direct_html.contains("<video controls preload=\"metadata\" src=\"./video.dat\"></video>")
    );
    assert!(!direct_html.contains("gmark:resource"));

    let prepared = prepare_html_resources_with_options(
        markdown,
        Some(&root),
        &output,
        &cancelled,
        None,
        &options,
    )
    .unwrap();
    assert!(root.join("inline.assets/video.dat").is_file());

    let two_stage_html = render_html_with_options(
        &prepared.markdown,
        &ExportTheme::default(),
        "TwoStage",
        Some(&root),
        &options,
    );
    assert!(two_stage_html.contains(
        "<video controls preload=\"metadata\" src=\"https://example.test/stream\"></video>"
    ));
    assert!(two_stage_html.contains(
        "<video controls preload=\"metadata\" src=\"./inline.assets/video.dat\"></video>"
    ));
    assert!(!two_stage_html.contains("gmark:resource"));

    prepared.cleanup_created();
    let _ = fs::remove_dir_all(&root);
}
