// @author kongweiguang

//! Automated SVG icon geometry boundary audit test: Iterates through `assets/icon/**/*.svg`, parses
//! all vector elements (`path`/`rect`/`circle`/`ellipse`/`line`/`polyline`/`polygon`), and
//! calculates the stroke width. Verifies that all elements strictly fall within `viewBox`, and that
//! the safe margins on all four sides are >= `0.8` (relative to a 24×24 coordinate system).

use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};

const MIN_SAFE_MARGIN: f64 = 0.8;

#[derive(Clone, Copy, Debug)]
struct BBox {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl BBox {
    fn empty() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        }
    }
    fn is_empty(&self) -> bool {
        !self.min_x.is_finite()
    }
    fn include_point(&mut self, x: f64, y: f64) {
        self.min_x = self.min_x.min(x);
        self.min_y = self.min_y.min(y);
        self.max_x = self.max_x.max(x);
        self.max_y = self.max_y.max(y);
    }
    fn include_box(&mut self, other: Self) {
        if !other.is_empty() {
            self.include_point(other.min_x, other.min_y);
            self.include_point(other.max_x, other.max_y);
        }
    }
    fn expand(mut self, pad: f64) -> Self {
        if !self.is_empty() && pad > 0.0 {
            self.min_x -= pad;
            self.min_y -= pad;
            self.max_x += pad;
            self.max_y += pad;
        }
        self
    }
}

struct ArcSpec {
    start: (f64, f64),
    end: (f64, f64),
    rx: f64,
    ry: f64,
    x_axis_rot_deg: f64,
    large_arc: bool,
    sweep: bool,
}

fn collect_svg_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_svg_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("svg") {
            out.push(path);
        }
    }
}

fn parse_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let needle = name.as_bytes();
    let mut pos = 0;
    while pos + needle.len() + 1 < bytes.len() {
        let Some(found) = tag[pos..].find(name) else {
            break;
        };
        let start = pos + found;
        let before_ok =
            start == 0 || matches!(bytes[start - 1], b' ' | b'\t' | b'\n' | b'\r' | b'<');
        let after = start + needle.len();
        if before_ok && after < bytes.len() && bytes[after] == b'=' {
            let rest = tag[after + 1..].trim_start();
            let quote = rest.as_bytes().first().copied()?;
            if quote == b'"' || quote == b'\'' {
                let inner = &rest[1..];
                return Some(&inner[..inner.find(quote as char)?]);
            }
        }
        pos = start + needle.len();
    }
    None
}

fn parse_f64_attr(tag: &str, name: &str) -> Option<f64> {
    parse_attr(tag, name)?.trim().parse::<f64>().ok()
}

fn parse_number_list(s: &str) -> Vec<f64> {
    let mut sc = PathScanner::new(s);
    let mut out = Vec::new();
    while let Some(n) = sc.next_number() {
        out.push(n);
    }
    out
}

struct PathScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathScanner<'a> {
    fn new(d: &'a str) -> Self {
        Self {
            bytes: d.as_bytes(),
            pos: 0,
        }
    }
    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r' | b',')
        {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_sep();
        self.bytes.get(self.pos).copied()
    }
    fn next_command(&mut self) -> Option<char> {
        let ch = self.peek()?;
        ch.is_ascii_alphabetic().then(|| {
            self.pos += 1;
            ch as char
        })
    }
    fn next_flag(&mut self) -> Option<bool> {
        let ch = self.peek()?;
        matches!(ch, b'0' | b'1').then(|| {
            self.pos += 1;
            ch == b'1'
        })
    }
    fn next_number(&mut self) -> Option<f64> {
        self.skip_sep();
        let start = self.pos;
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut seen_digit = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            seen_digit = true;
            self.pos += 1;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                seen_digit = true;
                self.pos += 1;
            }
        }
        if !seen_digit {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_start = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let digits_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == digits_start {
                self.pos = exp_start;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse::<f64>()
            .ok()
    }
}

fn sample_cubic(bbox: &mut BBox, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) {
    for i in 0..=32 {
        let t = f64::from(i) / 32.0;
        let u = 1.0 - t;
        let x = u.powi(3) * p0.0
            + 3.0 * u.powi(2) * t * p1.0
            + 3.0 * u * t.powi(2) * p2.0
            + t.powi(3) * p3.0;
        let y = u.powi(3) * p0.1
            + 3.0 * u.powi(2) * t * p1.1
            + 3.0 * u * t.powi(2) * p2.1
            + t.powi(3) * p3.1;
        bbox.include_point(x, y);
    }
}

