// @author kongweiguang

use gmark_document_core::FormatId;
use gmark_workbench::{PluginFactoryRegistry, PluginFactoryRegistryError};

use super::{
    BUILTIN_PLUGIN_IDS, BuiltinPluginOptions, build_builtin_factory_registry,
    builtin_plugin_registry, validate_content_factories,
};

#[test]
fn builtin_factory_registry_registers_and_validates_all_four_plugins() {
    let descriptors = builtin_plugin_registry();
    let registry = build_builtin_factory_registry(&descriptors, BuiltinPluginOptions::default())
        .expect("all four built-in plugins must register and pass validation");

    assert_eq!(registry.all().len(), BUILTIN_PLUGIN_IDS.len());
    for plugin_id in BUILTIN_PLUGIN_IDS {
        assert!(
            registry
                .all()
                .iter()
                .any(|factory| factory.descriptor().id == plugin_id),
            "missing built-in plugin factory '{plugin_id}'"
        );
    }

    for format_id in [
        FormatId::MARKDOWN,
        FormatId::PLAIN_TEXT,
        FormatId::JSON,
        FormatId::JSON_LINES,
        FormatId::CSV,
        FormatId::TSV,
        FormatId::IMAGE,
        FormatId::SVG,
        FormatId::OPEN_FAILURE,
    ] {
        assert!(
            registry.factory_for(format_id).is_some(),
            "missing factory for format '{format_id}'"
        );
    }
}

#[test]
fn validate_content_factories_rejects_missing_declared_format() {
    let descriptors = builtin_plugin_registry();
    let empty_registry = PluginFactoryRegistry::new();
    let error = validate_content_factories(&descriptors, &empty_registry)
        .expect_err("empty factory registry must fail validation");
    assert!(matches!(
        error,
        PluginFactoryRegistryError::MissingFactoryForFormat { .. }
    ));
}
