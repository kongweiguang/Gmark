// @author kongweiguang

//! Serde DTOs mapping JSON/TOML export template files to the serde-free
//! `gmark_config::export_contract::ExportTemplatePack` domain types.

use gmark_config::export_contract::{
    EXPORT_TEMPLATE_SCHEMA_VERSION, ExportTemplatePack, ExportTemplatePaperSize,
    ExportTemplateTarget, HtmlTemplateConfig, ResolvedExportTemplate, TypstTemplateConfig,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExportTemplateTargetFile {
    Html,
    Typst,
    #[default]
    Both,
}

impl From<ExportTemplateTargetFile> for ExportTemplateTarget {
    fn from(value: ExportTemplateTargetFile) -> Self {
        match value {
            ExportTemplateTargetFile::Html => Self::Html,
            ExportTemplateTargetFile::Typst => Self::Typst,
            ExportTemplateTargetFile::Both => Self::Both,
        }
    }
}

impl From<ExportTemplateTarget> for ExportTemplateTargetFile {
    fn from(value: ExportTemplateTarget) -> Self {
        match value {
            ExportTemplateTarget::Html => Self::Html,
            ExportTemplateTarget::Typst => Self::Typst,
            ExportTemplateTarget::Both => Self::Both,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExportTemplatePaperSizeFile {
    A4,
    Letter,
    A5,
}

impl From<ExportTemplatePaperSizeFile> for ExportTemplatePaperSize {
    fn from(value: ExportTemplatePaperSizeFile) -> Self {
        match value {
            ExportTemplatePaperSizeFile::A4 => Self::A4,
            ExportTemplatePaperSizeFile::Letter => Self::Letter,
            ExportTemplatePaperSizeFile::A5 => Self::A5,
        }
    }
}

impl From<ExportTemplatePaperSize> for ExportTemplatePaperSizeFile {
    fn from(value: ExportTemplatePaperSize) -> Self {
        match value {
            ExportTemplatePaperSize::A4 => Self::A4,
            ExportTemplatePaperSize::Letter => Self::Letter,
            ExportTemplatePaperSize::A5 => Self::A5,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct HtmlTemplateConfigFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    page_max_width_px: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    margin_x_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    margin_y_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mono_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_font_size_px: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    header_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    footer_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    show_page_numbers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_css: Option<String>,
}

impl HtmlTemplateConfigFile {
    fn is_empty(&self) -> bool {
        self.page_max_width_px.is_none()
            && self.margin_x_mm.is_none()
            && self.margin_y_mm.is_none()
            && self.body_font_family.is_none()
            && self.mono_font_family.is_none()
            && self.body_font_size_px.is_none()
            && self.line_height.is_none()
            && self.header_text.is_none()
            && self.footer_text.is_none()
            && self.show_page_numbers.is_none()
            && self.custom_css.is_none()
    }

    fn into_domain(self) -> HtmlTemplateConfig {
        HtmlTemplateConfig {
            page_max_width_px: self.page_max_width_px,
            margin_x_mm: self.margin_x_mm,
            margin_y_mm: self.margin_y_mm,
            body_font_family: self.body_font_family,
            mono_font_family: self.mono_font_family,
            body_font_size_px: self.body_font_size_px,
            line_height: self.line_height,
            header_text: self.header_text,
            footer_text: self.footer_text,
            show_page_numbers: self.show_page_numbers,
            custom_css: self.custom_css,
        }
    }

    fn from_domain(cfg: &HtmlTemplateConfig) -> Self {
        Self {
            page_max_width_px: cfg.page_max_width_px,
            margin_x_mm: cfg.margin_x_mm,
            margin_y_mm: cfg.margin_y_mm,
            body_font_family: cfg.body_font_family.clone(),
            mono_font_family: cfg.mono_font_family.clone(),
            body_font_size_px: cfg.body_font_size_px,
            line_height: cfg.line_height,
            header_text: cfg.header_text.clone(),
            footer_text: cfg.footer_text.clone(),
            show_page_numbers: cfg.show_page_numbers,
            custom_css: cfg.custom_css.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct TypstTemplateConfigFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    paper_size: Option<ExportTemplatePaperSizeFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    margin_x_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    margin_y_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mono_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_font_size_pt: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_height_em: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    justify: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    heading_numbering: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    header_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    footer_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    show_page_numbers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accent_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    background_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_color: Option<String>,
}

impl TypstTemplateConfigFile {
    fn is_empty(&self) -> bool {
        self.paper_size.is_none()
            && self.margin_x_mm.is_none()
            && self.margin_y_mm.is_none()
            && self.body_font_family.is_none()
            && self.mono_font_family.is_none()
            && self.body_font_size_pt.is_none()
            && self.line_height_em.is_none()
            && self.justify.is_none()
            && self.heading_numbering.is_none()
            && self.header_text.is_none()
            && self.footer_text.is_none()
            && self.show_page_numbers.is_none()
            && self.accent_color.is_none()
            && self.background_color.is_none()
            && self.text_color.is_none()
    }

    fn into_domain(self) -> TypstTemplateConfig {
        TypstTemplateConfig {
            paper_size: self.paper_size.map(Into::into),
            margin_x_mm: self.margin_x_mm,
            margin_y_mm: self.margin_y_mm,
            body_font_family: self.body_font_family,
            mono_font_family: self.mono_font_family,
            body_font_size_pt: self.body_font_size_pt,
            line_height_em: self.line_height_em,
            justify: self.justify,
            heading_numbering: self.heading_numbering,
            header_text: self.header_text,
            footer_text: self.footer_text,
            show_page_numbers: self.show_page_numbers,
            accent_color: self.accent_color,
            background_color: self.background_color,
            text_color: self.text_color,
        }
    }

    fn from_domain(cfg: &TypstTemplateConfig) -> Self {
        Self {
            paper_size: cfg.paper_size.map(Into::into),
            margin_x_mm: cfg.margin_x_mm,
            margin_y_mm: cfg.margin_y_mm,
            body_font_family: cfg.body_font_family.clone(),
            mono_font_family: cfg.mono_font_family.clone(),
            body_font_size_pt: cfg.body_font_size_pt,
            line_height_em: cfg.line_height_em,
            justify: cfg.justify,
            heading_numbering: cfg.heading_numbering.clone(),
            header_text: cfg.header_text.clone(),
            footer_text: cfg.footer_text.clone(),
            show_page_numbers: cfg.show_page_numbers,
            accent_color: cfg.accent_color.clone(),
            background_color: cfg.background_color.clone(),
            text_color: cfg.text_color.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ExportTemplatePackFile {
    schema_version: u32,
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default)]
    target: ExportTemplateTargetFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    html: Option<HtmlTemplateConfigFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typst: Option<TypstTemplateConfigFile>,
}

impl ExportTemplatePackFile {
    pub(super) fn into_domain(self) -> ExportTemplatePack {
        ExportTemplatePack {
            schema_version: self.schema_version,
            id: self.id,
            name: self.name,
            author: self.author,
            description: self.description,
            target: self.target.into(),
            html: self.html.map(HtmlTemplateConfigFile::into_domain),
            typst: self.typst.map(TypstTemplateConfigFile::into_domain),
        }
    }

    pub(super) fn from_resolved(resolved: &ResolvedExportTemplate) -> Self {
        let html = HtmlTemplateConfigFile::from_domain(resolved.html());
        let typst = TypstTemplateConfigFile::from_domain(resolved.typst());
        Self {
            schema_version: EXPORT_TEMPLATE_SCHEMA_VERSION,
            id: resolved.id().to_owned(),
            name: resolved.name().to_owned(),
            author: resolved.author().map(str::to_owned),
            description: resolved.description().map(str::to_owned),
            target: resolved.target().into(),
            html: (!html.is_empty()).then_some(html),
            typst: (!typst.is_empty()).then_some(typst),
        }
    }
}