fn sample_quad(bbox: &mut BBox, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64)) {
    for i in 0..=24 {
        let t = f64::from(i) / 24.0;
        let u = 1.0 - t;
        bbox.include_point(
            u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
            u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
        );
    }
}

/// Sample arc segments with precision according to the boundary parameters defined in W3C SVG 1.1 F.6.5/F.6.6 for elliptical arcs.
fn sample_arc(bbox: &mut BBox, arc: ArcSpec) {
    let ((x1, y1), (x2, y2)) = (arc.start, arc.end);
    bbox.include_point(x1, y1);
    bbox.include_point(x2, y2);
    let (mut rx, mut ry) = (arc.rx.abs(), arc.ry.abs());
    if rx < 1e-9 || ry < 1e-9 || ((x1 - x2).abs() < 1e-9 && (y1 - y2).abs() < 1e-9) {
        return;
    }

    let (sin_phi, cos_phi) = arc.x_axis_rot_deg.to_radians().sin_cos();
    let (dx2, dy2) = ((x1 - x2) / 2.0, (y1 - y2) / 2.0);
    let (x1p, y1p) = (
        cos_phi * dx2 + sin_phi * dy2,
        -sin_phi * dx2 + cos_phi * dy2,
    );
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }

    let (rx2, ry2, x1p2, y1p2) = (rx * rx, ry * ry, x1p * x1p, y1p * y1p);
    let denom = rx2 * y1p2 + ry2 * x1p2;
    let coef = if denom.abs() < 1e-12 {
        0.0
    } else {
        ((rx2 * ry2 - denom).max(0.0) / denom).sqrt()
            * if arc.large_arc == arc.sweep {
                -1.0
            } else {
                1.0
            }
    };
    let (cxp, cyp) = (coef * (rx * y1p / ry), coef * (-ry * x1p / rx));
    let (cx, cy) = (
        cos_phi * cxp - sin_phi * cyp + (x1 + x2) / 2.0,
        sin_phi * cxp + cos_phi * cyp + (y1 + y2) / 2.0,
    );

    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
        let cos_a = if len < 1e-12 {
            1.0
        } else {
            ((ux * vx + uy * vy) / len).clamp(-1.0, 1.0)
        };
        (if ux * vy - uy * vx < 0.0 { -1.0 } else { 1.0 }) * cos_a.acos()
    };
    let (ux, uy, vx, vy) = (
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !arc.sweep && dtheta > 0.0 {
        dtheta -= 2.0 * PI;
    } else if arc.sweep && dtheta < 0.0 {
        dtheta += 2.0 * PI;
    }

    for i in 0..=64 {
        let (st, ct) = (theta1 + dtheta * (f64::from(i) / 64.0)).sin_cos();
        bbox.include_point(
            cos_phi * (rx * ct) - sin_phi * (ry * st) + cx,
            sin_phi * (rx * ct) + cos_phi * (ry * st) + cy,
        );
    }
}

