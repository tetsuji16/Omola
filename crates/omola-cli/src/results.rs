use omola_core::{BackendError, CommandResult, Omc};
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Serialize)]
pub struct RunMetadata {
    schema_version: u32,
    started_at_unix_ms: u128,
    completed_at_unix_ms: u128,
    tool: String,
    tool_version: String,
    backend: String,
    backend_version: String,
    model: Option<String>,
    /// For MOS sessions only: ordered files requested for this invocation.
    #[serde(skip_serializing_if = "Option::is_none")]
    requested_sources: Option<Vec<String>>,
    class: String,
    parameters: Vec<String>,
    /// Dymola `initialNames`/`initialValues` start values applied with `-override`.
    initial: Vec<String>,
    /// Values actually observed at the first stored MAT sample, not echoed inputs.
    override_observations: Vec<OverrideObservation>,
    output_result_file: String,
    /// File name of `output_result_file`, which is `NAME.mat`/`NAME.csv` for `--result-file`.
    result_file_name: String,
    solver_settings: String,
    units: String,
}

#[derive(Debug, Serialize)]
struct OverrideObservation {
    name: String,
    kind: &'static str,
    requested: String,
    observed_value: Option<f64>,
    observed_time: Option<f64>,
    source: &'static str,
}

fn observe_overrides(
    path: &Path,
    parameters: &[(String, String)],
    initial: &[(String, String)],
) -> Vec<OverrideObservation> {
    if parameters.is_empty() && initial.is_empty() {
        return Vec::new();
    }
    let names: Vec<String> = parameters
        .iter()
        .chain(initial)
        .map(|(name, _)| name.clone())
        .collect();
    let trajectory = match extension(path).as_deref() {
        Some("mat" | "dsres") => omola_core::mat::read_first_samples_file(path, &names).ok(),
        _ => None,
    };
    parameters
        .iter()
        .map(|pair| ("parameter", pair))
        .chain(initial.iter().map(|pair| ("initial", pair)))
        .map(|(kind, (name, requested))| {
            let sample = trajectory.as_ref().and_then(|data| {
                if data.variables.iter().filter(|v| v.name == "time").count() != 1
                    || data.variables.iter().filter(|v| v.name == *name).count() != 1
                {
                    return None;
                }
                let t = *data.time.first()?;
                let v = *data.series(name)?.first()?;
                (t.is_finite() && v.is_finite()).then_some((t, v))
            });
            OverrideObservation {
                name: name.clone(),
                kind,
                requested: requested.clone(),
                observed_value: sample.map(|(_, v)| v),
                observed_time: sample.map(|(t, _)| t),
                source: if sample.is_some() {
                    "mat_first_stored_sample"
                } else {
                    "unavailable"
                },
            }
        })
        .collect()
}

pub fn write_run_metadata(
    result: &CommandResult,
    model: &Path,
    class: &str,
    started_at_unix_ms: u128,
    parameters: &[(String, String)],
    initial: &[(String, String)],
) -> Result<PathBuf, BackendError> {
    write_metadata(
        result,
        Some(
            model
                .canonicalize()
                .unwrap_or_else(|_| model.to_path_buf())
                .display()
                .to_string(),
        ),
        None,
        class,
        started_at_unix_ms,
        parameters,
        initial,
    )
}

pub(crate) fn write_script_run_metadata(
    result: &CommandResult,
    source: &omola_core::SimulationSourceProvenance,
    class: &str,
    started_at_unix_ms: u128,
    parameters: &[(String, String)],
    initial: &[(String, String)],
) -> Result<PathBuf, BackendError> {
    write_metadata(
        result,
        // The source was canonicalized and matched to the input set in the
        // compiler invocation. Preserve that verified path value, rather
        // than resolving the filesystem again while writing the sidecar.
        source.model.as_ref().map(|path| path.display().to_string()),
        Some(&source.requested_sources),
        class,
        started_at_unix_ms,
        parameters,
        initial,
    )
}

fn write_metadata(
    result: &CommandResult,
    model: Option<String>,
    requested_sources: Option<&[PathBuf]>,
    class: &str,
    started_at_unix_ms: u128,
    parameters: &[(String, String)],
    initial: &[(String, String)],
) -> Result<PathBuf, BackendError> {
    let result_path =
        result
            .result_file
            .as_deref()
            .ok_or_else(|| BackendError::InvalidCompilerResponse {
                version: result.omc_version.clone(),
                output: "simulation produced no result file for run metadata".into(),
            })?;
    let metadata_path = result_path.with_extension("json");
    let settings = extract_simulation_options(&result.output).unwrap_or_else(|| {
        "OpenModelica simulation options were not present in compiler output".into()
    });
    let metadata = RunMetadata {
        schema_version: 1,
        started_at_unix_ms,
        completed_at_unix_ms: now_unix_ms(),
        tool: "Omola".into(),
        tool_version: env!("CARGO_PKG_VERSION").into(),
        backend: "OpenModelica Compiler".into(),
        backend_version: result.omc_version.clone(),
        model,
        requested_sources: requested_sources.map(|paths| {
            paths
                .iter()
                .map(|path| path.display().to_string())
                .collect()
        }),
        class: class.into(),
        parameters: parameters
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect(),
        initial: initial
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect(),
        override_observations: observe_overrides(result_path, parameters, initial),
        output_result_file: result_path.display().to_string(),
        result_file_name: result_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
        solver_settings: settings,
        units: "Not reported by the OMC result metadata used by this adapter".into(),
    };
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|error| {
        BackendError::InvalidInput(format!("could not encode run metadata: {error}"))
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&metadata_path)
        .map_err(|error| {
            BackendError::InvalidInput(format!(
                "could not create run metadata {} without overwriting an existing file: {error}",
                metadata_path.display()
            ))
        })?;
    file.write_all(&bytes).map_err(BackendError::Io)?;
    file.write_all(b"\n").map_err(BackendError::Io)?;
    Ok(metadata_path)
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    match command {
        "inspect" if args.len() == 2 => inspect(Path::new(&args[1])),
        "export-csv" => export_csv(&args[1..]),
        "scalar-start" if args.len() == 4 && args[2] == "--variables" => {
            scalar_start(Path::new(&args[1]), &args[3])
        }
        "query" => query(&args[1..]),
        "plot" => plot(&args[1..]),
        _ => Err(usage()),
    }
}

