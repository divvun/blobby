//! Categorical identity palette constants and WCAG contrast-clamping math.
//!
//! Kept free of crate-internal imports so target runtimes (such as GPUI) can
//! include this file directly and share one contrast-clamping implementation.
//!
//! `[spec:nd:def:token.color.identity]`
//! `[spec:nd:req:token.color.identity.contrast]`

/// Number of categorical foreground identity slots (`color.identity.0..15`).
// [spec:nd:def:token.color.identity]
pub const IDENTITY_RAMP_LEN: usize = 16;

/// Minimum WCAG AA foreground contrast ratio for normal-contrast modes.
// [spec:nd:req:token.color.identity.contrast]
pub const NORMAL_MIN_CONTRAST: f64 = 4.5;

/// Minimum WCAG AAA foreground contrast ratio for high-contrast modes.
// [spec:nd:req:token.color.identity.contrast]
pub const HIGH_CONTRAST_MIN: f64 = 7.0;

/// Returns the required identity foreground contrast floor for a mode class.
// [spec:nd:req:token.color.identity.contrast]
#[must_use]
pub const fn identity_min_contrast(high_contrast: bool) -> f64 {
    if high_contrast {
        HIGH_CONTRAST_MIN
    } else {
        NORMAL_MIN_CONTRAST
    }
}

/// Exact WCAG 2.1 sRGB relative luminance in `0.0..=1.0`.
// [spec:nd:req:token.color.identity.contrast]
#[must_use]
pub fn srgb_luminance(rgb: [u8; 3]) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// Exact WCAG 2.1 contrast ratio between two opaque sRGB colors, in `1.0..=21.0`.
// [spec:nd:req:token.color.identity.contrast]
#[must_use]
pub fn rgb_contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let la = srgb_luminance(a);
    let lb = srgb_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Parses a strict `#rrggbb` hex color literal into sRGB channels.
#[must_use]
pub fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let body = hex.strip_prefix('#')?;
    if body.len() != 6 || !body.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(body.get(0..2)?, 16).ok()?;
    let g = u8::from_str_radix(body.get(2..4)?, 16).ok()?;
    let b = u8::from_str_radix(body.get(4..6)?, 16).ok()?;
    Some([r, g, b])
}

/// Formats sRGB channels as lowercase `#rrggbb`.
#[must_use]
pub fn format_hex_rgb(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn rgb_to_hsl(rgb: [u8; 3]) -> (f64, f64, f64) {
    let red = f64::from(rgb[0]) / 255.0;
    let green = f64::from(rgb[1]) / 255.0;
    let blue = f64::from(rgb[2]) / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let delta = max - min;
    let lightness = f64::midpoint(max, min);
    if delta == 0.0 {
        return (0.0, 0.0, lightness);
    }
    let denom = 1.0 - (2.0 * lightness - 1.0).abs();
    let sat = if denom > 0.0 { delta / denom } else { 0.0 };
    let hue = if (max - red).abs() <= f64::EPSILON {
        ((green - blue) / delta).rem_euclid(6.0) * 60.0
    } else if (max - green).abs() <= f64::EPSILON {
        ((blue - red) / delta + 2.0) * 60.0
    } else {
        ((red - green) / delta + 4.0) * 60.0
    };
    (
        hue.rem_euclid(360.0),
        sat.clamp(0.0, 1.0),
        lightness.clamp(0.0, 1.0),
    )
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "channel values are rounded and clamped to 0..=255 before casting"
)]
fn hsl_to_rgb(hue: f64, sat: f64, lightness: f64) -> [u8; 3] {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * sat;
    let sector = hue.rem_euclid(360.0) / 60.0;
    let second = chroma * (1.0 - ((sector % 2.0) - 1.0).abs());
    let offset = lightness - chroma * 0.5;
    let (r1, g1, b1) = if sector < 1.0 {
        (chroma, second, 0.0)
    } else if sector < 2.0 {
        (second, chroma, 0.0)
    } else if sector < 3.0 {
        (0.0, chroma, second)
    } else if sector < 4.0 {
        (0.0, second, chroma)
    } else if sector < 5.0 {
        (second, 0.0, chroma)
    } else {
        (chroma, 0.0, second)
    };
    let to_u8 = |value: f64| ((value + offset) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to_u8(r1), to_u8(g1), to_u8(b1)]
}

