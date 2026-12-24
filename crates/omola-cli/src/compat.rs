use omola_core::{BackendError, CommandResult, Omc, SimulationConfig};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Deserialize)]
struct Manifest {
    schema_version: u32,
    name: String,
    modelica_spec_version: String,
    fixtures: Vec<Fixture>,
}

#[derive(Debug, Deserialize)]
struct Fixture {
    id: String,
    model: Option<String>,
    class: Option<String>,
    operation: Option<String>,
    expected: String,
    feature_tags: Vec<String>,
    provenance: String,
    license: String,
    omc_version_prefix: Option<String>,
    libraries: Vec<String>,
    solver: Option<String>,
    skip_reason: Option<String>,
    stop_time: Option<f64>,
    comparison: Option<Comparison>,
    /// `run-script` fixtures: the Dymola `.mos` script, relative to the manifest.
    script: Option<String>,
    /// `linearize` fixtures: the expected A matrix, compared with an absolute tolerance
    /// of [`LINEAR_TOLERANCE`]. `stop_time` is the linearization time (default 0).
    linearize_a: Option<Vec<Vec<f64>>>,
    /// `sweep` fixtures: one simulation per value, applied as the start value of `name`.
    sweep_start: Option<SweepStart>,
    /// `compliance` fixtures: the Modelica-Compliance category to run, from the
    /// `ModelicaCompliance` directory named by `OMOLA_MODELICA_COMPLIANCE`.
    compliance_category: Option<String>,
    /// `compliance` fixtures: the most tests that may end other than `shouldPass` says.
    compliance_max_fail: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct SweepStart {
    name: String,
    values: Vec<f64>,
}

/// Absolute tolerance for comparing a linearized A matrix with the manifest.
const LINEAR_TOLERANCE: f64 = 1e-6;

#[derive(Debug, Deserialize, Serialize)]
struct Comparison {
    golden_csv: String,
    variables: Vec<String>,
    time_alignment: String,
    units: BTreeMap<String, String>,
    absolute_tolerance: f64,
    relative_tolerance: f64,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    manifest: String,
    manifest_sha256: String,
    execution_label: &'static str,
    omola_version: &'static str,
    omc_version: Option<String>,
    operating_system: &'static str,
    libraries: Vec<String>,
    libraries_measured: BTreeMap<String, Counts>,
    totals: Counts,
    compatibility_claim: &'static str,
    dymola_evidence: &'static str,
    features: BTreeMap<String, Counts>,
    fixtures: Vec<FixtureResult>,
    numeric_comparisons: String,
}

#[derive(Debug, Default, Serialize)]
struct Counts {
    pass: usize,
    fail: usize,
    skip: usize,
}

#[derive(Debug, Serialize)]
struct FixtureResult {
    id: String,
    feature_tags: Vec<String>,
    modelica_spec_version: String,
    reproduction_command: String,
    expected: String,
    outcome: String,
    message: String,
    omc_version: Option<String>,
    libraries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    requested_solver: Option<String>,
    solver: Option<String>,
    solver_version: String,
    provenance: String,
    license: String,
    comparison: Option<Comparison>,
    numeric_comparison: Option<NumericComparison>,
}

#[derive(Debug, Serialize)]
struct NumericComparison {
    time_samples_checked: usize,
    values_compared: usize,
    maximum_absolute_error: f64,
}

pub fn run(args: &[String]) -> Result<(String, bool), BackendError> {
    if args.first().map(String::as_str) == Some("msl-examples") {
        // A measurement: failing examples are counted in the report, not a command error.
        return crate::msl::run(&args[1..]).map(|text| (text, false));
    }
    if args.first().map(String::as_str) == Some("modelica-compliance") {
        return crate::compliance::run(&args[1..]).map(|text| (text, false));
    }
    let (manifest_path, format) = parse_args(args)?;
    let manifest_text = fs::read_to_string(&manifest_path).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not read compatibility manifest {}: {error}",
            manifest_path.display()
        ))
    })?;
    let manifest: Manifest = toml::from_str(&manifest_text).map_err(|error| {
        BackendError::InvalidInput(format!(
            "invalid compatibility manifest {}: {error}",
            manifest_path.display()
        ))
    })?;
    validate_manifest(&manifest, &manifest_path)?;

    let backend = match Omc::discover() {
        Ok(omc) => Some(omc),
        Err(BackendError::MissingCompiler { .. }) => None,
        Err(error) => {
            return Err(BackendError::InvalidInput(format!(
                "could not initialize OpenModelica for compatibility run: {error}"
            )))
        }
    };
    let omc_version = backend.as_ref().map(Omc::version).transpose()?;
    let manifest_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let mut results = Vec::with_capacity(manifest.fixtures.len());

    for fixture in &manifest.fixtures {
        let mut result = base_result(fixture, &manifest.modelica_spec_version, &manifest_path);
        if fixture.expected == "skip" {
            result.outcome = "skip".into();
            result.message = fixture.skip_reason.clone().unwrap_or_default();
        } else if backend.is_none() {
            result.outcome = "skip".into();
            result.message = "OpenModelica is not installed; backend fixture was not run".into();
        } else if fixture.omc_version_prefix.as_ref().is_some_and(|prefix| {
            !omc_version
                .as_deref()
                .unwrap_or_default()
                .starts_with(prefix)
        }) {
            result.outcome = "skip".into();
            result.message = format!(
                "requires OMC version prefix {}; found {}",
                fixture.omc_version_prefix.as_deref().unwrap_or_default(),
                omc_version.as_deref().unwrap_or("unknown")
            );
        } else if fixture.operation.as_deref() == Some("compliance") {
            let omc = backend.as_ref().expect("checked above");
            result.omc_version = omc_version.clone();
            compliance_fixture(omc, fixture, &mut result);
        } else {
            let omc = backend.as_ref().expect("checked above");
            let source = manifest_dir.join(fixture.model.as_deref().unwrap_or_default());
            let source = source.canonicalize().map_err(|error| {
                BackendError::InvalidInput(format!(
                    "{} fixture '{}': model path {} could not be resolved: {error}",
                    manifest_path.display(),
                    fixture.id,
                    source.display()
                ))
            })?;
            let class = fixture.class.as_deref().unwrap_or_default();
            let actual = match fixture.operation.as_deref() {
                Some("check") => omc
                    .check_model(&source, class)
                    .map(|command| (command, None)),
                Some("simulate") => simulate_fixture(omc, &source, class, fixture)
                    .map(|(command, temp)| (command, Some(temp))),
                Some("translate") => translate_fixture(omc, &source, class)
                    .map(|(command, temp)| (command, Some(temp))),
                Some("linearize") => linearize_fixture(
                    omc,
                    &source,
                    class,
                    fixture.stop_time.unwrap_or(0.0),
                    fixture.linearize_a.as_deref(),
                )
                .map(|(command, temp)| (command, Some(temp))),
                Some("sweep") => sweep_fixture(
                    omc,
                    &source,
                    class,
                    fixture.stop_time.unwrap_or(1.0),
                    fixture.sweep_start.as_ref(),
                )
                .map(|(command, temp)| (command, Some(temp))),
                Some("run-script") => run_script_fixture(
                    omc,
                    &source,
                    &manifest_dir.join(fixture.script.as_deref().unwrap_or_default()),
                )
                .map(|(command, temp)| (command, Some(temp))),
                _ => unreachable!("operation validated"),
            };
            result.omc_version = omc_version.clone();
            match actual {
                Ok((command, temp)) if fixture.expected == "pass" => {
                    let numeric = match (&fixture.comparison, &command.result_file) {
                        (Some(comparison), Some(path)) => {
                            compare_golden(path, manifest_dir, comparison)
                        }
                        (Some(_), None) => Err("simulation produced no result file".into()),
                        (None, _) => Ok(None),
                    };
                    match numeric {
                        Ok(comparison) => {
                            result.outcome = "pass".into();
                            result.message = comparison.as_ref().map_or_else(
                                || "backend operation completed successfully".into(),
                                |value| format!("golden comparison passed at {} time samples ({} values); max absolute error {:.9e}", value.time_samples_checked, value.values_compared, value.maximum_absolute_error),
                            );
                            result.numeric_comparison = comparison;
                        }
                        Err(message) => {
                            result.outcome = "fail".into();
                            result.message = message;
                        }
                    }
                    result.solver = reported_solver(&command);
                    result.solver_version = solver_version(&result.solver);
                    if fixture.operation.as_deref() == Some("simulate")
                        && fixture.solver.is_some()
                        && result.solver != fixture.solver
                    {
                        result.outcome = "fail".into();
                        result.message = format!(
                            "declared solver {:?} differs from backend-reported solver {:?}",
                            fixture.solver, result.solver
                        );
                        result.numeric_comparison = None;
                    }
                    drop(temp);
                }
                Err(_) if fixture.expected == "fail" => {
                    result.outcome = "pass".into();
                    result.message = "backend reported the expected failure".into();
                }
                Ok(_) => {
                    result.outcome = "fail".into();
                    result.message = "expected backend failure but operation succeeded".into();
                }
                Err(error) => {
                    result.outcome = "fail".into();
                    result.message = format!("backend operation failed unexpectedly: {error}");
                }
            }
        }
        results.push(result);
    }

    let mut totals = Counts::default();
    let mut features: BTreeMap<String, Counts> = BTreeMap::new();
    let mut libraries: Vec<String> = manifest
        .fixtures
        .iter()
        .flat_map(|fixture| fixture.libraries.iter().cloned())
        .collect();
    libraries.sort();
    libraries.dedup();
    let mut libraries_measured: BTreeMap<String, Counts> = BTreeMap::new();
    for result in &results {
        increment(&mut totals, &result.outcome);
        for tag in &result.feature_tags {
            increment(features.entry(tag.clone()).or_default(), &result.outcome);
        }
        if result.libraries.is_empty() {
            increment(
                libraries_measured
                    .entry("(no external library)".into())
                    .or_default(),
                &result.outcome,
            );
        } else {
            for library in &result.libraries {
                increment(
                    libraries_measured.entry(library.clone()).or_default(),
                    &result.outcome,
                );
            }
        }
    }
    let has_failures = totals.fail > 0;
    let report = Report {
        schema_version: 3,
        manifest: manifest.name,
        manifest_sha256: format!("{:x}", Sha256::digest(manifest_text.as_bytes())),
        execution_label: "Omola via OpenModelica",
        omola_version: env!("CARGO_PKG_VERSION"),
        omc_version,
        operating_system: std::env::consts::OS,
        libraries,
        libraries_measured,
        totals,
        compatibility_claim: "Counts describe only the listed fixtures; skipped fixtures were not measured. This subset does not establish Dymola compatibility.",
        dymola_evidence: "not-measured",
        features,
        fixtures: results,
        numeric_comparisons: "Declared golden CSV samples are compared with the stored simulation trajectory using the stated variables, linear time interpolation, post-event samples at repeated timestamps, units, and tolerances; absent comparisons are not inferred.".into(),
    };
    match format.as_str() {
        "json" => serde_json::to_string_pretty(&report)
            .map(|text| (text, has_failures))
            .map_err(|error| {
                BackendError::InvalidInput(format!("could not encode report: {error}"))
            }),
        "markdown" => Ok((render_markdown(&report), has_failures)),
        _ => unreachable!("format validated"),
    }
}