pub(crate) fn inspect(path: &Path) -> Result<String, BackendError> {
    if !path.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "result file does not exist or is not a file: {}",
            path.display()
        )));
    }
    match extension(path).as_deref() {
        Some("csv") => inspect_csv(path),
        Some("mat") => inspect_omc_mat(path),
        Some("dsres") => {
            let data = omola_core::mat::read_trajectory_file(path)
                .map_err(|err| BackendError::InvalidInput(format!("{}: {err}", path.display())))?;
            let variables = data.variables.iter().map(|var| var.name.as_str()).collect::<Vec<_>>();
            Ok(format!(
                "Format: MAT v4 Atrajectory 1.1\nFile: {}\nRows: {}\nVariables: {}\n",
                path.display(), data.time.len(), variables.join(", ")
            ))
        }
        Some(other) => Err(BackendError::InvalidInput(format!(
            "unsupported or ambiguous result format `.{other}`; supported inputs are `.mat`, MAT-backed `.dsres`, and Omola CSV"
        ))),
        None => Err(BackendError::InvalidInput(
            "result file has no extension; format is ambiguous (expected .csv or .mat)".into(),
        )),
    }
}

fn inspect_csv(path: &Path) -> Result<String, BackendError> {
    let data = omola_core::mat::read_csv_trajectory_file(path).map_err(|error| {
        BackendError::InvalidInput(format!("invalid CSV {}: {}", path.display(), error.0))
    })?;
    Ok(format!(
        "Format: Omola CSV\nFile: {}\nRows: {}\nTime column: time\nVariables: {}\nMissing values: rejected\nUnits: not available in CSV\n",
        path.display(),
        data.time.len(),
        data.variables.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")
    ))
}

fn inspect_omc_mat(path: &Path) -> Result<String, BackendError> {
    // Keep the OMC inspection output, but never let it reinterpret corrupt
    // metadata in a layout the native reader recognizes.
    omola_core::mat::read_supported_trajectory_file(path, &[])
        .map_err(|err| BackendError::InvalidInput(format!("{}: {err}", path.display())))?;
    let omc = Omc::discover()?;
    let quoted_path = modelica_string(&path.canonicalize()?.to_string_lossy());
    let script = format!(
        "clearMessages();\nfile := \"{quoted_path}\";\nsize := readSimulationResultSize(file);\nvars := readSimulationResultVars(file, false, true);\nprint(\"OMOLA_SIZE:\" + String(size) + \"\\n\");\nfor i in 1:size(vars, 1) loop print(\"OMOLA_VAR:\" + vars[i] + \"\\n\"); end for;\n"
    );
    let response = omc.run_script(&script)?;
    let size = response
        .output
        .lines()
        .find_map(|line| line.trim().strip_prefix("OMOLA_SIZE:"))
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|size| *size > 0)
        .ok_or_else(|| BackendError::InvalidCompilerResponse {
            version: response.omc_version.clone(),
            output: response.output.clone(),
        })?;
    let variables: Vec<_> = response
        .output
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("OMOLA_VAR:"))
        .map(str::to_owned)
        .collect();
    if variables.is_empty() {
        return Err(BackendError::InvalidCompilerResponse {
            version: response.omc_version,
            output: response.output,
        });
    }
    let metadata = metadata_sidecar(path);
    Ok(format!(
        "Format: OpenModelica MAT result\nFile: {}\nOMC: {}\nRows: {size}\nVariables: {}\nRun metadata: {}\nUnits: not exposed by the current result inspection path\n",
        path.display(),
        response.omc_version,
        variables.join(", "),
        if metadata.is_file() { metadata.display().to_string() } else { "missing".into() }
    ))
}

/// Legacy comma lists resolve against actual names; --variable names are
/// literal, with no splitting or trimming.
#[derive(Default)]
struct VariableOptions {
    list: Option<String>,
    exact: Vec<String>,
}
impl VariableOptions {
    fn add(&mut self, flag: &str, value: &str) -> Result<(), BackendError> {
        match flag {
            "--variables" if self.exact.is_empty() && self.list.is_none() => {
                self.list = Some(value.to_owned())
            }
            "--variable" if self.list.is_none() => self.exact.push(value.to_owned()),
            _ => {
                return Err(BackendError::InvalidInput(
                    "use one --variables comma list OR repeated --variable exact names, not both"
                        .into(),
                ))
            }
        }
        Ok(())
    }
    fn finish(self) -> Result<VariableSelection, BackendError> {
        let selection = match self.list {
            Some(list) => VariableSelection {
                names: list.split(',').map(str::to_owned).collect(),
                list: Some(list),
            },
            None => VariableSelection {
                names: self.exact,
                list: None,
            },
        };
        if selection.names.is_empty() || selection.names.iter().any(String::is_empty) {
            return Err(BackendError::InvalidInput(
                "select at least one nonempty variable name".into(),
            ));
        }
        Ok(selection)
    }
}

