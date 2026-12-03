// @author kongweiguang

use std::path::Path;

use gmark_markdown::{
    ResourceKind, ResourceLocation, ResourceRecord, StandardMediaKind,
    classify_standard_media_link, parse_markdown, parse_resource_parts, parse_standard_media_link,
};

#[test]
fn resource_record_to_markdown_emits_pure_commonmark_without_proprietary_marker() {
    let file = ResourceRecord::from_parts(
        "Spec [v1]".to_owned(),
        "./assets/my spec (1).pdf".to_owned(),
        Some(ResourceKind::File),
        None,
    );
    let file_md = file.to_markdown();
    assert_eq!(file_md, r"[Spec \[v1\]](<./assets/my spec (1).pdf>)");
    assert!(!file_md.contains("gmark:resource"));

    let video = ResourceRecord::from_parts(
        "Demo".to_owned(),
        "./clip.mp4".to_owned(),
        Some(ResourceKind::Video),
        None,
    );
    let video_md = video.to_markdown();
    assert_eq!(video_md, "[Demo](./clip.mp4)");
    assert!(!video_md.contains("gmark:resource"));

    let reparsed = ResourceRecord::parse(&file_md, Some(Path::new("/docs")))
        .expect("pure CommonMark file link should round-trip through ResourceRecord::parse");
    assert_eq!(reparsed.label, "Spec [v1]");
    assert_eq!(reparsed.destination, "./assets/my spec (1).pdf");
    assert_eq!(reparsed.kind, ResourceKind::File);
}

#[test]
fn parses_standard_standalone_media_and_local_file_links_by_extension() {
    let base = Path::new("/workspace/docs");

    let image = parse_standard_media_link("![Logo](./image.png \"App Logo\")", Some(base))
        .expect("standard image should parse");
    assert_eq!(image.kind, StandardMediaKind::Image);
    assert!(image.is_image_syntax);
    assert!(!image.is_legacy_resource_marker);
    assert_eq!(image.label, "Logo");
    assert_eq!(image.title.as_deref(), Some("App Logo"));
    assert_eq!(
        image.local_path(),
        Some(Path::new("/workspace/docs/image.png"))
    );
    assert_eq!(image.to_markdown(), "![Logo](./image.png \"App Logo\")");

    let video = classify_standard_media_link("[Demo](video.mp4)", Some(base))
        .expect("standard video link should parse");
    assert_eq!(video.kind, StandardMediaKind::Video);
    assert!(!video.is_image_syntax);
    assert!(!video.is_legacy_resource_marker);
    assert_eq!(video.to_markdown(), "[Demo](video.mp4)");

    let remote_video = parse_standard_media_link(
        "[Stream](https://cdn.example.test/demo.WEBM?token=1#t=2)",
        None,
    )
    .expect("remote video link should parse");
    assert_eq!(remote_video.kind, StandardMediaKind::Video);
    assert!(matches!(remote_video.location, ResourceLocation::Url(_)));

    let audio = parse_standard_media_link("[Track](./audio.mp3)", Some(base))
        .expect("standard audio link should parse");
    assert_eq!(audio.kind, StandardMediaKind::Audio);
    assert!(!audio.is_image_syntax);
    assert_eq!(
        audio.local_path(),
        Some(Path::new("/workspace/docs/audio.mp3"))
    );

    let remote_audio =
        parse_standard_media_link("[Podcast](https://cdn.example.test/episode.m4a)", None)
            .expect("remote audio link should parse");
    assert_eq!(remote_audio.kind, StandardMediaKind::Audio);

    let file = parse_standard_media_link("[Spec](./doc.pdf)", Some(base))
        .expect("standard local file link should parse");
    assert_eq!(file.kind, StandardMediaKind::File);
    assert!(!file.is_image_syntax);
    assert_eq!(
        file.local_path(),
        Some(Path::new("/workspace/docs/doc.pdf"))
    );

    let document = parse_markdown("[clip](clip.mp4)");
    assert_eq!(document.blocks.len(), 1);
    assert_eq!(
        document.blocks[0]
            .resource
            .as_ref()
            .map(|resource| resource.kind),
        Some(ResourceKind::Video)
    );
}

