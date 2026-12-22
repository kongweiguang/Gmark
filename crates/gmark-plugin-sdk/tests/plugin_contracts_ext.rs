// @author kongweiguang

//! External contract tests for bidirectional factory validation, default factory
//! command hooks, and policy-aware contribution filtering.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::{Result, bail};
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry};
use gmark_document_core::{
    DocumentCapabilities, DocumentViewId, FormatDescriptor, FormatId, FormatRegistry,
};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandId, DocumentCommand, DocumentOpenRequest,
    DocumentPluginFactory, PluginContributionError, PluginContributionRegistry,
    PluginFactoryRegistry, PluginFactoryRegistryError, PluginId,
};
use gpui::{App, Window};

struct StubFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    commands: Vec<CommandContribution>,
}

impl StubFactory {
    fn new(descriptor: DocumentPluginDescriptor) -> Self {
        let format_ids = descriptor
            .formats
            .iter()
            .map(|fmt| fmt.id.clone())
            .collect();
        Self {
            descriptor,
            format_ids,
            commands: Vec::new(),
        }
    }

    fn with_commands(mut self, commands: Vec<CommandContribution>) -> Self {
        self.commands = commands;
        self
    }
}

impl DocumentPluginFactory for StubFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        _open: DocumentOpenRequest,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<AnyPaneItem> {
        bail!("stub factory does not construct GPUI views")
    }

    fn command_contributions(&self) -> Vec<CommandContribution> {
        self.commands.clone()
    }
}

struct DefaultHookFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
}

impl DocumentPluginFactory for DefaultHookFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        _open: DocumentOpenRequest,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Result<AnyPaneItem> {
        bail!("default hook stub does not construct GPUI views")
    }
}

fn builtin_format(id: &FormatId) -> FormatDescriptor {
    FormatRegistry::builtin_default()
        .get(id)
        .cloned()
        .expect("builtin format descriptor must exist")
}

fn make_descriptor(id: &'static str, formats: Vec<FormatDescriptor>) -> DocumentPluginDescriptor {
    let default_view = formats
        .first()
        .map(|fmt| fmt.default_view.clone())
        .unwrap_or_else(DocumentViewId::source);
    let mut provided_views = Vec::new();
    for fmt in &formats {
        if !provided_views.contains(&fmt.default_view) {
            provided_views.push(fmt.default_view.clone());
        }
    }
    if provided_views.is_empty() {
        provided_views.push(default_view);
    }

    DocumentPluginDescriptor {
        id: Cow::Borrowed(id),
        display_name: Cow::Borrowed(id),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed("test plugin descriptor"),
        formats,
        provided_views,
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: false,
        supports_external_watch: false,
    }
}

fn make_command(
    id: &'static str,
    plugin_id: Option<&'static str>,
    format_ids: Vec<FormatId>,
) -> CommandContribution {
    CommandContribution {
        id: CommandId::new(id),
        plugin_id: plugin_id.map(PluginId::new),
        title: id.into(),
        category: None,
        shortcut: None,
        command: DocumentCommand::Find,
        format_ids,
        capability: gmark_plugin_sdk::contributions::CommandCapability::Always,
    }
}

#[test]
fn validate_content_factories_accepts_exact_bidirectional_match() {
    let md_desc = make_descriptor("plugin.md", vec![builtin_format(&FormatId::MARKDOWN)]);
    let data_desc = make_descriptor(
        "plugin.data",
        vec![
            builtin_format(&FormatId::JSON),
            builtin_format(&FormatId::CSV),
        ],
    );

    let mut descriptors = DocumentPluginRegistry::new();
    descriptors.register(md_desc.clone()).expect("register md");
    descriptors
        .register(data_desc.clone())
        .expect("register data");

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(StubFactory::new(md_desc)))
        .expect("register md factory");
    factories
        .register(Arc::new(StubFactory::new(data_desc)))
        .expect("register data factory");

    factories
        .validate_content_factories(&descriptors)
        .expect("matching descriptor and factory sets must validate");
}

#[test]
fn validate_content_factories_rejects_missing_format_for_declared_plugin() {
    let data_desc = make_descriptor(
        "plugin.data",
        vec![
            builtin_format(&FormatId::JSON),
            builtin_format(&FormatId::CSV),
        ],
    );
    let mut descriptors = DocumentPluginRegistry::new();
    descriptors
        .register(data_desc.clone())
        .expect("register data");

    let mut factories = PluginFactoryRegistry::new();
    let partial_desc = make_descriptor("plugin.data", vec![builtin_format(&FormatId::JSON)]);
    factories
        .register(Arc::new(StubFactory::new(partial_desc)))
        .expect("register partial factory");

    assert_eq!(
        factories.validate_content_factories(&descriptors),
        Err(PluginFactoryRegistryError::MissingFactoryForFormat {
            plugin_id: Cow::Borrowed("plugin.data"),
            format_id: FormatId::CSV,
        })
    );
}

