// @author kongweiguang

//! Mermaid SVG size analysis tool, as well as a utility for making the background transparent when embedded in other graphics.

use super::*;

/// Transparency is located at the root level, under `<svg>`. It still hasn't reached any graphical
/// nodes yet (`<g`/`<path`/`<circle`/`<polygon`/`<text`). It covers the entire background of the
/// canvas `<rect x="0" y="0" ...>`.
///
/// Allow `<style>` and `<defs>` to appear before the background rectangle. Fix the issue where
/// `<defs>` came before, causing the background to not be transparent. This only affects the
/// display cache used for internal editing purposes. The base SVG with the theme background will
/// remain intact when exported separately.
pub(super) fn make_mermaid_display_background_transparent(svg: &str) -> anyhow::Result<String> {
    let (_, root_end) = svg_root_tag_range(svg)?;
    let tail = &svg[root_end..];
    let mut scan = 0;

    while let Some(rel) = tail[scan..].find('<') {
        let tag_start = scan + rel;
        let rest = &tail[tag_start..];
        if rest.starts_with("<style") {
            if let Some(close) = rest.find("</style>") {
                scan = tag_start + close + "</style>".len();
                continue;
            }
            return Ok(svg.to_string());
        }
        if rest.starts_with("<defs") {
            if let Some(close) = rest.find("</defs>") {
                scan = tag_start + close + "</defs>".len();
                continue;
            }
            return Ok(svg.to_string());
        }
        if rest.starts_with("<!--") {
            if let Some(close) = rest.find("-->") {
                scan = tag_start + close + "-->".len();
                continue;
            }
            return Ok(svg.to_string());
        }
        if rest.starts_with("<rect") {
            let Some(rect_len) = rest.find('>').map(|index| index + 1) else {
                return Ok(svg.to_string());
            };
            let rect = &rest[..rect_len];
            // Only the background rectangle at the origin (0, 0) is made transparent. This prevents accidental damage to the first business node's rectangle.
            let is_origin_x = svg_tag_attr_equals_zero(rect, "x");
            let is_origin_y = svg_tag_attr_equals_zero(rect, "y");
            if !(is_origin_x && is_origin_y) {
                return Ok(svg.to_string());
            }
            let Some(fill_rel) = rect.find("fill=\"").map(|index| index + "fill=\"".len()) else {
                return Ok(svg.to_string());
            };
            let Some(fill_len) = rect[fill_rel..].find('"') else {
                return Ok(svg.to_string());
            };
            let fill_start = root_end + tag_start + fill_rel;
            let fill_end = fill_start + fill_len;
            return Ok(format!("{}none{}", &svg[..fill_start], &svg[fill_end..]));
        }
        // Encountered actual graphical elements that are not metadata or background rectangles. Detection will be stopped here.
        return Ok(svg.to_string());
    }

    Ok(svg.to_string())
}

fn svg_tag_attr_equals_zero(tag: &str, name: &str) -> bool {
    let needle = format!(" {name}=\"");
    let Some(start) = tag.find(&needle).map(|index| index + needle.len()) else {
        // When x/y is not explicitly specified, the SVG specification defaults to 0.
        return true;
    };
    let Some(len) = tag[start..].find('"') else {
        return false;
    };
    let raw = tag[start..start + len].trim();
    raw.parse::<f32>()
        .is_ok_and(|value| value.is_finite() && value.abs() <= 0.01)
}

pub(super) fn mermaid_svg_intrinsic_size(svg: &str) -> anyhow::Result<MermaidSvgSize> {
    let (start, end) = svg_root_tag_range(svg)?;
    svg_root_size(&svg[start..end])
}

pub(super) fn mermaid_svg_display_size(svg: &str) -> anyhow::Result<MermaidSvgSize> {
    let (start, end) = svg_root_tag_range(svg)?;
    let root_tag = &svg[start..end];
    let width = svg_root_attr(root_tag, "width")
        .and_then(|value| parse_svg_length(&value))
        .ok_or_else(|| anyhow!("Mermaid display SVG root did not expose a usable width"))?;
    let height = svg_root_attr(root_tag, "height")
        .and_then(|value| parse_svg_length(&value))
        .ok_or_else(|| anyhow!("Mermaid display SVG root did not expose a usable height"))?;
    Ok(MermaidSvgSize { width, height })
}

pub(super) fn svg_root_tag_range(svg: &str) -> anyhow::Result<(usize, usize)> {
    let start = svg
        .find("<svg")
        .ok_or_else(|| anyhow!("Mermaid renderer output did not contain an SVG root"))?;
    let bytes = svg.as_bytes();
    let mut quote = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active_quote) = quote {
            if byte == active_quote {
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'>' {
            return Ok((start, index + 1));
        }
        index += 1;
    }
    Err(anyhow!(
        "Mermaid renderer output had an unterminated SVG root tag"
    ))
}