fn path_bbox(d: &str) -> BBox {
    let mut bbox = BBox::empty();
    let mut sc = PathScanner::new(d);
    let (mut cx, mut cy, mut sx, mut sy) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    let mut last_ctrl: Option<(f64, f64)> = None;
    let mut last_cmd = '\0';

    while let Some(next_ch) = sc.peek() {
        let cmd = if next_ch.is_ascii_alphabetic() {
            sc.next_command().unwrap_or('\0')
        } else {
            match last_cmd {
                'M' => 'L',
                'm' => 'l',
                other => other,
            }
        };
        if cmd == '\0' {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        match cmd.to_ascii_uppercase() {
            'M' => {
                let (Some(x), Some(y)) = (sc.next_number(), sc.next_number()) else {
                    break;
                };
                (cx, cy) = if rel { (cx + x, cy + y) } else { (x, y) };
                (sx, sy) = (cx, cy);
                bbox.include_point(cx, cy);
                last_ctrl = None;
            }
            'L' => {
                let (Some(x), Some(y)) = (sc.next_number(), sc.next_number()) else {
                    break;
                };
                (cx, cy) = if rel { (cx + x, cy + y) } else { (x, y) };
                bbox.include_point(cx, cy);
                last_ctrl = None;
            }
            'H' => {
                let Some(x) = sc.next_number() else { break };
                cx = if rel { cx + x } else { x };
                bbox.include_point(cx, cy);
                last_ctrl = None;
            }
            'V' => {
                let Some(y) = sc.next_number() else { break };
                cy = if rel { cy + y } else { y };
                bbox.include_point(cx, cy);
                last_ctrl = None;
            }
            'C' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let (p1, p2, p3) = if rel {
                    ((cx + x1, cy + y1), (cx + x2, cy + y2), (cx + x, cy + y))
                } else {
                    ((x1, y1), (x2, y2), (x, y))
                };
                sample_cubic(&mut bbox, (cx, cy), p1, p2, p3);
                last_ctrl = Some(p2);
                (cx, cy) = p3;
            }
            'S' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let p1 = if matches!(last_cmd, 'C' | 'c' | 'S' | 's') {
                    last_ctrl.map_or((cx, cy), |(lx, ly)| (2.0 * cx - lx, 2.0 * cy - ly))
                } else {
                    (cx, cy)
                };
                let (p2, p3) = if rel {
                    ((cx + x2, cy + y2), (cx + x, cy + y))
                } else {
                    ((x2, y2), (x, y))
                };
                sample_cubic(&mut bbox, (cx, cy), p1, p2, p3);
                last_ctrl = Some(p2);
                (cx, cy) = p3;
            }
            'Q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let (p1, p2) = if rel {
                    ((cx + x1, cy + y1), (cx + x, cy + y))
                } else {
                    ((x1, y1), (x, y))
                };
                sample_quad(&mut bbox, (cx, cy), p1, p2);
                last_ctrl = Some(p1);
                (cx, cy) = p2;
            }
            'T' => {
                let (Some(x), Some(y)) = (sc.next_number(), sc.next_number()) else {
                    break;
                };
                let p1 = if matches!(last_cmd, 'Q' | 'q' | 'T' | 't') {
                    last_ctrl.map_or((cx, cy), |(lx, ly)| (2.0 * cx - lx, 2.0 * cy - ly))
                } else {
                    (cx, cy)
                };
                let p2 = if rel { (cx + x, cy + y) } else { (x, y) };
                sample_quad(&mut bbox, (cx, cy), p1, p2);
                last_ctrl = Some(p1);
                (cx, cy) = p2;
            }
            'A' => {
                let (Some(rx), Some(ry), Some(rot), Some(la), Some(sw), Some(x), Some(y)) = (
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_number(),
                    sc.next_flag(),
                    sc.next_flag(),
                    sc.next_number(),
                    sc.next_number(),
                ) else {
                    break;
                };
                let end = if rel { (cx + x, cy + y) } else { (x, y) };
                sample_arc(
                    &mut bbox,
                    ArcSpec {
                        start: (cx, cy),
                        end,
                        rx,
                        ry,
                        x_axis_rot_deg: rot,
                        large_arc: la,
                        sweep: sw,
                    },
                );
                (cx, cy) = end;
                last_ctrl = None;
            }
            'Z' => {
                (cx, cy) = (sx, sy);
                last_ctrl = None;
            }
            _ => break,
        }
        last_cmd = cmd;
    }
    bbox
}

