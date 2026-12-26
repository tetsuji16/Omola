//! Reader for OpenModelica simulation results in MATLAB level-4 format
//! (`Aclass = "Atrajectory"`, `"1.1"`, `""`, `"binTrans"` or `"binNormal"`).
//!
//! The file contains six matrices in this order: `Aclass`, `name`,
//! `description`, `dataInfo`, `data_1` (parameters / constants) and `data_2`
//! (time-varying values). This module never invokes OMC.
//!
//! Dymola's default result file `dsres.mat` uses the same published `Atrajectory`
//! version 1.1 layout. The reader therefore also accepts the variants that layout
//! allows and Dymola is documented to use: single-precision `data_1`/`data_2`,
//! `binNormal` as well as `binTrans`, `time` in column 1 of both data sets, and
//! negative `dataInfo` indices for sign-inverted aliases. This is tested with files
//! generated from the format description only; no file written by Dymola itself has
//! been measured. The older version 1.0 layout (no `description`/`dataInfo`) is not read.

use crate::binary64::{binary64_units, round_binary64_units};
use num_bigint::{BigInt, BigUint};
use std::{cell::OnceCell, fmt, fs, path::Path};

/// One variable stored in a result file.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultVariable {
    pub name: String,
    pub description: String,
    /// `true` when the value is stored in `data_1` (constant over time).
    pub is_parameter: bool,
}

/// A fully decoded trajectory result.
#[derive(Debug, Clone, PartialEq)]
pub struct TrajectoryResult {
    pub variables: Vec<ResultVariable>,
    /// Time samples (taken from the abscissa variable, usually `time`).
    pub time: Vec<f64>,
    /// `values[i]` holds one sample per entry in `time` for `variables[i]`.
    pub values: Vec<Vec<f64>>,
}

/// Which stored value to return at an exact, repeated event timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSide {
    Before,
    After,
}

/// Interpolation between distinct timestamps. Hold is suitable for discrete data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    Linear,
    Hold,
}

impl TrajectoryResult {
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.variables.iter().position(|v| v.name == name)
    }

    pub fn series(&self, name: &str) -> Option<&[f64]> {
        self.index_of(name).map(|i| self.values[i].as_slice())
    }
    /// Select variables in requested order and extract an inclusive time range.
    /// All stored event rows are retained, without interpolation.
    pub fn window(&self, names: &[String], start: f64, end: f64) -> Result<Self, MatError> {
        let columns = self.checked_columns(names)?;
        if !start.is_finite() || !end.is_finite() || start > end {
            return err("invalid time range");
        }
        let first = self.time.partition_point(|&t| t < start);
        let last = self.time.partition_point(|&t| t <= end);
        if first == last {
            return err("time range contains no stored samples");
        }
        Ok(self.query_result(
            &columns,
            self.time[first..last].to_vec(),
            columns
                .iter()
                .map(|&i| self.values[i][first..last].to_vec())
                .collect(),
        ))
    }

    /// Evaluate requested variables at strictly increasing query times. Linear
    /// interpolation uses the last sample before and first sample after a query;
    /// it never spans the discontinuity between equal timestamps. An exact event
    /// time uses the explicitly chosen side. Extrapolation is not supported.
    pub fn sample_at(
        &self,
        names: &[String],
        times: &[f64],
        side: EventSide,
        interpolation: Interpolation,
    ) -> Result<Self, MatError> {
        let columns = self.checked_columns(names)?;
        if times.is_empty()
            || times.iter().any(|t| !t.is_finite())
            || times.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return err("query times must be finite and strictly increasing");
        }
        let mut values = vec![Vec::with_capacity(times.len()); columns.len()];
        for &t in times {
            if t < self.time[0] || t > self.time[self.time.len() - 1] {
                return err("query time outside stored trajectory");
            }
            let right = self.time.partition_point(|&x| x < t);
            if self.time[right] == t {
                let selected = match side {
                    EventSide::Before => right,
                    EventSide::After => self.time.partition_point(|&x| x <= t) - 1,
                };
                for (&column, output) in columns.iter().zip(&mut values) {
                    output.push(self.values[column][selected]);
                }
            } else {
                let left = right - 1;
                let (a, b) = (self.time[left], self.time[right]);
                let interval = LinearInterval::new(a, b, t);
                for (&column, output) in columns.iter().zip(&mut values) {
                    let series = &self.values[column];
                    let x = if interpolation == Interpolation::Hold || series[left] == series[right]
                    {
                        series[left]
                    } else {
                        interval.interpolate(series[left], series[right])
                    };
                    if !x.is_finite() {
                        return err("interpolation produced a non-finite value");
                    }
                    output.push(x);
                }
            }
        }
        Ok(self.query_result(&columns, times.to_vec(), values))
    }

    // Normalize both CSV and MAT sources to an explicit time column so the
    // returned trajectory can also be written with the existing MAT writer.
    fn query_result(&self, columns: &[usize], time: Vec<f64>, mut values: Vec<Vec<f64>>) -> Self {
        let description = self
            .index_of("time")
            .map(|i| self.variables[i].description.clone())
            .unwrap_or_default();
        let mut variables = vec![ResultVariable {
            name: "time".into(),
            description,
            is_parameter: false,
        }];
        variables.extend(columns.iter().map(|&i| self.variables[i].clone()));
        values.insert(0, time.clone());
        Self {
            variables,
            time,
            values,
        }
    }

    fn checked_columns(&self, names: &[String]) -> Result<Vec<usize>, MatError> {
        if self.time.is_empty()
            || self.time.iter().any(|t| !t.is_finite())
            || self.time.windows(2).any(|p| p[0] > p[1])
            || self.values.len() != self.variables.len()
        {
            return err("invalid trajectory time grid or column count");
        }
        if names.is_empty() {
            return err("select at least one variable");
        }
        let mut columns = Vec::new();
        for name in names {
            if name == "time" || name.is_empty() {
                return err("time is returned separately; select nonempty data variable names");
            }
            let mut matches = self
                .variables
                .iter()
                .enumerate()
                .filter(|(_, v)| v.name == *name);
            let (i, _) = matches
                .next()
                .ok_or_else(|| MatError(format!("unknown variable `{name}`")))?;
            if matches.next().is_some() || columns.contains(&i) {
                return err(format!("ambiguous or repeated variable `{name}`"));
            }
            if self.values[i].len() != self.time.len()
                || self.values[i].iter().any(|x| !x.is_finite())
            {
                return err(format!("invalid values for variable `{name}`"));
            }
            columns.push(i);
        }
        Ok(columns)
    }
}

