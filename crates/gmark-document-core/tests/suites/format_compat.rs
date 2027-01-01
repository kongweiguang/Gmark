// @author kongweiguang

use std::fmt;

use gmark_document_core::{
    DEFAULT_LOADING_LIMITS, DocumentBackendKind, DocumentCapabilities, DocumentFormat,
    DocumentProfile, DocumentViewId, FormatId, FormatRegistry, LoadingPolicy, OpenPolicyResolver,
    OpenReason, TextEncoding, ViewDescriptor,
};
use serde::{Deserialize, Serialize};

fn profile_with(format: DocumentFormat, len: u64) -> DocumentProfile {
    DocumentProfile {
        len,
        format,
        encoding: TextEncoding::Utf8 { bom: false },
        estimated_lines: 100,
        estimated_structural_units: 10,
    }
}

#[test]
fn legacy_document_format_bridge_and_open_policy_resolution_stay_compatible() {
    let registry = FormatRegistry::builtin_default();
    let pairs = [
        (DocumentFormat::PlainText, FormatId::PLAIN_TEXT),
        (DocumentFormat::Markdown, FormatId::MARKDOWN),
        (DocumentFormat::Json, FormatId::JSON),
        (DocumentFormat::JsonLines, FormatId::JSON_LINES),
        (DocumentFormat::Delimited { delimiter: b',' }, FormatId::CSV),
        (
            DocumentFormat::Delimited { delimiter: b'\t' },
            FormatId::TSV,
        ),
    ];

    for (legacy, expected_id) in pairs {
        assert_eq!(legacy.format_id(), expected_id);
        assert_eq!(FormatId::from(&legacy), expected_id);
        assert_eq!(
            expected_id.to_legacy_document_format(),
            Some(legacy.clone())
        );

        let descriptor = registry
            .get(expected_id)
            .expect("builtin legacy descriptor");
        assert_eq!(descriptor.legacy_document_format, Some(legacy.clone()));

        for (policy, len) in [
            (LoadingPolicy::default(), 512),
            (
                LoadingPolicy::default(),
                DEFAULT_LOADING_LIMITS.max_resident_bytes + 1,
            ),
            (
                LoadingPolicy {
                    max_resident_bytes: Some(4096),
                    force_safe_source: true,
                },
                64,
            ),
        ] {
            let profile = profile_with(legacy.clone(), len);
            let legacy_plan = OpenPolicyResolver.resolve(policy, &profile);
            let open_plan = OpenPolicyResolver.resolve_for_format(policy, &profile, descriptor);
            assert_eq!(open_plan, legacy_plan);
        }
    }

    // Custom delimiters other than tab are uniformly bridged to CSV, avoiding dropped compatibility paths.
    assert_eq!(
        DocumentFormat::Delimited { delimiter: b';' }.format_id(),
        FormatId::CSV
    );

    assert_eq!(FormatId::SVG.to_legacy_document_format(), None);
    assert_eq!(FormatId::TYPST.to_legacy_document_format(), None);
    assert_eq!(FormatId::IMAGE.to_legacy_document_format(), None);
    assert_eq!(FormatId::PDF.to_legacy_document_format(), None);
    assert_eq!(FormatId::OPEN_FAILURE.to_legacy_document_format(), None);
    assert_eq!(
        FormatId::new("future_custom").to_legacy_document_format(),
        None
    );

    // Verify the newly added view identifiers and the media/SVG/PDF policy branches.
    assert_eq!(DocumentViewId::image_preview().as_str(), "image-preview");
    assert_eq!(DocumentViewId::pdf_preview().as_str(), "pdf-preview");
    assert_eq!(DocumentViewId::svg_preview().as_str(), "svg-preview");
    assert_eq!(DocumentViewId::typst_preview().as_str(), "typst-preview");
    assert_eq!(DocumentViewId::open_failure().as_str(), "open-failure");
    assert!(!ViewDescriptor::svg_preview().supports(&DocumentFormat::PlainText));
    assert!(!ViewDescriptor::typst_preview().supports(&DocumentFormat::PlainText));
    assert!(ViewDescriptor::typst_preview().read_only);
    assert!(!ViewDescriptor::image_preview().supports(&DocumentFormat::PlainText));
    assert!(!ViewDescriptor::pdf_preview().supports(&DocumentFormat::PlainText));
    assert!(ViewDescriptor::pdf_preview().read_only);
    assert!(ViewDescriptor::open_failure().read_only);

    let image = registry.get(FormatId::IMAGE).expect("builtin image");
    let oversized_profile = profile_with(
        DocumentFormat::PlainText,
        DEFAULT_LOADING_LIMITS.max_resident_bytes + 1024,
    );
    let image_plan =
        OpenPolicyResolver.resolve_for_format(LoadingPolicy::default(), &oversized_profile, image);
    assert_eq!(image_plan.backend, DocumentBackendKind::Resident);
    assert_eq!(image_plan.initial_view, DocumentViewId::image_preview());
    assert_eq!(
        image_plan.allowed_views,
        vec![ViewDescriptor::image_preview()]
    );

    let pdf = registry.get(FormatId::PDF).expect("builtin pdf");
    let pdf_plan =
        OpenPolicyResolver.resolve_for_format(LoadingPolicy::default(), &oversized_profile, pdf);
    assert_eq!(pdf_plan.backend, DocumentBackendKind::Resident);
    assert_eq!(pdf_plan.initial_view, DocumentViewId::pdf_preview());
    assert_eq!(pdf_plan.allowed_views, vec![ViewDescriptor::pdf_preview()]);

    let svg = registry.get(FormatId::SVG).expect("builtin svg");
    let small_svg_plan = OpenPolicyResolver.resolve_for_format(
        LoadingPolicy::default(),
        &profile_with(DocumentFormat::PlainText, 256),
        svg,
    );
    assert_eq!(small_svg_plan.backend, DocumentBackendKind::Resident);
    assert_eq!(small_svg_plan.initial_view, DocumentViewId::svg_preview());

    let large_svg_plan =
        OpenPolicyResolver.resolve_for_format(LoadingPolicy::default(), &oversized_profile, svg);
    assert_eq!(large_svg_plan.backend, DocumentBackendKind::Paged);
    assert_eq!(large_svg_plan.initial_view, DocumentViewId::source());
    assert_eq!(large_svg_plan.reason, OpenReason::ByteLimitExceeded);

    let typst = registry.get(FormatId::TYPST).expect("builtin typst");
    let small_typst_plan = OpenPolicyResolver.resolve_for_format(
        LoadingPolicy::default(),
        &profile_with(DocumentFormat::PlainText, 256),
        typst,
    );
    assert_eq!(small_typst_plan.backend, DocumentBackendKind::Resident);
    assert_eq!(small_typst_plan.initial_view, DocumentViewId::split());

    let large_typst_plan =
        OpenPolicyResolver.resolve_for_format(LoadingPolicy::default(), &oversized_profile, typst);
    assert_eq!(large_typst_plan.backend, DocumentBackendKind::Paged);
    assert_eq!(large_typst_plan.initial_view, DocumentViewId::source());
    assert_eq!(large_typst_plan.reason, OpenReason::ByteLimitExceeded);
}

