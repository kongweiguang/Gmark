// @author kongweiguang

//! `DocumentPluginRegistry` declarative registration, validate, and atomic rollback unit testing.

use std::borrow::Cow;
use std::error::Error;
use std::path::Path;

use gmark_application::{
    DocumentPluginDescriptor, DocumentPluginRegistry, OPEN_FAILURE_PLUGIN_ID, PluginRegistryError,
    is_core_plugin, is_optional_plugin,
};
use gmark_document_core::{
    DocumentCapabilities, DocumentFormat, DocumentViewId, FormatDescriptor, FormatId,
    FormatRegistryError, StorageClass, ViewDescriptor,
};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn sample_custom_format(id: FormatId, ext: &'static str) -> FormatDescriptor {
    let extensions: Vec<Cow<'static, str>> = match ext {
        "toml" => vec![Cow::Borrowed("toml")],
        "yaml" => vec![Cow::Borrowed("yaml"), Cow::Borrowed("yml")],
        _ => vec![Cow::Borrowed("custom")],
    };
    FormatDescriptor {
        id,
        label: Cow::Borrowed("Custom Format"),
        extensions: Cow::Owned(extensions),
        priority: 120,
        storage_class: StorageClass::SourceBacked,
        supports_paged_fallback: true,
        default_view: DocumentViewId::source(),
        allowed_views: vec![ViewDescriptor::source()],
        default_capabilities: DocumentCapabilities::source_text(),
        legacy_document_format: Some(DocumentFormat::PlainText),
    }
}

#[test]
fn builtin_default_registers_all_core_plugins_and_formats() -> TestResult {
    let registry = DocumentPluginRegistry::builtin_default();
    assert_eq!(registry.all().len(), 7);
    assert!(registry.get("gmark.markdown").is_some());
    assert!(registry.get("gmark.typst").is_some());
    assert!(registry.get("gmark.structured").is_some());
    assert!(registry.get("gmark.media").is_some());
    assert!(registry.get("gmark.pdf").is_some());
    assert!(registry.get("gmark.source").is_some());
    assert!(registry.get(OPEN_FAILURE_PLUGIN_ID).is_some());
    assert!(is_core_plugin(OPEN_FAILURE_PLUGIN_ID));
    assert!(!is_optional_plugin(OPEN_FAILURE_PLUGIN_ID));

    let (typst_plugin, typst_format) = registry
        .resolve_by_path(Path::new("paper.TYP"))
        .ok_or("missing typst plugin")?;
    assert_eq!(typst_plugin.id.as_ref(), "gmark.typst");
    assert_eq!(typst_plugin.display_name.as_ref(), "Typst");
    assert_eq!(
        typst_plugin.provided_views,
        vec![
            DocumentViewId::source(),
            DocumentViewId::split(),
            DocumentViewId::typst_preview(),
        ]
    );
    assert_eq!(
        typst_plugin.capabilities,
        DocumentCapabilities::typst_document()
    );
    assert!(typst_plugin.supports_recovery);
    assert!(typst_plugin.supports_external_watch);
    assert_eq!(typst_format.id, FormatId::TYPST);
    assert_eq!(typst_format.default_view, DocumentViewId::split());

    let (svg_plugin, svg_format) = registry
        .resolve_by_path(Path::new("diagram.svg"))
        .ok_or("missing svg plugin")?;
    assert_eq!(svg_plugin.id.as_ref(), "gmark.media");
    assert_eq!(svg_format.id, FormatId::SVG);

    let (img_plugin, img_format) = registry
        .resolve_by_path(Path::new("picture.PNG"))
        .ok_or("missing image plugin")?;
    assert_eq!(img_plugin.id.as_ref(), "gmark.media");
    assert_eq!(img_format.id, FormatId::IMAGE);

    // gmark.media strictly declares [SVG, IMAGE] and its real views without open_failure.
    let media_formats: Vec<FormatId> = img_plugin.formats.iter().map(|f| f.id.clone()).collect();
    assert_eq!(media_formats, vec![FormatId::SVG, FormatId::IMAGE]);
    assert_eq!(
        img_plugin.provided_views,
        vec![
            DocumentViewId::source(),
            DocumentViewId::split(),
            DocumentViewId::svg_preview(),
            DocumentViewId::image_preview(),
        ]
    );

    // gmark.open_failure is a separate built-in core plugin owning FormatId::OPEN_FAILURE.
    let open_failure_plugin = registry
        .plugin_for_format(FormatId::OPEN_FAILURE)
        .ok_or("missing plugin for OPEN_FAILURE")?;
    assert_eq!(open_failure_plugin.id.as_ref(), OPEN_FAILURE_PLUGIN_ID);
    assert_eq!(open_failure_plugin.formats.len(), 1);
    assert_eq!(open_failure_plugin.formats[0].id, FormatId::OPEN_FAILURE);
    assert_eq!(
        open_failure_plugin.provided_views,
        vec![DocumentViewId::open_failure()]
    );

    let (pdf_plugin, pdf_format) = registry
        .resolve_by_path(Path::new("manual.PDF"))
        .ok_or("missing pdf plugin")?;
    assert_eq!(pdf_plugin.id.as_ref(), "gmark.pdf");
    assert_eq!(pdf_plugin.display_name.as_ref(), "PDF");
    assert_eq!(
        pdf_plugin.capabilities,
        DocumentCapabilities::read_only_pdf()
    );
    assert!(!pdf_plugin.supports_recovery);
    assert!(pdf_plugin.supports_external_watch);
    assert_eq!(pdf_format.id, FormatId::PDF);
    assert_eq!(pdf_format.default_view, DocumentViewId::pdf_preview());

    let (csv_plugin, csv_format) = registry
        .resolve_by_path(Path::new("metrics.csv"))
        .ok_or("missing csv plugin")?;
    assert_eq!(csv_plugin.id.as_ref(), "gmark.structured");
    assert_eq!(csv_format.id, FormatId::CSV);
    Ok(())
}