// Compute the smaller time distance directly: subtracting a rounded fraction
// from one loses significant bits at the far endpoint, even when the queried
// time and the desired interpolated value are representable. Time geometry is
// computed once per query, independently of the number of selected variables.
struct LinearInterval {
    timestamps: [f64; 3],
    exact_weights: OnceCell<ExactTimeWeights>,
    right_nearer: bool,
    distance: f64,
    span: f64,
    span_power: i32,
    fast_factor: Option<f64>,
}

impl LinearInterval {
    fn new(a: f64, b: f64, t: f64) -> Self {
        let left = t - a;
        let right = b - t;
        let right_nearer = right < left;
        let distance = left.min(right);
        let (span, span_power) = scaled_difference(a, b);
        let ratio = distance / span;
        let factor = if span_power == 0 { ratio } else { ratio * 0.5 };
        Self {
            timestamps: [a, b, t],
            exact_weights: OnceCell::new(),
            right_nearer,
            distance,
            span,
            span_power,
            fast_factor: (ratio.is_normal() && factor.is_normal()).then_some(factor),
        }
    }

    fn interpolate(&self, left: f64, right: f64) -> f64 {
        // Opposite-sign endpoints can cancel a rounded time fraction down to
        // an arbitrary spurious residual. Compute the exact rational only for
        // intervals with this risk; reuse time weights across selected columns.
        if left != 0.0 && right != 0.0 && left.is_sign_negative() != right.is_sign_negative() {
            let weights = self
                .exact_weights
                .get_or_init(|| ExactTimeWeights::new(self.timestamps));
            return weights.interpolate(left, right);
        }
        let (near, far) = if self.right_nearer {
            (right, left)
        } else {
            (left, right)
        };
        if let Some(factor) = self.fast_factor {
            let difference = far - near;
            // A fused addition avoids separately rounding tiny increments
            // before adding to a subnormal endpoint. The factor is shared
            // across all columns of the query.
            // Opposite-sign nonzero endpoints took the exact path above,
            // so the value difference is finite here.
            difference.mul_add(factor, near)
        } else {
            // The time ratio may itself be below the smallest representable
            // float while its product with a large value difference is not.
            // Use a bounded binary exponent calculation only in that case.
            scaled_ratio_add(far - near, self.distance, self.span, -self.span_power, near)
        }
    }
}

// Finite binary64 values are integer multiples of 2^-1074. Exact time
// differences require at most 2099 bits; products at most 4197 bits.
// Weighted values divided by the time span remain in least-subnormal units,
// so they can share the sweep's correctly rounded rational packing.
struct ExactTimeWeights {
    left: BigInt,
    right: BigInt,
    denominator: BigUint,
}

impl ExactTimeWeights {
    fn new([a, b, t]: [f64; 3]) -> Self {
        let a = binary64_units(a);
        let b = binary64_units(b);
        let t = binary64_units(t);
        let mut left = &b - &t;
        let mut right = &t - &a;
        // Interior times make both weights strictly positive. Cancel their
        // common power of two before multiplication and division. Typical
        // seconds-based intervals then use small weights rather than
        // carrying the common least-subnormal scale through every product.
        let shift = left
            .trailing_zeros()
            .unwrap()
            .min(right.trailing_zeros().unwrap()) as usize;
        left >>= shift;
        right >>= shift;
        let denominator = (&left + &right).magnitude().clone();
        Self {
            left,
            right,
            denominator,
        }
    }

    fn interpolate(&self, left: f64, right: f64) -> f64 {
        let numerator = binary64_units(left) * &self.left + binary64_units(right) * &self.right;
        round_binary64_units(&numerator, &self.denominator)
    }
}

// Return (scaled difference, base-two scale exponent), without overflowing
// even if two finite endpoints have opposite signs near f64::MAX.
fn scaled_difference(a: f64, b: f64) -> (f64, i32) {
    let d = b - a;
    if d.is_finite() {
        (d, 0)
    } else {
        (b * 0.5 - a * 0.5, 1)
    }
}

fn normal_pow2(exponent: i32) -> f64 {
    debug_assert!((-1022..=1023).contains(&exponent));
    f64::from_bits(((exponent + 1023) as u64) << 52)
}

// Positive, finite, nonzero binary64 value as significand in [1,2) and an
// integer exponent. Multiplication by 2^52 normalizes even the least nonzero
// subnormal without discarding its significand.
fn binary_parts(value: f64) -> (f64, i32) {
    debug_assert!(value.is_finite() && value > 0.0);
    let (value, adjustment) = if value.is_subnormal() {
        (value * normal_pow2(52), -52)
    } else {
        (value, 0)
    };
    let bits = value.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023 + adjustment;
    let significand = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    (significand, exponent)
}

// x * distance / span * 2^power + anchor. Keeping the ratio's scale in an
// integer prevents an unrepresentably tiny intermediate from erasing an
// otherwise finite increment. The final fusion avoids double rounding at the
// subnormal boundary; it does not promise arbitrary-precision interpolation.
fn scaled_ratio_add(x: f64, distance: f64, span: f64, power: i32, anchor: f64) -> f64 {
    if x == 0.0 {
        return anchor;
    }
    let (mx, ex) = binary_parts(x.abs());
    let (md, ed) = binary_parts(distance);
    let (ms, es) = binary_parts(span);
    let mut m = (mx / ms) * md;
    let mut e = ex + ed - es + power;
    while m >= 2.0 {
        m *= 0.5;
        e += 1;
    }
    if m < 1.0 {
        m *= 2.0;
        e -= 1;
    }
    let m = m.copysign(x);
    if e < -1075 {
        // Increment smaller than half of the least subnormal.
        if anchor == 0.0 {
            0.0_f64.copysign(x)
        } else {
            anchor
        }
    } else if e < -1022 {
        (m * normal_pow2(e + 1022)).mul_add(f64::MIN_POSITIVE, anchor)
    } else if e <= 1023 {
        m.mul_add(normal_pow2(e), anchor)
    } else if e == 1024 {
        // The fused addition can still be finite when an intermediate
        // increment at the upper boundary would overflow on its own.
        (m * 2.0).mul_add(normal_pow2(1023), anchor)
    } else {
        f64::INFINITY.copysign(x)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatError(pub String);

impl fmt::Display for MatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid MAT trajectory result: {}", self.0)
    }
}
impl std::error::Error for MatError {}

fn err<T>(message: impl Into<String>) -> Result<T, MatError> {
    Err(MatError(message.into()))
}

/// Read and decode a result file from disk.
pub fn read_trajectory_file(path: &Path) -> Result<TrajectoryResult, MatError> {
    let bytes =
        fs::read(path).map_err(|e| MatError(format!("could not read {}: {e}", path.display())))?;
    read_trajectory(&bytes)
}