fn parse_args(args: &[String]) -> Result<(PathBuf, String), BackendError> {
    if args.len() != 5 || args[0] != "run" || args[1] != "--manifest" || args[3] != "--format" {
        return Err(BackendError::InvalidInput(
            "usage: compat run --manifest FILE.toml --format json|markdown".into(),
        ));
    }
    if !matches!(args[4].as_str(), "json" | "markdown") {
        return Err(BackendError::InvalidInput(
            "compatibility report format must be json or markdown".into(),
        ));
    }
    Ok((PathBuf::from(&args[2]), args[4].clone()))
}

fn validate_manifest(manifest: &Manifest, path: &Path) -> Result<(), BackendError> {
    let invalid = |field: &str, message: &str| {
        BackendError::InvalidInput(format!("{}: {field}: {message}", path.display()))
    };
    if manifest.schema_version != 2 {
        return Err(invalid("schema_version", "supported value is 2"));
    }
    if manifest.name.trim().is_empty() {
        return Err(invalid("name", "must not be empty"));
    }
    if manifest.modelica_spec_version.trim().is_empty() {
        return Err(invalid(
            "modelica_spec_version",
            "must pin a Modelica specification release",
        ));
    }
    if manifest.fixtures.is_empty() {
        return Err(invalid("fixtures", "must contain at least one entry"));
    }
    let mut ids = std::collections::BTreeSet::new();
    for (index, fixture) in manifest.fixtures.iter().enumerate() {
        let field = |name: &str| format!("fixtures[{index}].{name}");
        if fixture.id.trim().is_empty() || !ids.insert(fixture.id.as_str()) {
            return Err(invalid(&field("id"), "must be non-empty and unique"));
        }
        if fixture.feature_tags.is_empty()
            || fixture.feature_tags.iter().any(|tag| tag.trim().is_empty())
        {
            return Err(invalid(
                &field("feature_tags"),
                "must contain non-empty tags",
            ));
        }
        let mut tags = std::collections::BTreeSet::new();
        if fixture
            .feature_tags
            .iter()
            .any(|tag| !tags.insert(tag.as_str()))
        {
            return Err(invalid(&field("feature_tags"), "must not repeat a tag"));
        }
        if fixture.provenance.trim().is_empty() || fixture.license.trim().is_empty() {
            return Err(invalid(
                &field("provenance/license"),
                "must document source and license",
            ));
        }
        if !matches!(fixture.expected.as_str(), "pass" | "fail" | "skip") {
            return Err(invalid(&field("expected"), "must be pass, fail, or skip"));
        }
        if fixture.expected == "skip" {
            if fixture
                .skip_reason
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(invalid(
                    &field("skip_reason"),
                    "is required for skipped fixtures",
                ));
            }
        } else if fixture.operation.as_deref() == Some("compliance") {
            if fixture
                .compliance_category
                .as_deref()
                .is_none_or(|category| category.trim().is_empty())
                || fixture.compliance_max_fail.is_none()
            {
                return Err(invalid(
                    &field("compliance_category"),
                    "and compliance_max_fail are required for compliance fixtures",
                ));
            }
        } else {
            if fixture.compliance_category.is_some() || fixture.compliance_max_fail.is_some() {
                return Err(invalid(
                    &field("compliance_category"),
                    "is only allowed for compliance fixtures",
                ));
            }
            if fixture
                .model
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(invalid(
                    &field("model"),
                    "is required unless expected is skip",
                ));
            }
            if fixture
                .class
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(invalid(
                    &field("class"),
                    "is required unless expected is skip",
                ));
            }
            if !matches!(
                fixture.operation.as_deref(),
                Some("check" | "simulate" | "translate" | "run-script" | "linearize" | "sweep")
            ) {
                return Err(invalid(
                    &field("operation"),
                    "must be check, simulate, translate, run-script, linearize or sweep",
                ));
            }
            if (fixture.operation.as_deref() == Some("sweep"))
                != fixture
                    .sweep_start
                    .as_ref()
                    .is_some_and(|sweep| sweep.values.len() >= 2)
            {
                return Err(invalid(
                    &field("sweep_start"),
                    "with at least two values is required for sweep fixtures and only allowed there",
                ));
            }
            if fixture.linearize_a.is_some() && fixture.operation.as_deref() != Some("linearize") {
                return Err(invalid(
                    &field("linearize_a"),
                    "is only allowed for linearize fixtures",
                ));
            }
            if (fixture.operation.as_deref() == Some("run-script"))
                != fixture
                    .script
                    .as_deref()
                    .is_some_and(|script| !script.trim().is_empty())
            {
                return Err(invalid(
                    &field("script"),
                    "is required for run-script fixtures and only allowed there",
                ));
            }
            if matches!(
                fixture.operation.as_deref(),
                Some("simulate" | "linearize" | "sweep")
            ) && (!fixture.stop_time.unwrap_or(1.0).is_finite()
                || fixture.stop_time.unwrap_or(1.0) < 0.0)
            {
                return Err(invalid(&field("stop_time"), "must be finite"));
            }
        }
        if fixture.expected != "skip" && fixture.operation.as_deref() == Some("simulate") {
            if fixture
                .solver
                .as_deref()
                .is_some_and(|method| !omola_core::SIMULATION_METHODS.contains(&method))
            {
                return Err(invalid(
                    &field("solver"),
                    "unsupported OpenModelica integration method",
                ));
            }
            simulation_library_pins(fixture)
                .map_err(|error| invalid(&field("libraries"), &error.to_string()))?;
        }
        if let Some(comparison) = &fixture.comparison {
            if comparison.variables.is_empty()
                || comparison.absolute_tolerance < 0.0
                || comparison.relative_tolerance < 0.0
                || !comparison.absolute_tolerance.is_finite()
                || !comparison.relative_tolerance.is_finite()
                || comparison.golden_csv.trim().is_empty()
                || comparison.units.len() != comparison.variables.len()
                || comparison
                    .units
                    .keys()
                    .any(|variable| !comparison.variables.contains(variable))
                || comparison
                    .variables
                    .iter()
                    .any(|variable| !is_valid_variable(variable))
            {
                return Err(invalid(&field("comparison"), "requires variables, non-negative finite tolerances, and units keyed by declared variables"));
            }
            if comparison.time_alignment != "interpolate" {
                return Err(invalid(
                    &field("comparison.time_alignment"),
                    "currently only linear interpolation is supported; exact repeated event times use the post-event value",
                ));
            }
        }
    }
    Ok(())
}

