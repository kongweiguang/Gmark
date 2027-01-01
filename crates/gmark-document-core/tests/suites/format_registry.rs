// @author kongweiguang

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use gmark_document_core::{
    DEFAULT_LOADING_LIMITS, DocumentBackendKind, DocumentCapabilities, DocumentFormat,
    DocumentMode, DocumentModeCapabilities, DocumentModeOption, DocumentProfile, DocumentViewId,
    ExportTargetSet, FormatDescriptor, FormatId, FormatRegistry, FormatRegistryError,
    LoadingPolicy, OpenPolicyResolver, OpenReason, StorageClass, TextEncoding, ViewDescriptor,
};

fn profile_with(format: DocumentFormat, len: u64) -> DocumentProfile {
    DocumentProfile {
        len,
        format,
        encoding: TextEncoding::Utf8 { bom: false },
        estimated_lines: 100,
        estimated_structural_units: 10,
    }
}

fn custom_bundle_descriptor(
    id: FormatId,
    extensions: &'static [&'static str],
    priority: i32,
) -> FormatDescriptor {
    let view_id = DocumentViewId::new("bundle-inspector");
    let view = ViewDescriptor {
        id: view_id.clone(),
        label: Arc::from("Bundle Inspector"),
        icon: Arc::from("package"),
        supported_formats: Arc::from([]),
        available: true,
        read_only: true,
        max_items: None,
    };
    FormatDescriptor {
        id,
        label: Cow::Borrowed("Custom Structured Bundle"),
        extensions: Cow::Owned(extensions.iter().copied().map(Cow::Borrowed).collect()),
        priority,
        storage_class: StorageClass::StructuredBundle,
        supports_paged_fallback: false,
        default_view: view_id,
        allowed_views: vec![view],
        default_capabilities: DocumentCapabilities {
            outline: true,
            exportable: true,
            ..DocumentCapabilities::read_only_media()
        },
        legacy_document_format: None,
    }
}