/// Read OMC's text result (`outputFormat="csv"`, Dymola's "text result file").
///
/// The first column is `time`; every other column becomes a time-varying variable.
/// OpenModelica emits one row per output interval plus extra rows at events, so
/// repeated timestamps are kept as they are — the plot code interpolates, and
/// dropping a row would hide a discontinuity.
pub fn read_csv_trajectory_file(path: &Path) -> Result<TrajectoryResult, MatError> {
    let text = fs::read_to_string(path)
        .map_err(|e| MatError(format!("could not read {}: {e}", path.display())))?;
    read_csv_trajectory(&text)
}

/// Decode a CSV result already loaded into memory.
pub fn read_csv_trajectory(text: &str) -> Result<TrajectoryResult, MatError> {
    let mut chars = text.chars().peekable();
    let headers = csv_record(&mut chars)?.ok_or_else(|| MatError("CSV is empty".into()))?;
    if headers.first().map(String::as_str) != Some("time") || headers.len() < 2 {
        return err("the first CSV column must be `time` and at least one variable is required");
    }
    if headers.iter().any(String::is_empty) {
        return err("CSV headers must not be empty");
    }
    if headers
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        != headers.len()
    {
        return err("CSV headers must be unique");
    }
    let mut time = Vec::new();
    let mut values: Vec<Vec<f64>> = vec![Vec::new(); headers.len() - 1];
    while let Some(fields) = csv_record(&mut chars)? {
        let record_number = time.len() + 2;
        if fields.len() != headers.len() {
            return err(format!(
                "CSV record {record_number} has {} fields; expected {}",
                fields.len(),
                headers.len()
            ));
        }
        let mut numbers = Vec::with_capacity(fields.len());
        for (column, field) in fields.iter().enumerate() {
            if field.trim().is_empty() {
                return err(format!(
                    "CSV record {record_number} contains a missing value"
                ));
            }
            let number = field.trim().parse::<f64>().map_err(|_| {
                MatError(format!(
                    "CSV record {record_number} column `{}` is not a number",
                    headers[column]
                ))
            })?;
            if !number.is_finite() {
                return err(format!(
                    "CSV record {record_number} column `{}` is not finite",
                    headers[column]
                ));
            }
            numbers.push(number);
        }
        if time.last().is_some_and(|&previous| numbers[0] < previous) {
            return err("CSV time values must be finite and monotonic non-decreasing");
        }
        time.push(numbers[0]);
        for (column, value) in numbers.into_iter().skip(1).enumerate() {
            values[column].push(value);
        }
    }
    if time.is_empty() {
        return err("CSV has no data rows");
    }
    let variables = headers
        .into_iter()
        .skip(1)
        .map(|name| ResultVariable {
            name,
            description: String::new(),
            is_parameter: false,
        })
        .collect();
    Ok(TrajectoryResult {
        variables,
        time,
        values,
    })
}

/// Decode a complete CSV record, not a physical line. Quoted names can contain
/// LF/CRLF, escaped double quotes and commas. As in the former CLI inspection
/// parser, whitespace after a closing quote is accepted, but embedded quotes
/// in unquoted fields and blank records are rejected. Decode one record at a
/// time so reading a trajectory does not retain a second table of strings.
fn csv_record(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Result<Option<Vec<String>>, MatError> {
    if chars.peek().is_none() {
        return Ok(None);
    }
    let mut record = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut closed_quote = false;
    while let Some(ch) = chars.next() {
        if quoted {
            match ch {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => {
                    quoted = false;
                    closed_quote = true;
                }
                value => field.push(value),
            }
        } else {
            match ch {
                '"' if field.is_empty() && !closed_quote => quoted = true,
                '"' => return err("CSV has a quote inside an unquoted field"),
                ',' => {
                    record.push(std::mem::take(&mut field));
                    closed_quote = false;
                }
                '\n' => break,
                '\r' if chars.peek() == Some(&'\n') => {
                    chars.next();
                    break;
                }
                '\r' => return err("CSV has a bare carriage return outside a quoted field"),
                value if closed_quote && !value.is_whitespace() => {
                    return err("CSV has unexpected data after a closing quote");
                }
                _ if closed_quote => {}
                value => field.push(value),
            }
        }
    }
    if quoted {
        return err("CSV has an unterminated quoted field");
    }
    record.push(field);
    if record.len() == 1 && record[0].is_empty() {
        return err("CSV blank records are not allowed");
    }
    Ok(Some(record))
}

/// Read the time grid and only the requested variable series. This avoids expanding
/// unrequested parameters and aliases to full time series during export.
pub fn read_selected_trajectory_file(
    path: &Path,
    names: &[String],
) -> Result<TrajectoryResult, MatError> {
    let bytes =
        fs::read(path).map_err(|e| MatError(format!("could not read {}: {e}", path.display())))?;
    read_selected_trajectory(&bytes, Some(names), false)
}

/// Try the supported Atrajectory 1.1 layouts. Only an unrecognized layout
/// returns None; once Aclass identifies a supported layout, malformed metadata
/// or data must be reported instead of sent to another decoder.
pub fn read_supported_trajectory_file(
    path: &Path,
    names: &[String],
) -> Result<Option<TrajectoryResult>, MatError> {
    let bytes =
        fs::read(path).map_err(|e| MatError(format!("could not read {}: {e}", path.display())))?;
    let mut cursor = Cursor {
        bytes: &bytes,
        pos: 0,
    };
    let Ok(transposed) = decode_layout(&mut cursor, false) else {
        return Ok(None);
    };
    decode_body(cursor, Some(names), ReadPurpose::Viewing, transposed).map(Some)
}

/// Read a trajectory for an explicit scalar handoff. Unlike ordinary viewing,
/// transferring values must never guess the clock or alias the abscissa.
pub fn read_scalar_start_file(path: &Path, names: &[String]) -> Result<TrajectoryResult, MatError> {
    let bytes =
        fs::read(path).map_err(|e| MatError(format!("could not read {}: {e}", path.display())))?;
    decode_selected(&bytes, Some(names), ReadPurpose::ScalarStart)
}

/// Read structurally validated samples for a terminal-result query. Unlike scalar
/// restart, a variable may legitimately alias the time abscissa.
pub fn read_final_trajectory_file(
    path: &Path,
    names: &[String],
) -> Result<TrajectoryResult, MatError> {
    let bytes =
        fs::read(path).map_err(|e| MatError(format!("could not read {}: {e}", path.display())))?;
    decode_selected(&bytes, Some(names), ReadPurpose::FinalResult)
}

/// Observe only the first stored value for selected variables, without expanding
/// constant parameters or aliases across the full time grid. The optional
/// metadata read is bounded to avoid adding an unbounded allocation to a
/// successful simulation. Larger files have no automatic observation.
pub fn read_first_samples_file(
    path: &Path,
    names: &[String],
) -> Result<TrajectoryResult, MatError> {
    use std::io::Read;
    const LIMIT: u64 = 16 * 1024 * 1024;
    let file = fs::File::open(path).map_err(|e| MatError(e.to_string()))?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| MatError(e.to_string()))?;
    if bytes.len() as u64 > LIMIT {
        return err("result exceeds the automatic observation size limit");
    }
    read_selected_trajectory(&bytes, Some(names), true)
}