fn base_result(fixture: &Fixture, spec_version: &str, manifest_path: &Path) -> FixtureResult {
    FixtureResult {
        id: fixture.id.clone(),
        feature_tags: fixture.feature_tags.clone(),
        modelica_spec_version: spec_version.to_owned(),
        reproduction_command: format!(
            "omola compat run --manifest {} --format markdown",
            manifest_path.display()
        ),
        expected: fixture.expected.clone(),
        outcome: String::new(),
        message: String::new(),
        omc_version: None,
        libraries: fixture.libraries.clone(),
        requested_solver: fixture.solver.clone(),
        solver: None,
        solver_version: "not reported".into(),
        provenance: fixture.provenance.clone(),
        license: fixture.license.clone(),
        comparison: fixture.comparison.as_ref().map(|comparison| Comparison {
            golden_csv: comparison.golden_csv.clone(),
            variables: comparison.variables.clone(),
            time_alignment: comparison.time_alignment.clone(),
            units: comparison.units.clone(),
            absolute_tolerance: comparison.absolute_tolerance,
            relative_tolerance: comparison.relative_tolerance,
        }),
        numeric_comparison: None,
    }
}

fn temp_result() -> Result<TempResult, BackendError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "omola-compat-{}-{unique}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&directory)?;
    Ok(TempResult { directory })
}