struct VariableSelection {
    names: Vec<String>,
    list: Option<String>,
}
impl VariableSelection {
    fn exact(names: &[String]) -> Self {
        Self {
            names: names.to_vec(),
            list: None,
        }
    }
    /// Selected MAT decoding includes every matching column; ambiguity
    /// checks need not expand all unrelated parameter series.
    fn candidates(&self) -> Vec<String> {
        let mut names = self.names.clone();
        if let Some(list) = &self.list {
            names.extend(self.names.iter().map(|name| name.trim().to_owned()));
            if list.contains(',') {
                names.push(list.clone());
            }
        }
        names
    }
    fn resolve(&self, available: &[&str], allow_time: bool) -> Result<Vec<String>, BackendError> {
        let count = |name: &str| available.iter().filter(|found| **found == name).count();
        if self
            .list
            .as_ref()
            .is_some_and(|list| list.contains(',') && count(list) > 0)
        {
            return Err(BackendError::InvalidInput("ambiguous --variables comma list matches a literal column; use repeated --variable exact names".into()));
        }
        let mut selected = Vec::new();
        for raw in &self.names {
            let raw_count = count(raw);
            let trimmed = raw.trim();
            let trimmed_count = if self.list.is_some() && trimmed != raw && !trimmed.is_empty() {
                count(trimmed)
            } else {
                0
            };
            if raw_count > 1 || trimmed_count > 1 || raw_count > 0 && trimmed_count > 0 {
                return Err(BackendError::InvalidInput(format!("ambiguous result variable `{raw}`; use --variable with a unique exact column name")));
            }
            let name = if raw_count == 1 {
                raw.as_str()
            } else if trimmed_count == 1 {
                trimmed
            } else {
                return Err(BackendError::InvalidInput(format!(
                    "result has no variable `{raw}`"
                )));
            };
            if (!allow_time && name == "time") || selected.iter().any(|prior| prior == name) {
                return Err(BackendError::InvalidInput(format!(
                    "result variable `{name}` is reserved or repeated"
                )));
            }
            selected.push(name.to_owned());
        }
        Ok(selected)
    }
    /// OMC fallback interpolates identifiers into an expression. Arbitrary
    /// literal names are supported only by native decoding.
    fn validate_fallback(&self) -> Result<(), BackendError> {
        if self.names.iter().any(|name| {
            let name = if self.list.is_some() {
                name.trim()
            } else {
                name
            };
            !valid_variable(name) || name == "time"
        }) {
            return Err(BackendError::InvalidInput("OpenModelica MAT fallback requires simple Modelica result identifiers; arbitrary literal names require native decoding".into()));
        }
        Ok(())
    }
}
fn selection_prefix(args: &[String]) -> Result<(VariableSelection, &[String]), BackendError> {
    let mut options = VariableOptions::default();
    let mut i = 0;
    while args
        .get(i)
        .is_some_and(|flag| matches!(flag.as_str(), "--variables" | "--variable"))
    {
        let value = args.get(i + 1).ok_or_else(usage)?;
        options.add(&args[i], value)?;
        i += 2;
    }
    Ok((options.finish()?, &args[i..]))
}
fn available_names(data: &omola_core::mat::TrajectoryResult) -> Vec<&str> {
    data.variables.iter().map(|v| v.name.as_str()).collect()
}
fn export_csv(args: &[String]) -> Result<String, BackendError> {
    let source = PathBuf::from(args.first().ok_or_else(usage)?);
    let (selection, tail) = selection_prefix(&args[1..])?;
    if tail.len() != 2 || tail[0] != "--output" {
        return Err(usage());
    }
    let format = extension(&source);
    let is_dsres = format.as_deref() == Some("dsres");
    let is_csv = format.as_deref() == Some("csv");
    if !is_dsres && !is_csv && format.as_deref() != Some("mat") {
        return Err(BackendError::InvalidInput(
            "CSV export requires a .csv, .mat or MAT-backed .dsres trajectory".into(),
        ));
    }
    if !source.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "result file does not exist: {}",
            source.display()
        )));
    }
    let destination = PathBuf::from(&tail[1]);
    if extension(&destination).as_deref() != Some("csv") {
        return Err(BackendError::InvalidInput(
            "CSV export output path must use the .csv extension".into(),
        ));
    }
    if destination.exists() {
        return Err(BackendError::InvalidInput(format!(
            "refusing to overwrite existing CSV: {}",
            destination.display()
        )));
    }

    let trajectory = if is_csv {
        omola_core::mat::read_csv_trajectory_file(&source).map(Some)
    } else if is_dsres {
        omola_core::mat::read_selected_trajectory_file(&source, &selection.candidates()).map(Some)
    } else {
        omola_core::mat::read_supported_trajectory_file(&source, &selection.candidates())
    }
    .map_err(|err| BackendError::InvalidInput(format!("{}: {err}", source.display())))?;
    let mut csv = String::new();
    let (variables, row_count, method) = match trajectory {
        Some(trajectory) => {
            let variables = selection.resolve(&available_names(&trajectory), false)?;
            write_result_headers(&mut csv, &variables);
            let rows = write_native_trajectory_rows(&mut csv, &source, &variables, &trajectory)?;
            (
                variables,
                rows,
                if is_csv {
                    "Native CSV decoding preserves stored sample precision"
                } else {
                    "Native MAT decoding preserves stored sample precision"
                },
            )
        }
        None => {
            selection.validate_fallback()?;
            let omc = Omc::discover()?;
            let source_path = modelica_string(&source.canonicalize()?.to_string_lossy());
            let available = read_mat_variables(&omc, &source_path)?;
            let variables = selection.resolve(
                &available.iter().map(String::as_str).collect::<Vec<_>>(),
                false,
            )?;
            if variables.iter().any(|name| !valid_variable(name)) {
                return Err(BackendError::InvalidInput(
                    "OpenModelica MAT fallback cannot safely select an arbitrary literal name"
                        .into(),
                ));
            }
            let rows = read_mat_rows(&omc, &source_path, &variables)?;
            write_result_headers(&mut csv, &variables);
            for row in &rows {
                write_csv_record(&mut csv, row);
            }
            (
                variables,
                rows.len(),
                "OpenModelica fallback may round stored sample values",
            )
        }
    };
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not create CSV output directory {}: {error}",
            parent.display()
        ))
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
        .map_err(|error| {
            BackendError::InvalidInput(format!(
                "could not create CSV output {} without overwriting: {error}",
                destination.display()
            ))
        })?;
    file.write_all(csv.as_bytes()).map_err(BackendError::Io)?;
    Ok(format!(
        "Exported {row_count} rows and {} variables to {}\n{method}. Units are not available in CSV.\n",
        variables.len(),
        destination.display()
    ))
}

