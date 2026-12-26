use omola_core::{BackendError, Omc, SimulationConfig};
use std::{env, path::PathBuf, process::ExitCode};

mod bridge;
mod compat;
mod compliance;
mod fmi;
mod gui;
mod licenses;
mod mcp;
mod msl;
mod omedit;
mod omedit_evidence;
mod project;
mod release;
mod results;
mod script;
mod sweep;

// API defaults from the Dymola Behavior Modeling/Python interface. Native
// `omola simulate` still leaves unspecified options to OpenModelica.
const DYMOLA_DEFAULT_START_TIME: f64 = 0.0;
const DYMOLA_DEFAULT_TOLERANCE: f64 = 1e-4;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("compat") {
        return match compat::run(&args[1..]) {
            Ok((text, has_failures)) => {
                print!("{text}");
                if has_failures {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("run-script") {
        return match script::run(&args[1..]) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("bridge") {
        return match bridge::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("results") {
        return match results::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("fmi") {
        return match fmi::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("project") {
        return match project::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("omedit") {
        return match omedit_evidence::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("gui") {
        return match gui::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("licenses") {
        return match licenses::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("mcp") {
        return match mcp::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.first().map(String::as_str) == Some("release") {
        return match release::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("omola: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let result = match args.first().map(String::as_str) {
        Some("doctor") if args.len() == 1 => doctor(),
        Some("check") => check(&args[1..]),
        Some("simulate") => simulate(&args[1..]),
        Some("translate") => translate(&args[1..]),
        Some("linearize") => linearize(&args[1..]),
        Some("sweep") => sweep::run(&args[1..]),
        _ => {
            usage();
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("omola: {error}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn doctor() -> Result<String, BackendError> {
    let omc = Omc::discover()?;
    Ok(format!(
        "OpenModelica: {}\nBackend: external `omc` process\n",
        omc.version()?
    ))
}

pub(crate) fn check(args: &[String]) -> Result<String, BackendError> {
    let (model, class) = required(args, false)?;
    let result = Omc::discover()?.check_model(&model, &class)?;
    Ok(format!("{}\n{}", result.omc_version, result.output))
}

fn simulation_stop_time(value: Option<&str>) -> Result<f64, BackendError> {
    let stop_time = match value {
        Some(value) => value.parse::<f64>().map_err(|_| {
            BackendError::InvalidInput("--stop-time must be a finite non-negative number".into())
        })?,
        None => 1.0,
    };
    if !stop_time.is_finite() || stop_time < 0.0 {
        return Err(BackendError::InvalidInput(
            "--stop-time must be finite and non-negative".into(),
        ));
    }
    Ok(stop_time)
}

struct SimulationSettings<'a> {
    stop_time: f64,
    start_time: Option<f64>,
    tolerance: Option<f64>,
    method: Option<&'static str>,
    number_of_intervals: Option<u32>,
    csv_output: Option<omola_core::CsvOutput<'a>>,
}

/// Validate common CLI simulation options before output reservation or OMC execution.
fn simulation_settings(
    values: &std::collections::HashMap<String, String>,
) -> Result<SimulationSettings<'_>, BackendError> {
    let stop_time = simulation_stop_time(values.get("--stop-time").map(String::as_str))?;
    let start_time = parse_finite_option(values, "--start-time")?;
    let tolerance = parse_finite_option(values, "--tolerance")?;
    if start_time.is_some_and(|start| start > stop_time) {
        return Err(BackendError::InvalidInput(
            "start time must not be later than stop time".into(),
        ));
    }
    if tolerance.is_some_and(|tolerance| tolerance <= 0.0 || tolerance >= 1.0) {
        return Err(BackendError::InvalidInput(
            "tolerance must be greater than 0 and smaller than 1".into(),
        ));
    }
    let method = match values.get("--method") {
        Some(name) => omola_core::dymola_method_alias(name)?,
        None => None,
    };
    let (number_of_intervals, csv_output) = output_sampling(values, start_time, stop_time)?;
    Ok(SimulationSettings {
        stop_time,
        start_time,
        tolerance,
        method,
        number_of_intervals,
        csv_output,
    })
}

pub(crate) fn simulate(args: &[String]) -> Result<String, BackendError> {
    let (result, metadata) = simulate_result(args)?;
    Ok(format!(
        "{}\nResult: {}\nRun metadata: {}\n{}",
        result.omc_version,
        result
            .result_file
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<missing>".into()),
        metadata.display(),
        result.output
    ))
}

// Return the backend-owned paths directly to internal callers. Never recover
// them by parsing a human-facing report containing arbitrary compiler text.
fn simulate_result(args: &[String]) -> Result<(omola_core::CommandResult, PathBuf), BackendError> {
    let (model, class, values) = required_with_values(args, true)?;
    let started_at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let SimulationSettings {
        stop_time,
        start_time,
        tolerance,
        method,
        number_of_intervals,
        csv_output,
    } = simulation_settings(&values)?;
    let parameters = parse_parameter_overrides(values.get("--parameters"))?;
    omola_core::validate_parameter_overrides(&parameters)?;
    let initial = parse_named_overrides(values.get("--initial"), "--initial")?;
    omola_core::validate_numeric_overrides(&initial, "start value")?;
    omola_core::reject_duplicate_overrides(&parameters, &initial)?;
    let result_file = values.get("--result-file").map(String::as_str);
    if let Some(name) = result_file {
        omola_core::validate_result_file_name(name)?;
    }
    let output = values.get("--output").map(PathBuf::from);
    let result = Omc::discover()?.simulate_project_model_with_parameters(
        &model,
        &class,
        SimulationConfig {
            stop_time,
            start_time,
            number_of_intervals,
            csv_output,
            tolerance,
            method,
            result: output.as_deref(),
            result_file,
            libraries: &[],
            package_roots: &[],
            parameters: &parameters,
            initial: &initial,
        },
    )?;
    let metadata = results::write_run_metadata(
        &result,
        &model,
        &class,
        started_at_unix_ms,
        &parameters,
        &initial,
    )?;
    Ok((result, metadata))
}

// Explicit output paths retain their existing caller-owned lifecycle. Automatic
// output starts as an exclusive reservation; early errors leave no empty folder.
// Keep nonempty failure artifacts (e.g. generated compiler logs) for diagnosis.
fn with_output_directory<T>(
    requested: Option<&String>,
    kind: &str,
    run: impl FnOnce(&std::path::Path) -> Result<T, BackendError>,
) -> Result<T, BackendError> {
    if let Some(path) = requested {
        return run(&std::path::absolute(PathBuf::from(path))?);
    }
    with_automatic_output_directory(&std::env::current_dir()?, kind, run)
}

fn with_automatic_output_directory<T>(
    parent: &std::path::Path,
    kind: &str,
    run: impl FnOnce(&std::path::Path) -> Result<T, BackendError>,
) -> Result<T, BackendError> {
    // Automatic persistent outputs are not scratch trees. Relinquish recursive
    // cleanup before the compiler can write anything into the reservation.
    let path = omola_core::TempDir::new_in(parent, kind)?.persist();
    let result = run(&path);
    if result.is_err() {
        remove_empty_output_directory(&path);
    }
    result
}

fn remove_empty_output_directory(path: &std::path::Path) {
    // Atomically remove only an empty directory. A compiler subprocess may
    // still publish diagnostics after an error; never recursively delete them.
    let _ = std::fs::remove_dir(path);
}

/// Translate a model with `buildModel` without running it (the CLI side of the GUI
/// `Translate` button and of Dymola's `translateModel`).
///
/// `buildModel` returns `{"<executable>", "<init file>"}`; both entries are empty when
/// the translation or the C compilation failed, which is reported as an error.
pub(crate) fn translate(args: &[String]) -> Result<String, BackendError> {
    let mut values = std::collections::HashMap::new();
    let mut dependencies = Vec::new();
    let mut libraries = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let key = &args[index];
        if !matches!(
            key.as_str(),
            "--model" | "--class" | "--output" | "--dependency" | "--library"
        ) {
            return Err(BackendError::InvalidInput(format!(
                "unknown or unsupported option: {key}"
            )));
        }
        let value = args
            .get(index + 1)
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        match key.as_str() {
            "--dependency" => dependencies.push(PathBuf::from(value)),
            "--library" => {
                let (name, version) = value.split_once('=').ok_or_else(|| {
                    BackendError::InvalidInput("--library requires NAME=VERSION".into())
                })?;
                if libraries.iter().any(|(seen, _)| seen == name) {
                    return Err(BackendError::InvalidInput(format!(
                        "library repeated: {name}"
                    )));
                }
                libraries.push((name.to_owned(), version.to_owned()));
            }
            _ => {
                if values.insert(key.clone(), value.clone()).is_some() {
                    return Err(BackendError::InvalidInput(format!(
                        "option repeated: {key}"
                    )));
                }
            }
        }
        index += 2;
    }
    let model = values
        .get("--model")
        .map(PathBuf::from)
        .ok_or_else(|| BackendError::InvalidInput("missing --model PATH".into()))?;
    let class = values
        .get("--class")
        .cloned()
        .ok_or_else(|| BackendError::InvalidInput("missing --class Modelica.Class".into()))?;
    if !model.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "model file is not readable: {}",
            model.display()
        )));
    }
    omola_core::validate_class_name(&class)?;
    omola_core::validate_library_pins(&libraries)?;
    for dependency in &dependencies {
        if !dependency.is_file() {
            return Err(BackendError::InvalidInput(format!(
                "dependency file is not readable: {}",
                dependency.display()
            )));
        }
    }
    dependencies.push(model);
    with_output_directory(values.get("--output"), "build", |directory| {
        std::fs::create_dir_all(directory)?;
        let built = Omc::discover()?.translate_with_sources(
            &dependencies,
            &libraries,
            &class,
            directory,
        )?;
        let mut report = format!(
            "{}\nTranslation: succeeded\nExecutable: {}\nInit file: {}\nDirectory: {}\n",
            built.omc_version,
            built.executable.display(),
            built.init_file.display(),
            built.executable.parent().unwrap_or(directory).display()
        );
        let diagnostics = built.diagnostics();
        if !diagnostics.is_empty() {
            report.push_str(diagnostics);
            report.push('\n');
        }
        Ok(report)
    })
}

/// `omola linearize --model FILE.mo --class C [--time T] [--output DIR]`.
pub(crate) fn linearize(args: &[String]) -> Result<String, BackendError> {
    let mut values = std::collections::HashMap::new();
    let mut index = 0;
    while index < args.len() {
        let key = &args[index];
        if !matches!(key.as_str(), "--model" | "--class" | "--time" | "--output") {
            return Err(BackendError::InvalidInput(format!(
                "unknown or unsupported option: {key}"
            )));
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        if values.insert(key.clone(), value.clone()).is_some() {
            return Err(BackendError::InvalidInput(format!(
                "option repeated: {key}"
            )));
        }
        index += 2;
    }
    let model = values
        .get("--model")
        .map(PathBuf::from)
        .ok_or_else(|| BackendError::InvalidInput("missing --model PATH".into()))?;
    let class = values
        .get("--class")
        .cloned()
        .ok_or_else(|| BackendError::InvalidInput("missing --class Modelica.Class".into()))?;
    let time = parse_finite_option(&values, "--time")?.unwrap_or(0.0);
    if !model.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "model file is not readable: {}",
            model.display()
        )));
    }
    let libraries = if std::fs::read_to_string(&model).is_ok_and(|text| text.contains("Modelica."))
        || class.starts_with("Modelica.")
    {
        vec![("Modelica".to_owned(), "4.1.0".to_owned())]
    } else {
        Vec::new()
    };
    with_output_directory(values.get("--output"), "linearize", |directory| {
        let linear = Omc::discover()?.linearize_with_sources(
            &[model],
            &libraries,
            &class,
            time,
            directory,
        )?;
        Ok(linearization_report(&linear, time))
    })
}

/// Dimensions, matrices and file of a linearization, one fact per line.
pub(crate) fn linearization_report(linear: &omola_core::Linearization, time: f64) -> String {
    use omola_core::linear::format_matrix;
    let model = &linear.model;
    let names = |names: &[String]| {
        if names.is_empty() {
            "(none)".to_owned()
        } else {
            names.join(", ")
        }
    };
    let vector = |values: &Option<Vec<f64>>| match values {
        Some(values) => format!(
            "[{}]",
            values
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => "(unavailable)".to_owned(),
    };
    format!(
        "{}\nLinearization: succeeded at time {time}\nStates (n={}): {}\nInputs (m={}): {}\nOutputs (p={}): {}\nx0 (n={}) = {}\nu0 (m={}) = {}\nA ({}x{}) = {}\nB ({}x{}) = {}\nC ({}x{}) = {}\nD ({}x{}) = {}\nLinear model: {}\n",
        linear.omc_version,
        model.n,
        names(&model.states),
        model.m,
        names(&model.inputs),
        model.p,
        names(&model.outputs),
        model.n,
        vector(&model.x0),
        model.m,
        vector(&model.u0),
        model.n,
        model.n,
        format_matrix(&model.a),
        model.n,
        model.m,
        format_matrix(&model.b),
        model.p,
        model.n,
        format_matrix(&model.c),
        model.p,
        model.m,
        format_matrix(&model.d),
        linear.file.display()
    )
}

/// Parse an optional numeric flag, rejecting a value that is not a finite number.
fn parse_finite_option(
    values: &std::collections::HashMap<String, String>,
    flag: &str,
) -> Result<Option<f64>, BackendError> {
    match values.get(flag) {
        Some(value) => {
            let number = value.parse::<f64>().map_err(|_| {
                BackendError::InvalidInput(format!("{flag} must be a finite number"))
            })?;
            if !number.is_finite() {
                return Err(BackendError::InvalidInput(format!(
                    "{flag} must be a finite number"
                )));
            }
            Ok(Some(number))
        }
        None => Ok(None),
    }
}

/// Resolve the output grid in the shortest round-tripping decimal representation
/// of the supplied finite times. This accepts decimal grids such as 0.3 / 0.1
/// despite binary arithmetic roundoff, without accepting a distinct decimal
/// endpoint merely because its ratio is close to an integer.
fn decimal_grid_count(start: f64, stop: f64, interval: f64) -> Option<u32> {
    fn parts(value: f64) -> Option<(i128, i32)> {
        let scientific = format!("{value:e}");
        let (mantissa, exponent) = scientific.split_once('e')?;
        let fraction_digits = mantissa.split_once('.').map_or(0, |(_, frac)| frac.len());
        let exponent = exponent.parse::<i32>().ok()? - i32::try_from(fraction_digits).ok()?;
        let significand = mantissa.replace('.', "").parse::<i128>().ok()?;
        Some((significand, exponent))
    }
    let start = parts(start)?;
    let stop = parts(stop)?;
    let interval = parts(interval)?;
    // Zero aligns at every exponent. Do not let its printed exponent force
    // otherwise representable very small or very large grids out of range.
    let exponent = [start, stop, interval]
        .into_iter()
        .filter(|(coefficient, _)| *coefficient != 0)
        .map(|(_, exponent)| exponent)
        .min()?;
    let align = |(significand, power): (i128, i32)| {
        if significand == 0 {
            Some(0)
        } else {
            significand.checked_mul(10_i128.checked_pow(u32::try_from(power - exponent).ok()?)?)
        }
    };
    let span = align(stop)?.checked_sub(align(start)?)?;
    let step = align(interval)?;
    if span <= 0 || step <= 0 || span.checked_rem(step)? != 0 {
        return None;
    }
    u32::try_from(span.checked_div(step)?)
        .ok()
        .filter(|count| *count > 0)
}

/// Monotonic rank for a finite f64, with -0 and +0 sharing one coordinate.
/// The unsigned subtraction of two ordered ranks counts representable gaps.
fn finite_time_rank(value: f64) -> u64 {
    const MID: u64 = 1 << 63;
    let bits = value.to_bits();
    let magnitude = bits & !MID;
    if bits & MID != 0 {
        MID - magnitude
    } else {
        MID + magnitude
    }
}

/// OMC's numberOfIntervals describes a uniform grid. Do not round a genuinely
/// non-integral ratio: that would silently move every requested sample.
fn uniform_interval_count(start: f64, stop: f64, interval: f64) -> Result<u32, &'static str> {
    let span = stop - start;
    if !start.is_finite()
        || !stop.is_finite()
        || !interval.is_finite()
        || !span.is_finite()
        || span <= 0.0
        || interval <= 0.0
    {
        return Err("does not fit within the simulation time span");
    }
    // Reject grids whose step is smaller than the spacing of representable
    // times on this interval; otherwise distinct requested samples may collide.
    let resolution = (start.next_up() - start).max(stop - stop.next_down());
    if interval < resolution {
        return Err("output interval is smaller than the representable time resolution");
    }
    // OMC receives the two endpoints and the count, not the supplied interval
    // as a binary step. Reconstructing the endpoint with a fused binary
    // multiply-add would reject valid decimal grids at cancellation near zero.
    let count = decimal_grid_count(start, stop, interval).ok_or(
        "requires a partial final interval or exceeds the supported decimal grid limits; this backend cannot preserve the requested output grid",
    )?;
    // The decimal span can contain more intervals than there are distinct
    // binary time coordinates, even when the requested spacing itself is at
    // least one ULP. Such a grid cannot possibly retain distinct samples.
    let gaps = finite_time_rank(stop) - finite_time_rank(start);
    if u64::from(count) > gaps {
        return Err("output interval count exceeds the number of representable time gaps");
    }
    // A rank bound over the whole interval can hide a crowded coarse binade.
    // Conservatively require the effective uniform spacing implied by the
    // binary endpoints and count to be at least the maximum in-range ULP.
    // Multiplying a power-of-two resolution by a u32 count is exact when
    // finite, including subnormal results. An overflow also fails closed.
    if span < resolution * f64::from(count) {
        return Err("effective output interval is smaller than the representable time resolution");
    }
    Ok(count)
}

/// `--number-of-intervals` is OMC's own control. `--output-interval` is the Dymola
/// `OutputInterval`, the spacing between result rows, which OMC expresses as a count:
/// an integral `(stop - start) / outputInterval`. Both may be given; they must agree,
/// because OMC can only follow one of them.
fn output_sampling<'a>(
    values: &'a std::collections::HashMap<String, String>,
    start_time: Option<f64>,
    stop_time: f64,
) -> Result<(Option<u32>, Option<omola_core::CsvOutput<'a>>), BackendError> {
    let intervals = match values.get("--number-of-intervals") {
        Some(value) => Some(value.parse::<u32>().map_err(|_| {
            BackendError::InvalidInput("--number-of-intervals must be a positive integer".into())
        })?),
        None => None,
    };
    if intervals == Some(0) {
        return Err(BackendError::InvalidInput(
            "--number-of-intervals must be at least 1".into(),
        ));
    }
    let from_interval = match values.get("--output-interval") {
        Some(value) => {
            let length = value.parse::<f64>().map_err(|_| {
                BackendError::InvalidInput("--output-interval must be a positive number".into())
            })?;
            if !length.is_finite() || length <= 0.0 {
                return Err(BackendError::InvalidInput(
                    "--output-interval must be a positive number".into(),
                ));
            }
            let span = stop_time - start_time.unwrap_or(0.0);
            if span <= 0.0 {
                return Err(BackendError::InvalidInput(
                    "--output-interval needs a stop time later than the start time".into(),
                ));
            }
            Some(
                uniform_interval_count(start_time.unwrap_or(0.0), stop_time, length).map_err(
                    |reason| {
                        BackendError::InvalidInput(format!("--output-interval {length}: {reason}"))
                    },
                )?,
            )
        }
        None => None,
    };
    if let (Some(a), Some(b)) = (intervals, from_interval) {
        if a != b {
            return Err(BackendError::InvalidInput(format!(
                "--number-of-intervals {a} and --output-interval disagree: the interval implies {b} intervals"
            )));
        }
    }
    let intervals = intervals.or(from_interval);
    let csv_output = match values.get("--result-format").map(String::as_str) {
        None => None,
        Some("mat") => None,
        Some("csv") => Some(omola_core::CsvOutput {
            variable_filter: values.get("--variable-filter").map(String::as_str),
        }),
        Some(other) => {
            return Err(BackendError::InvalidInput(format!(
                "--result-format must be mat or csv, not {other:?}"
            )))
        }
    };
    if csv_output.is_none() && values.contains_key("--variable-filter") {
        return Err(BackendError::InvalidInput(
            "--variable-filter only applies to --result-format csv".into(),
        ));
    }
    Ok((intervals, csv_output))
}

fn required(
    args: &[String],
    allow_simulation_options: bool,
) -> Result<(PathBuf, String), BackendError> {
    let (model, class, _) = required_with_values(args, allow_simulation_options)?;
    Ok((model, class))
}

fn required_with_values(
    args: &[String],
    allow_simulation_options: bool,
) -> Result<(PathBuf, String, std::collections::HashMap<String, String>), BackendError> {
    let mut values = std::collections::HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let key = &args[i];
        let allowed = matches!(key.as_str(), "--model" | "--class")
            || (allow_simulation_options
                && matches!(
                    key.as_str(),
                    "--stop-time"
                        | "--output"
                        | "--parameters"
                        | "--initial"
                        | "--start-time"
                        | "--tolerance"
                        | "--method"
                        | "--number-of-intervals"
                        | "--output-interval"
                        | "--result-format"
                        | "--result-file"
                        | "--variable-filter"
                ));
        if !allowed {
            return Err(BackendError::InvalidInput(format!(
                "unknown or unsupported option: {key}"
            )));
        }
        let value = args
            .get(i + 1)
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        if values.insert(key.clone(), value.clone()).is_some() {
            return Err(BackendError::InvalidInput(format!(
                "option repeated: {key}"
            )));
        }
        i += 2;
    }
    let model = values
        .get("--model")
        .map(PathBuf::from)
        .ok_or_else(|| BackendError::InvalidInput("missing --model PATH".into()))?;
    let class = values
        .get("--class")
        .cloned()
        .ok_or_else(|| BackendError::InvalidInput("missing --class Modelica.Class".into()))?;
    if !model.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "model file is not readable: {}",
            model.display()
        )));
    }
    Ok((model, class, values))
}

