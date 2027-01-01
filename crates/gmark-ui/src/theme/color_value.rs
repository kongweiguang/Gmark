// @author kongweiguang

//! Human-readable color value encoding/decoding layer: Supports Hex/\`rgba(...)` strings and old `{h,s,l,a}` objects.
//!
//! The external theme package uses the `#RRGGBB` / `#RRGGBBAA` format for serialization. During
//! deserialization, it is also compatible with the object structures of `#RGB`, `#RGBA`,
//! `rgb(r,g,b)`, `rgba(r,g,b,a)`, and the historical GPUI `Hsla` format. It can also perform
//! bidirectional lossless conversion with `gpui::Hsla` (within 8-bit sRGB accuracy).

use std::fmt;

use gpui::{Hsla, Rgba};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Error occurred during the parsing of color literals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorParseError {
    input: String,
    reason: &'static str,
}

impl ColorParseError {
    fn new(input: &str, reason: &'static str) -> Self {
        Self {
            input: input.to_owned(),
            reason,
        }
    }

    /// Return a stable description of the error cause.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for ColorParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid color '{}': {}", self.input, self.reason)
    }
}

impl std::error::Error for ColorParseError {}

/// The serializable color token is encapsulated as `gpui::Hsla` and output in hexadecimal string format.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorValue(Hsla);

impl ColorValue {
    /// Construct a color token from `gpui::Hsla`.
    #[must_use]
    pub const fn from_hsla(hsla: Hsla) -> Self {
        Self(hsla)
    }

    /// Construct a color token from the 8-bit RGBA channel.
    #[must_use]
    pub fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(Hsla::from(Rgba {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        }))
    }

    /// Transformed into `gpui::Hsla`.
    #[must_use]
    pub const fn to_hsla(self) -> Hsla {
        self.0
    }

    /// Convert to 8-bit `(r, g, b, a)` channel values.
    #[must_use]
    pub fn to_rgba8(self) -> (u8, u8, u8, u8) {
        let rgb = Rgba::from(self.0);
        (
            channel_to_u8(rgb.r),
            channel_to_u8(rgb.g),
            channel_to_u8(rgb.b),
            channel_to_u8(rgb.a),
        )
    }

    /// Output a hexadecimal string representing `#RRGGBB` (transparent) or `#RRGGBBAA` (semi-transparent).
    #[must_use]
    pub fn to_hex_string(self) -> String {
        let (r, g, b, a) = self.to_rgba8();
        if a == u8::MAX {
            format!("#{r:02X}{g:02X}{b:02X}")
        } else {
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        }
    }

    /// Parsing `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, or `rgba(...)`.
    pub fn parse(input: &str) -> Result<Self, ColorParseError> {
        let trimmed = input.trim();
        if let Some(hex) = trimmed.strip_prefix('#') {
            return parse_hex(trimmed, hex);
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(inner) = lower
            .strip_prefix("rgba(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            return parse_rgba_func(trimmed, inner);
        }
        if let Some(inner) = lower
            .strip_prefix("rgb(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            return parse_rgb_func(trimmed, inner);
        }
        Err(ColorParseError::new(
            trimmed,
            "expected #RGB, #RGBA, #RRGGBB, #RRGGBBAA, rgb(...), or rgba(...)",
        ))
    }
}

impl From<Hsla> for ColorValue {
    fn from(value: Hsla) -> Self {
        Self(value)
    }
}

impl From<ColorValue> for Hsla {
    fn from(value: ColorValue) -> Self {
        value.0
    }
}

impl fmt::Display for ColorValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex_string())
    }
}

impl Serialize for ColorValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_hex_string())
    }
}