/// Adjusts a consumer-supplied identity foreground RGB color monotonically in
/// HSL lightness until its WCAG 2.1 contrast ratio against `bg_rgb` reaches at
/// least `min_contrast`.
///
/// Colors that already meet `min_contrast` are returned unchanged. When
/// `min_contrast` exceeds the maximum contrast physically achievable against
/// `bg_rgb`, the higher-contrast extreme (`#ffffff` or `#000000`) is returned.
// [spec:nd:req:token.color.identity.contrast]
#[must_use]
pub fn clamp_identity_rgb(fg_rgb: [u8; 3], bg_rgb: [u8; 3], min_contrast: f64) -> [u8; 3] {
    if !min_contrast.is_finite()
        || min_contrast <= 1.0
        || rgb_contrast_ratio(fg_rgb, bg_rgb) >= min_contrast
    {
        return fg_rgb;
    }
    let cr_white = rgb_contrast_ratio([255, 255, 255], bg_rgb);
    let cr_black = rgb_contrast_ratio([0, 0, 0], bg_rgb);
    let lighten = cr_white >= cr_black;
    if lighten && cr_white < min_contrast {
        return [255, 255, 255];
    }
    if !lighten && cr_black < min_contrast {
        return [0, 0, 0];
    }

    let (h, s, l) = rgb_to_hsl(fg_rgb);
    let bg_lum = srgb_luminance(bg_rgb);
    if lighten {
        let mut lo = l;
        let mut hi = 1.0;
        for _ in 0..32 {
            let mid = f64::midpoint(lo, hi);
            let candidate = hsl_to_rgb(h, s, mid);
            if srgb_luminance(candidate) >= bg_lum
                && rgb_contrast_ratio(candidate, bg_rgb) >= min_contrast
            {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hsl_to_rgb(h, s, hi)
    } else {
        let mut lo = 0.0;
        let mut hi = l;
        for _ in 0..32 {
            let mid = f64::midpoint(lo, hi);
            let candidate = hsl_to_rgb(h, s, mid);
            if srgb_luminance(candidate) <= bg_lum
                && rgb_contrast_ratio(candidate, bg_rgb) >= min_contrast
            {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hsl_to_rgb(h, s, lo)
    }
}

/// Parses `#rrggbb`, clamps lightness against `bg_rgb` for `min_contrast`, and
/// formats the result as `#rrggbb`. Returns `None` for malformed hex strings.
// [spec:nd:req:token.color.identity.contrast]
#[must_use]
pub fn clamp_identity_hex(hex: &str, bg_rgb: [u8; 3], min_contrast: f64) -> Option<String> {
    let rgb = parse_hex_rgb(hex)?;
    Some(format_hex_rgb(clamp_identity_rgb(
        rgb,
        bg_rgb,
        min_contrast,
    )))
}

/// Parsed consumer-supplied `identityColor` selector.
// [spec:nd:req:component.text.selectable-and-identity]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityColorSpec {
    /// Index into `color.identity.0..15`.
    Slot(usize),
    /// Custom sRGB color (`#rrggbb`) requiring WCAG contrast clamping.
    CustomRgb([u8; 3]),
}

/// Parses an optional `identityColor` value into either a palette slot
/// (`"0"`..`"15"`) or a strict `#rrggbb` RGB triple.
// [spec:nd:req:component.text.selectable-and-identity]
#[must_use]
pub fn parse_identity_color(spec: &str) -> Option<IdentityColorSpec> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rgb) = parse_hex_rgb(trimmed) {
        return Some(IdentityColorSpec::CustomRgb(rgb));
    }
    if trimmed.bytes().all(|byte| byte.is_ascii_digit())
        && (trimmed.len() == 1 || !trimmed.starts_with('0'))
        && let Ok(index) = trimmed.parse::<usize>()
        && index < IDENTITY_RAMP_LEN
    {
        return Some(IdentityColorSpec::Slot(index));
    }
    None
}