fn write_result_headers(csv: &mut String, names: &[String]) {
    let mut headers = vec!["time".to_owned()];
    headers.extend(names.iter().cloned());
    write_csv_record(csv, &headers);
}
fn missing_variable(source: &Path, variable: &str) -> BackendError {
    BackendError::InvalidInput(format!(
        "result variable `{variable}` is missing from {}",
        source.display()
    ))
}

fn write_native_trajectory_rows(
    csv: &mut String,
    source: &Path,
    variables: &[String],
    trajectory: &omola_core::mat::TrajectoryResult,
) -> Result<usize, BackendError> {
    if trajectory.time.is_empty() {
        return Err(BackendError::InvalidInput(
            "MAT trajectory has no samples".into(),
        ));
    }
    validate_time_values(trajectory.time.iter().copied()).map_err(BackendError::InvalidInput)?;
    let series: Vec<&[f64]> = variables
        .iter()
        .map(|variable| {
            trajectory
                .series(variable)
                .ok_or_else(|| missing_variable(source, variable))
        })
        .collect::<Result<_, _>>()?;
    let rows = trajectory.time.len();
    for (&values, variable) in series.iter().zip(variables) {
        if values.len() != rows || values.iter().any(|value| !value.is_finite()) {
            return Err(BackendError::InvalidInput(format!(
                "result variable `{variable}` must have a finite value at each time sample"
            )));
        }
    }
    for (index, time) in trajectory.time.iter().enumerate() {
        let row: Vec<String> = std::iter::once(*time)
            .chain(series.iter().map(|values| values[index]))
            .map(|value| format!("{value:.17e}"))
            .collect();
        write_csv_record(csv, &row);
    }
    Ok(rows)
}

/// Export explicitly selected observed scalars, not an integrator checkpoint.
fn scalar_start(source: &Path, names: &str) -> Result<String, BackendError> {
    use omola_core::mat::{self, EventSide, Interpolation};
    let names: Vec<String> = names.split(',').map(str::to_owned).collect();
    let data = match extension(source).as_deref() {
        Some("mat" | "dsres") => mat::read_scalar_start_file(source, &names),
        Some("csv") => mat::read_csv_trajectory_file(source),
        _ => return Err(usage()),
    }
    .map_err(|error| BackendError::InvalidInput(error.to_string()))?;
    let time = *data
        .time
        .last()
        .ok_or_else(|| BackendError::InvalidInput("no final sample".into()))?;
    // Reject an ambiguous terminal event instead of silently guessing which
    // side constitutes the requested restart. Identical selected values are OK.
    let after = data
        .sample_at(&names, &[time], EventSide::After, Interpolation::Hold)
        .map_err(|error| BackendError::InvalidInput(error.to_string()))?;
    let first = data.time.partition_point(|&t| t < time);
    let mut initial = Vec::new();
    for name in &names {
        let index = after.index_of(name).expect("validated by sample_at");
        if after.variables[index].is_parameter {
            return Err(BackendError::InvalidInput(format!(
                "parameter `{name}` is not a state start value"
            )));
        }
        let value = after.values[index][0];
        if data.series(name).expect("validated by sample_at")[first..]
            .iter()
            .any(|v| v.to_bits() != value.to_bits())
        {
            return Err(BackendError::InvalidInput(format!(
                "ambiguous final event for `{name}`: terminal samples differ"
            )));
        }
        initial.push((name.clone(), value.to_string()));
    }
    omola_core::validate_numeric_overrides(&initial, "start value")?;
    let overrides = initial
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    Ok(serde_json::json!({"kind":"explicit-scalar-starts","start_time":time.to_string(),"initial":overrides}).to_string())
}