#[derive(Deserialize)]
struct LegacyHslaObject {
    h: f32,
    s: f32,
    l: f32,
    a: f32,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ColorValueWire {
    Text(String),
    LegacyHsla(LegacyHslaObject),
}

impl<'de> Deserialize<'de> for ColorValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match ColorValueWire::deserialize(deserializer)? {
            ColorValueWire::Text(text) => Self::parse(&text).map_err(serde::de::Error::custom),
            ColorValueWire::LegacyHsla(legacy) => {
                if !legacy.h.is_finite()
                    || !legacy.s.is_finite()
                    || !legacy.l.is_finite()
                    || !legacy.a.is_finite()
                {
                    return Err(serde::de::Error::custom(
                        "legacy HSLA channels must be finite numbers",
                    ));
                }
                Ok(Self(Hsla {
                    h: legacy.h.clamp(0.0, 1.0),
                    s: legacy.s.clamp(0.0, 1.0),
                    l: legacy.l.clamp(0.0, 1.0),
                    a: legacy.a.clamp(0.0, 1.0),
                }))
            }
        }
    }
}

fn channel_to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn parse_hex(original: &str, hex: &str) -> Result<ColorValue, ColorParseError> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 => {
            let r = parse_hex_nibble(original, bytes[0])? * 17;
            let g = parse_hex_nibble(original, bytes[1])? * 17;
            let b = parse_hex_nibble(original, bytes[2])? * 17;
            Ok(ColorValue::from_rgba8(r, g, b, u8::MAX))
        }
        4 => {
            let r = parse_hex_nibble(original, bytes[0])? * 17;
            let g = parse_hex_nibble(original, bytes[1])? * 17;
            let b = parse_hex_nibble(original, bytes[2])? * 17;
            let a = parse_hex_nibble(original, bytes[3])? * 17;
            Ok(ColorValue::from_rgba8(r, g, b, a))
        }
        6 => {
            let r = parse_hex_byte(original, bytes[0], bytes[1])?;
            let g = parse_hex_byte(original, bytes[2], bytes[3])?;
            let b = parse_hex_byte(original, bytes[4], bytes[5])?;
            Ok(ColorValue::from_rgba8(r, g, b, u8::MAX))
        }
        8 => {
            let r = parse_hex_byte(original, bytes[0], bytes[1])?;
            let g = parse_hex_byte(original, bytes[2], bytes[3])?;
            let b = parse_hex_byte(original, bytes[4], bytes[5])?;
            let a = parse_hex_byte(original, bytes[6], bytes[7])?;
            Ok(ColorValue::from_rgba8(r, g, b, a))
        }
        _ => Err(ColorParseError::new(
            original,
            "hex color must have 3, 4, 6, or 8 hex digits",
        )),
    }
}

fn parse_hex_nibble(original: &str, byte: u8) -> Result<u8, ColorParseError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(ColorParseError::new(original, "contains non-hex character")),
    }
}

fn parse_hex_byte(original: &str, hi: u8, lo: u8) -> Result<u8, ColorParseError> {
    Ok((parse_hex_nibble(original, hi)? << 4) | parse_hex_nibble(original, lo)?)
}

fn parse_rgb_func(original: &str, inner: &str) -> Result<ColorValue, ColorParseError> {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(ColorParseError::new(
            original,
            "rgb(...) requires exactly 3 comma-separated channels",
        ));
    }
    let r = parse_u8_channel(original, parts[0])?;
    let g = parse_u8_channel(original, parts[1])?;
    let b = parse_u8_channel(original, parts[2])?;
    Ok(ColorValue::from_rgba8(r, g, b, u8::MAX))
}

fn parse_rgba_func(original: &str, inner: &str) -> Result<ColorValue, ColorParseError> {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(ColorParseError::new(
            original,
            "rgba(...) requires exactly 4 comma-separated channels",
        ));
    }
    let r = parse_u8_channel(original, parts[0])?;
    let g = parse_u8_channel(original, parts[1])?;
    let b = parse_u8_channel(original, parts[2])?;
    let alpha = parts[3]
        .parse::<f32>()
        .map_err(|_| ColorParseError::new(original, "invalid alpha channel"))?;
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err(ColorParseError::new(
            original,
            "alpha channel must be between 0.0 and 1.0",
        ));
    }
    Ok(ColorValue::from_hsla(Hsla::from(Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: alpha,
    })))
}

fn parse_u8_channel(original: &str, part: &str) -> Result<u8, ColorParseError> {
    part.parse::<u8>()
        .map_err(|_| ColorParseError::new(original, "RGB channel must be an integer in 0..=255"))
}