#[test]
fn validate_content_factories_rejects_undeclared_factory_plugin() {
    let md_desc = make_descriptor("plugin.md", vec![builtin_format(&FormatId::MARKDOWN)]);
    let extra_desc = make_descriptor("plugin.extra", vec![builtin_format(&FormatId::JSON)]);

    let mut descriptors = DocumentPluginRegistry::new();
    descriptors.register(md_desc.clone()).expect("register md");

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(StubFactory::new(md_desc)))
        .expect("register md factory");
    factories
        .register(Arc::new(StubFactory::new(extra_desc)))
        .expect("register extra factory");

    assert_eq!(
        factories.validate_content_factories(&descriptors),
        Err(PluginFactoryRegistryError::UndeclaredFactoryPlugin {
            plugin_id: Cow::Borrowed("plugin.extra"),
        })
    );
}

#[test]
fn validate_content_factories_rejects_undeclared_format_in_registry() {
    let declared_md = make_descriptor("plugin.md", vec![builtin_format(&FormatId::MARKDOWN)]);
    let expanded_md = make_descriptor(
        "plugin.md",
        vec![
            builtin_format(&FormatId::MARKDOWN),
            builtin_format(&FormatId::PLAIN_TEXT),
        ],
    );

    let mut descriptors = DocumentPluginRegistry::new();
    descriptors.register(declared_md).expect("register md");

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(StubFactory::new(expanded_md)))
        .expect("register expanded md factory");

    assert_eq!(
        factories.validate_content_factories(&descriptors),
        Err(PluginFactoryRegistryError::UndeclaredFormatInRegistry {
            plugin_id: Cow::Borrowed("plugin.md"),
            format_id: FormatId::PLAIN_TEXT,
        })
    );
}

#[test]
fn validate_content_factories_rejects_format_ownership_mismatch() {
    let desc_a = make_descriptor("plugin.a", vec![builtin_format(&FormatId::MARKDOWN)]);
    let desc_b = make_descriptor("plugin.b", vec![builtin_format(&FormatId::JSON)]);

    let mut descriptors = DocumentPluginRegistry::new();
    descriptors.register(desc_a).expect("register plugin.a");
    descriptors.register(desc_b).expect("register plugin.b");

    // Swap ownership in registered factories.
    let factory_a = make_descriptor("plugin.a", vec![builtin_format(&FormatId::JSON)]);
    let factory_b = make_descriptor("plugin.b", vec![builtin_format(&FormatId::MARKDOWN)]);

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(StubFactory::new(factory_a)))
        .expect("register factory a");
    factories
        .register(Arc::new(StubFactory::new(factory_b)))
        .expect("register factory b");

    assert_eq!(
        factories.validate_content_factories(&descriptors),
        Err(PluginFactoryRegistryError::FormatOwnershipMismatch {
            format_id: FormatId::JSON,
            declared_plugin: Cow::Borrowed("plugin.b"),
            factory_plugin: Cow::Borrowed("plugin.a"),
        })
    );
}

#[test]
fn register_all_from_factories_fills_plugin_id_and_defaults_to_empty() {
    let md_desc = make_descriptor("plugin.md", vec![builtin_format(&FormatId::MARKDOWN)]);
    let json_desc = make_descriptor("plugin.json", vec![builtin_format(&FormatId::JSON)]);
    let svg_desc = make_descriptor("plugin.svg", vec![builtin_format(&FormatId::SVG)]);

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(StubFactory::new(md_desc).with_commands(vec![
            make_command("md.inferred", None, vec![FormatId::MARKDOWN]),
            make_command(
                "md.explicit",
                Some("gmark.override"),
                vec![FormatId::MARKDOWN],
            ),
        ])))
        .expect("register md");
    factories
        .register(Arc::new(StubFactory::new(json_desc).with_commands(vec![
            make_command("json.format", None, vec![FormatId::JSON]),
        ])))
        .expect("register json");
    factories
        .register(Arc::new(DefaultHookFactory {
            format_ids: svg_desc.formats.iter().map(|f| f.id.clone()).collect(),
            descriptor: svg_desc,
        }))
        .expect("register svg with default empty hook");

    let mut contributions = PluginContributionRegistry::new();
    contributions
        .register_all_from_factories(&factories)
        .expect("aggregate factory commands");

    let all = contributions.all_commands();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].id.as_str(), "md.inferred");
    assert_eq!(
        all[0].plugin_id.as_ref().map(PluginId::as_str),
        Some("plugin.md")
    );
    assert_eq!(all[1].id.as_str(), "md.explicit");
    assert_eq!(
        all[1].plugin_id.as_ref().map(PluginId::as_str),
        Some("gmark.override")
    );
    assert_eq!(all[2].id.as_str(), "json.format");
    assert_eq!(
        all[2].plugin_id.as_ref().map(PluginId::as_str),
        Some("plugin.json")
    );
}

