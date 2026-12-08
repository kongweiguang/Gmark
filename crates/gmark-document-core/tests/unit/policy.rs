// @author kongweiguang

use super::*;

fn profile(format: DocumentFormat) -> DocumentProfile {
    DocumentProfile {
        len: DEFAULT_LOADING_LIMITS.max_resident_bytes,
        format,
        encoding: TextEncoding::Utf8 { bom: false },
        estimated_lines: u64::MAX,
        estimated_structural_units: u64::MAX,
    }
}

#[test]
fn only_byte_overflow_uses_paged_source() {
    let policy = LoadingPolicy::default();
    let exact = profile(DocumentFormat::Json);
    assert_eq!(
        policy.resolve(&exact).backend,
        DocumentBackendKind::Resident
    );

    let plan = policy.resolve(&DocumentProfile {
        len: exact.len + 1,
        ..exact
    });
    assert_eq!(plan.backend, DocumentBackendKind::Paged);
    assert_eq!(plan.initial_view, DocumentViewId::source());
    assert_eq!(plan.allowed_views, vec![ViewDescriptor::source()]);
}

#[test]
fn regular_formats_select_their_own_default_views() {
    for (format, expected) in [
        (DocumentFormat::Markdown, DocumentViewId::markdown_live()),
        (DocumentFormat::Json, DocumentViewId::json_graph()),
        (DocumentFormat::JsonLines, DocumentViewId::json_structure()),
        (
            DocumentFormat::Delimited { delimiter: b',' },
            DocumentViewId::delimited_table(),
        ),
        (DocumentFormat::PlainText, DocumentViewId::source()),
    ] {
        let plan = LoadingPolicy::default().resolve(&profile(format));
        assert_eq!(plan.backend, DocumentBackendKind::Resident);
        assert_eq!(plan.initial_view, expected);
    }
}

#[test]
fn safe_source_overrides_regular_profile_without_changing_limits() {
    let policy = LoadingPolicy {
        force_safe_source: true,
        ..LoadingPolicy::default()
    };
    let plan = OpenPolicyResolver.resolve(
        policy,
        &DocumentProfile {
            len: 1,
            ..profile(DocumentFormat::Markdown)
        },
    );
    assert_eq!(plan.backend, DocumentBackendKind::Paged);
    assert_eq!(plan.reason, OpenReason::ForcedSafeSource);
}

#[test]
fn typst_default_mode_maps_three_modes_and_rejects_live() {
    assert_eq!(
        OpenPolicyResolver.view_id_for_default_mode(&FormatId::TYPST, "source"),
        Some(DocumentViewId::source())
    );
    assert_eq!(
        OpenPolicyResolver.view_id_for_default_mode(&FormatId::TYPST, "preview"),
        Some(DocumentViewId::typst_preview())
    );
    assert_eq!(
        OpenPolicyResolver.view_id_for_default_mode(&FormatId::TYPST, "typst-preview"),
        Some(DocumentViewId::typst_preview())
    );
    assert_eq!(
        OpenPolicyResolver.view_id_for_default_mode(&FormatId::TYPST, "split"),
        Some(DocumentViewId::split())
    );
    assert_eq!(
        OpenPolicyResolver.view_id_for_default_mode(&FormatId::TYPST, "live"),
        Some(DocumentViewId::split())
    );
    assert_eq!(
        OpenPolicyResolver.view_id_for_default_mode(&FormatId::TYPST, "unexpected"),
        Some(DocumentViewId::split())
    );

    let registry = crate::FormatRegistry::builtin_default();
    let typst = registry.get(FormatId::TYPST).expect("builtin typst");
    let resident_plan = OpenPolicyResolver.resolve_for_format(
        LoadingPolicy::default(),
        &DocumentProfile {
            len: 64,
            ..profile(DocumentFormat::PlainText)
        },
        typst,
    );
    let preview_plan =
        OpenPolicyResolver.apply_default_mode(resident_plan, &FormatId::TYPST, "preview");
    assert_eq!(preview_plan.initial_view, DocumentViewId::typst_preview());

    let paged_plan = OpenPolicyResolver.resolve_for_format(
        LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        },
        &DocumentProfile {
            len: 64,
            ..profile(DocumentFormat::PlainText)
        },
        typst,
    );
    let kept_paged = OpenPolicyResolver.apply_default_mode(paged_plan, &FormatId::TYPST, "preview");
    assert_eq!(kept_paged.initial_view, DocumentViewId::source());
}