fn audit_svg_content(content: &str) -> Result<(BBox, [f64; 4]), String> {
    let mut view_box = [0.0, 0.0, 24.0, 24.0];
    let (mut root_stroke_width, mut root_has_stroke) = (0.0_f64, false);
    let mut total = BBox::empty();

    let mut rest = content;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else { break };
        let trimmed = rest[..close].trim();
        rest = &rest[close + 1..];
        if trimmed.starts_with('!') || trimmed.starts_with('/') || trimmed.starts_with('?') {
            continue;
        }
        let name = trimmed
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");

        if name == "svg" {
            if let Some(vb) = parse_attr(trimmed, "viewBox") {
                let nums = parse_number_list(vb);
                if nums.len() == 4 {
                    view_box = [nums[0], nums[1], nums[2], nums[3]];
                }
            }
            if let Some(stroke) = parse_attr(trimmed, "stroke") {
                root_has_stroke = stroke.trim() != "none";
            }
            root_stroke_width = parse_f64_attr(trimmed, "stroke-width")
                .unwrap_or(if root_has_stroke { 1.0 } else { 0.0 });
            continue;
        }

        let has_stroke =
            parse_attr(trimmed, "stroke").map_or(root_has_stroke, |s| s.trim() != "none");
        let half_stroke = if has_stroke {
            parse_f64_attr(trimmed, "stroke-width").unwrap_or(root_stroke_width) / 2.0
        } else {
            0.0
        };
        let mut shape = BBox::empty();
        match name {
            "path" => {
                if let Some(d) = parse_attr(trimmed, "d") {
                    shape = path_bbox(d);
                }
            }
            "rect" => {
                let (x, y) = (
                    parse_f64_attr(trimmed, "x").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "y").unwrap_or(0.0),
                );
                let (w, h) = (
                    parse_f64_attr(trimmed, "width").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "height").unwrap_or(0.0),
                );
                shape.include_point(x, y);
                shape.include_point(x + w, y + h);
            }
            "circle" => {
                let (cx, cy, r) = (
                    parse_f64_attr(trimmed, "cx").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "cy").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "r").unwrap_or(0.0),
                );
                shape.include_point(cx - r, cy - r);
                shape.include_point(cx + r, cy + r);
            }
            "ellipse" => {
                let (cx, cy) = (
                    parse_f64_attr(trimmed, "cx").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "cy").unwrap_or(0.0),
                );
                let (rx, ry) = (
                    parse_f64_attr(trimmed, "rx").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "ry").unwrap_or(0.0),
                );
                shape.include_point(cx - rx, cy - ry);
                shape.include_point(cx + rx, cy + ry);
            }
            "line" => {
                shape.include_point(
                    parse_f64_attr(trimmed, "x1").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "y1").unwrap_or(0.0),
                );
                shape.include_point(
                    parse_f64_attr(trimmed, "x2").unwrap_or(0.0),
                    parse_f64_attr(trimmed, "y2").unwrap_or(0.0),
                );
            }
            "polyline" | "polygon" => {
                if let Some(pts) = parse_attr(trimmed, "points") {
                    for &[x, y] in parse_number_list(pts).as_chunks::<2>().0 {
                        shape.include_point(x, y);
                    }
                }
            }
            _ => continue,
        }
        total.include_box(shape.expand(half_stroke));
    }

    if total.is_empty() {
        Err("no drawable SVG primitives found".to_owned())
    } else {
        Ok((total, view_box))
    }
}

#[test]
fn all_icon_svgs_stay_within_viewbox_with_safe_stroke_margin() {
    let icons_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map_or_else(
            || PathBuf::from("assets/icon"),
            |root| root.join("assets").join("icon"),
        );

    let mut files = Vec::new();
    collect_svg_files(&icons_root, &mut files);
    files.sort();
    assert!(
        !files.is_empty(),
        "expected SVG icons under {}",
        icons_root.display()
    );

    let mut violations = Vec::new();
    for path in &files {
        let rel = path.strip_prefix(&icons_root).unwrap_or(path);
        let Ok(content) = fs::read_to_string(path) else {
            violations.push(format!("{}: failed to read file", rel.display()));
            continue;
        };
        match audit_svg_content(&content) {
            Ok((bbox, [vx, vy, vw, vh])) => {
                let required = MIN_SAFE_MARGIN * (vw.min(vh) / 24.0).max(0.25);
                let (l, t, r, b) = (
                    bbox.min_x - vx,
                    bbox.min_y - vy,
                    (vx + vw) - bbox.max_x,
                    (vy + vh) - bbox.max_y,
                );
                if l < required || t < required || r < required || b < required {
                    violations.push(format!(
                        "{}: bbox=[{:.2},{:.2},{:.2},{:.2}] vb=[{vx},{vy},{vw},{vh}] margins=(L:{l:.2} T:{t:.2} R:{r:.2} B:{b:.2}) < {required:.2}",
                        rel.display(), bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y
                    ));
                }
            }
            Err(err) => violations.push(format!("{}: {err}", rel.display())),
        }
    }

    assert!(
        violations.is_empty(),
        "SVG bounds audit failed ({} violation(s) across {} icons):\n{}",
        violations.len(),
        files.len(),
        violations.join("\n")
    );
}
