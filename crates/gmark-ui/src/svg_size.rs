// @author kongweiguang

//! Quote-aware, boundary-safe SVG root intrinsic size parsing shared across UI overlays and views.

/// Parses the logical intrinsic `(width, height)` in CSS pixels from an SVG document's root
/// `<svg ...>` tag (`viewBox` preferred, falling back to non-percentage `width`/`height`).
#[must_use]
pub fn parse_svg_intrinsic_size(svg: &str) -> Option<(f32, f32)> {
    let root = svg_root_tag(svg)?;
    if let Some(view_box) = extract_svg_attr(root, "viewBox") {
        let nums: Vec<f32> = view_box
            .split(|ch: char| ch.is_ascii_whitespace() || ch == ',')
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<f32>().ok())
            .collect();
        if nums.len() == 4
            && nums[2].is_finite()
            && nums[3].is_finite()
            && nums[2] > 0.0
            && nums[3] > 0.0
        {
            return Some((nums[2], nums[3]));
        }
    }
    let width = extract_svg_attr(root, "width").and_then(parse_svg_length_px)?;
    let height = extract_svg_attr(root, "height").and_then(parse_svg_length_px)?;
    Some((width, height))
}

/// Extracts the `<svg ...>` opening tag slice without truncating on `>` inside quoted attribute values.
fn svg_root_tag(svg: &str) -> Option<&str> {
    let bytes = svg.as_bytes();
    let mut cursor = 0usize;
    while let Some(rel) = svg[cursor..].find("<svg") {
        let start = cursor + rel;
        let after = bytes.get(start + 4).copied();
        if !matches!(after, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            cursor = start + 4;
            continue;
        }
        let mut quote: Option<u8> = None;
        let mut idx = start + 4;
        while idx < bytes.len() {
            let b = bytes[idx];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => return Some(&svg[start..=idx]),
                None => {}
            }
            idx += 1;
        }
        return None;
    }
    None
}

/// Finds an attribute on `<svg ...>` enforcing full attribute-name boundaries (so `width` never
/// matches `stroke-width`), supporting both single/double quotes and optional whitespace around `=`.
fn extract_svg_attr<'a>(root: &'a str, target_name: &str) -> Option<&'a str> {
    let bytes = root.as_bytes();
    let mut idx = 4usize; // skip `<svg`
    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() || bytes[idx] == b'>' || bytes[idx] == b'/' {
            break;
        }
        let name_start = idx;
        while idx < bytes.len()
            && !bytes[idx].is_ascii_whitespace()
            && !matches!(bytes[idx], b'=' | b'>' | b'/')
        {
            idx += 1;
        }
        let attr_name = &root[name_start..idx];
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() || bytes[idx] != b'=' {
            continue;
        }
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let value = if bytes[idx] == b'"' || bytes[idx] == b'\'' {
            let quote = bytes[idx];
            idx += 1;
            let val_start = idx;
            while idx < bytes.len() && bytes[idx] != quote {
                idx += 1;
            }
            if idx >= bytes.len() {
                break;
            }
            let slice = &root[val_start..idx];
            idx += 1;
            slice
        } else {
            let val_start = idx;
            while idx < bytes.len()
                && !bytes[idx].is_ascii_whitespace()
                && !matches!(bytes[idx], b'>' | b'/')
            {
                idx += 1;
            }
            &root[val_start..idx]
        };
        if attr_name.eq_ignore_ascii_case(target_name) {
            return Some(value);
        }
    }
    None
}

/// Parses an absolute CSS/SVG length into CSS pixels, rejecting relative units such as `%`.
fn parse_svg_length_px(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let end = trimmed
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+' | 'e' | 'E'))
        .map(|(i, ch)| i + ch.len_utf8())
        .last()?;
    let value = trimmed[..end].parse::<f32>().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let unit = trimmed[end..].trim();
    let px = match unit.to_ascii_lowercase().as_str() {
        "" | "px" => value,
        "pt" => value * (96.0 / 72.0),
        "pc" => value * 16.0,
        "in" => value * 96.0,
        "cm" => value * (96.0 / 2.54),
        "mm" => value * (96.0 / 25.4),
        // Reject percentage (`%`) and font-relative (`em`/`rem`) lengths that do not define
        // intrinsic pixel dimensions.
        _ => return None,
    };
    (px.is_finite() && px > 0.0).then_some(px)
}

#[cfg(test)]
#[path = "../tests/unit/svg_size.rs"]
mod tests;