/// Query native trajectories without the lossy OMC textual fallback.
fn query(args: &[String]) -> Result<String, BackendError> {
    use omola_core::mat::{self, EventSide, Interpolation};
    let source = Path::new(args.first().ok_or_else(usage)?);
    let (selection, args) = selection_prefix(&args[1..])?;
    if ![4, 6, 8].contains(&args.len()) || args[0] != "--output" {
        return Err(usage());
    }
    let output = Path::new(&args[1]);
    if extension(output).as_deref() != Some("csv") {
        return Err(BackendError::InvalidInput(
            "query output must use .csv".into(),
        ));
    }
    let data = match extension(source).as_deref() {
        Some("mat" | "dsres") => {
            mat::read_selected_trajectory_file(source, &selection.candidates())
        }
        Some("csv") => mat::read_csv_trajectory_file(source),
        _ => return Err(usage()),
    }
    .map_err(|e| BackendError::InvalidInput(e.to_string()))?;
    let names = selection.resolve(&available_names(&data), false)?;
    let parse_times = |raw: &str| {
        raw.split(',')
            .map(|s| {
                s.parse::<f64>()
                    .map_err(|_| BackendError::InvalidInput(format!("invalid time `{s}`")))
            })
            .collect::<Result<Vec<_>, _>>()
    };
    // --range consumes two inclusive endpoints; --at requires an event side.
    let result = match args.get(2).map(String::as_str) {
        Some("--range") if args.len() == 4 => {
            let t = parse_times(&args[3])?;
            if t.len() != 2 {
                return Err(usage());
            }
            data.window(&names, t[0], t[1])
        }
        Some("--at") if (args.len() == 6 || args.len() == 8) && args[4] == "--event-side" => {
            let side = match args[5].as_str() {
                "before" => EventSide::Before,
                "after" => EventSide::After,
                _ => return Err(usage()),
            };
            let interpolation = match args.get(6..).unwrap_or(&[]) {
                [] => Interpolation::Linear,
                [option, mode] if option == "--interpolation" && mode == "linear" => {
                    Interpolation::Linear
                }
                [option, mode] if option == "--interpolation" && mode == "hold" => {
                    Interpolation::Hold
                }
                _ => return Err(usage()),
            };
            data.sample_at(&names, &parse_times(&args[3])?, side, interpolation)
        }
        _ => return Err(usage()),
    }
    .map_err(|e| BackendError::InvalidInput(e.to_string()))?;
    let mut csv = String::new();
    write_result_headers(&mut csv, &names);
    let count = write_native_trajectory_rows(&mut csv, source, &names, &result)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|e| {
            BackendError::InvalidInput(format!(
                "cannot create query output {}: {e}",
                output.display()
            ))
        })?;
    file.write_all(csv.as_bytes())?;
    Ok(format!("Exported {count} rows to {}\n", output.display()))
}

fn read_mat_variables(omc: &Omc, source: &str) -> Result<Vec<String>, BackendError> {
    let script = format!(
        "clearMessages();\nvars := readSimulationResultVars(\"{source}\", false, true);\nfor i in 1:size(vars, 1) loop print(\"OMOLA_VAR:\" + vars[i] + \"\\n\"); end for;\n"
    );
    let response = omc.run_script(&script)?;
    let variables: Vec<String> = response
        .output
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("OMOLA_VAR:"))
        .map(str::to_owned)
        .collect();
    if variables.is_empty() {
        return Err(BackendError::InvalidCompilerResponse {
            version: response.omc_version,
            output: response.output,
        });
    }
    Ok(variables)
}

fn read_mat_rows(
    omc: &Omc,
    source: &str,
    variables: &[String],
) -> Result<Vec<Vec<String>>, BackendError> {
    if variables
        .iter()
        .any(|name| !valid_variable(name) || name == "time")
    {
        return Err(BackendError::InvalidInput(
            "OpenModelica MAT fallback requires simple Modelica result identifiers".into(),
        ));
    }
    let mut requested = vec!["time".to_owned()];
    requested.extend(variables.iter().cloned());
    let variable_list = requested.join(",");
    let script = format!(
        // OMC 1.27.1's String formatter has a 20-character buffer; 16-digit
        // output still overflows for some event values. Thirteen digits stays
        // within the buffer for the tested eventful model; CSV's own parser
        // still preserves full f64 precision for values already in CSV.
        "clearMessages();\nfile := \"{source}\";\nn := readSimulationResultSize(file);\ndata := OpenModelica.Scripting.readSimulationResult(file, {{{variable_list}}}, n);\nfor i in 1:n loop print(\"OMOLA_ROW:\"); for j in 1:size(data, 1) loop if j > 1 then print(\",\"); end if; print(String(data[j,i], significantDigits=13)); end for; print(\"\\n\"); end for;\n"
    );
    let response = omc.run_script(&script)?;
    let rows: Vec<Vec<String>> = response
        .output
        .lines()
        .filter_map(|line| line.trim().strip_prefix("OMOLA_ROW:"))
        .map(|line| line.split(',').map(str::to_owned).collect())
        .collect();
    if rows.is_empty() || rows.iter().any(|row| row.len() != requested.len()) {
        return Err(BackendError::InvalidCompilerResponse {
            version: response.omc_version,
            output: response.output,
        });
    }
    let parsed: Result<Vec<Vec<f64>>, _> = rows
        .iter()
        .map(|row| row.iter().map(|value| value.parse::<f64>()).collect())
        .collect();
    let parsed = parsed.map_err(|_| BackendError::InvalidCompilerResponse {
        version: response.omc_version.clone(),
        output: response.output.clone(),
    })?;
    validate_time_values(parsed.iter().map(|row| row[0])).map_err(BackendError::InvalidInput)?;
    Ok(parsed
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|value| format!("{value:.17e}"))
                .collect()
        })
        .collect())
}

