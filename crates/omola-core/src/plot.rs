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
    for m in [1.0, 2.0, 2.5, 4.0, 5.0, 10.0] {
        if m * base >= raw * (1.0 - 1e-9) {
            return m * base;
        }
    }
    10.0 * base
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
    let (lo, hi) = if hi > lo {
        (lo, hi)
    } else {
        (lo - 1.0, lo + 1.0)
    };
    let step = nice_step((hi - lo) / intervals.max(1.0) as f64);
    let a = (lo / step - 1e-9).floor() * step;
    let b = (hi / step + 1e-9).ceil() * step;
    (a, b, step)
}

pub fn ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    if step.is_nan() || step <= 0.0 {
        return Vec::new();
    }
    let first = (lo / step - 1e-9).ceil() as i64;
    let last = (hi / step + 1e-9).floor() as i64;
    if last - first > 2000 {
        return Vec::new();
    }
    (first..=last).map(|k| k as f64 * step).collect()
}

/// Tick label with just enough decimals for the grid step (`0.0`, `2.5`, `-0.04`).
pub fn format_tick(value: f64, step: f64) -> String {
    let step = step.abs();
    let mut decimals = 0usize;
    while decimals < 8 {
        let scaled = step * 10f64.powi(decimals as i32);
        if (scaled - scaled.round()).abs() < 1e-6 * scaled.max(1.0) {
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
        }
    }
}
impl std::error::Error for PlotError {}

const LEFT: f64 = 64.0;
const RIGHT: f64 = 16.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 40.0;
const LEGEND_ROW: f64 = 18.0;

/// Draw `variables` of `result` against time as a standalone SVG document.
///
/// Every variable must exist in the result; all missing names are reported
/// together. Non-finite samples break a curve into separate polylines.
pub fn render_svg(
    result: &TrajectoryResult,
    variables: &[String],
    width: u32,
    height: u32,
) -> Result<String, PlotError> {
    if variables.is_empty() {
        return Err(PlotError::NoVariables);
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
    let legend_columns = ((w - LEFT - RIGHT) / 160.0).floor().max(1.0) as usize;
    let legend_rows = variables.len().div_ceil(legend_columns);
    let top = TOP + legend_rows as f64 * LEGEND_ROW + 4.0;
    let frame = (LEFT, top, w - RIGHT, (h - BOTTOM).max(top + 40.0));
    let (fx0, fy0, fx1, fy1) = frame;

    let (x0, x1) = if x_hi > x_lo {
        (x_lo, x_hi)
    } else {
        (x_lo - 1.0, x_lo + 1.0)
    };
    let (y0, y1, y_major) = nice_range(y_lo, y_hi, ((fy1 - fy0) / 50.0) as f32);
    let x_major = nice_step((x1 - x0) / ((fx1 - fx0) / 130.0).max(1.0));
    let sx = |x: f64| fx0 + (x - x0) / (x1 - x0) * (fx1 - fx0);
    let sy = |y: f64| fy1 - (y - y0) / (y1 - y0) * (fy1 - fy0);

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
    for x in ticks(x0, x1, x_major) {
        let px = sx(x);
        let _ = writeln!(
            svg,
            r##"<line x1="{px:.2}" y1="{fy1:.2}" x2="{px:.2}" y2="{:.2}"/><text x="{px:.2}" y="{:.2}" text-anchor="middle" stroke="none">{}</text>"##,
            fy1 + 4.0,
            fy1 + 16.0,
            format_tick(x, x_major)
        );
    }
    for y in ticks(y0, y1, y_major) {
        let py = sy(y);
        let _ = writeln!(
            svg,
            r##"<line x1="{:.2}" y1="{py:.2}" x2="{fx0:.2}" y2="{py:.2}"/><text x="{:.2}" y="{:.2}" text-anchor="end" stroke="none">{}</text>"##,
            fx0 - 4.0,
            fx0 - 6.0,
            py + 4.0,
            format_tick(y, y_major)
        );
    }
    let _ = writeln!(
        svg,
        r##"<text x="{:.2}" y="{:.2}" text-anchor="middle" stroke="none">time</text>"##,
        (fx0 + fx1) / 2.0,
        h - 6.0
    );
    let _ = writeln!(svg, "</g>");

    let _ = writeln!(svg, r##"<g class="curves" fill="none">"##);
    for (index, (name, values)) in variables.iter().zip(&series).enumerate() {
        let (color, dash) = curve_style(index);
        let mut runs: Vec<String> = Vec::new();
        let mut current = String::new();
        for (x, y) in result.time.iter().zip(values.iter()) {
            if x.is_finite() && y.is_finite() {
                let _ = write!(current, "{:.2},{:.2} ", sx(*x), sy(*y));
            } else if !current.is_empty() {
                runs.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            runs.push(current);
        }
        for points in runs {
            let _ = writeln!(
                svg,
                r##"<polyline class="curve" data-variable="{}" stroke="{color}" stroke-width="1.5"{dash} points="{}"/>"##,
                escape(name),
                points.trim_end()
            );
        }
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
            r##"<line x1="{x:.2}" y1="{y:.2}" x2="{:.2}" y2="{y:.2}" stroke="{color}" stroke-width="2"{dash}/><text x="{:.2}" y="{:.2}" fill="#202020">{}</text>"##,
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
    fn svg_has_axes_legend_and_one_polyline_per_finite_run() {
        let svg = render_svg(&result(), &["x".into(), "der(x)".into()], 640, 400).unwrap();
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"640\""));
        assert!(svg.contains(r##"<g class="axes""##));
        assert!(svg.contains(">time</text>"));
        assert!(svg.contains(r##"<g class="legend">"##));
        assert!(svg.contains(">der(x)</text>"));
        assert_eq!(svg.matches(r##"data-variable="x""##).count(), 1);
        // The NaN sample splits der(x) into two runs.
        assert_eq!(svg.matches(r##"data-variable="der(x)""##).count(), 2);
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