/// Build the fixture with `buildModel` (Dymola `translateModel`) and require both the
/// executable and its init file to exist on disk.
fn translate_fixture(
    omc: &Omc,
    source: &Path,
    class: &str,
) -> Result<(CommandResult, TempResult), BackendError> {
    let temp = temp_result()?;
    let built = omc.translate(source, class, &temp.directory)?;
    let executable = [
        built.executable.clone(),
        built.executable.with_extension("exe"),
    ];
    if !executable.iter().any(|path| path.is_file()) || !built.init_file.is_file() {
        return Err(BackendError::CompilerDiagnostic {
            version: built.omc_version,
            output: format!(
                "buildModel reported {} and {}, but they are not both on disk\n{}",
                built.executable.display(),
                built.init_file.display(),
                built.output
            ),
        });
    }
    Ok((
        CommandResult {
            omc_version: built.omc_version,
            output: built.output,
            result_file: None,
        },
        temp,
    ))
}

/// Simulate fixtures use explicit library/version pairs, not arbitrary textual labels.
fn simulation_library_pins(fixture: &Fixture) -> Result<Vec<(String, String)>, BackendError> {
    let mut seen = std::collections::BTreeSet::new();
    let pins = fixture
        .libraries
        .iter()
        .map(|label| {
            let parts: Vec<_> = label.split_whitespace().collect();
            if parts.len() != 2 || !seen.insert(parts[0]) {
                return Err(BackendError::InvalidInput(format!(
                    "simulation library must be a unique NAME VERSION pair: {label}"
                )));
            }
            Ok((parts[0].to_owned(), parts[1].to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    omola_core::validate_library_pins(&pins)?;
    Ok(pins)
}

fn simulate_fixture(
    omc: &Omc,
    source: &Path,
    class: &str,
    fixture: &Fixture,
) -> Result<(CommandResult, TempResult), BackendError> {
    let temp = temp_result()?;
    let libraries = simulation_library_pins(fixture)?;
    let result = omc.simulate_project_model_with_parameters(
        source,
        class,
        SimulationConfig {
            stop_time: fixture.stop_time.unwrap_or(1.0),
            start_time: None,
            number_of_intervals: None,
            csv_output: None,
            tolerance: None,
            method: fixture.solver.as_deref(),
            result: Some(&temp.directory.join("result")),
            result_file: None,
            libraries: &libraries,
            package_roots: &[],
            parameters: &[],
            initial: &[],
        },
    )?;
    Ok((result, temp))
}

/// Linearize the fixture with OMC at `time` and, when the manifest gives one, compare the
/// A matrix entry by entry.
fn linearize_fixture(
    omc: &Omc,
    source: &Path,
    class: &str,
    time: f64,
    expected_a: Option<&[Vec<f64>]>,
) -> Result<(CommandResult, TempResult), BackendError> {
    let temp = temp_result()?;
    let linear =
        omc.linearize_with_sources(&[source.to_path_buf()], &[], class, time, &temp.directory)?;
    if let Some(expected) = expected_a {
        let actual = &linear.model.a;
        let matches = actual.len() == expected.len()
            && actual.iter().zip(expected).all(|(row, want)| {
                row.len() == want.len()
                    && row
                        .iter()
                        .zip(want)
                        .all(|(a, b)| (a - b).abs() <= LINEAR_TOLERANCE)
            });
        if !matches {
            return Err(BackendError::InvalidInput(format!(
                "linearized A = {} differs from the expected {}",
                omola_core::linear::format_matrix(actual),
                omola_core::linear::format_matrix(expected)
            )));
        }
    }
    Ok((
        CommandResult {
            omc_version: linear.omc_version,
            output: linear.output,
            result_file: None,
        },
        temp,
    ))
}

/// Run a Modelica-Compliance category and pass when at most `compliance_max_fail` tests
/// end other than their `shouldPass` says. Without a checkout the fixture is skipped.
fn compliance_fixture(omc: &Omc, fixture: &Fixture, result: &mut FixtureResult) {
    let category = fixture.compliance_category.as_deref().unwrap_or_default();
    let max_fail = fixture.compliance_max_fail.unwrap_or(0);
    let Some(library) = crate::compliance::library_from(None).filter(|dir| dir.is_dir()) else {
        result.outcome = "skip".into();
        result.message = format!(
            "set {} to the ModelicaCompliance directory of a checkout of commit {} to run this fixture",
            crate::compliance::LIBRARY_ENV,
            crate::compliance::PINNED_COMMIT
        );
        return;
    };
    match crate::compliance::run_category(
        omc,
        &library,
        category,
        std::time::Duration::from_secs(60),
        4,
    ) {
        Ok(report) => {
            let summary = crate::compliance::summary(&report);
            if report.fail <= max_fail {
                result.outcome = "pass".into();
                result.message = format!("{summary} (at most {max_fail} may differ)");
            } else {
                result.outcome = "fail".into();
                result.message = format!("{summary}; more than the {max_fail} allowed");
            }
        }
        Err(error) => {
            result.outcome = "fail".into();
            result.message = error.to_string();
        }
    }
}

/// Simulate the fixture once per value of `sweep.name`, applied as a start value the way
/// `omola sweep` and `Dymola.simulateMultiExtendedModel` apply it, and check that every
/// run wrote a result whose final value of that variable differs from the other runs,
/// so a start value that was silently ignored fails the fixture.
fn sweep_fixture(
    omc: &Omc,
    source: &Path,
    class: &str,
    stop_time: f64,
    sweep: Option<&SweepStart>,
) -> Result<(CommandResult, TempResult), BackendError> {
    let sweep = sweep.ok_or_else(|| BackendError::InvalidInput("missing sweep_start".into()))?;
    let temp = temp_result()?;
    let mut finals: Vec<f64> = Vec::new();
    let mut output = String::new();
    let mut omc_version = String::new();
    for (index, value) in sweep.values.iter().enumerate() {
        let initial = [(sweep.name.clone(), value.to_string())];
        let result = omc.simulate_class_with_sources(
            &[source.to_path_buf()],
            class,
            SimulationConfig {
                stop_time,
                start_time: None,
                number_of_intervals: None,
                csv_output: None,
                tolerance: None,
                method: None,
                result: Some(&temp.directory.join(format!("run-{:03}", index + 1))),
                result_file: None,
                libraries: &[],
                package_roots: &[],
                parameters: &[],
                initial: &initial,
            },
        )?;
        let path = result.result_file.clone().ok_or_else(|| {
            BackendError::InvalidInput(format!("run {} wrote no result file", index + 1))
        })?;
        let trajectory = omola_core::mat::read_trajectory_file(&path)
            .map_err(|error| BackendError::InvalidInput(error.to_string()))?;
        let last = trajectory
            .series(&sweep.name)
            .and_then(|series| series.last().copied())
            .ok_or_else(|| {
                BackendError::InvalidInput(format!(
                    "run {} result has no variable `{}`",
                    index + 1,
                    sweep.name
                ))
            })?;
        if finals
            .iter()
            .any(|earlier| (earlier - last).abs() <= 1e-9 * last.abs().max(1.0))
        {
            return Err(BackendError::InvalidInput(format!(
                "run {} ({} = {value}) ended with the same `{}` as an earlier run; the start value was not applied",
                index + 1,
                sweep.name,
                sweep.name
            )));
        }
        finals.push(last);
        output.push_str(&format!(
            "run {}: {} = {value} -> final {last}\n",
            index + 1,
            sweep.name
        ));
        omc_version = result.omc_version;
    }
    Ok((
        CommandResult {
            omc_version,
            output,
            result_file: None,
        },
        temp,
    ))
}

/// Run a Dymola `.mos` script with `omola run-script` semantics in a fresh directory that
/// holds a copy of the fixture model, so the script opens it by file name and every file
/// it writes stays in the temporary directory. Passes when every command returns true.
fn run_script_fixture(
    omc: &Omc,
    source: &Path,
    script: &Path,
) -> Result<(CommandResult, TempResult), BackendError> {
    let temp = temp_result()?;
    let file_name = source
        .file_name()
        .ok_or_else(|| BackendError::InvalidInput("fixture model has no file name".into()))?;
    fs::copy(source, temp.directory.join(file_name))?;
    let text = fs::read_to_string(script).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not read fixture script {}: {error}",
            script.display()
        ))
    })?;
    let label = script.display().to_string();
    let statements = crate::script::parse(&label, &text)?;
    let mut session = crate::script::Session::new(temp.directory.clone());
    let mut backend = || Ok(omc.clone());
    let mut out = Vec::new();
    let mut err = Vec::new();
    let succeeded = crate::script::run_statements(
        &label,
        &statements,
        &mut session,
        &mut backend,
        &mut out,
        &mut err,
    )?;
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&err)
    );
    if !succeeded {
        return Err(BackendError::InvalidInput(output));
    }
    Ok((
        CommandResult {
            omc_version: omc.version()?,
            output,
            result_file: session.last_result,
        },
        temp,
    ))
}

