// @author kongweiguang

//! Document Info outline entries contributed by `SourcePaneItemHandle` for the document sidebar.

use std::path::PathBuf;

use anyhow::Result;
use gmark_application::DocumentService;
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_document_runtime::DocumentLease;
use gmark_plugin_sdk::{OutlineContribution, OutlineEntryContribution};
use gpui::{App, AppContext as _, Entity};

use crate::shared_doc::SharedSourceDocument;
use crate::surface::symbols::{source_symbol_outline_id, source_symbol_outline_title};
use crate::surface::{SourceSurfaceConfig, SourceSurfaceView};

impl SourceSurfaceView {
    /// Creates an `Entity<SourceSurfaceView>` wrapping an existing [`DocumentLease`] without acquiring an extra lease.
    pub fn create_from_existing_lease(
        lease: DocumentLease,
        format_id: FormatId,
        file_path: Option<PathBuf>,
        config: SourceSurfaceConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (doc, probe) = SharedSourceDocument::from_existing_lease(
            lease,
            format_id.clone(),
            file_path.as_deref(),
        )?;
        Ok(cx.new(|cx| Self::new_from_shared(doc, probe, format_id, file_path, config, cx)))
    }

    /// Opens a file on disk into an `Entity<SourceSurfaceView>` (Resident or Paged automatically).
    pub fn create_from_path(
        path: PathBuf,
        format_id: FormatId,
        policy: LoadingPolicy,
        service: Option<&DocumentService>,
        config: SourceSurfaceConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (doc, probe) =
            SharedSourceDocument::open_path(&path, format_id.clone(), policy, service)?;
        Ok(cx.new(|cx| Self::new_from_shared(doc, probe, format_id, Some(path), config, cx)))
    }

    /// Forks an existing `Entity<SourceSurfaceView>` into a sibling entity sharing the same `DocumentController`.
    pub fn fork_entity(
        source: &Entity<Self>,
        mut config: SourceSurfaceConfig,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (
            forked_doc,
            probe,
            format_id,
            file_path,
            locked,
            conflict,
            source_language,
            source_language_manual,
            soft_wrap,
            soft_wrap_manual,
            on_ctrl_click,
            extra_context_menu_entries,
        ) = {
            let current = source.read(cx);
            (
                current.document.fork_view_instance()?,
                current.probe.clone(),
                current.format_id.clone(),
                current.file_path.clone(),
                current.encoding_read_only_locked,
                current.has_external_conflict,
                current.source_language,
                current.source_language_manual,
                current.soft_wrap,
                current.soft_wrap_manual,
                current.on_ctrl_click.clone(),
                current.extra_context_menu_entries.clone(),
            )
        };
        if config.soft_wrap.is_none() && soft_wrap_manual {
            config.soft_wrap = Some(soft_wrap);
        }
        if config.on_ctrl_click.is_none() {
            config.on_ctrl_click = on_ctrl_click;
        }
        if config.extra_context_menu_entries.is_none() {
            config.extra_context_menu_entries = extra_context_menu_entries;
        }
        Ok(cx.new(|cx| {
            let mut forked =
                Self::new_from_shared(forked_doc, probe, format_id, file_path, config, cx);
            forked.encoding_read_only_locked = locked;
            forked.has_external_conflict = conflict;
            forked.copy_source_language_state(source_language, source_language_manual, cx);
            forked
        }))
    }
}

/// Builds localized Document Info sidebar entries for a [`SourceSurfaceView`].
#[must_use]
pub(crate) fn build_source_document_info(
    view: &SourceSurfaceView,
    cx: &App,
) -> OutlineContribution {
    let strings = cx
        .try_global::<gmark_ui::i18n::I18nManager>()
        .map(gmark_ui::i18n::I18nManager::strings_arc)
        .unwrap_or_else(|| std::sync::Arc::new(gmark_ui::i18n::I18nStrings::en_us()));
    if !view.symbols().is_empty() {
        let entries = view
            .symbols()
            .iter()
            .enumerate()
            .map(|(index, symbol)| OutlineEntryContribution {
                id: source_symbol_outline_id(symbol, index).into(),
                title: source_symbol_outline_title(symbol).into(),
                level: symbol.level.max(1),
                source_line: symbol.line,
            })
            .collect::<Vec<_>>();
        let active_entry_id = view
            .symbols()
            .iter()
            .enumerate()
            .rfind(|(_, symbol)| symbol.line <= view.active_line())
            .map(|(index, symbol)| source_symbol_outline_id(symbol, index).into());
        return OutlineContribution {
            entries,
            active_entry_id,
        };
    }

    let status = view.status_bar_contribution();
    let entry = |id: &'static str, title: String| OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    };
    let mut entries = vec![entry("info:name", view.localized_title(cx).to_string())];
    if let Some(lang) = status.language_label {
        entries.push(entry(
            "info:format",
            format!("{}: {lang}", strings.document_sidebar_format),
        ));
    }
    if let Some(enc) = status.encoding_label {
        entries.push(entry(
            "info:encoding",
            format!("{}: {enc}", strings.document_sidebar_encoding),
        ));
    }
    if let Some(eol) = status.line_ending_label {
        entries.push(entry(
            "info:eol",
            format!("{}: {eol}", strings.document_sidebar_line_endings),
        ));
    }
    entries.push(entry(
        "info:lines",
        format!("{}: {}", strings.document_sidebar_lines, view.line_count()),
    ));
    entries.push(entry(
        "info:size",
        format!(
            "{}: {}",
            strings.document_sidebar_size,
            format_byte_size(view.document().len())
        ),
    ));
    if let Some(path) = view.file_path() {
        entries.push(entry("info:path", path.display().to_string()));
    }
    OutlineContribution {
        entries,
        active_entry_id: None,
    }
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{:.2} MiB", bytes as f64 / MIB)
    }
}