pub(super) fn svg_root_size(root_tag: &str) -> anyhow::Result<MermaidSvgSize> {
    if let Some(view_box) = svg_root_attr(root_tag, "viewBox")
        && let Some(size) = parse_view_box_size(&view_box)
    {
        return Ok(size);
    }

    let width = svg_root_attr(root_tag, "width")
        .and_then(|value| parse_svg_length(&value))
        .ok_or_else(|| anyhow!("Mermaid SVG root did not expose a usable width"))?;
    let height = svg_root_attr(root_tag, "height")
        .and_then(|value| parse_svg_length(&value))
        .ok_or_else(|| anyhow!("Mermaid SVG root did not expose a usable height"))?;
    Ok(MermaidSvgSize { width, height })
}

fn parse_view_box_size(view_box: &str) -> Option<MermaidSvgSize> {
    let values = view_box
        .split(|ch: char| ch.is_ascii_whitespace() || ch == ',')
        .filter(|part| !part.is_empty())
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (values.len() == 4 && values[2].is_finite() && values[3].is_finite()).then_some(
        MermaidSvgSize {
            width: values[2].max(1.0),
            height: values[3].max(1.0),
        },
    )
}

fn parse_svg_length(value: &str) -> Option<f32> {
    let value = value.trim();
    let end = value
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+' | 'e' | 'E'))
        .map(|(index, ch)| index + ch.len_utf8())
        .last()?;
    let parsed = value[..end].parse::<f32>().ok()?;
    (parsed.is_finite() && parsed > 0.0).then_some(parsed)
}

fn svg_root_attr(root_tag: &str, attr_name: &str) -> Option<String> {
    svg_root_attrs(root_tag)
        .into_iter()
        .find(|attr| attr.name.eq_ignore_ascii_case(attr_name))
        .and_then(|attr| attr.value)
}

pub(super) fn rewrite_svg_root_tag(root_tag: &str, size: MermaidSvgSize) -> anyhow::Result<String> {
    let attrs = svg_root_attrs(root_tag)
        .into_iter()
        .filter(|attr| {
            !["width", "height", "style"]
                .iter()
                .any(|name| attr.name.eq_ignore_ascii_case(name))
        })
        .map(|attr| attr.raw)
        .collect::<Vec<_>>();

    let mut rewritten = String::from("<svg");
    for attr in attrs {
        rewritten.push(' ');
        rewritten.push_str(attr.trim());
    }
    rewritten.push_str(&format!(
        " width=\"{:.3}\" height=\"{:.3}\">",
        size.width, size.height
    ));
    Ok(rewritten)
}

#[derive(Debug)]
struct SvgRootAttr {
    name: String,
    value: Option<String>,
    raw: String,
}

fn svg_root_attrs(root_tag: &str) -> Vec<SvgRootAttr> {
    let Some(mut index) = root_tag.find("<svg").map(|index| index + "<svg".len()) else {
        return Vec::new();
    };
    let end = root_tag.rfind('>').unwrap_or(root_tag.len());
    let bytes = root_tag.as_bytes();
    let mut attrs = Vec::new();

    while index < end {
        while index < end && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= end || bytes[index] == b'/' {
            break;
        }

        let attr_start = index;
        while index < end
            && !bytes[index].is_ascii_whitespace()
            && bytes[index] != b'='
            && bytes[index] != b'/'
        {
            index += 1;
        }
        let name = root_tag[attr_start..index].to_string();
        if name.is_empty() {
            break;
        }

        while index < end && bytes[index].is_ascii_whitespace() {
            index += 1;
        }

        let mut value = None;
        if index < end && bytes[index] == b'=' {
            index += 1;
            while index < end && bytes[index].is_ascii_whitespace() {
                index += 1;
            }

            if index < end && (bytes[index] == b'"' || bytes[index] == b'\'') {
                let quote = bytes[index];
                index += 1;
                let value_start = index;
                while index < end && bytes[index] != quote {
                    index += 1;
                }
                value = Some(root_tag[value_start..index].to_string());
                if index < end {
                    index += 1;
                }
            } else {
                let value_start = index;
                while index < end && !bytes[index].is_ascii_whitespace() && bytes[index] != b'/' {
                    index += 1;
                }
                value = Some(root_tag[value_start..index].to_string());
            }
        }

        let raw = root_tag[attr_start..index].trim().to_string();
        attrs.push(SvgRootAttr { name, value, raw });
    }

    attrs
}