/// Decode a result file already loaded into memory.
pub fn read_trajectory(bytes: &[u8]) -> Result<TrajectoryResult, MatError> {
    read_selected_trajectory(bytes, None, false)
}

fn read_selected_trajectory(
    bytes: &[u8],
    selected: Option<&[String]>,
    first_only: bool,
) -> Result<TrajectoryResult, MatError> {
    decode_selected(
        bytes,
        selected,
        if first_only {
            ReadPurpose::FirstObservation
        } else {
            ReadPurpose::Viewing
        },
    )
}

#[derive(PartialEq, Eq)]
enum ReadPurpose {
    Viewing,
    FirstObservation,
    ScalarStart,
    FinalResult,
}

fn decode_selected(
    bytes: &[u8],
    selected: Option<&[String]>,
    purpose: ReadPurpose,
) -> Result<TrajectoryResult, MatError> {
    let mut cursor = Cursor { bytes, pos: 0 };
    let transposed = decode_layout(&mut cursor, purpose != ReadPurpose::Viewing)?;
    decode_body(cursor, selected, purpose, transposed)
}

fn decode_layout(cursor: &mut Cursor<'_>, strict: bool) -> Result<bool, MatError> {
    let aclass = cursor.matrix_with_text_limit("Aclass", strict.then_some(false))?;
    let class_rows = aclass.text_rows(false)?;
    if class_rows.first().map(String::as_str) != Some("Atrajectory") {
        return err("Aclass[0] is not `Atrajectory`");
    }
    match class_rows.get(1).map(String::as_str) {
        Some("1.1") => {}
        Some(version) => {
            return err(format!(
                "Atrajectory version `{version}` is not supported; only the version 1.1 layout (name, description, dataInfo, data_1, data_2) is read"
            ))
        }
        None => return err("Aclass has no version row"),
    }
    match class_rows.get(3).map(String::as_str) {
        Some("binTrans") => Ok(true),
        Some("binNormal") | None => Ok(false),
        Some(other) => err(format!("unsupported Aclass storage `{other}`")),
    }
}

fn decode_body(
    mut cursor: Cursor<'_>,
    selected: Option<&[String]>,
    purpose: ReadPurpose,
    transposed: bool,
) -> Result<TrajectoryResult, MatError> {
    let first_only = purpose == ReadPurpose::FirstObservation;
    let strict = purpose != ReadPurpose::Viewing;
    let names = cursor
        .matrix_with_text_limit("name", strict.then_some(transposed))?
        .text_rows(transposed)?;
    let descriptions = cursor
        .matrix_with_text_limit("description", strict.then_some(transposed))?
        .text_rows(transposed)?;
    let info = cursor.matrix("dataInfo")?;
    let data_1 = cursor.matrix("data_1")?;
    let data_2 = cursor.matrix("data_2")?;

    let count = names.len();
    if descriptions.len() != count {
        return err("name and description counts differ");
    }
    if matches!(purpose, ReadPurpose::ScalarStart | ReadPurpose::FinalResult)
        && names.iter().filter(|n| n.as_str() == "time").count() != 1
    {
        return err(if purpose == ReadPurpose::ScalarStart {
            "scalar starts require exactly one named time variable"
        } else {
            "terminal queries require exactly one named time variable"
        });
    }
    let valid_info_shape = if transposed {
        info.rows == 4 && info.cols == count
    } else {
        info.cols == 4 && info.rows == count
    };
    if !valid_info_shape {
        return err("invalid dataInfo shape");
    }
    // dataInfo is 4 x n (binTrans: rows=4, cols=n) or n x 4 (binNormal).
    let info_at = |var: usize, field: usize| -> Result<i64, MatError> {
        let index = if transposed {
            var * info.rows + field
        } else {
            field * info.rows + var
        };
        let value = *info
            .values
            .get(index)
            .ok_or_else(|| MatError("dataInfo is too small".into()))?;
        if !value.is_finite()
            || value.fract() != 0.0
            || value < i32::MIN as f64
            || value > i32::MAX as f64
        {
            return err("nonintegral or out-of-range dataInfo entry");
        }
        Ok(value as i64)
    };
    // Number of variables stored per data set and number of samples.
    let (d1_vars, d1_samples) = if transposed {
        (data_1.rows, data_1.cols)
    } else {
        (data_1.cols, data_1.rows)
    };
    let (d2_vars, d2_samples) = if transposed {
        (data_2.rows, data_2.cols)
    } else {
        (data_2.cols, data_2.rows)
    };
    let sample = |matrix: &Matrix, vars: usize, samples: usize, column: usize, k: usize| -> f64 {
        let index = if transposed {
            k * vars + column
        } else {
            column * samples + k
        };
        matrix.values[index]
    };

    let mut variables = Vec::with_capacity(count);
    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        let dataset = info_at(i, 0)?;
        let raw_index = info_at(i, 1)?;
        if strict && names[i] == "time" && (dataset != 0 || raw_index != 1) {
            return err("named time variable does not identify the actual abscissa");
        }
        if purpose == ReadPurpose::ScalarStart
            && names[i] != "time"
            && selected.is_some_and(|chosen| chosen.contains(&names[i]))
            && (dataset == 0 || (dataset == 2 && raw_index.unsigned_abs() == 1))
        {
            return err(format!(
                "variable `{}` aliases the abscissa, not a scalar start",
                names[i]
            ));
        }
        let column = raw_index.unsigned_abs() as usize;
        if column == 0 {
            return err(format!("variable `{}` has data index 0", names[i]));
        }
        let column = column - 1;
        let sign = if raw_index < 0 { -1.0 } else { 1.0 };
        // dataset 0 is the abscissa (time); OpenModelica stores it in data_2 column 1.
        let (matrix, vars, samples, is_parameter) = match dataset {
            1 => (&data_1, d1_vars, d1_samples, true),
            0 | 2 => (&data_2, d2_vars, d2_samples, false),
            other => {
                return err(format!(
                    "variable `{}` uses unknown data set {other}",
                    names[i]
                ))
            }
        };
        if column >= vars {
            return err(format!(
                "variable `{}` points outside its data matrix",
                names[i]
            ));
        }
        if is_parameter && samples == 0 {
            return err(format!("variable `{}` has no parameter value", names[i]));
        }
        if names[i] != "time" && selected.is_some_and(|chosen| !chosen.contains(&names[i])) {
            continue;
        }
        let output_samples = if first_only {
            d2_samples.min(1)
        } else {
            d2_samples
        };
        let series: Vec<f64> = if is_parameter {
            // Parameters store their value at start (and end); expand to the time grid.
            let value = sign * sample(matrix, vars, samples, column, 0);
            vec![value; output_samples]
        } else {
            (0..output_samples)
                .map(|k| sign * sample(matrix, vars, samples, column, k))
                .collect()
        };
        variables.push(ResultVariable {
            name: names[i].clone(),
            description: descriptions[i].clone(),
            is_parameter,
        });
        values.push(series);
    }
    let time = match variables.iter().position(|v| v.name == "time") {
        Some(i) => values[i].clone(),
        None if first_only => return err("result has no named time variable"),
        None if d2_vars > 0 => (0..d2_samples)
            .map(|k| sample(&data_2, d2_vars, d2_samples, 0, k))
            .collect(),
        None => return err("result has no time-varying data"),
    };
    Ok(TrajectoryResult {
        variables,
        time,
        values,
    })
}