fn validate_time_values(values: impl IntoIterator<Item = f64>) -> Result<(), String> {
    let mut previous = f64::NEG_INFINITY;
    for time in values {
        if !time.is_finite() || time < previous {
            return Err("time values must be finite and monotonic non-decreasing".into());
        }
        previous = time;
    }
    Ok(())
}

fn write_csv_record(output: &mut String, fields: &[String]) {
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        if field.contains([',', '"', '\n', '\r']) {
            output.push('"');
            output.push_str(&field.replace('"', "\"\""));
            output.push('"');
        } else {
            output.push_str(field);
        }
    }
    output.push('\n');
}

fn extract_simulation_options(output: &str) -> Option<String> {
    let marker = "simulationOptions = \"";
    let start = output.find(marker)? + marker.len();
    let end = output[start..].find('"')? + start;
    Some(output[start..end].to_owned())
}

/// `results plot FILE --variables x,y --output FILE.svg [--width PX] [--height PX]`.
fn plot(args: &[String]) -> Result<String, BackendError> {
    let Some(source) = args.first() else {
        return Err(usage());
    };
    let mut variables = VariableOptions::default();
    let (mut output, mut width, mut height) = (None, None, None);
    let mut index = 1;
    while index < args.len() {
        let option = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {option}")))?;
        if matches!(option, "--variables" | "--variable") {
            variables.add(option, value)?;
            index += 2;
            continue;
        }
        let slot = match option {
            "--output" => &mut output,
            "--width" => &mut width,
            "--height" => &mut height,
            _ => return Err(usage()),
        };
        if slot.replace(value.clone()).is_some() {
            return Err(BackendError::InvalidInput(format!(
                "option repeated: {option}"
            )));
        }
        index += 2;
    }
    let output = output.ok_or_else(usage)?;
    let variables = variables.finish()?;
    let size = |value: Option<String>, default: u32, name: &str| -> Result<u32, BackendError> {
        value.map_or(Ok(default), |value| {
            value.parse().map_err(|_| {
                BackendError::InvalidInput(format!("--{name} must be a whole number of pixels"))
            })
        })
    };
    let (default_width, default_height) = omola_core::plot::DEFAULT_SIZE;
    let size = (
        size(width, default_width, "width")?,
        size(height, default_height, "height")?,
    );
    let output = PathBuf::from(output);
    if output.exists() {
        return Err(BackendError::InvalidInput(format!(
            "refusing to overwrite existing plot: {}",
            output.display()
        )));
    }
    plot_selected(Path::new(source), &variables, &output, size)
}

/// Draw `variables` from a `.mat` or `.csv` result into an SVG file, replacing it if present.
pub(crate) fn plot_to_svg(
    source: &Path,
    variables: &[String],
    output: &Path,
    (width, height): (u32, u32),
) -> Result<String, BackendError> {
    plot_selected(
        source,
        &VariableSelection::exact(variables),
        output,
        (width, height),
    )
}
fn plot_selected(
    source: &Path,
    selection: &VariableSelection,
    output: &Path,
    (width, height): (u32, u32),
) -> Result<String, BackendError> {
    if extension(output).as_deref() != Some("svg") {
        return Err(BackendError::InvalidInput(format!(
            "plot output {} must use the .svg extension; PNG and other image formats are not supported",
            output.display()
        )));
    }
    if !source.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "result file does not exist: {}",
            source.display()
        )));
    }
    let read = match extension(source).as_deref() {
        Some("mat" | "dsres") => omola_core::mat::read_trajectory_file,
        Some("csv") => omola_core::mat::read_csv_trajectory_file,
        _ => {
            let message = format!(
                "cannot plot {}: supported results are .mat, MAT-backed .dsres, and .csv",
                source.display()
            );
            return Err(BackendError::InvalidInput(message));
        }
    };
    let result = read(source).map_err(|error| BackendError::InvalidInput(error.to_string()))?;
    let variables = selection.resolve(&available_names(&result), true)?;
    let svg =
        omola_core::plot::render_svg(&result, &variables, width, height).map_err(|error| {
            BackendError::InvalidInput(format!("cannot plot {}: {error}", source.display()))
        })?;
    if let Some(parent) = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| {
            BackendError::InvalidInput(format!(
                "could not create plot output directory {}: {error}",
                parent.display()
            ))
        })?;
    }
    fs::write(output, svg).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not write plot {}: {error}",
            output.display()
        ))
    })?;
    Ok(format!(
        "Plotted {} against time from {} to {} ({width}x{height} SVG)\n",
        variables.join(", "),
        source.display(),
        output.display()
    ))
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
}