struct TempResult {
    directory: PathBuf,
}

impl Drop for TempResult {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn compare_golden(
    result_file: &Path,
    manifest_dir: &Path,
    comparison: &Comparison,
) -> Result<Option<NumericComparison>, String> {
    let csv_path = manifest_dir.join(&comparison.golden_csv);
    let csv = fs::read_to_string(&csv_path)
        .map_err(|error| format!("could not read golden CSV {}: {error}", csv_path.display()))?;
    let mut lines = csv.lines();
    let header: Vec<_> = lines
        .next()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .collect();
    let expected_header: Vec<_> = std::iter::once("time")
        .chain(comparison.variables.iter().map(String::as_str))
        .collect();
    if header != expected_header {
        return Err(format!(
            "golden CSV {} header must be `{}`",
            csv_path.display(),
            expected_header.join(",")
        ));
    }

    let mut queries = Vec::new();
    let mut sample_count = 0usize;
    let mut previous_time = f64::NEG_INFINITY;
    for (line_index, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<_> = line.split(',').map(str::trim).collect();
        if fields.len() != expected_header.len() {
            return Err(format!(
                "golden CSV {} line {} has {} columns; expected {}",
                csv_path.display(),
                line_index + 2,
                fields.len(),
                expected_header.len()
            ));
        }
        let time = parse_finite(fields[0]).ok_or_else(|| {
            format!(
                "golden CSV {} line {} has an invalid time",
                csv_path.display(),
                line_index + 2
            )
        })?;
        if time < previous_time {
            return Err(format!(
                "golden CSV {} time values must be monotonic",
                csv_path.display()
            ));
        }
        previous_time = time;
        for (column, variable) in comparison.variables.iter().enumerate() {
            let expected = parse_finite(fields[column + 1]).ok_or_else(|| {
                format!(
                    "golden CSV {} line {} has an invalid value for {variable}",
                    csv_path.display(),
                    line_index + 2
                )
            })?;
            queries.push((time, expected));
        }
        sample_count += 1;
    }
    if sample_count == 0 {
        return Err(format!("golden CSV {} has no samples", csv_path.display()));
    }
    compare_stored_samples(result_file, &queries, comparison).map(Some)
}

/// Decode the simulation's own stored samples. No second OMC query, rerun or
/// substitution of expected values: MAT aliases are resolved by the same strict
/// reader used for terminal result queries.
fn compare_stored_samples(
    result_file: &Path,
    queries: &[(f64, f64)],
    comparison: &Comparison,
) -> Result<NumericComparison, String> {
    use omola_core::mat::{self, EventSide, Interpolation};
    let width = comparison.variables.len();
    if width == 0 || queries.is_empty() || !queries.len().is_multiple_of(width) {
        return Err("invalid golden query dimensions".into());
    }
    // The original manifest accepted time as a requested result variable.
    // Treat it as the observed coordinate of the verified stored time grid.
    let signals: Vec<String> = comparison
        .variables
        .iter()
        .filter(|name| name.as_str() != "time")
        .cloned()
        .collect();
    let trajectory = match result_file
        .extension()
        .and_then(|extension| extension.to_str())
    {
        Some("mat" | "dsres") => mat::read_final_trajectory_file(result_file, &signals),
        Some("csv") => mat::read_csv_trajectory_file(result_file),
        _ => {
            return Err(format!(
                "unsupported golden comparison result format: {}",
                result_file.display()
            ))
        }
    }
    .map_err(|error| error.to_string())?;
    let rows: Vec<_> = queries.chunks_exact(width).collect();
    let mut times = rows.iter().map(|row| row[0].0).collect::<Vec<_>>();
    times.dedup();
    if trajectory.time.is_empty()
        || trajectory.time.iter().any(|time| !time.is_finite())
        || trajectory.time.windows(2).any(|pair| pair[0] > pair[1])
        || times.windows(2).any(|pair| pair[0] >= pair[1])
        || times.iter().any(|time| {
            !time.is_finite()
                || *time < trajectory.time[0]
                || *time > trajectory.time[trajectory.time.len() - 1]
        })
    {
        return Err("golden query time outside a valid stored trajectory".into());
    }
    let sampled = if signals.is_empty() {
        None
    } else {
        Some(
            trajectory
                .sample_at(&signals, &times, EventSide::After, Interpolation::Linear)
                .map_err(|error| error.to_string())?,
        )
    };
    let mut values = Vec::with_capacity(queries.len());
    for row in rows {
        let time = row[0].0;
        let index = times
            .binary_search_by(|probe| {
                probe
                    .partial_cmp(&time)
                    .expect("validated finite query times")
            })
            .map_err(|_| "missing golden query time".to_owned())?;
        for name in &comparison.variables {
            let actual = if name == "time" {
                // Linear interpolation of the observed time axis is the queried
                // coordinate once the actual grid has been validated above.
                times[index]
            } else {
                sampled
                    .as_ref()
                    .and_then(|sample| sample.series(name))
                    .and_then(|series| series.get(index))
                    .copied()
                    .ok_or_else(|| format!("stored result is missing {name} at t={time}"))?
            };
            values.push(actual);
        }
    }
    evaluate_golden(queries, &values, comparison)
}

fn evaluate_golden(
    queries: &[(f64, f64)],
    values: &[f64],
    comparison: &Comparison,
) -> Result<NumericComparison, String> {
    if queries.len() != values.len()
        || queries.is_empty()
        || comparison.variables.is_empty()
        || !queries.len().is_multiple_of(comparison.variables.len())
    {
        return Err("golden result sample count does not match query count".into());
    }
    let mut maximum_absolute_error = 0.0_f64;
    let mut intervals = Vec::new();
    let mut interval_count = 0;
    let width = comparison.variables.len();
    for (column, variable) in comparison.variables.iter().enumerate() {
        let mut span: Option<(f64, f64)> = None;
        let mut finish = |start: f64, end: f64| {
            interval_count += 1;
            if intervals.len() < 8 {
                intervals.push(format!("{variable} [{start}, {end}]"));
            }
        };
        for i in (column..queries.len()).step_by(width) {
            let (time, expected) = queries[i];
            let actual = values[i];
            if !actual.is_finite() {
                return Err(format!(
                    "stored trajectory did not return a finite result for {variable} at t={time}"
                ));
            }
            let error = (actual - expected).abs();
            // The report must contain a numeric (finite) maximum absolute error.
            // An overflowing residual is not a measured pass, even if the
            // declared tolerance also exceeds the representable range.
            if !error.is_finite() {
                return Err(format!(
                    "golden comparison unavailable for {variable} at t={time}: absolute error exceeds the finite f64 range (actual={actual:.17e}, expected={expected:.17e})"
                ));
            }
            maximum_absolute_error = maximum_absolute_error.max(error);
            // Compute the absolute + relative allowance with one rounding.
            // If this overflows to infinity, any finite residual is within it.
            let limit = comparison
                .relative_tolerance
                .mul_add(expected.abs(), comparison.absolute_tolerance);
            if error > limit {
                span.get_or_insert((time, time)).1 = time;
            } else if let Some((start, end)) = span.take() {
                finish(start, end);
            }
        }
        if let Some((start, end)) = span {
            finish(start, end);
        }
    }
    if interval_count != 0 {
        return Err(format!("golden mismatch: {interval_count} failing sampled interval(s), max absolute error {maximum_absolute_error:.9e}: {}", intervals.join("; ")));
    }
    Ok(NumericComparison {
        time_samples_checked: queries.len() / width,
        values_compared: queries.len(),
        maximum_absolute_error,
    })
}

fn parse_finite(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn is_valid_variable(value: &str) -> bool {
    value.split('.').all(|part| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
            && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
    })
}

fn reported_solver(result: &CommandResult) -> Option<String> {
    let output = &result.output;
    let marker = "method = '";
    let start = output.find(marker)? + marker.len();
    let end = output[start..].find('\'')? + start;
    Some(output[start..end].to_owned())
}

fn solver_version(solver: &Option<String>) -> String {
    match solver.as_deref() {
        Some(name) => format!("{name}; version not exposed by OMC"),
        None => "not reported by backend".into(),
    }
}

fn increment(counts: &mut Counts, outcome: &str) {
    match outcome {
        "pass" => counts.pass += 1,
        "fail" => counts.fail += 1,
        _ => counts.skip += 1,
    }
}

fn render_markdown(report: &Report) -> String {
    let mut output = format!(
        "# Compatibility report: {}\n\nExecution: {}  \nSchema: {}  \nOmola: {}  \nOMC: {}  \nOS: {}  \nLibraries: {}  \nResults: {} pass, {} fail, {} skip\n\n",
        report.manifest,
        report.execution_label,
        report.schema_version,
        report.omola_version,
        report.omc_version.as_deref().unwrap_or("not available"),
        report.operating_system,
        if report.libraries.is_empty() { "none declared".into() } else { report.libraries.join(", ") },
        report.totals.pass,
        report.totals.fail,
        report.totals.skip
    );
    output.push_str(&format!(
        "{}\n\nDymola evidence: {}\n\n## Feature counts\n\n| Fixture tag | Pass | Fail | Skip |\n| --- | ---: | ---: | ---: |\n",
        report.compatibility_claim, report.dymola_evidence,
    ));
    for (feature, counts) in &report.features {
        output.push_str(&format!(
            "| {feature} | {} | {} | {} |\n",
            counts.pass, counts.fail, counts.skip
        ));
    }
    output.push_str(
        "\n## Library counts\n\n| Library | Pass | Fail | Skip |\n| --- | ---: | ---: | ---: |\n",
    );
    for (library, counts) in &report.libraries_measured {
        output.push_str(&format!(
            "| {library} | {} | {} | {} |\n",
            counts.pass, counts.fail, counts.skip
        ));
    }
    output.push_str("\n## Fixtures\n\n| ID | Outcome | Expected | Message | OMC | Modelica spec | Solver | Solver version | Libraries | Source/license | Reproduction command |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for fixture in &report.fixtures {
        output.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} / {} | {} |\n",
            fixture.id,
            fixture.outcome,
            fixture.expected,
            fixture.message,
            fixture.omc_version.as_deref().unwrap_or("not run"),
            fixture.modelica_spec_version,
            format_args!(
                "{}{}",
                fixture.solver.as_deref().unwrap_or("not reported"),
                fixture
                    .requested_solver
                    .as_ref()
                    .map_or_else(String::new, |method| format!(" (requested: {method})"))
            ),
            fixture.solver_version,
            if fixture.libraries.is_empty() {
                "none".into()
            } else {
                fixture.libraries.join(", ")
            },
            fixture.provenance,
            fixture.license,
            fixture.reproduction_command
        ));
    }
    output.push_str(&format!(
        "\nNumeric comparisons: {}\n",
        report.numeric_comparisons
    ));
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_schema_and_fixture_diagnostics_include_file_and_field() {
        let text = r#"schema_version = 1
name = "bad"
modelica_spec_version = "3.6"
[[fixtures]]
id = "fixture"
expected = "pass"
feature_tags = ["syntax"]
provenance = "original"
license = "MIT"
libraries = []
"#;
        let manifest: Manifest = toml::from_str(text).unwrap();
        let error = validate_manifest(&manifest, Path::new("manifest.toml")).unwrap_err();
        assert!(error.to_string().contains("manifest.toml: schema_version"));
    }

    #[test]
    fn duplicate_feature_tags_cannot_inflate_fixture_counts() {
        let mut manifest: Manifest =
            toml::from_str(include_str!("../../../tests/compat/manifest.toml")).unwrap();
        let tag = manifest.fixtures[0].feature_tags[0].clone();
        manifest.fixtures[0].feature_tags.push(tag);
        let error = validate_manifest(&manifest, Path::new("manifest.toml")).unwrap_err();
        assert!(error.to_string().contains("fixtures[0].feature_tags"));
        assert!(error.to_string().contains("must not repeat"));
    }

    fn scalar_comparison(abs: f64, rel: f64) -> Comparison {
        Comparison {
            golden_csv: "reference.csv".into(),
            variables: vec!["x".into()],
            time_alignment: "interpolate".into(),
            units: BTreeMap::from([("x".into(), "1".into())]),
            absolute_tolerance: abs,
            relative_tolerance: rel,
        }
    }

    #[test]
    fn overflowing_absolute_error_is_not_a_numeric_measurement() {
        // In exact arithmetic |actual-reference| = 2e308 > 1.9e308.
        // Before the guard both expressions overflowed and inf > inf was false.
        for rel in [1.9, 2.1] {
            let error = evaluate_golden(&[(0.0, 1e308)], &[-1e308], &scalar_comparison(0.0, rel))
                .unwrap_err();
            assert!(
                error.contains("comparison unavailable for x at t=0"),
                "{error}"
            );
            assert!(error.contains("finite f64 range"), "{error}");
        }
        // An overflowing allowance is fine if the measured residual is finite.
        let comparison =
            evaluate_golden(&[(0.0, 1e308)], &[0.0], &scalar_comparison(1e308, 1.9)).unwrap();
        assert_eq!(comparison.maximum_absolute_error, 1e308);
        let json = serde_json::to_value(comparison).unwrap();
        assert!(json["maximum_absolute_error"].is_number());
    }

    #[test]
    fn numeric_boundary_and_nonfinite_samples_are_checked() {
        // Exact binary arithmetic: tolerance = 1/8 + (1/8)*1 = 1/4.
        // Check the representable values immediately inside/outside the boundary.
        let boundary = 1.25_f64;
        let tolerance = scalar_comparison(0.125, 0.125);
        let queries = [(2.0, 1.0)];
        for (actual, passes) in [
            (boundary.next_down(), true),
            (boundary, true),
            (boundary.next_up(), false),
        ] {
            assert_eq!(
                evaluate_golden(&queries, &[actual], &tolerance).is_ok(),
                passes
            );
        }
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let error = evaluate_golden(&queries, &[value], &tolerance).unwrap_err();
            assert!(
                error.contains("did not return a finite result for x at t=2"),
                "{error}"
            );
        }
        for values in [&[][..], &[0.0, 1.0][..]] {
            assert!(evaluate_golden(&queries, values, &tolerance)
                .unwrap_err()
                .contains("sample count"));
        }
    }

    #[test]
    fn stored_comparison_preserves_linear_samples_and_post_event_values() {
        let temp = temp_result().unwrap();
        let result = temp.directory.join("trajectory.csv");
        fs::write(&result, "time,x\n0,0\n1,1\n1,3\n2,4\n").unwrap();
        let comparison = scalar_comparison(1e-12, 0.0);
        let expected = [(0.5, 0.5), (1.0, 3.0), (1.0, 3.0), (1.5, 3.5)];
        let measured = compare_stored_samples(&result, &expected, &comparison).unwrap();
        assert_eq!(measured.values_compared, 4);
        assert_eq!(measured.maximum_absolute_error, 0.0);
        assert!(compare_stored_samples(&result, &[(1.0, 1.0)], &comparison)
            .unwrap_err()
            .contains("golden mismatch"));
        assert!(compare_stored_samples(&result, &[(3.0, 4.0)], &comparison).is_err());
        fs::write(&result, "time,y\n0,0\n2,4\n").unwrap();
        assert!(compare_stored_samples(&result, &expected, &comparison).is_err());
    }

    #[test]
    fn stored_time_variable_remains_an_observed_coordinate() {
        let temp = temp_result().unwrap();
        let csv = temp.directory.join("trajectory.csv");
        let mat = temp.directory.join("trajectory.mat");
        fs::write(&csv, "time,x\n0,0\n1,1\n2,4\n").unwrap();
        let trajectory = omola_core::mat::read_csv_trajectory_file(&csv).unwrap();
        // The CSV reader returns the time axis separately; querying normalizes it
        // into the explicit time variable required by the MAT writer.
        let trajectory = trajectory
            .sample_at(
                &["x".into()],
                &trajectory.time,
                omola_core::mat::EventSide::After,
                omola_core::mat::Interpolation::Linear,
            )
            .unwrap();
        fs::write(
            &mat,
            omola_core::mat::write_trajectory(&trajectory).unwrap(),
        )
        .unwrap();
        for result in [&csv, &mat] {
            let mut comparison = scalar_comparison(0.0, 0.0);
            comparison.variables = vec!["time".into()];
            comparison.units = BTreeMap::from([("time".into(), "s".into())]);
            assert_eq!(
                compare_stored_samples(result, &[(0.5, 0.5), (2.0, 2.0)], &comparison)
                    .unwrap()
                    .values_compared,
                2
            );
            assert!(compare_stored_samples(result, &[(3.0, 3.0)], &comparison).is_err());
            assert!(compare_stored_samples(result, &[(1.0, 0.0)], &comparison)
                .unwrap_err()
                .contains("golden mismatch"));
            comparison.variables.push("x".into());
            comparison.units.insert("x".into(), "1".into());
            assert_eq!(
                compare_stored_samples(result, &[(0.5, 0.5), (0.5, 0.5)], &comparison)
                    .unwrap()
                    .values_compared,
                2
            );
        }
    }

    #[test]
    fn renders_reports_with_stable_field_order_and_counts() {
        let counts = Counts {
            pass: 2,
            fail: 0,
            skip: 1,
        };
        assert_eq!(
            serde_json::to_string(&counts).unwrap(),
            r#"{"pass":2,"fail":0,"skip":1}"#
        );
    }
}
