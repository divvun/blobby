//! Canonical 1-2-5 tick-spacing step function, tick generator, and coordinate
//! label formatter for `@ruler-ticks`.
//!
//! Kept free of crate-internal and external imports so every Rust target
//! runtime (GPUI, Iced, Dioxus, objc2, Reader) can include this file directly
//! and share one deterministic coordinate ruler implementation.
//!
//! `[spec:nd:def:component.ruler-ticks]`

/// Default minimum spacing in design pixels between consecutive major ticks.
// [spec:nd:def:component.ruler-ticks]
pub const DEFAULT_MIN_MAJOR_PX: f64 = 50.0;

/// Hard upper bound on emitted ticks per draw pass for pathological extents.
pub const MAX_RULER_TICKS: usize = 4096;

const STEP_EPS: f64 = 1e-9;
const ZERO_EPS: f64 = 1e-12;

/// Visual weight of a generated ruler tick mark.
// [spec:nd:def:component.ruler-ticks]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulerTickKind {
    /// Primary 1-2-5 step tick carrying a coordinate label.
    Major,
    /// Midpoint subdivision tick between two major ticks (when even count).
    Half,
    /// Secondary subdivision tick.
    Minor,
}

/// Resolved 1-2-5 major step and subdivision cadence for one `(zoom, unit)`.
// [spec:nd:def:component.ruler-ticks]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RulerStep {
    /// Distance between consecutive major ticks in coordinate units.
    pub major: f64,
    /// Number of equal minor subdivisions per major interval (4, 5, or 10).
    pub minor_subdivisions: u32,
    /// Fractional decimal precision required for exact major labels (0..=6).
    pub decimals: u32,
}

/// One positioned tick mark along the ruler's primary axis.
// [spec:nd:def:component.ruler-ticks]
#[derive(Debug, Clone, PartialEq)]
pub struct RulerTick {
    /// Coordinate value in the ruler's unit space.
    pub coord: f64,
    /// Projected position in design pixels from the ruler's leading edge.
    pub pos_px: f64,
    /// Tick visual hierarchy (`Major`, `Half`, or `Minor`).
    pub kind: RulerTickKind,
    /// Formatted coordinate label (present only for `Major` ticks).
    pub label: Option<String>,
}

/// Clipped pixel span for an active `selectionStart..selectionEnd` highlight.
// [spec:nd:def:component.ruler-ticks]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RulerSpan {
    /// Leading highlight edge in design pixels (`0.0..=extent_px`).
    pub start_px: f64,
    /// Trailing highlight edge in design pixels (`start_px..=extent_px`).
    pub end_px: f64,
}

/// Base design pixels per coordinate unit at `100%` (1.0×) zoom using the CSS
/// reference 96 DPI scale for physical units (`px`, `pt`, `in`, `mm`, `pct`)
/// and 1:1 fallback for consumer-defined units.
// [spec:nd:def:component.ruler-ticks]
#[must_use]
pub fn unit_base_px(unit: &str) -> f64 {
    match unit {
        "pt" => 96.0 / 72.0,
        "in" => 96.0,
        "mm" => 96.0 / 25.4,
        _ => 1.0,
    }
}

/// Effective design pixels per coordinate unit at `zoom_percent` (`100` = 1.0×).
// [spec:nd:def:component.ruler-ticks]
#[allow(
    clippy::cast_precision_loss,
    reason = "zoom percent is a bounded UI scale integer"
)]
#[must_use]
pub fn pixels_per_unit(unit: &str, zoom_percent: i64) -> f64 {
    let clamped_zoom = zoom_percent.max(1) as f64;
    unit_base_px(unit) * (clamped_zoom / 100.0)
}

/// Canonical 1-2-5 step selector: returns the smallest `m * 10^k` (`m ∈ {1, 2, 5}`)
/// whose projected spacing `major * ppu` meets `min_major_px`, along with its
/// deterministic minor subdivision count (`10`, `4`, or `5`) and decimal count.
// [spec:nd:def:component.ruler-ticks]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "log10 exponent is small and clamped before casting"
)]
#[must_use]
pub fn compute_ruler_step(ppu: f64, min_major_px: f64) -> RulerStep {
    let min_px = if min_major_px.is_finite() && min_major_px > 0.0 {
        min_major_px
    } else {
        DEFAULT_MIN_MAJOR_PX
    };
    if !ppu.is_finite() || ppu <= 0.0 {
        return RulerStep {
            major: 1.0,
            minor_subdivisions: 10,
            decimals: 0,
        };
    }
    let raw = min_px / ppu;
    if !raw.is_finite() || raw <= 0.0 {
        return RulerStep {
            major: 1.0,
            minor_subdivisions: 10,
            decimals: 0,
        };
    }
    let base_exp = raw.log10().floor() as i32;
    let pow10 = 10_f64.powi(base_exp);
    let norm = raw / pow10;
    let (mantissa, minor_subdivisions, exp) = if norm <= 1.0 + STEP_EPS {
        (1.0, 10_u32, base_exp)
    } else if norm <= 2.0 + STEP_EPS {
        (2.0, 4_u32, base_exp)
    } else if norm <= 5.0 + STEP_EPS {
        (5.0, 5_u32, base_exp)
    } else {
        (1.0, 10_u32, base_exp + 1)
    };
    let major = mantissa * 10_f64.powi(exp);
    let decimals = if exp < 0 { (-exp).min(6) as u32 } else { 0 };
    RulerStep {
        major,
        minor_subdivisions,
        decimals,
    }
}

