// @author kongweiguang

//! `DocumentPluginRegistry` 声明式注册、冲突校验与原子回滚单元测试。

use std::error::Error;
use std::path::Path;

use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, PluginRegistryError};
use gmark_document_core::{
    DocumentCapabilities, DocumentFormat, DocumentViewId, FormatDescriptor, FormatId,
    FormatRegistryError, StorageClass, ViewDescriptor,
};

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

fn sample_custom_format(id: FormatId, ext: &'static str) -> FormatDescriptor {
    FormatDescriptor {
        id,
        label: "Custom Format",
        extensions: match ext {
            "toml" => &["toml"],
            "yaml" => &["yaml", "yml"],
            _ => &["custom"],
        },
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
    assert_eq!(registry.all().len(), 4);
    assert!(registry.get("gmark.markdown").is_some());
    assert!(registry.get("gmark.structured").is_some());
    assert!(registry.get("gmark.media").is_some());
    assert!(registry.get("gmark.source").is_some());

    let (svg_plugin, svg_format) = registry
        .resolve_by_path(Path::new("diagram.svg"))
        .ok_or("missing svg plugin")?;
    assert_eq!(svg_plugin.id, "gmark.media");
    assert_eq!(svg_format.id, FormatId::SVG);

    let (img_plugin, img_format) = registry
        .resolve_by_path(Path::new("picture.PNG"))
        .ok_or("missing image plugin")?;
    assert_eq!(img_plugin.id, "gmark.media");
    assert_eq!(img_format.id, FormatId::IMAGE);

    let (csv_plugin, csv_format) = registry
        .resolve_by_path(Path::new("metrics.csv"))
        .ok_or("missing csv plugin")?;
    assert_eq!(csv_plugin.id, "gmark.structured");
    assert_eq!(csv_format.id, FormatId::CSV);
    Ok(())
}

#[test]
fn rejects_empty_fields_duplicate_ids_and_missing_declarations_atomically() -> TestResult {
    let mut registry = DocumentPluginRegistry::builtin_default();
    let initial_plugin_count = registry.all().len();
    let initial_format_count = registry.format_registry().all().len();

    let empty_id = DocumentPluginDescriptor {
        id: "   ",
        display_name: "Empty",
        version: "0.1.0",
        description: "invalid",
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
        id: "gmark.markdown",
        display_name: "Duplicate Markdown",
        version: "0.1.0",
        description: "duplicate",
        formats: vec![sample_custom_format(FormatId::new("ext_b"), "toml")],
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(duplicate_id),
        Err(PluginRegistryError::DuplicatePluginId("gmark.markdown"))
    );

    let missing_formats = DocumentPluginDescriptor {
        id: "ext.empty_formats",
        display_name: "Missing Formats",
        version: "0.1.0",
        description: "missing formats",
        formats: Vec::new(),
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(missing_formats),
        Err(PluginRegistryError::MissingFormats("ext.empty_formats"))
    );

    let missing_views = DocumentPluginDescriptor {
        id: "ext.empty_views",
        display_name: "Missing Views",
        version: "0.1.0",
        description: "missing views",
        formats: vec![sample_custom_format(FormatId::new("ext_c"), "toml")],
        provided_views: Vec::new(),
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(missing_views),
        Err(PluginRegistryError::MissingProvidedViews("ext.empty_views"))
    );

    let undeclared_view = DocumentPluginDescriptor {
        id: "ext.undeclared_view",
        display_name: "Undeclared View",
        version: "0.1.0",
        description: "undeclared default view",
        formats: vec![sample_custom_format(FormatId::new("ext_d"), "toml")],
        provided_views: vec![DocumentViewId::new("other-view")],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    };
    assert_eq!(
        registry.register(undeclared_view),
        Err(PluginRegistryError::UndeclaredDefaultView {
            plugin_id: "ext.undeclared_view",
            format_id: FormatId::new("ext_d"),
            view_id: DocumentViewId::source(),
        })
    );

    // 部分格式合法、第二个格式与内置 MARKDOWN ID 冲突时，整个注册必须原子回滚。
    let conflicting_second_format = DocumentPluginDescriptor {
        id: "ext.partial_conflict",
        display_name: "Partial Conflict",
        version: "0.1.0",
        description: "atomic rollback check",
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
            plugin_id: "ext.partial_conflict",
            source: FormatRegistryError::DuplicateId("markdown"),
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
    let toml_format = sample_custom_format(FormatId::new("toml"), "toml");
    registry.register(DocumentPluginDescriptor {
        id: "ext.toml",
        display_name: "TOML Config",
        version: "0.2.0",
        description: "Extension plugin for TOML files",
        formats: vec![toml_format],
        provided_views: vec![DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: true,
        supports_external_watch: true,
    })?;

    let (plugin, format) = registry
        .resolve_by_path(Path::new("Cargo.toml"))
        .ok_or("expected Cargo.toml to resolve to ext.toml")?;
    assert_eq!(plugin.id, "ext.toml");
    assert_eq!(format.id, FormatId::new("toml"));
    Ok(())
}