#[test]
fn rejects_empty_fields_duplicate_ids_and_missing_declarations_atomically() -> TestResult {
    let mut registry = DocumentPluginRegistry::builtin_default();
    let initial_plugin_count = registry.all().len();
    let initial_format_count = registry.format_registry().all().len();

    let empty_id = DocumentPluginDescriptor {
        id: Cow::Borrowed("   "),
        display_name: Cow::Borrowed("Empty"),
        version: Cow::Borrowed("0.1.0"),
        description: Cow::Borrowed("invalid"),
        formats: vec![sample_custom_format(FormatId::new("ext_a"), "toml")],
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(empty_id),
        Err(PluginRegistryError::EmptyPluginId)
    );

    let duplicate_id = DocumentPluginDescriptor {
        id: Cow::Borrowed("gmark.markdown"),
        display_name: Cow::Borrowed("Duplicate Markdown"),
        version: Cow::Borrowed("0.1.0"),
        description: Cow::Borrowed("duplicate"),
        formats: vec![sample_custom_format(FormatId::new("ext_b"), "toml")],
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(duplicate_id),
        Err(PluginRegistryError::DuplicatePluginId(Cow::Borrowed(
            "gmark.markdown"
        )))
    );

    let missing_formats = DocumentPluginDescriptor {
        id: Cow::Borrowed("ext.empty_formats"),
        display_name: Cow::Borrowed("Missing Formats"),
        version: Cow::Borrowed("0.1.0"),
        description: Cow::Borrowed("missing formats"),
        formats: Vec::new(),
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(missing_formats),
        Err(PluginRegistryError::MissingFormats(Cow::Borrowed(
            "ext.empty_formats"
        )))
    );

    let missing_views = DocumentPluginDescriptor {
        id: Cow::Borrowed("ext.empty_views"),
        display_name: Cow::Borrowed("Missing Views"),
        version: Cow::Borrowed("0.1.0"),
        description: Cow::Borrowed("missing views"),
        formats: vec![sample_custom_format(FormatId::new("ext_c"), "toml")],
        provided_views: Vec::new(),
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(missing_views),
        Err(PluginRegistryError::MissingProvidedViews(Cow::Borrowed(
            "ext.empty_views"
        )))
    );

    let undeclared_view = DocumentPluginDescriptor {
        id: Cow::Borrowed("ext.undeclared_view"),
        display_name: Cow::Borrowed("Undeclared View"),
        version: Cow::Borrowed("0.1.0"),
        description: Cow::Borrowed("undeclared default view"),
        formats: vec![sample_custom_format(FormatId::new("ext_d"), "toml")],
        provided_views: vec![DocumentViewId::new("other-view")],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(undeclared_view),
        Err(PluginRegistryError::UndeclaredDefaultView {
            plugin_id: Cow::Borrowed("ext.undeclared_view"),
            format_id: FormatId::new("ext_d"),
            view_id: DocumentViewId::source(),
        })
    );

    // When some formats are valid, but the second format conflicts with the built-in MARKDOWN ID, the entire registration must be rolled back atomically.
    let conflicting_second_format = DocumentPluginDescriptor {
        id: Cow::Borrowed("ext.partial_conflict"),
        display_name: Cow::Borrowed("Partial Conflict"),
        version: Cow::Borrowed("0.1.0"),
        description: Cow::Borrowed("atomic rollback check"),
        formats: vec![
            sample_custom_format(FormatId::new("ext_valid_first"), "toml"),
            sample_custom_format(FormatId::MARKDOWN, "yaml"),
        ],
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(conflicting_second_format),
        Err(PluginRegistryError::InvalidFormat {
            plugin_id: Cow::Borrowed("ext.partial_conflict"),
            source: FormatRegistryError::DuplicateId(Cow::Borrowed("markdown")),
        })
    );

    assert_eq!(registry.all().len(), initial_plugin_count);
    assert_eq!(registry.format_registry().all().len(), initial_format_count);
    assert!(
        registry
            .format_registry()
            .get(FormatId::new("ext_valid_first"))
            .is_none()
    );
    Ok(())
}

#[test]
fn supports_registering_extension_plugin_and_resolving_by_path() -> TestResult {
    let mut registry = DocumentPluginRegistry::builtin_default();
    let toml_format = sample_custom_format(FormatId::from_owned("toml".to_owned()), "toml");
    registry.register(DocumentPluginDescriptor {
        id: Cow::Owned("ext.toml".to_owned()),
        display_name: Cow::Owned("TOML Config".to_owned()),
        version: Cow::Owned("0.2.0".to_owned()),
        description: Cow::Owned("Extension plugin for TOML files".to_owned()),
        formats: vec![toml_format],
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: true,
        supports_external_watch: true,
    })?;

    let (plugin, format) = registry
        .resolve_by_path(Path::new("Cargo.toml"))
        .ok_or("expected Cargo.toml to resolve to ext.toml")?;
    assert_eq!(plugin.id.as_ref(), "ext.toml");
    assert_eq!(format.id, FormatId::new("toml"));
    Ok(())
}