/// Encode a result in OpenModelica's `binTrans` layout (little endian, f64 data).
///
/// `result.variables` must contain `time`; it is written as the abscissa. Parameters go to
/// `data_1` (their first value), every other variable to `data_2`.
pub fn write_trajectory(result: &TrajectoryResult) -> Result<Vec<u8>, MatError> {
    let time_index = result
        .index_of("time")
        .ok_or_else(|| MatError("result has no `time` variable".into()))?;
    if result.values.len() != result.variables.len()
        || result.values.iter().any(|v| v.len() != result.time.len())
    {
        return err("every variable needs one value per time sample");
    }
    let mut info = Vec::with_capacity(result.variables.len());
    let mut params = Vec::new();
    let mut signals = vec![time_index];
    for (i, var) in result.variables.iter().enumerate() {
        if i == time_index {
            info.push([0, 1, 0, -1]);
        } else if var.is_parameter {
            params.push(i);
            info.push([1, params.len() as i32, 0, 0]);
        } else {
            signals.push(i);
            info.push([2, signals.len() as i32, 0, -1]);
        }
    }
    let mut out = Vec::new();
    let class_rows = ["Atrajectory", "1.1", "", "binTrans"];
    write_header(&mut out, 51, 4, 11, "Aclass");
    for j in 0..11 {
        for row in class_rows {
            out.push(*row.as_bytes().get(j).unwrap_or(&b' '));
        }
    }
    let names: Vec<&str> = result.variables.iter().map(|v| v.name.as_str()).collect();
    let descriptions: Vec<&str> = result
        .variables
        .iter()
        .map(|v| v.description.as_str())
        .collect();
    write_text_columns(&mut out, "name", &names);
    write_text_columns(&mut out, "description", &descriptions);
    write_header(&mut out, 20, 4, info.len(), "dataInfo");
    for column in &info {
        for value in column {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    write_header(&mut out, 0, params.len(), 2, "data_1");
    for _ in 0..2 {
        for &p in &params {
            let value = result.values[p].first().copied().unwrap_or(0.0);
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    write_header(&mut out, 0, signals.len(), result.time.len(), "data_2");
    for (k, _) in result.time.iter().enumerate() {
        for &s in &signals {
            out.extend_from_slice(&result.values[s][k].to_le_bytes());
        }
    }
    Ok(out)
}

fn write_header(out: &mut Vec<u8>, type_word: i32, rows: usize, cols: usize, name: &str) {
    for value in [
        type_word,
        rows as i32,
        cols as i32,
        0,
        name.len() as i32 + 1,
    ] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(name.as_bytes());
    out.push(0);
}

fn write_text_columns(out: &mut Vec<u8>, name: &str, strings: &[&str]) {
    let len = strings.iter().map(|s| s.len()).max().unwrap_or(0).max(1);
    write_header(out, 51, len, strings.len(), name);
    for s in strings {
        let mut bytes = s.as_bytes().to_vec();
        bytes.resize(len, 0);
        out.extend_from_slice(&bytes);
    }
}

struct Matrix {
    rows: usize,
    cols: usize,
    is_text: bool,
    values: Vec<f64>,
}

impl Matrix {
    /// Decode a text matrix into trimmed strings. With `transposed`, each column is one string.
    fn text_rows(&self, transposed: bool) -> Result<Vec<String>, MatError> {
        if !self.is_text && self.values.iter().any(|v| *v < 0.0 || *v > 255.0) {
            return err("expected a text matrix");
        }
        let (count, length) = if transposed {
            (self.cols, self.rows)
        } else {
            (self.rows, self.cols)
        };
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let mut text = String::with_capacity(length);
            for j in 0..length {
                // Column-major storage: element (r, c) is at c * rows + r.
                let index = if transposed {
                    i * self.rows + j
                } else {
                    j * self.rows + i
                };
                let code = self.values[index] as u32;
                if code != 0 {
                    text.push(char::from_u32(code).unwrap_or('?'));
                }
            }
            out.push(text.trim_end().to_owned());
        }
        Ok(out)
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], MatError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| MatError("unexpected end of file".into()))?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn i32(&mut self, big_endian: bool) -> Result<i32, MatError> {
        let b: [u8; 4] = self.take(4)?.try_into().expect("4 bytes");
        Ok(if big_endian {
            i32::from_be_bytes(b)
        } else {
            i32::from_le_bytes(b)
        })
    }

    fn matrix(&mut self, expected: &str) -> Result<Matrix, MatError> {
        self.matrix_with_text_limit(expected, None)
    }

    fn matrix_with_text_limit(
        &mut self,
        expected: &str,
        text_limit: Option<bool>,
    ) -> Result<Matrix, MatError> {
        // Peek the type word in little endian; a big-endian file has M = 1.
        let raw = self.i32(false)?;
        let (type_word, big_endian) = if (0..=4052).contains(&raw) {
            (raw, false)
        } else {
            (raw.swap_bytes(), true)
        };
        let m = type_word / 1000;
        let o = (type_word / 100) % 10;
        let p = (type_word / 10) % 10;
        let t = type_word % 10;
        if o != 0 || !(m == 0 || m == 1) || t > 1 {
            return err(format!(
                "matrix `{expected}` has unsupported type {type_word}"
            ));
        }
        let rows = self.i32(big_endian)?;
        let cols = self.i32(big_endian)?;
        let imag = self.i32(big_endian)?;
        let name_len = self.i32(big_endian)?;
        if rows < 0 || cols < 0 || name_len <= 0 || imag != 0 {
            return err(format!("matrix `{expected}` has an invalid header"));
        }
        let name_bytes = self.take(name_len as usize)?;
        let name: String = name_bytes
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| *b as char)
            .collect();
        if name != expected {
            return err(format!("expected matrix `{expected}`, found `{name}`"));
        }
        let (rows, cols) = (rows as usize, cols as usize);
        // Optional automatic observation must bound decoded work, not merely
        // the byte payload: even zero-sized matrices can advertise billions of strings.
        if let Some(transposed) = text_limit {
            const MAX_STRINGS: usize = 65_536;
            const MAX_STRING_LENGTH: usize = 16_384;
            const MAX_TEXT_CELLS: usize = 4 * 1024 * 1024;
            let (count, length) = if transposed {
                (cols, rows)
            } else {
                (rows, cols)
            };
            if count > MAX_STRINGS
                || length > MAX_STRING_LENGTH
                || count.saturating_mul(length) > MAX_TEXT_CELLS
            {
                return err("result text metadata exceeds automatic observation limits");
            }
        }
        let count = rows
            .checked_mul(cols)
            .ok_or_else(|| MatError("matrix is too large".into()))?;
        let width = match p {
            0 => 8,
            1 | 2 => 4,
            3 | 4 => 2,
            5 => 1,
            _ => return err(format!("matrix `{expected}` has unknown precision {p}")),
        };
        let data = self.take(
            count
                .checked_mul(width)
                .ok_or_else(|| MatError("matrix is too large".into()))?,
        )?;
        let values = data
            .chunks_exact(width)
            .map(|c| decode(c, p, m == 1))
            .collect();
        Ok(Matrix {
            rows,
            cols,
            is_text: t == 1,
            values,
        })
    }
}

fn decode(c: &[u8], precision: i32, big_endian: bool) -> f64 {
    macro_rules! num {
        ($t:ty, $n:expr) => {{
            let b: [u8; $n] = c.try_into().expect("chunk width");
            if big_endian {
                <$t>::from_be_bytes(b) as f64
            } else {
                <$t>::from_le_bytes(b) as f64
            }
        }};
    }
    match precision {
        0 => num!(f64, 8),
        1 => num!(f32, 4),
        2 => num!(i32, 4),
        3 => num!(i16, 2),
        4 => num!(u16, 2),
        _ => c[0] as f64,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn linear_interpolation_uses_near_endpoint_distance_and_preserves_tiny_increments() {
        let t = 10.0_f64.next_down();
        let expected = 1e14 * (10.0 - t);
        for sign in [1.0, -1.0] {
            assert_eq!(
                LinearInterval::new(0.0, 10.0, t).interpolate(sign * 1e15, 0.0),
                sign * expected
            );
            assert_eq!(
                LinearInterval::new(0.0, 1e308, 1e-100).interpolate(0.0, sign * 1e308),
                sign * 1e-100
            );
        }
        // Identity on this huge span still has a representable least-subnormal
        // interior value, although its normalized time ratio rounds to zero.
        let tiny = f64::from_bits(1);
        assert_eq!(
            LinearInterval::new(0.0, 1e308, tiny)
                .interpolate(0.0, 1e308)
                .to_bits(),
            tiny.to_bits()
        );
        assert_eq!(
            LinearInterval::new(0.0, 1.0, 0.5)
                .interpolate(tiny, 2.0 * tiny)
                .to_bits(),
            2
        );
        assert_eq!(
            LinearInterval::new(0.0, 1.0, 0.5)
                .interpolate(-tiny, -2.0 * tiny)
                .to_bits(),
            (-2.0 * tiny).to_bits()
        );
        assert_eq!(
            LinearInterval::new(-f64::MAX, f64::MAX, 0.0).interpolate(-f64::MAX, f64::MAX),
            0.0
        );
        assert_eq!(
            LinearInterval::new(0.0, 1.0, 0.5).interpolate(f64::MAX.next_down(), f64::MAX),
            f64::MAX.next_down()
        );
    }

    fn header(out: &mut Vec<u8>, type_word: i32, rows: usize, cols: usize, name: &str) {
        for v in [
            type_word,
            rows as i32,
            cols as i32,
            0,
            name.len() as i32 + 1,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }

    /// Text matrix stored binTrans-style: each string is one column.
    fn text(out: &mut Vec<u8>, name: &str, strings: &[&str]) {
        let len = strings.iter().map(|s| s.len()).max().unwrap_or(0).max(1);
        header(out, 51, len, strings.len(), name);
        for s in strings {
            let mut bytes = s.as_bytes().to_vec();
            bytes.resize(len, 0);
            out.extend_from_slice(&bytes);
        }
    }

    /// Aclass is always stored row-wise (4 rows), like OpenModelica does.
    fn aclass(out: &mut Vec<u8>) {
        let rows = ["Atrajectory", "1.1", "", "binTrans"];
        let len = 11;
        header(out, 51, rows.len(), len, "Aclass");
        for j in 0..len {
            for r in rows {
                out.push(*r.as_bytes().get(j).unwrap_or(&b' '));
            }
        }
    }

    /// Build a small binTrans result: time, x (state), k (parameter), y = -x (alias).
    pub(crate) fn sample_file() -> Vec<u8> {
        let mut out = Vec::new();
        aclass(&mut out);
        text(&mut out, "name", &["time", "x", "k", "y"]);
        text(
            &mut out,
            "description",
            &["Simulation time [s]", "state", "gain", ""],
        );
        header(&mut out, 20, 4, 4, "dataInfo");
        for col in [
            [0i32, 1, 0, -1],
            [2, 2, 0, -1],
            [1, 1, 0, 0],
            [2, -2, 0, -1],
        ] {
            for v in col {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        // data_1: 1 variable x 2 samples (start, stop).
        header(&mut out, 0, 1, 2, "data_1");
        for v in [2.5f64, 2.5] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        // data_2: 2 variables (time, x) x 3 samples.
        header(&mut out, 0, 2, 3, "data_2");
        for (t, x) in [(0.0f64, 1.0f64), (0.5, 0.6), (1.0, 0.3)] {
            out.extend_from_slice(&t.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
        }
        out
    }

    #[test]
    fn decodes_bintrans_result_with_parameters_and_aliases() {
        let result = read_trajectory(&sample_file()).expect("valid file");
        let names: Vec<_> = result.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["time", "x", "k", "y"]);
        assert_eq!(result.time, [0.0, 0.5, 1.0]);
        assert_eq!(result.series("x").unwrap(), [1.0, 0.6, 0.3]);
        assert_eq!(result.series("y").unwrap(), [-1.0, -0.6, -0.3]);
        assert_eq!(result.series("k").unwrap(), [2.5, 2.5, 2.5]);
        assert!(result.variables[2].is_parameter);
        assert_eq!(result.variables[1].description, "state");
    }

    #[test]
    fn selected_reader_expands_only_requested_signed_aliases_and_parameters() {
        let result =
            read_selected_trajectory(&sample_file(), Some(&["y".into(), "k".into()]), false)
                .unwrap();
        let names: Vec<_> = result.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["time", "k", "y"]);
        assert_eq!(result.time, [0.0, 0.5, 1.0]);
        assert_eq!(result.series("y").unwrap(), [-1.0, -0.6, -0.3]);
        assert_eq!(result.series("k").unwrap(), [2.5, 2.5, 2.5]);
        assert!(result.series("x").is_none());
    }

    #[test]
    fn writer_round_trips_through_reader() {
        let original = read_trajectory(&sample_file()).unwrap();
        let bytes = write_trajectory(&original).unwrap();
        assert_eq!(read_trajectory(&bytes).unwrap(), original);
    }

    /// Build a result laid out the way the published `Atrajectory` 1.1 description and
    /// Dymola's `dsres.mat` documentation describe it, written from that description only
    /// (no Dymola output is used): `time` is column 1 of both `data_1` and `data_2`,
    /// parameters follow it in `data_1`, and the data sets may be single precision.
    ///
    /// Variables: time, p (parameter), q = -p (negated parameter alias), x (state),
    /// y = -x (negated alias), z (second signal).
    fn dymola_style_file(transposed: bool, single_precision: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let storage = if transposed { "binTrans" } else { "binNormal" };
        let rows = ["Atrajectory", "1.1", " ", storage];
        header(&mut out, 51, rows.len(), 11, "Aclass");
        for j in 0..11 {
            for r in rows {
                out.push(*r.as_bytes().get(j).unwrap_or(&b' '));
            }
        }
        let names = ["time", "p", "q", "x", "y", "z"];
        let descriptions = ["Time in [s]", "gain", "", "state", "", "second signal"];
        let text_matrix = |out: &mut Vec<u8>, name: &str, strings: &[&str]| {
            if transposed {
                text(out, name, strings);
            } else {
                // binNormal: one string per row, stored column-major.
                let len = strings.iter().map(|s| s.len()).max().unwrap_or(1);
                header(out, 51, strings.len(), len, name);
                for j in 0..len {
                    for s in strings {
                        out.push(*s.as_bytes().get(j).unwrap_or(&b' '));
                    }
                }
            }
        };
        text_matrix(&mut out, "name", &names);
        text_matrix(&mut out, "description", &descriptions);
        let info: [[i32; 4]; 6] = [
            [0, 1, 0, -1],
            [1, 2, 0, 0],
            [1, -2, 0, 0],
            [2, 2, 0, -1],
            [2, -2, 0, -1],
            [2, 3, 0, -1],
        ];
        // dataInfo is 4 x n in binTrans and n x 4 in binNormal (both column-major).
        if transposed {
            header(&mut out, 20, 4, info.len(), "dataInfo");
            for column in info {
                for v in column {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        } else {
            header(&mut out, 20, info.len(), 4, "dataInfo");
            for field in 0..4 {
                for row in info {
                    out.extend_from_slice(&row[field].to_le_bytes());
                }
            }
        }
        let data_type = if single_precision { 10 } else { 0 };
        let push = |out: &mut Vec<u8>, value: f64| {
            if single_precision {
                out.extend_from_slice(&(value as f32).to_le_bytes());
            } else {
                out.extend_from_slice(&value.to_le_bytes());
            }
        };
        // data_1: (time, p) at start and stop time.
        let data_1 = [[0.0, 4.0], [2.0, 4.0]];
        // data_2: (time, x, z) at three samples.
        let data_2 = [[0.0, 1.0, 0.5], [1.0, 0.5, 0.25], [2.0, 0.25, 0.125]];
        if transposed {
            header(&mut out, data_type, 2, data_1.len(), "data_1");
            for sample in data_1 {
                for value in sample {
                    push(&mut out, value);
                }
            }
            header(&mut out, data_type, 3, data_2.len(), "data_2");
            for sample in data_2 {
                for value in sample {
                    push(&mut out, value);
                }
            }
        } else {
            header(&mut out, data_type, data_1.len(), 2, "data_1");
            for variable in 0..2 {
                for sample in data_1 {
                    push(&mut out, sample[variable]);
                }
            }
            header(&mut out, data_type, data_2.len(), 3, "data_2");
            for variable in 0..3 {
                for sample in data_2 {
                    push(&mut out, sample[variable]);
                }
            }
        }
        out
    }

    #[test]
    fn reads_the_dymola_dsres_layout_in_every_documented_variant() {
        for transposed in [true, false] {
            for single_precision in [false, true] {
                let label = format!("transposed={transposed} single={single_precision}");
                let bytes = dymola_style_file(transposed, single_precision);
                let first = read_selected_trajectory(&bytes, Some(&["q".into(), "y".into()]), true)
                    .unwrap();
                assert_eq!(first.time, [0.0]);
                assert_eq!(first.series("q").unwrap(), [-4.0]);
                assert_eq!(first.series("y").unwrap(), [-1.0]);
                assert!(first.series("p").is_none());
                assert!(first.series("x").is_none());
                let result = read_trajectory(&dymola_style_file(transposed, single_precision))
                    .unwrap_or_else(|error| panic!("{label}: {error}"));
                let names: Vec<_> = result.variables.iter().map(|v| v.name.as_str()).collect();
                assert_eq!(names, ["time", "p", "q", "x", "y", "z"], "{label}");
                assert_eq!(result.time, [0.0, 1.0, 2.0], "{label}");
                // Parameters come from data_1 column 2 and span the whole time grid.
                assert_eq!(result.series("p").unwrap(), [4.0, 4.0, 4.0], "{label}");
                assert!(result.variables[1].is_parameter, "{label}");
                // A negative dataInfo index is a sign-inverted alias, for data_1 and data_2.
                assert_eq!(result.series("q").unwrap(), [-4.0, -4.0, -4.0], "{label}");
                assert_eq!(result.series("x").unwrap(), [1.0, 0.5, 0.25], "{label}");
                assert_eq!(result.series("y").unwrap(), [-1.0, -0.5, -0.25], "{label}");
                assert_eq!(result.series("z").unwrap(), [0.5, 0.25, 0.125], "{label}");
                assert!(!result.variables[5].is_parameter, "{label}");
                assert_eq!(result.variables[5].description, "second signal", "{label}");
                assert_eq!(result.variables[0].description, "Time in [s]", "{label}");
            }
        }
    }

    // Keep the fixture independent of the reader: replace its integer dataInfo
    // matrix with hand-authored numeric metadata, preserving every other matrix.
    fn numeric_data_info(bytes: Vec<u8>, rows: usize, cols: usize, values: &[f64]) -> Vec<u8> {
        let name_at = bytes
            .windows(b"dataInfo\0".len())
            .position(|part| part == b"dataInfo\0")
            .unwrap();
        let start = name_at - 20;
        let data_at = name_at + b"dataInfo\0".len();
        let old_rows = i32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap());
        let old_cols = i32::from_le_bytes(bytes[start + 8..start + 12].try_into().unwrap());
        let end = data_at + (old_rows * old_cols) as usize * 4;
        let mut out = bytes[..start].to_vec();
        assert_eq!(values.len(), rows * cols);
        header(&mut out, 0, rows, cols, "dataInfo");
        for &value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&bytes[end..]);
        out
    }

    #[test]
    fn viewing_and_selected_readers_reject_corrupt_data_info() {
        let valid: [[f64; 4]; 6] = [
            [0.0, 1.0, 0.0, -1.0],
            [1.0, 2.0, 0.0, 0.0],
            [1.0, -2.0, 0.0, 0.0],
            [2.0, 2.0, 0.0, -1.0],
            [2.0, -2.0, 0.0, -1.0],
            [2.0, 3.0, 0.0, -1.0],
        ];
        let mut accepted = Vec::new();
        for transposed in [true, false] {
            let storage = |info: &[[f64; 4]]| -> Vec<f64> {
                if transposed {
                    info.iter().flatten().copied().collect()
                } else {
                    (0..4)
                        .flat_map(|field| info.iter().map(move |row| row[field]))
                        .collect()
                }
            };
            let (rows, cols) = if transposed { (4, 6) } else { (6, 4) };
            let fixture = dymola_style_file(transposed, false);
            let check = |label: &str, bytes: &[u8], accepted: &mut Vec<String>| {
                for selected in [None, Some(&["z".to_owned()][..])] {
                    if read_selected_trajectory(bytes, selected, false).is_ok() {
                        accepted.push(format!(
                            "{label}: transposed={transposed}, selected={selected:?}"
                        ));
                    }
                }
            };
            let bytes = numeric_data_info(fixture.clone(), rows, cols, &storage(&valid));
            let result = read_trajectory(&bytes).unwrap();
            assert_eq!(result.time, [0.0, 1.0, 2.0]);
            assert_eq!(result.series("q").unwrap(), [-4.0, -4.0, -4.0]);
            assert_eq!(result.series("y").unwrap(), [-1.0, -0.5, -0.25]);
            // Corrupt even an unselected variable: selection cannot legitimize the file.
            for (field, bad) in [
                (0, 2.9),
                (0, f64::NAN),
                (0, f64::INFINITY),
                (0, 3.0),
                (1, 2.9),
                (1, -2.9),
                (1, f64::NAN),
                (1, f64::NEG_INFINITY),
                (1, 0.0),
                (1, 4.0),
                (1, 2147483648.0),
            ] {
                let mut info = valid;
                info[3][field] = bad;
                let bytes = numeric_data_info(fixture.clone(), rows, cols, &storage(&info));
                check(&format!("field {field}={bad}"), &bytes, &mut accepted);
            }
            let mut extra = valid.to_vec();
            extra.push([2.0, 2.0, 0.0, -1.0]);
            let (extra_rows, extra_cols) = if transposed { (4, 7) } else { (7, 4) };
            let bytes = numeric_data_info(fixture, extra_rows, extra_cols, &storage(&extra));
            check("extra variable metadata", &bytes, &mut accepted);
        }
        assert!(
            accepted.is_empty(),
            "corrupt dataInfo accepted: {accepted:#?}"
        );
    }

    #[test]
    fn first_samples_reject_unbounded_text_shapes_and_invalid_time_metadata() {
        for (rows, cols) in [(65_537, 0), (0, 16_385)] {
            let mut bytes = Vec::new();
            header(&mut bytes, 51, rows, cols, "Aclass");
            let error = read_selected_trajectory(&bytes, Some(&[]), true).unwrap_err();
            assert!(error.0.contains("metadata exceeds"), "{error}");
        }
        for (rows, cols) in [(0, 65_537), (16_385, 0)] {
            let mut bytes = Vec::new();
            aclass(&mut bytes);
            header(&mut bytes, 51, rows, cols, "name");
            let error = read_selected_trajectory(&bytes, Some(&[]), true).unwrap_err();
            assert!(error.0.contains("metadata exceeds"), "{error}");
        }
        for (dataset, index) in [(1_i32, 1_i32), (0, -1), (0, 2), (2, 2)] {
            let mut bytes = sample_file();
            let data_info = bytes
                .windows(b"dataInfo\0".len())
                .position(|s| s == b"dataInfo\0")
                .unwrap()
                + b"dataInfo\0".len();
            bytes[data_info..data_info + 4].copy_from_slice(&dataset.to_le_bytes());
            bytes[data_info + 4..data_info + 8].copy_from_slice(&index.to_le_bytes());
            let error = read_selected_trajectory(&bytes, Some(&["k".into()]), true).unwrap_err();
            assert!(error.0.contains("actual abscissa"), "{error}");
        }
    }

    #[test]
    fn rejects_atrajectory_layouts_other_than_version_1_1() {
        let mut bytes = dymola_style_file(true, false);
        // Aclass row 2 holds the version; patch "1.1" to "1.0" in its column-major text.
        let header_len = 20 + "Aclass".len() + 1;
        // Characters of row 2 are at column j: header_len + j * 4 + 1.
        bytes[header_len + 2 * 4 + 1] = b'0';
        let error = read_trajectory(&bytes).unwrap_err().to_string();
        assert!(error.contains("version `1.0`"), "{error}");
    }

    #[test]
    fn rejects_truncated_and_foreign_files() {
        let bytes = sample_file();
        assert!(read_trajectory(&bytes[..bytes.len() - 4]).is_err());
        assert!(read_trajectory(b"not a mat file").is_err());
    }
}