/// Formats one major tick coordinate identically across every target runtime.
// [spec:nd:def:component.ruler-ticks]
#[must_use]
pub fn format_tick_label(value: f64, decimals: u32, unit: &str) -> String {
    let clean = if !value.is_finite() || value.abs() < ZERO_EPS {
        0.0
    } else {
        value
    };
    let prec = (decimals as usize).min(6);
    let mut text = format!("{clean:.prec$}");
    if prec > 0 {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" {
        "0".clone_into(&mut text);
    }
    if unit == "pct" || unit == "%" {
        text.push('%');
    }
    text
}

/// Projects a unit-space coordinate to design pixels from the ruler's leading edge.
// [spec:nd:def:component.ruler-ticks]
#[must_use]
pub fn coord_to_px(coord: f64, origin: f64, ppu: f64) -> f64 {
    (coord - origin) * ppu
}

/// Computes the clipped pixel span for `[start, end]`, or `None` when empty or
/// outside `0..=extent_px`.
// [spec:nd:def:component.ruler-ticks]
#[must_use]
pub fn compute_selection_span(
    origin: f64,
    zoom_percent: i64,
    unit: &str,
    extent_px: f64,
    start: f64,
    end: f64,
) -> Option<RulerSpan> {
    if !origin.is_finite()
        || !extent_px.is_finite()
        || extent_px <= 0.0
        || !start.is_finite()
        || !end.is_finite()
        || end <= start
    {
        return None;
    }
    let ppu = pixels_per_unit(unit, zoom_percent);
    let start_px = coord_to_px(start, origin, ppu).clamp(0.0, extent_px);
    let end_px = coord_to_px(end, origin, ppu).clamp(0.0, extent_px);
    if end_px > start_px {
        Some(RulerSpan { start_px, end_px })
    } else {
        None
    }
}

/// Computes the pixel offset of `cursor_pos` along the ruler strip, or `None`
/// when outside `0..=extent_px`.
// [spec:nd:def:component.ruler-ticks]
#[must_use]
pub fn compute_cursor_px(
    origin: f64,
    zoom_percent: i64,
    unit: &str,
    extent_px: f64,
    cursor_pos: f64,
) -> Option<f64> {
    if !origin.is_finite() || !extent_px.is_finite() || extent_px <= 0.0 || !cursor_pos.is_finite()
    {
        return None;
    }
    let pos_px = coord_to_px(cursor_pos, origin, pixels_per_unit(unit, zoom_percent));
    if (0.0..=extent_px).contains(&pos_px) {
        Some(pos_px)
    } else {
        None
    }
}

/// Cross-axis tick-length fraction shared across all targets.
// [spec:nd:def:component.ruler-ticks]
#[must_use]
pub const fn tick_height_fraction(kind: RulerTickKind) -> f64 {
    match kind {
        RulerTickKind::Major => 0.55,
        RulerTickKind::Half => 0.38,
        RulerTickKind::Minor => 0.24,
    }
}

/// Generates all visible major, half, and minor ticks along `0..=extent_px`
/// for `(origin, zoom_percent, unit)`.
// [spec:nd:def:component.ruler-ticks]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "visible tick index range is bounded by MAX_RULER_TICKS"
)]
#[must_use]
pub fn generate_ticks(
    origin: f64,
    zoom_percent: i64,
    unit: &str,
    extent_px: f64,
    min_major_px: f64,
) -> Vec<RulerTick> {
    if !origin.is_finite() || !extent_px.is_finite() || extent_px <= 0.0 {
        return Vec::new();
    }
    let ppu = pixels_per_unit(unit, zoom_percent);
    let step = compute_ruler_step(ppu, min_major_px);
    let subs = i64::from(step.minor_subdivisions.max(1));
    let minor_step = step.major / (subs as f64);
    if !minor_step.is_finite() || minor_step <= 0.0 {
        return Vec::new();
    }
    let max_coord = origin + extent_px / ppu;
    let first_f = ((origin / minor_step) - STEP_EPS).ceil();
    let last_f = ((max_coord / minor_step) + STEP_EPS).floor();
    if !first_f.is_finite() || !last_f.is_finite() || last_f < first_f {
        return Vec::new();
    }
    let first_idx = first_f as i64;
    let last_idx = last_f as i64;
    let mut ticks = Vec::new();
    let mut idx = first_idx;
    while idx <= last_idx && ticks.len() < MAX_RULER_TICKS {
        let coord = (idx as f64) * minor_step;
        let pos_px = coord_to_px(coord, origin, ppu);
        if pos_px >= -0.5 && pos_px <= extent_px + 0.5 {
            let rem = idx.rem_euclid(subs);
            let kind = if rem == 0 {
                RulerTickKind::Major
            } else if subs % 2 == 0 && rem * 2 == subs {
                RulerTickKind::Half
            } else {
                RulerTickKind::Minor
            };
            let label = if kind == RulerTickKind::Major {
                Some(format_tick_label(coord, step.decimals, unit))
            } else {
                None
            };
            ticks.push(RulerTick {
                coord,
                pos_px,
                kind,
                label,
            });
        }
        match idx.checked_add(1) {
            Some(next) => idx = next,
            None => break,
        }
    }
    ticks
}
