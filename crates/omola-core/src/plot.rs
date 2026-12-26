//! Axis scaling shared by the GUI plot and headless SVG plot export.
//!
//! The tick rules here are the GUI's: major steps are "nice" numbers
//! (1, 2, 2.5, 4, 5 x 10^k), minor steps split them into halves or fifths, and
//! tick labels carry just enough decimals for the step. [`render_svg`] draws
//! curves from a decoded result with the same rules, so a script-exported plot
//! and the GUI diagram agree on axes.

use std::fmt::{self, Write as _};

use crate::mat::TrajectoryResult;

/// A "nice" step (1, 2, 2.5, 4, 5 x 10^k) not smaller than `raw`.
pub fn nice_step(raw: f64) -> f64 {
    if raw.is_nan() || raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let exp = raw.log10().floor();
    let base = 10f64.powf(exp);
    // Powers outside the normal decimal range may under/overflow even though
    // the input is finite and positive. Retain a representable input step.
    if base == 0.0 || !base.is_finite() {
        return raw;
    }
    for m in [1.0, 2.0, 2.5, 4.0, 5.0, 10.0] {
        let step = m * base;
        if step >= raw * (1.0 - 1e-9) {
            return if step.is_finite() { step } else { raw };
        }
    }
    raw
}

/// A finite, strictly increasing range containing both finite endpoints.
pub fn nondegenerate_range(a: f64, b: f64) -> (f64, f64) {
    if !a.is_finite() || !b.is_finite() {
        return (-1.0, 1.0);
    }
    let (lo, hi) = (a.min(b), a.max(b));
    if hi > lo {
        return (lo, hi);
    }
    let delta = (lo.abs() * (2.0 * f64::EPSILON)).max(1.0);
    ((lo - delta).max(-f64::MAX), (hi + delta).min(f64::MAX))
}

/// Nice grid step for finite endpoints, without overflowing their total span.
pub fn range_step(lo: f64, hi: f64, intervals: f64) -> f64 {
    let (lo, hi) = nondegenerate_range(lo, hi);
    let intervals = intervals.max(1.0);
    let span = hi - lo;
    let raw = if span.is_finite() {
        (span / intervals).max(f64::from_bits(1))
    } else {
        (hi / intervals - lo / intervals).min(f64::MAX)
    };
    nice_step(raw)
}

/// Fraction along a finite axis. Halving both differences before subtraction
/// handles spans exceeding f64::MAX without changing ordinary/narrow ranges.
pub fn axis_fraction(value: f64, lo: f64, hi: f64) -> f64 {
    let span = hi - lo;
    let offset = value - lo;
    if span.is_finite() && offset.is_finite() {
        offset / span
    } else {
        (value * 0.5 - lo * 0.5) / (hi * 0.5 - lo * 0.5)
    }
}

/// Directed interpolation between finite endpoints, preserving a small
/// fraction near either end without forming an overflowing difference.
pub fn finite_lerp(a: f64, b: f64, fraction: f64) -> f64 {
    if fraction <= 0.0 {
        return a;
    }
    if fraction >= 1.0 {
        return b;
    }
    let delta = b - a;
    let value = if delta.is_finite() {
        if fraction <= 0.5 {
            a + fraction * delta
        } else {
            b - (1.0 - fraction) * delta
        }
    } else {
        (1.0 - fraction) * a + fraction * b
    };
    value.clamp(a.min(b), a.max(b))
}

/// Inverse mapping for a point within the finite axis.
pub fn axis_value(fraction: f64, lo: f64, hi: f64) -> f64 {
    finite_lerp(lo, hi, fraction)
}

/// Minor grid step for a major step: 1/5 of 1, 2.5 and 5 mantissas, 1/2 of 2 and 4.
pub fn minor_step(major: f64) -> f64 {
    let mantissa = major / 10f64.powf(major.log10().floor());
    if (mantissa - 2.0).abs() < 1e-6 || (mantissa - 4.0).abs() < 1e-6 {
        major / 2.0
    } else {
        major / 5.0
    }
}