fn usage() {
    eprintln!("Omola 0.1 — OpenModelica-backed Modelica workflow\n\nUsage:\n  omola doctor\n  omola check --model FILE.mo --class Modelica.Class\n  omola simulate --model FILE.mo --class Modelica.Class [--stop-time SECONDS] [--start-time SECONDS] [--number-of-intervals N | --output-interval SECONDS] [--tolerance T] [--method ALGORITHM] [--parameters name=value,name=value] [--initial name=value,name=value] [--result-format mat|csv [--variable-filter REGEX]] [--result-file NAME] [--output PREFIX]\n  omola translate --model FILE.mo --class Modelica.Class [--dependency FILE.mo ...] [--library NAME=VERSION ...] [--output DIR]\n  omola sweep --model FILE.mo --class Modelica.Class --parameter NAME=1,2,3|NAME=from:to:points [--parameter ...] --output DIR [--max-runs N] [--objective-final NAME --direction min|max] [simulate options]\n  omola linearize --model FILE.mo --class Modelica.Class [--time SECONDS] [--output DIR]\n  omola project inspect MANIFEST.toml --format json\n  omola project validate MANIFEST.toml\n  omola project simulate MANIFEST.toml [--output PREFIX]\n  omola project open MANIFEST.toml [--omedit PATH]\n  omola gui status [--format json|markdown]\n  omola omedit evidence verify --evidence FILE.json --manifest FILE.toml [--require-verified]\n  omola licenses check [--output REPORT.md]\n  omola results scalar-start FILE --variables x,y\n  omola results inspect FILE.csv|FILE.mat\n  omola results export-csv FILE.mat|FILE.csv [--variables x,y | --variable NAME ...] --output FILE.csv\n  omola results query FILE [--variables x,y | --variable NAME ...] --output FILE.csv --range START,END\n  omola results query FILE [--variables x,y | --variable NAME ...] --output FILE.csv --at T,T --event-side before|after [--interpolation linear|hold]\n  omola results plot FILE.mat|FILE.csv [--variables x,y | --variable NAME ...] --output FILE.svg [--width PX] [--height PX]\n  omola compat run --manifest FILE.toml --format json|markdown\n  omola compat modelica-compliance [--library DIR] [--category Connections.Declarations] [--format json|markdown] [--output-dir DIR]\n  omola compat msl-examples [--filter REGEX] [--format json|markdown] [--timeout SECONDS] [--jobs N] [--limit N] [--budget-minutes N] [--output-dir DIR]\n  omola release verify --scorecard FILE.json --manifest FILE.toml --gates FILE.toml\n  omola run-script FILE.mos [--work-dir DIR]   (Dymola script subset; see docs/dymola-scripting-bridge.md)\n  omola bridge inventory [--format json|markdown]\n  omola bridge call --function Dymola.function [--model FILE.mo --class Modelica.Class --stop-time SECONDS]\n  omola mcp                                (Model Context Protocol server on stdin/stdout)\n\nResult selection: --variables is a comma list; repeat --variable NAME for literal names including commas and outer whitespace. Do not mix the forms.\n\nRequires OpenModelica `omc` on PATH or OMOLA_OMC set to its executable path.");
}