#[test]
fn builtin_default_registers_all_expected_formats_and_extensions() {
    let registry = FormatRegistry::builtin_default();
    assert_eq!(registry.all().len(), 10);

    // Verify the built-in set has no duplicate or empty identifiers and that each can be re-registered into an empty registry one by one.
    let mut rebuilt = FormatRegistry::new();
    for descriptor in registry.all() {
        assert_eq!(rebuilt.register(descriptor.clone()), Ok(()));
    }

    for (ext, expected_id) in [
        ("md", FormatId::MARKDOWN),
        ("markdown", FormatId::MARKDOWN),
        (".MD", FormatId::MARKDOWN),
        ("json", FormatId::JSON),
        ("jsonl", FormatId::JSON_LINES),
        ("ndjson", FormatId::JSON_LINES),
        ("csv", FormatId::CSV),
        ("tsv", FormatId::TSV),
        ("tab", FormatId::TSV),
        ("svg", FormatId::SVG),
        ("typ", FormatId::TYPST),
        (".TYP", FormatId::TYPST),
        ("png", FormatId::IMAGE),
        ("jpg", FormatId::IMAGE),
        ("jpeg", FormatId::IMAGE),
        ("gif", FormatId::IMAGE),
        ("webp", FormatId::IMAGE),
        ("bmp", FormatId::IMAGE),
        ("ico", FormatId::IMAGE),
        ("pdf", FormatId::PDF),
        (".PDF", FormatId::PDF),
        ("txt", FormatId::PLAIN_TEXT),
    ] {
        let resolved = registry
            .resolve_by_extension(ext)
            .unwrap_or_else(|| panic!("expected extension {ext} to resolve"));
        assert_eq!(resolved.id, expected_id, "extension {ext}");
    }

    assert_eq!(
        registry
            .resolve_by_path(Path::new("/docs/Guide.MARKDOWN"))
            .map(|d| d.id.clone()),
        Some(FormatId::MARKDOWN)
    );
    assert_eq!(
        registry
            .resolve_by_path(Path::new("assets/logo.PNG"))
            .map(|d| d.id.clone()),
        Some(FormatId::IMAGE)
    );
    assert_eq!(
        registry
            .resolve_by_path(Path::new("docs/paper.TYP"))
            .map(|d| d.id.clone()),
        Some(FormatId::TYPST)
    );
    assert_eq!(
        registry
            .resolve_by_path(Path::new("docs/manual.PDF"))
            .map(|d| d.id.clone()),
        Some(FormatId::PDF)
    );
    assert_eq!(registry.resolve_by_extension(""), None);
    assert_eq!(registry.resolve_by_extension("."), None);
    assert_eq!(registry.resolve_by_extension("exe"), None);
    assert_eq!(registry.resolve_by_path(Path::new("README")), None);

    let svg = registry.get(FormatId::SVG).expect("builtin svg");
    assert_eq!(svg.storage_class, StorageClass::SourceBacked);
    assert!(svg.supports_paged_fallback);
    assert_eq!(svg.default_view, DocumentViewId::svg_preview());
    assert_eq!(
        svg.allowed_views,
        vec![
            ViewDescriptor::source(),
            ViewDescriptor::svg_preview(),
            ViewDescriptor::split(),
        ]
    );
    assert!(svg.default_capabilities.supports_view_modes);
    assert!(svg.default_capabilities.editable);
    assert_eq!(svg.legacy_document_format, None);

    let typst = registry.get(FormatId::TYPST).expect("builtin typst");
    assert_eq!(typst.label, "Typst");
    assert_eq!(typst.priority, 100);
    assert_eq!(typst.storage_class, StorageClass::SourceBacked);
    assert!(typst.supports_paged_fallback);
    assert_eq!(typst.default_view, DocumentViewId::split());
    assert_eq!(
        typst.allowed_views,
        vec![
            ViewDescriptor::source(),
            ViewDescriptor::split(),
            ViewDescriptor::typst_preview(),
        ]
    );
    assert_eq!(
        typst.default_capabilities,
        DocumentCapabilities::typst_document()
    );
    assert_eq!(typst.legacy_document_format, None);

    let image = registry.get(FormatId::IMAGE).expect("builtin image");
    assert_eq!(image.storage_class, StorageClass::BinaryReadOnly);
    assert!(!image.supports_paged_fallback);
    assert_eq!(image.default_view, DocumentViewId::image_preview());
    assert_eq!(image.allowed_views, vec![ViewDescriptor::image_preview()]);
    assert_eq!(
        image.default_capabilities,
        DocumentCapabilities {
            has_document_sidebar: true,
            ..DocumentCapabilities::read_only_media()
        }
    );
    assert_eq!(image.legacy_document_format, None);

    let pdf = registry.get(FormatId::PDF).expect("builtin pdf");
    assert_eq!(pdf.label, "PDF");
    assert_eq!(pdf.storage_class, StorageClass::BinaryReadOnly);
    assert!(!pdf.supports_paged_fallback);
    assert_eq!(pdf.default_view, DocumentViewId::pdf_preview());
    assert_eq!(pdf.allowed_views, vec![ViewDescriptor::pdf_preview()]);
    assert_eq!(
        pdf.default_capabilities,
        DocumentCapabilities::read_only_pdf()
    );
    assert_eq!(pdf.legacy_document_format, None);
}

#[test]
fn registry_rejects_empty_and_duplicate_format_ids_without_overwriting() {
    let mut registry = FormatRegistry::builtin_default();

    assert_eq!(
        registry.register(custom_bundle_descriptor(FormatId::new(""), &["empty"], 10)),
        Err(FormatRegistryError::EmptyId)
    );
    assert_eq!(
        registry.register(custom_bundle_descriptor(
            FormatId::new("   "),
            &["blank"],
            10
        )),
        Err(FormatRegistryError::EmptyId)
    );
    assert_eq!(
        registry.register(custom_bundle_descriptor(FormatId::MARKDOWN, &["md"], 999)),
        Err(FormatRegistryError::DuplicateId(Cow::Borrowed("markdown")))
    );

    // A rejected duplicate registration must not overwrite the existing built-in descriptor.
    let markdown = registry.get(FormatId::MARKDOWN).expect("builtin markdown");
    assert_eq!(markdown.storage_class, StorageClass::SourceBacked);
    assert_eq!(markdown.default_view, DocumentViewId::markdown_live());
}