#[test]
fn silently_reads_legacy_gmark_resource_titles_and_strips_proprietary_marker() {
    let legacy_file = parse_standard_media_link(
        "[查看配置](../../assets/custom-language.example.jsonc \"gmark:resource\")",
        None,
    )
    .expect("legacy resource file should parse");
    assert_eq!(legacy_file.kind, StandardMediaKind::File);
    assert!(legacy_file.is_legacy_resource_marker);
    assert_eq!(legacy_file.title, None);
    assert_eq!(
        legacy_file.to_markdown(),
        "[查看配置](../../assets/custom-language.example.jsonc)"
    );

    let legacy_video = parse_standard_media_link(
        "[Clip](https://example.test/stream \"gmark:resource;type=video\")",
        None,
    )
    .expect("legacy explicit video should parse");
    assert_eq!(legacy_video.kind, StandardMediaKind::Video);
    assert!(legacy_video.is_legacy_resource_marker);
    assert_eq!(legacy_video.title, None);

    let parts = parse_resource_parts("[Clip](clip.mp4 \"gmark:resource;type=video\")")
        .expect("parse_resource_parts should retain legacy compatibility");
    assert_eq!(parts.label(), "Clip");
    assert_eq!(parts.destination(), "clip.mp4");
    assert_eq!(parts.explicit_kind(), Some(ResourceKind::Video));
}

#[test]
fn rejects_plain_navigation_links_inline_text_and_non_legacy_unsafe_urls() {
    for non_media in [
        "[Home](https://example.com)",
        "[Guide](https://example.com/docs/intro.html)",
        "[Next](./01-markdown-basics.md)",
        "[Page](./index.html)",
        "[Section](#overview)",
        "[Mail](mailto:hello@example.com)",
        "[Folder](./assets/)",
        "Inline [clip](clip.mp4) inside paragraph.",
        "[![CI](badge.svg)](https://ci.example.test)",
        "[bad](javascript:alert(1))",
        "[a](a.pdf)\n[b](b.pdf)",
    ] {
        assert!(
            parse_standard_media_link(non_media, None).is_none(),
            "expected None for non-media link: {non_media}"
        );
        assert!(
            parse_resource_parts(non_media).is_none(),
            "expected None from parse_resource_parts: {non_media}"
        );
    }

    assert!(
        parse_resource_parts("![Logo](./logo.png)").is_none(),
        "image syntax must not be misclassified as a ResourceRecord"
    );
}

#[test]
fn strips_whitespace_and_control_chars_before_scheme_classification_and_ignores_dotted_directories()
{
    for smuggled_image in [
        "![click](< javascript:alert(1)>)",
        "![click](<java&#x09;script:alert(1)>)",
    ] {
        let link = parse_standard_media_link(smuggled_image, None)
            .expect("image syntax remains parseable for downstream policy handling");
        assert!(matches!(link.location, ResourceLocation::Url(_)));
        assert!(
            link.is_unsafe_url(),
            "smuggled scheme must be classified unsafe: {smuggled_image}"
        );
    }

    for smuggled_media in [
        "[x](< javascript:alert(1).mp4>)",
        "[x](<java&#x09;script:alert(1).mp4>)",
    ] {
        assert!(
            parse_standard_media_link(smuggled_media, None).is_none(),
            "non-legacy smuggled javascript media link must be rejected: {smuggled_media}"
        );
        assert!(
            parse_resource_parts(smuggled_media).is_none(),
            "parse_resource_parts must reject smuggled javascript media link: {smuggled_media}"
        );
    }

    let legacy_smuggled =
        ResourceRecord::parse("[x](<java&#x09;script:alert(1)> \"gmark:resource\")", None)
            .expect("legacy syntax remains inspectable");
    assert!(matches!(legacy_smuggled.location, ResourceLocation::Url(_)));
    assert!(legacy_smuggled.is_unsafe_url());

    for dotted_dir in [
        "[Release](./v1.2/)",
        "[Release](./v1.2/?tab=1)",
        r"[Release](.\v1.2\)",
    ] {
        assert!(
            parse_standard_media_link(dotted_dir, None).is_none(),
            "directory link containing dots must not be misclassified as a file: {dotted_dir}"
        );
    }
}