fn parse_parameter_overrides(
    value: Option<&String>,
) -> Result<Vec<(String, String)>, BackendError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_empty() {
        return Err(BackendError::InvalidInput(
            "--parameters must be a comma-separated list of name=value numeric overrides".into(),
        ));
    }
    let mut result = Vec::new();
    for item in omola_core::split_override_list(value, "parameter override")? {
        let (name, number) = item.split_once('=').ok_or_else(|| {
            BackendError::InvalidInput(format!(
                "invalid parameter override `{item}`; expected name=value"
            ))
        })?;
        result.push((name.to_owned(), number.to_owned()));
    }
    omola_core::validate_parameter_overrides(&result)?;
    Ok(result)
}

/// Parse `--initial x=1,y.start=2` into start-value overrides.
///
/// Values are not validated here: `validate_numeric_overrides` does that with the
/// `start value` wording, so a bad entry is reported as a start value, not a parameter.
fn parse_named_overrides(
    value: Option<&String>,
    flag: &str,
) -> Result<Vec<(String, String)>, BackendError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_empty() {
        return Err(BackendError::InvalidInput(format!(
            "{flag} must be a comma-separated list of name=value numeric overrides"
        )));
    }
    let mut result = Vec::new();
    for item in omola_core::split_override_list(value, flag)? {
        let (name, number) = item.split_once('=').ok_or_else(|| {
            BackendError::InvalidInput(format!(
                "invalid {flag} entry `{item}`; expected name=value"
            ))
        })?;
        result.push((name.to_owned(), number.to_owned()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn automatic_output_empty_cleanup_preserves_entries_written_after_observation() {
        let root = omola_core::TempDir::new_in(&std::env::temp_dir(), "cli-output-race").unwrap();
        let path = omola_core::TempDir::new_in(root.path(), "linearize")
            .unwrap()
            .persist();
        // Reproduce the exact former check-then-recursive-delete window:
        // a writer creates a diagnostic after the directory looked empty.
        assert!(std::fs::read_dir(&path).unwrap().next().is_none());
        std::fs::write(path.join("late.log"), "late diagnostic").unwrap();
        super::remove_empty_output_directory(&path);
        assert_eq!(
            std::fs::read_to_string(path.join("late.log")).unwrap(),
            "late diagnostic"
        );
        let empty = omola_core::TempDir::new_in(root.path(), "build")
            .unwrap()
            .persist();
        super::remove_empty_output_directory(&empty);
        assert!(!empty.exists());
    }

    #[test]
    fn automatic_output_lifetime_distinguishes_success_empty_failure_and_diagnostics() {
        let root = omola_core::TempDir::new_in(&std::env::temp_dir(), "cli-output-test").unwrap();
        let failed =
            super::with_automatic_output_directory(root.path(), "linearize", |_directory| {
                Err::<(), _>(super::BackendError::InvalidInput("early failure".into()))
            });
        assert!(failed.is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);

        let successful =
            super::with_automatic_output_directory(root.path(), "linearize", |directory| {
                Ok(directory.to_path_buf())
            })
            .unwrap();
        assert!(successful.is_dir());

        let mut diagnostic_path = None;
        let failed =
            super::with_automatic_output_directory(root.path(), "linearize", |directory| {
                std::fs::write(directory.join("compiler.log"), "diagnostic")?;
                diagnostic_path = Some(directory.to_path_buf());
                Err::<(), _>(super::BackendError::InvalidInput("compiler failure".into()))
            });
        assert!(failed.is_err());
        assert_eq!(
            std::fs::read_to_string(diagnostic_path.unwrap().join("compiler.log")).unwrap(),
            "diagnostic"
        );
    }

    use super::*;

    #[test]
    fn rejects_missing_values_unknown_options_and_duplicates() {
        assert!(required_with_values(&["--model".into()], false)
            .unwrap_err()
            .to_string()
            .contains("missing value"));
        assert!(required_with_values(&["--odd".into(), "x".into()], false)
            .unwrap_err()
            .to_string()
            .contains("unknown"));
        assert!(required_with_values(
            &[
                "--model".into(),
                "a.mo".into(),
                "--model".into(),
                "b.mo".into(),
                "--class".into(),
                "A".into()
            ],
            false
        )
        .unwrap_err()
        .to_string()
        .contains("repeated"));
    }

    #[test]
    fn parameter_override_list_is_numeric_and_injection_safe() {
        let valid = Some("gravity=9.81,Demo.initialHeight=2".to_owned());
        assert_eq!(parse_parameter_overrides(valid.as_ref()).unwrap().len(), 2);
        let invalid = Some("gravity=9.81,other=2;print(1)".to_owned());
        assert!(parse_parameter_overrides(invalid.as_ref()).is_err());
    }

    fn options(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn output_interval_and_interval_count_must_agree() {
        // Dymola spells the grid as a spacing; OMC wants a count. 10 s / 0.1 s = 100.
        assert_eq!(
            output_sampling(&options(&[("--output-interval", "0.1")]), None, 0.3)
                .unwrap()
                .0,
            Some(3)
        );
        assert!(
            output_sampling(&options(&[("--output-interval", "0.3")]), None, 1.0)
                .unwrap_err()
                .to_string()
                .contains("partial final interval")
        );
        let translated = options(&[("--output-interval", "0.1")]);
        assert_eq!(
            output_sampling(&translated, Some(100.0), 100.3).unwrap().0,
            Some(3)
        );
        assert!(output_sampling(&translated, Some(100.0), 100.30000000000002).is_err());
        let too_fine = options(&[("--output-interval", "0.1")]);
        assert!(output_sampling(&too_fine, Some(1e16), 1e16 + 2.0)
            .unwrap_err()
            .to_string()
            .contains("time resolution"));
        assert_eq!(
            output_sampling(
                &options(&[("--output-interval", "1")]),
                Some(9007199254740991.0),
                9007199254740992.0
            )
            .unwrap()
            .0,
            Some(1)
        );
        assert_eq!(
            output_sampling(&translated, Some(100.1), 100.4).unwrap().0,
            Some(3)
        );
        assert!(output_sampling(&translated, Some(100.1), 100.4_f64.next_up()).is_err());
        assert!(output_sampling(&translated, Some(100.1), 100.4_f64.next_down()).is_err());
        let near_resolution = options(&[("--output-interval", "2.9")]);
        assert!(output_sampling(&near_resolution, Some(1e16), 1e16 + 6.0)
            .unwrap_err()
            .to_string()
            .contains("partial final interval"));
        assert_eq!(
            output_sampling(
                &options(&[("--output-interval", "3")]),
                Some(1e16),
                1e16 + 6.0
            )
            .unwrap()
            .0,
            Some(2)
        );
        let spacing = options(&[("--output-interval", "0.1")]);
        let (intervals, _) = output_sampling(&spacing, None, 10.0).unwrap();
        assert_eq!(intervals, Some(100));
        let agreeing = options(&[
            ("--number-of-intervals", "100"),
            ("--output-interval", "0.1"),
        ]);
        assert_eq!(output_sampling(&agreeing, None, 10.0).unwrap().0, Some(100));
        let disagreeing = options(&[
            ("--number-of-intervals", "50"),
            ("--output-interval", "0.1"),
        ]);
        assert!(output_sampling(&disagreeing, None, 10.0)
            .unwrap_err()
            .to_string()
            .contains("disagree"));
        // The interval is measured from the start time, not from zero.
        let shifted_options = options(&[("--output-interval", "1")]);
        let (shifted, _) = output_sampling(&shifted_options, Some(5.0), 15.0).unwrap();
        assert_eq!(shifted, Some(10));
    }

    #[test]
    fn output_interval_never_accepts_a_partial_tick_by_binary_tolerance() {
        for (start, stop, interval) in [
            (0.0, 0.3_f64.next_up(), 0.1),
            (0.0, 0.3_f64.next_down(), 0.1),
            (0.0, 1.0_f64.next_up(), 0.1),
            (0.0, 1.0_f64.next_down(), 0.1),
            (-1.0, 1.0_f64.next_up(), 0.2),
        ] {
            assert!(
                uniform_interval_count(start, stop, interval)
                    .unwrap_err()
                    .contains("partial final interval"),
                "{start}..{stop} at {interval}"
            );
        }
        assert_eq!(
            output_sampling(&options(&[("--output-interval", "1e-1")]), None, 0.3)
                .unwrap()
                .0,
            Some(3)
        );
        for (start, stop, interval, expected) in [
            (0.0, 0.3, 0.1, 3),
            (100.1, 100.4, 0.1, 3),
            (-1.0, 1.0, 0.2, 10),
            (-1.0, 0.0, 0.1, 10),
            (-0.3, 0.0, 0.1, 3),
            (-1.0, 0.1, 0.1, 11),
            (-0.3, -0.1, 0.1, 2),
            (-1e-300, 0.0, 1e-301, 10),
            (0.0, 1e300, 1e300, 1),
            (0.0, 1e-300, 1e-300, 1),
            (-1e300, 0.0, 1e300, 1),
        ] {
            assert_eq!(
                uniform_interval_count(start, stop, interval),
                Ok(expected),
                "{start}..{stop} at {interval}"
            );
        }
    }

    #[test]
    fn output_interval_count_cannot_exceed_representable_time_gaps() {
        for (start, stop, interval, decimal_count, gaps) in [
            (1.79538240573294e17, 1.79538240575962e17, 32.0, 83375, 83374),
            (
                1.780059086805761e-306,
                1.7800590868060928e-306,
                3.16e-322,
                1050,
                1049,
            ),
        ] {
            assert_eq!(
                decimal_grid_count(start, stop, interval),
                Some(decimal_count)
            );
            assert_eq!(finite_time_rank(stop) - finite_time_rank(start), gaps);
            assert!(uniform_interval_count(start, stop, interval)
                .unwrap_err()
                .contains("representable time gaps"));
        }
        let min_subnormal = f64::from_bits(1);
        assert_eq!(finite_time_rank(-0.0), finite_time_rank(0.0));
        assert_eq!(
            finite_time_rank(min_subnormal) - finite_time_rank(-min_subnormal),
            2
        );
        for (start, stop, interval, count) in [
            (-min_subnormal, min_subnormal, min_subnormal, 2),
            (-min_subnormal, -0.0, min_subnormal, 1),
            (-0.0, min_subnormal, min_subnormal, 1),
            (-9007199254740992.0, -9007199254740991.0, 1.0, 1),
            (9007199254740991.0, 9007199254740992.0, 1.0, 1),
        ] {
            assert_eq!(uniform_interval_count(start, stop, interval), Ok(count));
        }
    }

    #[test]
    fn output_interval_resolution_accounts_for_crossing_a_binade() {
        // Independent counterexample: total binary gaps exceed the requested
        // count, yet the coarse region cannot represent the uniform samples.
        let (start, stop, interval) = (1.4240472693732059e-306, 1.4240472816356096e-306, 3.16e-322);
        assert_eq!(decimal_grid_count(start, stop, interval), Some(38_805_075));
        assert_eq!(finite_time_rank(stop) - finite_time_rank(start), 39_006_098);
        assert!(uniform_interval_count(start, stop, interval)
            .unwrap_err()
            .contains("representable time resolution"));
        // Crossing the same kind of spacing boundary is not itself invalid.
        for (start, stop, interval, count) in [
            (9007199254740990.0, 9007199254740994.0, 2.0, 2),
            (-9007199254740994.0, -9007199254740990.0, 2.0, 2),
            (0.75, 1.25, 0.25, 2),
            (-1.25, -0.75, 0.25, 2),
        ] {
            assert_eq!(uniform_interval_count(start, stop, interval), Ok(count));
        }
    }

    #[test]
    fn output_sampling_rejects_values_omc_cannot_use() {
        for (flag, value) in [
            ("--number-of-intervals", "0"),
            ("--number-of-intervals", "many"),
            ("--output-interval", "0"),
            ("--output-interval", "-1"),
            ("--output-interval", "NaN"),
        ] {
            assert!(
                output_sampling(&options(&[(flag, value)]), None, 10.0).is_err(),
                "{flag} {value} must be rejected"
            );
        }
        // An interval wider than the run would round to zero output points.
        assert!(output_sampling(&options(&[("--output-interval", "50")]), None, 10.0).is_err());
    }

    #[test]
    fn result_format_selects_the_csv_reader_and_gates_the_filter() {
        let csv_only = options(&[("--result-format", "csv")]);
        let (_, csv) = output_sampling(&csv_only, None, 10.0).unwrap();
        assert!(csv.is_some_and(|csv| csv.variable_filter.is_none()));

        let with_filter = options(&[
            ("--result-format", "csv"),
            ("--variable-filter", "height|velocity"),
        ]);
        let (_, filtered) = output_sampling(&with_filter, None, 10.0).unwrap();
        assert_eq!(filtered.unwrap().variable_filter, Some("height|velocity"));

        let mat_only = options(&[("--result-format", "mat")]);
        let (_, mat) = output_sampling(&mat_only, None, 10.0).unwrap();
        assert!(mat.is_none());

        for invalid in [
            options(&[("--result-format", "hdf5")]),
            options(&[("--variable-filter", "height")]),
        ] {
            assert!(output_sampling(&invalid, None, 10.0).is_err());
        }
    }

    fn simulate_args(extra: &[&str]) -> Vec<String> {
        let mut args = vec![
            "--model".to_owned(),
            "m.mo".to_owned(),
            "--class".to_owned(),
            "M".to_owned(),
        ];
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        args
    }

    #[test]
    fn simulate_accepts_initial_and_result_file_options() {
        // Parsing happens before OMC is discovered, so valid options get past the
        // argument checks (and only then fail on the missing model file).
        for extra in [
            &["--initial", "height=1.5,velocity=3"][..],
            &["--result-file", "run1"][..],
            &["--result-file", "run1", "--result-format", "csv"][..],
            &[
                "--parameters",
                "restitution=0.6",
                "--initial",
                "height=2",
                "--result-file",
                "run1",
            ][..],
        ] {
            let error = simulate(&simulate_args(extra)).unwrap_err().to_string();
            assert!(
                error.contains("not readable"),
                "{extra:?} must be accepted by option parsing, got: {error}"
            );
        }
    }

    #[test]
    fn simulate_rejects_bad_initial_values_and_result_file_names() {
        let directory =
            std::env::temp_dir().join(format!("omola-simulate-options-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let model = directory.join("Empty.mo");
        std::fs::write(&model, "model Empty end Empty;").unwrap();
        let run = |extra: &[&str]| {
            let mut args = vec![
                "--model".to_owned(),
                model.display().to_string(),
                "--class".to_owned(),
                "Empty".to_owned(),
            ];
            args.extend(extra.iter().map(|arg| (*arg).to_owned()));
            simulate(&args).unwrap_err().to_string()
        };
        for invalid in ["../x", "a/b", "", "<undefined>", "run1.mat"] {
            let error = run(&["--result-file", invalid]);
            assert!(error.contains("result file name"), "{invalid:?}: {error}");
        }
        for invalid in [
            "",
            "height",
            "height=abc",
            "height=NaN",
            "height=inf",
            "x;print(1)=2",
            "<undefined>=1",
            "height=1,height=2",
        ] {
            let error = run(&["--initial", invalid]);
            assert!(
                error.contains("--initial") || error.contains("start value"),
                "{invalid:?}: {error}"
            );
        }
        let both = run(&[
            "--parameters",
            "restitution=0.6",
            "--initial",
            "restitution=0.5",
        ]);
        assert!(
            both.contains("both as a parameter and as a start value"),
            "{both}"
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn translate_accepts_only_its_own_options() {
        let directory =
            std::env::temp_dir().join(format!("omola-translate-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let model = directory.join("Empty.mo");
        std::fs::write(&model, "model Empty end Empty;").unwrap();
        // The argument parser must accept `translate` before OMC is ever discovered.
        let error = translate(&[
            "--model".into(),
            model.display().to_string(),
            "--class".into(),
            "Empty".into(),
            "--stop-time".into(),
            "1".into(),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("unknown or unsupported option"));
        let error = translate(&["--model".into(), model.display().to_string()]).unwrap_err();
        assert!(error.to_string().contains("missing --class"));
        let missing = translate(&[
            "--model".into(),
            directory.join("absent.mo").display().to_string(),
            "--class".into(),
            "Empty".into(),
        ])
        .unwrap_err();
        assert!(missing.to_string().contains("not readable"));
        std::fs::remove_dir_all(directory).ok();
    }
}