#[test]
fn extension_resolution_prefers_higher_priority_and_keeps_first_on_tie() {
    let mut registry = FormatRegistry::new();
    let low_id = FormatId::new("low_note");
    let high_id = FormatId::new("high_note");
    let tie_id = FormatId::new("tie_note");

    assert_eq!(
        registry.register(custom_bundle_descriptor(low_id, &["note"], 10)),
        Ok(())
    );
    assert_eq!(
        registry.register(custom_bundle_descriptor(high_id.clone(), &["note"], 50)),
        Ok(())
    );
    assert_eq!(
        registry.register(custom_bundle_descriptor(tie_id, &["note"], 50)),
        Ok(())
    );

    assert_eq!(
        registry.resolve_by_extension("note").map(|d| d.id.clone()),
        Some(high_id.clone())
    );
    assert_eq!(
        registry
            .resolve_by_path(Path::new("draft.NOTE"))
            .map(|d| d.id.clone()),
        Some(high_id)
    );

    // A custom high-priority format can explicitly override built-in extension resolution, while low priority keeps the built-in format.
    let mut builtin = FormatRegistry::builtin_default();
    let custom_md = FormatId::new("mdx_override");
    assert_eq!(
        builtin.register(custom_bundle_descriptor(custom_md.clone(), &["md"], 200)),
        Ok(())
    );
    assert_eq!(
        builtin.resolve_by_extension("md").map(|d| d.id.clone()),
        Some(custom_md)
    );
    assert_eq!(
        builtin
            .resolve_by_extension("markdown")
            .map(|d| d.id.clone()),
        Some(FormatId::MARKDOWN)
    );
}

#[test]
fn structured_bundle_custom_format_registers_and_never_falls_back_to_paged() {
    let mut registry = FormatRegistry::builtin_default();
    let bundle_id = FormatId::new("gmark_notebook_bundle");
    let descriptor = custom_bundle_descriptor(bundle_id.clone(), &["gmbundle", "nbpkg"], 150);
    assert_eq!(registry.register(descriptor.clone()), Ok(()));

    let fetched = registry
        .resolve_by_path(Path::new("workspace/research.GMBUNDLE"))
        .expect("custom bundle resolved");
    assert_eq!(fetched.id, bundle_id);
    assert_eq!(fetched.storage_class, StorageClass::StructuredBundle);
    assert!(!fetched.supports_paged_fallback);
    assert_eq!(fetched.legacy_document_format, None);

    let oversized = profile_with(
        DocumentFormat::PlainText,
        DEFAULT_LOADING_LIMITS.max_resident_bytes + 4096,
    );
    let safe_policy = LoadingPolicy {
        max_resident_bytes: Some(1024),
        force_safe_source: true,
    };
    let plan = OpenPolicyResolver.resolve_for_format(safe_policy, &oversized, fetched);
    assert_eq!(plan.backend, DocumentBackendKind::Resident);
    assert_eq!(plan.initial_view, descriptor.default_view);
    assert_eq!(plan.allowed_views, descriptor.allowed_views);
    assert_eq!(plan.reason, OpenReason::WithinResidentLimits);
    assert_eq!(plan.limits.max_resident_bytes, 1024);
}