#[test]
fn format_id_serializes_transparently_as_string_and_capabilities_presets_match() {
    #[derive(Debug)]
    struct CaptureError(String);
    impl fmt::Display for CaptureError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl std::error::Error for CaptureError {}
    impl serde::ser::Error for CaptureError {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    struct StringCaptureSerializer;
    impl serde::Serializer for StringCaptureSerializer {
        type Ok = String;
        type Error = CaptureError;
        type SerializeSeq = serde::ser::Impossible<String, CaptureError>;
        type SerializeTuple = serde::ser::Impossible<String, CaptureError>;
        type SerializeTupleStruct = serde::ser::Impossible<String, CaptureError>;
        type SerializeTupleVariant = serde::ser::Impossible<String, CaptureError>;
        type SerializeMap = serde::ser::Impossible<String, CaptureError>;
        type SerializeStruct = serde::ser::Impossible<String, CaptureError>;
        type SerializeStructVariant = serde::ser::Impossible<String, CaptureError>;

        fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
            Ok(v.to_owned())
        }
        fn serialize_bool(self, _: bool) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected bool".into()))
        }
        fn serialize_i8(self, _: i8) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected i8".into()))
        }
        fn serialize_i16(self, _: i16) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected i16".into()))
        }
        fn serialize_i32(self, _: i32) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected i32".into()))
        }
        fn serialize_i64(self, _: i64) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected i64".into()))
        }
        fn serialize_u8(self, _: u8) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected u8".into()))
        }
        fn serialize_u16(self, _: u16) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected u16".into()))
        }
        fn serialize_u32(self, _: u32) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected u32".into()))
        }
        fn serialize_u64(self, _: u64) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected u64".into()))
        }
        fn serialize_f32(self, _: f32) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected f32".into()))
        }
        fn serialize_f64(self, _: f64) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected f64".into()))
        }
        fn serialize_char(self, _: char) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected char".into()))
        }
        fn serialize_bytes(self, _: &[u8]) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected bytes".into()))
        }
        fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected none".into()))
        }
        fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected some".into()))
        }
        fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected unit".into()))
        }
        fn serialize_unit_struct(self, _: &'static str) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected unit_struct".into()))
        }
        fn serialize_unit_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
        ) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected unit_variant".into()))
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: &T,
        ) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError(
                "expected transparent string, got newtype".into(),
            ))
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: &T,
        ) -> Result<Self::Ok, Self::Error> {
            Err(CaptureError("unexpected newtype_variant".into()))
        }
        fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
            Err(CaptureError("unexpected seq".into()))
        }
        fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
            Err(CaptureError("unexpected tuple".into()))
        }
        fn serialize_tuple_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleStruct, Self::Error> {
            Err(CaptureError("unexpected tuple_struct".into()))
        }
        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleVariant, Self::Error> {
            Err(CaptureError("unexpected tuple_variant".into()))
        }
        fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
            Err(CaptureError("unexpected map".into()))
        }
        fn serialize_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeStruct, Self::Error> {
            Err(CaptureError("unexpected struct".into()))
        }
        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeStructVariant, Self::Error> {
            Err(CaptureError("unexpected struct_variant".into()))
        }
    }

    let serialized = FormatId::MARKDOWN
        .serialize(StringCaptureSerializer)
        .expect("serialize FormatId transparently as str");
    assert_eq!(serialized, "markdown");
    assert_eq!(FormatId::MARKDOWN.to_string(), "markdown");
    assert_eq!(FormatId::MARKDOWN.as_ref(), "markdown");

    let deserialized = FormatId::deserialize(serde::de::value::BorrowedStrDeserializer::<
        serde::de::value::Error,
    >::new("markdown"))
    .expect("deserialize borrowed static FormatId");
    assert_eq!(deserialized, FormatId::MARKDOWN);

    let media = DocumentCapabilities::read_only_media();
    assert!(
        media.read_only_forced
            && !media.editable
            && !media.saveable
            && !media.exportable
            && !media.exportable_selection
            && !media.has_document_sidebar
            && !media.selectable_text
            && !media.supports_view_modes
    );

    let pdf = DocumentCapabilities::read_only_pdf();
    assert!(
        pdf.read_only_forced
            && !pdf.editable
            && !pdf.saveable
            && pdf.searchable
            && !pdf.replaceable
            && !pdf.go_to_line
            && pdf.outline
            && !pdf.exportable
            && pdf.exportable_selection
            && pdf.has_document_sidebar
            && pdf.selectable_text
            && pdf.can_split_same_document
            && !pdf.supports_view_modes
            && !pdf.supports_spellcheck
            && !pdf.supports_formatting
            && !pdf.supports_folding
    );

    let text = DocumentCapabilities::source_text();
    assert!(
        text.editable
            && text.saveable
            && text.searchable
            && text.go_to_line
            && !text.exportable
            && text.exportable_selection
            && text.has_document_sidebar
            && text.selectable_text
    );
    assert!(!text.supports_view_modes && !text.read_only_forced);

    let structured = DocumentCapabilities::structured();
    assert!(
        structured.editable
            && structured.supports_view_modes
            && !structured.outline
            && !structured.exportable
            && structured.exportable_selection
            && structured.has_document_sidebar
            && structured.selectable_text
    );

    let md = DocumentCapabilities::markdown();
    assert!(
        md.editable
            && md.outline
            && md.exportable
            && md.can_export_html()
            && md.can_export_pdf()
            && md.can_export_image()
            && md.can_export_typst()
            && !md.can_export_svg()
            && md.exportable_selection
            && md.has_document_sidebar
            && md.selectable_text
            && md.supports_spellcheck
            && !md.supports_formatting
            && md.supports_folding
            && !md.read_only_forced
    );

    let typst = DocumentCapabilities::typst_document();
    assert!(
        typst.editable
            && typst.saveable
            && typst.searchable
            && typst.replaceable
            && typst.go_to_line
            && typst.outline
            && typst.exportable
            && !typst.can_export_html()
            && typst.can_export_pdf()
            && typst.can_export_image()
            && !typst.can_export_typst()
            && typst.can_export_svg()
            && typst.exportable_selection
            && typst.has_document_sidebar
            && typst.selectable_text
            && typst.can_split_same_document
            && typst.supports_view_modes
            && !typst.read_only_forced
    );

    let paged_typst = DocumentCapabilities {
        exportable: false,
        ..typst
    };
    assert!(
        !paged_typst.can_export_pdf()
            && !paged_typst.can_export_image()
            && !paged_typst.can_export_svg()
    );
}