/// Expand `[lo, hi]` to multiples of a nice step chosen for about `intervals` intervals.
pub fn nice_range(lo: f64, hi: f64, intervals: f32) -> (f64, f64, f64) {
    let (lo, hi) = nondegenerate_range(lo, hi);
    let step = range_step(lo, hi, intervals as f64);
    let a = (lo / step - 1e-9).floor() * step;
    let b = (hi / step + 1e-9).ceil() * step;
    // Never let rounding or an unrepresentable outer tick clip finite data.
    let a = if a.is_finite() { a.min(lo) } else { lo };
    let b = if b.is_finite() { b.max(hi) } else { hi };
    (a, b, step)
}

/// Choose the visible axis bounds and their matching major grid step.
/// Manual/zoomed bounds are never padded to the full data range; only an
/// automatic fit expands data bounds to a nice range. Normalize the manual
/// bounds once so layout and drawing can share the exact same axis.
pub fn visible_axis(
    manual: Option<(f64, f64)>,
    data: Option<(f64, f64)>,
    intervals: f32,
) -> Option<(f64, f64, f64)> {
    if let Some((a, b)) = manual {
        let (lo, hi) = nondegenerate_range(a, b);
        Some((lo, hi, range_step(lo, hi, intervals as f64)))
    } else {
        data.map(|(lo, hi)| nice_range(lo, hi, intervals))
    }
}

/// Finite, strictly increasing ticks within the range.
pub fn ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    if !lo.is_finite() || !hi.is_finite() || hi < lo || !step.is_finite() || step <= 0.0 {
        return Vec::new();
    }
    let first = (lo / step - 1e-9).ceil();
    let last = (hi / step + 1e-9).floor();
    // Large-offset axes can require tick indices above f64's exact integer
    // range. In that case use the actual finite endpoints instead of saturating
    // an integer cast or pretending indistinguishable ticks are distinct.
    const EXACT_INTEGER_LIMIT: f64 = 9_007_199_254_740_992.0;
    if !first.is_finite()
        || !last.is_finite()
        || first.abs() >= EXACT_INTEGER_LIMIT
        || last.abs() >= EXACT_INTEGER_LIMIT
    {
        return if lo == hi { vec![lo] } else { vec![lo, hi] };
    }
    if last < first || last - first > 2000.0 {
        return Vec::new();
    }
    let mut result = Vec::new();
    for k in first as i64..=last as i64 {
        let mut tick = k as f64 * step;
        // Preserve endpoint ticks which differ only by floating rounding.
        let tolerance = step * 1e-9;
        if tick < lo && lo - tick <= tolerance {
            tick = lo;
        } else if tick > hi && tick - hi <= tolerance {
            tick = hi;
        }
        if tick.is_finite()
            && tick >= lo
            && tick <= hi
            && result.last().is_none_or(|previous| tick > *previous)
        {
            result.push(tick);
        }
    }
    result
}

/// Tick label with just enough decimals for the grid step (`0.0`, `2.5`, `-0.04`).
pub fn format_tick(value: f64, step: f64) -> String {
    let step = step.abs();
    if value.abs() >= 1e9 || step < 1e-5 {
        // Shortest round-tripping scientific label preserves adjacent values
        // at large offsets and tiny nonzero values.
        return format!("{value:e}");
    }
    let mut decimals = 0usize;
    while decimals < 8 {
        let scaled = step * 10f64.powi(decimals as i32);
        if scaled.round() >= 1.0 && (scaled - scaled.round()).abs() < 1e-6 * scaled.max(1.0) {
            break;
        }
        decimals += 1;
    }
    // Integer steps still show one decimal on small axes (0.0, 2.0, 4.0).
    if decimals == 0 && step < 10.0 {
        decimals = 1;
    }
    let v = if value.abs() < step * 1e-9 {
        0.0
    } else {
        value
    };
    format!("{v:.decimals$}")
}

/// Curve colours in plot order (the GUI's palette), as SVG hex colours.
pub const CURVE_COLORS: [&str; 6] = [
    "#1f5fd6", "#e01b1b", "#008c00", "#c000c0", "#000000", "#d07a00",
];