#[test]
fn register_all_from_factories_is_atomic_on_empty_or_duplicate_ids() {
    let md_desc = make_descriptor("plugin.md", vec![builtin_format(&FormatId::MARKDOWN)]);
    let json_desc = make_descriptor("plugin.json", vec![builtin_format(&FormatId::JSON)]);

    let mut contributions = PluginContributionRegistry::new();
    contributions
        .register_command(make_command("existing.cmd", Some("gmark.core"), Vec::new()))
        .expect("seed existing command");

    // Duplicate against another factory in the same batch must leave registry untouched.
    let mut dup_factories = PluginFactoryRegistry::new();
    dup_factories
        .register(Arc::new(StubFactory::new(md_desc.clone()).with_commands(
            vec![make_command("shared.cmd", None, Vec::new())],
        )))
        .expect("register md");
    dup_factories
        .register(Arc::new(StubFactory::new(json_desc.clone()).with_commands(
            vec![make_command("shared.cmd", None, Vec::new())],
        )))
        .expect("register json");
    assert_eq!(
        contributions.register_all_from_factories(&dup_factories),
        Err(PluginContributionError::DuplicateId {
            kind: "command",
            id: Cow::Borrowed("shared.cmd"),
        })
    );
    assert_eq!(contributions.all_commands().len(), 1);

    // Duplicate against pre-existing command must also leave registry untouched.
    let mut existing_dup = PluginFactoryRegistry::new();
    existing_dup
        .register(Arc::new(StubFactory::new(md_desc.clone()).with_commands(
            vec![
                make_command("brand.new", None, Vec::new()),
                make_command("existing.cmd", None, Vec::new()),
            ],
        )))
        .expect("register md");
    assert_eq!(
        contributions.register_all_from_factories(&existing_dup),
        Err(PluginContributionError::DuplicateId {
            kind: "command",
            id: Cow::Borrowed("existing.cmd"),
        })
    );
    assert_eq!(contributions.all_commands().len(), 1);

    // Blank command ID must fail atomically without committing preceding commands.
    let mut empty_id_factories = PluginFactoryRegistry::new();
    empty_id_factories
        .register(Arc::new(StubFactory::new(md_desc).with_commands(vec![
            make_command("valid.before.blank", None, Vec::new()),
            make_command("   ", None, Vec::new()),
        ])))
        .expect("register md");
    assert_eq!(
        contributions.register_all_from_factories(&empty_id_factories),
        Err(PluginContributionError::EmptyId { kind: "command" })
    );
    assert_eq!(contributions.all_commands().len(), 1);
}

#[test]
fn policy_filtering_excludes_disabled_plugins_and_preserves_format_scoping() {
    let mut contributions = PluginContributionRegistry::new();
    for cmd in [
        make_command("host.global", None, Vec::new()),
        make_command("md.global", Some("plugin.md"), Vec::new()),
        make_command("md.only", Some("plugin.md"), vec![FormatId::MARKDOWN]),
        make_command("json.only", Some("plugin.json"), vec![FormatId::JSON]),
    ] {
        contributions
            .register_command(cmd)
            .expect("register command");
    }

    let mut disabled = BTreeSet::new();
    disabled.insert("plugin.md".to_owned());

    let md_visible: Vec<&str> = contributions
        .commands_for_format_excluding(Some(&FormatId::MARKDOWN), &disabled)
        .into_iter()
        .map(|cmd| cmd.id.as_str())
        .collect();
    assert_eq!(md_visible, vec!["host.global"]);

    let json_visible: Vec<&str> = contributions
        .commands_for_format_excluding(Some(&FormatId::JSON), &disabled)
        .into_iter()
        .map(|cmd| cmd.id.as_str())
        .collect();
    assert_eq!(json_visible, vec!["host.global", "json.only"]);

    let none_visible: Vec<&str> = contributions
        .commands_for_format_excluding(None, &disabled)
        .into_iter()
        .map(|cmd| cmd.id.as_str())
        .collect();
    assert_eq!(none_visible, vec!["host.global"]);

    assert!(contributions.is_command_enabled("host.global", &disabled));
    assert!(contributions.is_command_enabled("json.only", &disabled));
    assert!(!contributions.is_command_enabled("md.global", &disabled));
    assert!(!contributions.is_command_enabled("md.only", &disabled));
    assert!(!contributions.is_command_enabled("unknown.cmd", &disabled));

    // When nothing is disabled, all format-matching commands are enabled.
    let empty_disabled = BTreeSet::new();
    assert!(contributions.is_command_enabled("md.only", &empty_disabled));
    assert_eq!(
        contributions
            .commands_for_format_excluding(Some(&FormatId::MARKDOWN), &empty_disabled)
            .len(),
        3
    );
}