fn metadata_sidecar(path: &Path) -> PathBuf {
    path.with_extension("json")
}

fn modelica_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn valid_variable(value: &str) -> bool {
    value.split('.').all(|part| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
            && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
    })
}

fn now_unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn usage() -> BackendError {
    BackendError::InvalidInput(
        "usage: results scalar-start FILE --variables x,y | results query FILE [--variables x,y | --variable NAME ...] --output FILE.csv --range START,END | results query FILE [--variables x,y | --variable NAME ...] --output FILE.csv --at T,T --event-side before|after [--interpolation linear|hold] | results inspect FILE.csv|FILE.mat | results export-csv FILE.mat|FILE.csv [--variables x,y | --variable NAME ...] --output FILE.csv | results plot FILE.mat|FILE.csv [--variables x,y | --variable NAME ...] --output FILE.svg [--width PX] [--height PX]".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_round_trip_handles_quoted_headers_and_full_precision() {
        let mut text = String::new();
        write_csv_record(
            &mut text,
            &["time".into(), "plant, output".into(), "a\"b".into()],
        );
        write_csv_record(
            &mut text,
            &[
                "0.00000000000000000e0".into(),
                "1.23456789012345670e0".into(),
                "2".into(),
            ],
        );
        let data = omola_core::mat::read_csv_trajectory(&text).unwrap();
        assert_eq!(
            data.variables
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>(),
            ["plant, output", "a\"b"]
        );
        assert_eq!(data.time, [0.0]);
        assert_eq!(data.series("plant, output").unwrap(), [1.2345678901234567]);
    }

    #[test]
    fn native_mat_csv_keeps_precision_and_both_event_rows() {
        use omola_core::mat::{read_csv_trajectory, ResultVariable, TrajectoryResult};

        let value = 1.2345678901234567;
        let result = TrajectoryResult {
            variables: vec![ResultVariable {
                name: "state".into(),
                description: "State".into(),
                is_parameter: false,
            }],
            time: vec![0.0, 1.0, 1.0],
            values: vec![vec![2.0, -value, value]],
        };
        let mut csv = "time,state\n".to_owned();
        assert_eq!(
            write_native_trajectory_rows(&mut csv, Path::new("in.mat"), &["state".into()], &result)
                .unwrap(),
            3
        );
        let round_trip = read_csv_trajectory(&csv).unwrap();
        assert_eq!(round_trip.time, result.time);
        assert_eq!(round_trip.series("state"), result.series("state"));
    }

    #[test]
    fn csv_missing_values_and_non_monotonic_time_are_rejected() {
        for invalid in ["time,x\n0,\n", "time,x\n0,1\n2,3\n1,4\n"] {
            let error = omola_core::mat::read_csv_trajectory(invalid).unwrap_err().0;
            assert!(error.contains("missing") || error.contains("monotonic"));
        }
    }

    #[test]
    fn quoted_names_and_crlf_are_parsed() {
        let parsed =
            omola_core::mat::read_csv_trajectory("time,\"long, name\"\r\n0,1\r\n").unwrap();
        assert_eq!(parsed.series("long, name").unwrap(), [1.0]);
    }

    #[test]
    fn script_sidecar_keeps_verified_path_value_without_a_second_resolution() {
        let dir = omola_core::TempDir::new_in(&std::env::temp_dir(), "omola-source-value").unwrap();
        let model = dir.path().join("M.mo");
        fs::write(&model, "model M end M;").unwrap();
        let canonical = model.canonicalize().unwrap();
        // Synthetic path spelling makes a second canonicalize distinguishable
        // in this serializer test; real core provenance is already canonical.
        let reported = dir.path().join(".").join("M.mo");
        let reported_text = reported.display().to_string();
        assert_ne!(reported_text, canonical.display().to_string());
        let result = |name: &str| CommandResult {
            omc_version: "Fake OMC 1.27.1".into(),
            output: String::new(),
            result_file: Some(dir.path().join(name)),
        };
        let script = write_script_run_metadata(
            &result("script.mat"),
            &omola_core::SimulationSourceProvenance {
                model: Some(reported.clone()),
                requested_sources: vec![reported.clone()],
            },
            "M",
            0,
            &[],
            &[],
        )
        .unwrap();
        let legacy =
            write_run_metadata(&result("direct.mat"), &reported, "M", 0, &[], &[]).unwrap();
        let script: serde_json::Value = serde_json::from_slice(&fs::read(script).unwrap()).unwrap();
        let legacy: serde_json::Value = serde_json::from_slice(&fs::read(legacy).unwrap()).unwrap();
        assert_eq!(script["model"], reported_text);
        assert_eq!(
            script["requested_sources"],
            serde_json::json!([reported_text])
        );
        assert_eq!(legacy["model"], canonical.display().to_string());
        assert!(legacy.get("requested_sources").is_none());
    }

    #[test]
    fn run_sidecar_records_requested_parameter_overrides() {
        let dir = std::env::temp_dir().join(format!(
            "omola-metadata-test-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        fs::create_dir(&dir).unwrap();
        let result_file = dir.join("sample_res.mat");
        use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
        let variables = ["time", "gravity", "height"]
            .into_iter()
            .map(|name| ResultVariable {
                name: name.into(),
                description: String::new(),
                is_parameter: name == "gravity",
            })
            .collect();
        let original = write_trajectory(&TrajectoryResult {
            variables,
            time: vec![0.4, 0.4, 1.0],
            values: vec![vec![0.4, 0.4, 1.0], vec![10.0; 3], vec![2.0, 3.0, 4.0]],
        })
        .unwrap();
        fs::write(&result_file, &original).unwrap();
        let result = CommandResult {
            omc_version: "OpenModelica 1.27.1".into(),
            output: "simulationOptions = \"stopTime = 1.0\"".into(),
            result_file: Some(result_file),
        };
        let path = write_run_metadata(
            &result,
            Path::new("model.mo"),
            "Demo",
            now_unix_ms(),
            &[("gravity".into(), "9.81".into())],
            &[("height".into(), "1.5".into())],
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["parameters"][0], "gravity=9.81");
        assert_eq!(json["initial"][0], "height=1.5");
        assert_eq!(
            json["override_observations"][0]["source"],
            "mat_first_stored_sample"
        );
        assert_eq!(json["override_observations"][0]["requested"], "9.81");
        assert_eq!(json["override_observations"][0]["observed_value"], 10.0);
        assert_eq!(json["override_observations"][1]["kind"], "initial");
        assert_eq!(json["override_observations"][1]["observed_value"], 2.0);
        assert_eq!(json["override_observations"][1]["observed_time"], 0.4);
        let old_sidecar = fs::read(&path).unwrap();
        assert!(write_run_metadata(
            &result,
            Path::new("model.mo"),
            "Demo",
            now_unix_ms(),
            &[],
            &[]
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), old_sidecar);
        let unavailable = observe_overrides(
            result.result_file.as_deref().unwrap(),
            &[("absent".into(), "1".into())],
            &[],
        );
        assert_eq!(unavailable[0].source, "unavailable");
        assert!(unavailable[0].observed_value.is_none());
        assert_eq!(
            fs::read(result.result_file.as_deref().unwrap()).unwrap(),
            original
        );
        assert_eq!(json["result_file_name"], "sample_res.mat");
        let input = [("gravity".into(), "9.81".into())];
        let corrupted = dir.join("corrupted.mat");
        fs::write(&corrupted, b"not a MAT file").unwrap();
        assert_eq!(
            observe_overrides(&corrupted, &input, &[])[0].source,
            "unavailable"
        );
        let too_large = dir.join("large.mat");
        fs::write(&too_large, &original).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&too_large).unwrap();
        file.set_len(16 * 1024 * 1024 + 1).unwrap();
        assert_eq!(
            observe_overrides(&too_large, &input, &[])[0].source,
            "unavailable"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clipped_plot_never_replaces_previous_svg_or_creates_new_output() {
        let dir = omola_core::TempDir::new_in(&std::env::temp_dir(), "omola-legend-fit").unwrap();
        let csv = dir.path().join("result.csv");
        let names: Vec<_> = (0..20).map(|i| format!("x{i}")).collect();
        let row = (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        fs::write(
            &csv,
            format!("time,{}\n0,{row}\n1,{row}\n", names.join(",")),
        )
        .unwrap();
        let previous = dir.path().join("previous.svg");
        plot_to_svg(&csv, &names, &previous, (640, 250)).unwrap();
        let original = fs::read(&previous).unwrap();
        let new_output = dir.path().join("new/plot.svg");
        for output in [&previous, &new_output] {
            let error = plot_to_svg(&csv, &names, output, (640, 150)).unwrap_err();
            assert!(error.to_string().contains("legend and chart"), "{error}");
        }
        assert_eq!(fs::read(previous).unwrap(), original);
        assert!(!new_output.exists());
        assert!(!new_output.parent().unwrap().exists());
    }

    #[test]
    fn plot_writes_svg_from_csv_and_names_missing_variables() {
        let dir = std::env::temp_dir().join(format!("omola-plot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("result.csv");
        fs::write(&csv, "time,x,y\n0,1,0\n0.5,0.5,0.25\n1,0.25,1\n").unwrap();
        let svg = dir.join("out/plot.svg");
        let arg = |text: &str| text.to_owned();
        let message = plot(&[
            arg(csv.to_str().unwrap()),
            arg("--variables"),
            arg("x,y"),
            arg("--output"),
            arg(svg.to_str().unwrap()),
            arg("--width"),
            arg("800"),
        ])
        .unwrap();
        assert!(message.contains("800x400 SVG"));
        let text = fs::read_to_string(&svg).unwrap();
        assert_eq!(text.matches("<polyline").count(), 2);

        let again = plot(&[
            arg(csv.to_str().unwrap()),
            arg("--variables"),
            arg("x"),
            arg("--output"),
            arg(svg.to_str().unwrap()),
        ])
        .unwrap_err();
        assert!(again.to_string().contains("refusing to overwrite"));

        let missing =
            plot_to_svg(&csv, &[arg("x"), arg("z")], &dir.join("m.svg"), (640, 400)).unwrap_err();
        assert!(missing.to_string().contains("result has no variable `z`"));
        let png = plot_to_svg(&csv, &[arg("x")], &dir.join("m.png"), (640, 400)).unwrap_err();
        assert!(png.to_string().contains("must use the .svg extension"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