/// Smallest and largest accepted image size in pixels.
pub const MIN_SIZE: (u32, u32) = (200, 150);
pub const MAX_SIZE: u32 = 10_000;
/// Default exported image size, close to Dymola's default plot window.
pub const DEFAULT_SIZE: (u32, u32) = (640, 400);

/// Why a plot could not be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlotError {
    NoVariables,
    MissingVariables(Vec<String>),
    BadSize { width: u32, height: u32 },
    NoSamples,
    InvalidVariableName,
    AxisLabelsDoNotFit,
    LegendDoesNotFit,
}

impl fmt::Display for PlotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlotError::NoVariables => write!(f, "no variables to plot"),
            PlotError::MissingVariables(names) => write!(
                f,
                "result has no variable {}",
                names
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            PlotError::BadSize { width, height } => write!(
                f,
                "plot size {width}x{height} is outside {}x{} to {MAX_SIZE}x{MAX_SIZE} pixels",
                MIN_SIZE.0, MIN_SIZE.1
            ),
            PlotError::NoSamples => write!(f, "the result has no finite samples to plot"),
            PlotError::InvalidVariableName => write!(
                f,
                "variable name contains a character not representable in SVG XML"
            ),
            PlotError::AxisLabelsDoNotFit => write!(
                f,
                "plot is too small for the numeric axis labels; use a larger size"
            ),
            PlotError::LegendDoesNotFit => write!(
                f,
                "plot is too small for the legend and chart; increase the image width or height, or select fewer variables"
            ),
        }
    }
}
impl std::error::Error for PlotError {}

const LEFT: f64 = 64.0;
const RIGHT: f64 = 16.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 40.0;
const LEGEND_ROW: f64 = 18.0;

// SVG uses an 11px sans-serif font. Like the numeric-axis estimate below,
// reserve conservative glyph advances rather than assume every label fits
// the default column. The padding separates neighbouring labels and swatches.
fn legend_item_width(name: &str) -> f64 {
    let text: f64 = name
        .chars()
        .map(|ch| match ch {
            'W' | 'M' | 'w' | 'm' => 12.0,
            ' ' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ':' | ',' | ';' | '!' | '|'
            | '\'' | '`' | '\t' | '\n' | '\r' => 5.5,
            _ if ch.is_ascii_uppercase() => 10.0,
            _ if ch.is_ascii_lowercase() || ch.is_ascii_digit() => 8.0,
            // Symbols such as = and # can be wider than ordinary letters.
            _ if ch.is_ascii() => 12.0,
            // Non-Latin and fallback/emoji glyphs may exceed the nominal
            // font size; budget extra space rather than clip the full label.
            _ => 16.0,
        })
        .sum();
    // The text starts 28px after the swatch's left edge.
    28.0 + text + 8.0
}