#[test]
fn owned_format_id_settings_id_and_document_mode_contracts_work() {
    let dynamic = FormatId::from_owned("ext_toml_v2".to_owned());
    assert_eq!(dynamic.as_str(), "ext_toml_v2");
    assert_eq!(dynamic, FormatId::new("ext_toml_v2"));
    assert_eq!(FormatId::SETTINGS.as_str(), "settings");
    assert_eq!(FormatId::SETTINGS.to_legacy_document_format(), None);

    assert_eq!(
        DocumentMode::from_str_compat("live"),
        Some(DocumentMode::Live)
    );
    assert_eq!(
        DocumentMode::from_str_compat("rendered"),
        Some(DocumentMode::Live)
    );
    assert_eq!(
        DocumentMode::from_str_compat("structure"),
        Some(DocumentMode::Live)
    );
    assert_eq!(
        DocumentMode::from_str_compat("source"),
        Some(DocumentMode::Source)
    );
    assert_eq!(
        DocumentMode::from_str_compat("split"),
        Some(DocumentMode::Split)
    );
    assert_eq!(
        DocumentMode::from_str_compat("preview"),
        Some(DocumentMode::Preview)
    );
    assert_eq!(
        DocumentMode::from_str_compat("svg-preview"),
        Some(DocumentMode::Preview)
    );
    assert_eq!(
        DocumentMode::from_str_compat("typst-preview"),
        Some(DocumentMode::Preview)
    );
    assert_eq!(DocumentMode::from_str_compat("unknown"), None);

    let opt = DocumentModeOption::new(DocumentMode::Preview, "Preview");
    assert!(opt.read_only);
    assert_eq!(opt.id.as_ref(), "mode-preview");

    let four = DocumentModeCapabilities::four_mode_default_live();
    assert!(four.supports_switching());
    assert!(four.supports(DocumentMode::Preview));
    assert_eq!(four.default_mode, DocumentMode::Live);

    let svg_caps = DocumentModeCapabilities::svg_three_mode();
    assert!(!svg_caps.supports(DocumentMode::Live));
    assert!(svg_caps.supports(DocumentMode::Source));
    assert!(svg_caps.supports(DocumentMode::Split));
    assert!(svg_caps.supports(DocumentMode::Preview));

    let typst_caps = DocumentModeCapabilities::typst_three_mode();
    assert_eq!(typst_caps.default_mode, DocumentMode::Split);
    assert!(!typst_caps.supports(DocumentMode::Live));
    assert!(typst_caps.supports(DocumentMode::Source));
    assert!(typst_caps.supports(DocumentMode::Split));
    assert!(typst_caps.supports(DocumentMode::Preview));
}

#[test]
fn export_target_set_and_capabilities_gate_bidirectional_markdown_export() {
    let none = ExportTargetSet::none();
    assert!(!none.markdown);
    assert!(!none.any());

    let md_targets = ExportTargetSet::markdown();
    assert!(md_targets.html);
    assert!(md_targets.pdf);
    assert!(md_targets.image);
    assert!(md_targets.typst);
    assert!(!md_targets.svg);
    assert!(!md_targets.markdown);
    assert!(md_targets.any());

    let typst_targets = ExportTargetSet::typst();
    assert!(!typst_targets.html);
    assert!(typst_targets.pdf);
    assert!(typst_targets.image);
    assert!(!typst_targets.typst);
    assert!(typst_targets.svg);
    assert!(typst_targets.markdown);
    assert!(typst_targets.any());

    let only_markdown = ExportTargetSet {
        markdown: true,
        ..ExportTargetSet::none()
    };
    assert!(only_markdown.any());

    // Markdown never advertises "Export Markdown" on itself; Typst cleanly does.
    let md_caps = DocumentCapabilities::markdown();
    assert!(!md_caps.can_export_markdown());
    assert!(md_caps.can_export_typst());

    let typst_doc_caps = DocumentCapabilities::typst_document();
    assert!(typst_doc_caps.can_export_markdown());
    assert!(typst_doc_caps.can_export_svg());
    assert!(!typst_doc_caps.can_export_typst());
    assert!(!typst_doc_caps.can_export_html());

    // Master `exportable = false` disables `can_export_markdown()` even when target bit is set.
    let paged_typst = DocumentCapabilities {
        exportable: false,
        ..typst_doc_caps
    };
    assert!(!paged_typst.can_export_markdown());
}