/// Draw `variables` of `result` against time as a standalone SVG document.
///
/// Every variable must exist in the result; all missing names are reported
/// together. Non-finite samples break a curve into separate runs; a run with
/// only one rendered position is a visible point marker.
pub fn render_svg(
    result: &TrajectoryResult,
    variables: &[String],
    width: u32,
    height: u32,
) -> Result<String, PlotError> {
    if variables.is_empty() {
        return Err(PlotError::NoVariables);
    }
    if variables.iter().any(|name| name.chars().any(|c| !matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))) {
        return Err(PlotError::InvalidVariableName);
    }
    if width < MIN_SIZE.0 || height < MIN_SIZE.1 || width > MAX_SIZE || height > MAX_SIZE {
        return Err(PlotError::BadSize { width, height });
    }
    let missing: Vec<String> = variables
        .iter()
        .filter(|name| result.series(name).is_none())
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(PlotError::MissingVariables(missing));
    }
    let series: Vec<&[f64]> = variables
        .iter()
        .map(|name| result.series(name).unwrap_or(&[]))
        .collect();

    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for values in &series {
        for (x, y) in result.time.iter().zip(values.iter()) {
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            bounds = Some(match bounds {
                None => (*x, *x, *y, *y),
                Some((a, b, c, d)) => (a.min(*x), b.max(*x), c.min(*y), d.max(*y)),
            });
        }
    }
    let (x_lo, x_hi, y_lo, y_hi) = bounds.ok_or(PlotError::NoSamples)?;

    let (w, h) = (f64::from(width), f64::from(height));
    let (x0, x1) = nondegenerate_range(x_lo, x_hi);
    let legend_width = variables
        .iter()
        .map(|name| legend_item_width(name))
        .fold(0.0, f64::max);
    let mut left = LEFT;
    let (legend_columns, frame, y0, y1, y_major) = loop {
        let available = w - RIGHT - left;
        if available < 40.0 {
            return Err(PlotError::AxisLabelsDoNotFit);
        }
        if legend_width > available {
            return Err(PlotError::LegendDoesNotFit);
        }
        let columns = (available / 160.0_f64.max(legend_width)).floor().max(1.0) as usize;
        let rows = variables.len().div_ceil(columns);
        let top = TOP + rows as f64 * LEGEND_ROW + 4.0;
        // Keep the chart and its bottom-axis labels inside the requested
        // SVG viewport. Expanding fy1 to fit the legend can clip the entire
        // chart or overlap the time label, while still returning success.
        let bottom = h - BOTTOM;
        if bottom - top < 40.0 {
            return Err(PlotError::LegendDoesNotFit);
        }
        let frame = (left, top, w - RIGHT, bottom);
        let (y0, y1, major) = nice_range(y_lo, y_hi, ((frame.3 - frame.1) / 50.0) as f32);
        let label_width = ticks(y0, y1, major)
            .iter()
            .map(|v| format_tick(*v, major).len())
            .max()
            .unwrap_or(0) as f64
            * 7.0
            + 12.0;
        if label_width <= left {
            break (columns, frame, y0, y1, major);
        }
        left = label_width;
    };
    let (fx0, fy0, fx1, fy1) = frame;
    let x_major = range_step(x0, x1, ((fx1 - fx0) / 130.0).max(1.0));
    let sx = |x: f64| fx0 + axis_fraction(x, x0, x1) * (fx1 - fx0);
    let sy = |y: f64| fy1 - axis_fraction(y, y0, y1) * (fy1 - fy0);

    let mut svg = String::new();
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" font-family="sans-serif" font-size="11">"##
    );
    let _ = writeln!(
        svg,
        r##"<rect width="100%" height="100%" fill="#ffffff"/>"##
    );

    let _ = writeln!(
        svg,
        r##"<g class="grid" stroke="#eaeaea" stroke-width="1">"##
    );
    for x in ticks(x0, x1, minor_step(x_major)) {
        let px = sx(x);
        let _ = writeln!(
            svg,
            r##"<line x1="{px:.2}" y1="{fy0:.2}" x2="{px:.2}" y2="{fy1:.2}"/>"##
        );
    }
    for y in ticks(y0, y1, minor_step(y_major)) {
        let py = sy(y);
        let stroke = if y.abs() < y_major * 1e-6 {
            r##" stroke="#cacaca""##
        } else {
            ""
        };
        let _ = writeln!(
            svg,
            r##"<line x1="{fx0:.2}" y1="{py:.2}" x2="{fx1:.2}" y2="{py:.2}"{stroke}/>"##
        );
    }
    let _ = writeln!(svg, "</g>");

    let _ = writeln!(svg, r##"<g class="axes" stroke="#3a3a3a" fill="#3a3a3a">"##);
    let _ = writeln!(
        svg,
        r##"<rect x="{fx0:.2}" y="{fy0:.2}" width="{:.2}" height="{:.2}" fill="none"/>"##,
        fx1 - fx0,
        fy1 - fy0
    );
    let mut previous_label_end = f64::NEG_INFINITY;
    let x_ticks = ticks(x0, x1, x_major);
    let mut drawn_x_labels = 0;
    for x in &x_ticks {
        let px = sx(*x);
        let label = format_tick(*x, x_major);
        // Conservative estimate for numeric labels in an SVG sans-serif font.
        let label_width = label.len() as f64 * 7.0;
        if label_width > w - 4.0 {
            return Err(PlotError::AxisLabelsDoNotFit);
        }
        let half = label_width / 2.0;
        let label_x = px.clamp(2.0 + half, w - 2.0 - half);
        let (start, end) = (label_x - half, label_x + half);
        let _ = writeln!(
            svg,
            r##"<line x1="{px:.2}" y1="{fy1:.2}" x2="{px:.2}" y2="{:.2}"/>"##,
            fy1 + 4.0,
        );
        // Keep ticks but suppress only labels that would overlap at this size.
        if start >= previous_label_end + 2.0 {
            let _ = writeln!(
                svg,
                r##"<text x="{label_x:.2}" y="{:.2}" text-anchor="middle" stroke="none">{label}</text>"##,
                fy1 + 16.0,
            );
            previous_label_end = end;
            drawn_x_labels += 1;
        }
    }
    if x_ticks.len() >= 2 && drawn_x_labels < 2 {
        return Err(PlotError::AxisLabelsDoNotFit);
    }
    let mut previous_y_label_top = f64::INFINITY;
    let y_ticks = ticks(y0, y1, y_major);
    let mut drawn_y_labels = 0;
    for y in &y_ticks {
        let py = sy(*y);
        let _ = writeln!(
            svg,
            r##"<line x1="{:.2}" y1="{py:.2}" x2="{fx0:.2}" y2="{py:.2}"/>"##,
            fx0 - 4.0,
        );
        if py + 6.0 <= previous_y_label_top - 2.0 {
            let _ = writeln!(
                svg,
                r##"<text x="{:.2}" y="{:.2}" text-anchor="end" stroke="none">{}</text>"##,
                fx0 - 6.0,
                py + 4.0,
                format_tick(*y, y_major)
            );
            previous_y_label_top = py - 6.0;
            drawn_y_labels += 1;
        }
    }
    if y_ticks.len() >= 2 && drawn_y_labels < 2 {
        return Err(PlotError::AxisLabelsDoNotFit);
    }
    let _ = writeln!(
        svg,
        r##"<text x="{:.2}" y="{:.2}" text-anchor="middle" stroke="none">time</text>"##,
        (fx0 + fx1) / 2.0,
        h - 6.0
    );
    let _ = writeln!(svg, "</g>");

    // Point markers at the first/last timestamp must stay within the chart
    // even when their centers lie exactly on the frame boundary.
    let _ = writeln!(
        svg,
        r##"<defs><clipPath id="curve-point-clip"><rect x="{fx0:.2}" y="{fy0:.2}" width="{:.2}" height="{:.2}"/></clipPath></defs>"##,
        fx1 - fx0,
        fy1 - fy0
    );
    let _ = writeln!(svg, r##"<g class="curves" fill="none">"##);
    for (index, (name, values)) in variables.iter().zip(&series).enumerate() {
        let (color, dash) = curve_style(index);
        let mut current = String::new();
        for (x, y) in result.time.iter().zip(values.iter()) {
            if x.is_finite() && y.is_finite() {
                let _ = write!(current, "{:.2},{:.2} ", sx(*x), sy(*y));
            } else {
                write_curve_run(&mut svg, name, color, dash, &current);
                current.clear();
            }
        }
        write_curve_run(&mut svg, name, color, dash, &current);
    }
    let _ = writeln!(svg, "</g>");

    let _ = writeln!(svg, r##"<g class="legend">"##);
    let column_width = (fx1 - fx0) / legend_columns as f64;
    for (index, name) in variables.iter().enumerate() {
        let (color, dash) = curve_style(index);
        let x = fx0 + (index % legend_columns) as f64 * column_width;
        let y = TOP + (index / legend_columns) as f64 * LEGEND_ROW + 9.0;
        let _ = writeln!(
            svg,
            r##"<line x1="{x:.2}" y1="{y:.2}" x2="{:.2}" y2="{y:.2}" stroke="{color}" stroke-width="2"{dash}/><text x="{:.2}" y="{:.2}" fill="#202020" xml:space="preserve">{}</text>"##,
            x + 22.0,
            x + 28.0,
            y + 4.0,
            escape(name)
        );
    }
    let _ = writeln!(svg, "</g>");
    svg.push_str("</svg>\n");
    Ok(svg)
}

/// Emit a genuine polyline, or a point for a singleton/zero-length run.
/// Compare the serialized SVG coordinates: several distinct samples can round
/// to one rendered position at this image scale. A zero-length polyline with
/// SVG's default butt cap would otherwise leave that data entirely invisible.
fn write_curve_run(svg: &mut String, name: &str, color: &str, dash: &str, points: &str) {
    let mut coordinates = points.split_whitespace();
    let Some(first) = coordinates.next() else {
        return;
    };
    if coordinates.all(|point| point == first) {
        let (x, y) = first
            .split_once(',')
            .expect("formatted SVG coordinate pair");
        let _ = writeln!(
            svg,
            r##"<circle class="curve" data-variable="{}" cx="{x}" cy="{y}" r="2.5" fill="{color}" stroke="none" clip-path="url(#curve-point-clip)"/>"##,
            escape(name)
        );
    } else {
        let _ = writeln!(
            svg,
            r##"<polyline class="curve" data-variable="{}" stroke="{color}" stroke-width="1.5"{dash} points="{}"/>"##,
            escape(name),
            points.trim_end()
        );
    }
}

/// Colour and dash pattern of curve `index`: solid, then dashed, then dotted.
fn curve_style(index: usize) -> (&'static str, &'static str) {
    let color = CURVE_COLORS[index % CURVE_COLORS.len()];
    let dash = match (index / CURVE_COLORS.len()).min(2) {
        0 => "",
        1 => r##" stroke-dasharray="6 3""##,
        _ => r##" stroke-dasharray="2 2""##,
    };
    (color, dash)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\t', "&#x9;")
        .replace('\n', "&#xA;")
        .replace('\r', "&#xD;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mat::ResultVariable;

    fn result() -> TrajectoryResult {
        let variable = |name: &str| ResultVariable {
            name: name.into(),
            description: String::new(),
            is_parameter: false,
        };
        TrajectoryResult {
            variables: vec![variable("time"), variable("x"), variable("der(x)")],
            time: vec![0.0, 0.5, 1.0],
            values: vec![
                vec![0.0, 0.5, 1.0],
                vec![1.0, 0.6, 0.37],
                vec![-1.0, f64::NAN, -0.37],
            ],
        }
    }

    #[test]
    fn finite_extreme_axes_keep_bounds_ticks_and_coordinate_order() {
        let adjacent = f64::from_bits(1e20_f64.to_bits() + 1);
        let smallest = f64::from_bits(1);
        for (low, high) in [
            (-f64::MAX, f64::MAX),
            (1e20, adjacent),
            (smallest, 2.0 * smallest),
            (f64::MAX, f64::MAX),
            (-f64::MAX, -f64::MAX),
        ] {
            let (a, b, step) = nice_range(low, high, 6.0);
            assert!(a.is_finite() && b.is_finite() && a < b, "{a}, {b}");
            assert!(a <= low && b >= high);
            assert!(step.is_finite() && step > 0.0);
            let labels = ticks(a, b, step);
            assert!(labels.iter().all(|v| v.is_finite() && *v >= a && *v <= b));
            assert!(labels.windows(2).all(|pair| pair[0] < pair[1]));
            let labels: Vec<_> = labels.iter().map(|v| format_tick(*v, step)).collect();
            assert_eq!(
                labels
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                labels.len()
            );
            assert_eq!(axis_fraction(a, a, b), 0.0);
            assert_eq!(axis_fraction(b, a, b), 1.0);
            let mid = axis_value(0.5, a, b);
            assert!(mid.is_finite() && mid >= a && mid <= b);
        }
        assert_eq!(axis_fraction(0.0, -f64::MAX, f64::MAX), 0.5);
        assert_eq!(axis_value(0.5, -f64::MAX, f64::MAX), 0.0);
        assert_eq!(ticks(0.0, 0.3, 0.1), vec![0.0, 0.1, 0.2, 0.3]);
    }

    #[test]
    fn very_small_grid_steps_never_round_distinct_ticks_to_zero() {
        for step in [1e-8, 1e-7, 1e-6, 1e-5] {
            let labels: Vec<_> = [0.0, step, 2.0 * step]
                .iter()
                .map(|value| format_tick(*value, step))
                .collect();
            assert_eq!(
                labels
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                3,
                "{labels:?}"
            );
            assert_ne!(labels[1].parse::<f64>().unwrap(), 0.0);
        }
    }

    #[test]
    fn svg_extreme_samples_have_finite_distinct_coordinates_and_labels() {
        let adjacent = f64::from_bits(1e20_f64.to_bits() + 1);
        let smallest = f64::from_bits(1);
        for (low, high) in [
            (-1e308, 1e308),
            (1e20, adjacent),
            (smallest, 2.0 * smallest),
        ] {
            let mut extreme = result();
            extreme.time = vec![-1e308, 1e308];
            extreme.values = vec![extreme.time.clone(), vec![low, high], vec![0.0, 1.0]];
            let svg = render_svg(&extreme, &["x".into()], 640, 400).unwrap();
            let points = svg
                .split("points=\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            let points: Vec<(f64, f64)> = points
                .split_whitespace()
                .map(|pair| {
                    let (x, y) = pair.split_once(',').unwrap();
                    (x.parse().unwrap(), y.parse().unwrap())
                })
                .collect();
            assert_eq!(points.len(), 2);
            assert!(
                points.iter().all(|(x, y)| x.is_finite()
                    && y.is_finite()
                    && *x >= 0.0
                    && *x <= 640.0
                    && *y >= 0.0
                    && *y <= 400.0),
                "{points:?}"
            );
            assert!(
                points[0].0 < points[1].0 && points[0].1 > points[1].1,
                "{points:?}"
            );
            assert!(!svg.contains("NaN") && !svg.contains("inf"));
            let y_label_x = format!("x=\"{:.2}\"", points[0].0 - 6.0);
            let labels: Vec<_> = svg
                .lines()
                .filter(|line| {
                    line.contains("text-anchor=\"end\"")
                        && line.starts_with("<text")
                        && line.contains(&y_label_x)
                })
                .filter_map(|line| line.split("stroke=\"none\">").nth(1))
                .filter_map(|line| line.split("</text>").next())
                .collect();
            assert!(labels.len() >= 2, "{labels:?}");
            assert_eq!(
                labels
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                labels.len()
            );
        }
    }

    #[test]
    fn small_canvas_refuses_unreadable_extreme_x_labels() {
        let mut extreme = result();
        let a = -1.2345678901234567e308_f64;
        let b = f64::from_bits(a.to_bits() - 1);
        assert!(a < b);
        extreme.time = vec![a, b];
        extreme.values = vec![extreme.time.clone(), vec![0.0, 1.0], vec![0.0, 1.0]];
        assert_eq!(
            render_svg(&extreme, &["x".into()], 200, 150).unwrap_err(),
            PlotError::AxisLabelsDoNotFit
        );
        assert!(render_svg(&extreme, &["x".into()], 640, 400).is_ok());
    }

    #[test]
    fn legend_layout_keeps_minimum_chart_and_bottom_axis_inside_viewport() {
        let mut many = result();
        many.time = vec![0.0, 1.0];
        many.values.clear();
        many.variables.clear();
        let names: Vec<String> = (0..60).map(|i| format!("x{i}")).collect();
        for (i, name) in names.iter().enumerate() {
            many.variables.push(ResultVariable {
                name: name.clone(),
                description: String::new(),
                is_parameter: false,
            });
            many.values.push(vec![i as f64, i as f64 + 1.0]);
        }
        for (count, width, height) in [
            (15, 640, 150),
            (20, 640, 150),
            (60, 640, 400),
            (4, 200, 150),
        ] {
            assert_eq!(
                render_svg(&many, &names[..count], width, height).unwrap_err(),
                PlotError::LegendDoesNotFit,
                "{count} variables at {width}x{height}",
            );
        }
        // Nine curves at 640x150 leave exactly the minimum chart height.
        for (count, width, height) in [(1, 640, 150), (9, 640, 150), (20, 640, 250), (60, 640, 500)]
        {
            assert!(render_svg(&many, &names[..count], width, height).is_ok());
        }
    }

    #[test]
    fn svg_has_axes_legend_and_one_shape_per_finite_run() {
        let svg = render_svg(&result(), &["x".into(), "der(x)".into()], 640, 400).unwrap();
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"640\""));
        assert!(svg.contains(r##"<g class="axes""##));
        assert!(svg.contains(">time</text>"));
        assert!(svg.contains(r##"<g class="legend">"##));
        assert!(svg.contains(">der(x)</text>"));
        assert_eq!(svg.matches(r##"data-variable="x""##).count(), 1);
        // The NaN sample splits der(x) into two isolated visible markers,
        // not an invisible one-vertex polyline or a bridge across the gap.
        assert_eq!(svg.matches(r##"data-variable="der(x)""##).count(), 2);
        assert_eq!(
            svg.matches(r##"<circle class="curve" data-variable="der(x)""##)
                .count(),
            2
        );
        assert!(svg.contains(r##"<polyline class="curve" data-variable="x""##));
        assert!(svg.contains(r##"stroke="#1f5fd6""##));
        assert!(svg.contains(r##"stroke="#e01b1b""##));
        // Ticks follow the GUI rules: 0.25 steps on x, 0.4 steps on y.
        assert!(svg.contains(">0.25</text>") && svg.contains(">1.00</text>"));
        assert!(svg.contains(">-1.2</text>") && svg.contains(">1.2</text>"));
        assert!(svg.trim_end().ends_with("</svg>"));
    }

    #[test]
    fn missing_variables_are_all_named() {
        let error =
            render_svg(&result(), &["x".into(), "y".into(), "z".into()], 640, 400).unwrap_err();
        assert_eq!(
            error,
            PlotError::MissingVariables(vec!["y".into(), "z".into()])
        );
        assert_eq!(error.to_string(), "result has no variable `y`, `z`");
    }

    #[test]
    fn empty_lists_bad_sizes_and_markup_in_names_are_handled() {
        assert_eq!(
            render_svg(&result(), &[], 640, 400).unwrap_err(),
            PlotError::NoVariables
        );
        assert!(matches!(
            render_svg(&result(), &["x".into()], 10, 400).unwrap_err(),
            PlotError::BadSize { .. }
        ));
        let mut odd = result();
        odd.variables[1].name = "a<b>&\"c".into();
        let svg = render_svg(&odd, &["a<b>&\"c".into()], 640, 400).unwrap();
        assert!(svg.contains("a&lt;b&gt;&amp;&quot;c"));
    }

    #[test]
    fn many_curves_switch_to_dashed_then_dotted_lines() {
        assert_eq!(curve_style(0).1, "");
        assert!(curve_style(6).1.contains("6 3"));
        assert!(curve_style(13).1.contains("2 2"));
    }
}

#[cfg(test)]
mod visible_axis_tests {
    use super::*;

    #[test]
    fn manual_axis_step_is_derived_from_visible_range_and_fit_resets() {
        for (data, manual) in [
            ((0.0, 100.0), (41.01, 41.09)),
            ((0.0, 1.0), (-1e6, 1e6)),
            ((-1e308, 1e308), (-1.0, 1.0)),
        ] {
            let (lo, hi, step) = visible_axis(Some(manual), Some(data), 6.0).unwrap();
            assert_eq!((lo, hi), manual);
            assert!(ticks(lo, hi, step).len() >= 2, "{manual:?}");
            assert!(ticks(lo, hi, minor_step(step)).len() >= 2, "{manual:?}");
            assert_eq!(
                visible_axis(None, Some(data), 6.0),
                Some(nice_range(data.0, data.1, 6.0))
            );
        }
        assert_eq!(visible_axis(None, None, 6.0), None);
        assert_eq!(visible_axis(Some((1., 2.)), None, 6.0), Some((1., 2., 0.2)));
    }
}
