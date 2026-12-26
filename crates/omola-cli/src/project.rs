use crate::omedit;
use omola_core::{BackendError, CommandResult, Omc, SimulationConfig};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    schema_version: u32,
    name: String,
    model_file: PathBuf,
    entry_model: String,
    #[serde(default)]
    package_roots: Vec<PathBuf>,
    #[serde(default)]
    dependencies: Vec<LibraryPin>,
    #[serde(default)]
    simulation: Simulation,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LibraryPin {
    name: String,
    version: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Simulation {
    stop_time: f64,
    #[serde(default)]
    parameters: BTreeMap<String, toml::Spanned<ParameterNumber>>,
}

// The TOML parser validates number syntax and supplies the exact source span.
// Integer and float are distinct so non-decimal integers can be converted
// exactly to a decimal runtime literal without losing any integer bits.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ParameterNumber {
    Integer(i64),
    Float(f64),
}

fn parameter_overrides(
    simulation: &Simulation,
    source: &str,
) -> Result<Vec<(String, String)>, BackendError> {
    let parameters = simulation
        .parameters
        .iter()
        .map(|(name, number)| {
            let raw = source.get(number.span()).ok_or_else(|| {
                BackendError::InvalidInput(format!(
                    "missing numeric source span for parameter `{name}`"
                ))
            })?;
            // TOML digit grouping and nondecimal bases are syntax, not part
            // of the decimal numeric literal understood by the typed backend.
            let literal = match number.get_ref() {
                ParameterNumber::Integer(value)
                    if ["0x", "0o", "0b"]
                        .iter()
                        .any(|prefix| raw.starts_with(prefix)) =>
                {
                    value.to_string()
                }
                ParameterNumber::Integer(_) => raw.replace('_', ""),
                ParameterNumber::Float(value) if value.is_finite() => raw.replace('_', ""),
                ParameterNumber::Float(_) => {
                    return Err(BackendError::InvalidInput(format!(
                        "parameter `{name}` must have a finite numeric value"
                    )));
                }
            };
            Ok((name.clone(), literal))
        })
        .collect::<Result<Vec<_>, BackendError>>()?;
    omola_core::validate_parameter_overrides(&parameters)?;
    Ok(parameters)
}

impl Default for Simulation {
    fn default() -> Self {
        Self {
            stop_time: 1.0,
            parameters: BTreeMap::new(),
        }
    }
}

struct LoadedProject {
    manifest: Project,
    manifest_path: PathBuf,
    root: PathBuf,
    model_file: PathBuf,
    libraries: Vec<(String, String)>,
    package_roots: Vec<PathBuf>,
    parameters: Vec<(String, String)>,
}

pub(crate) fn run(args: &[String]) -> Result<String, BackendError> {
    if let [command, path, flag, format] = args {
        if command == "inspect" && flag == "--format" && format == "json" {
            return inspect_project(Path::new(path));
        }
    }
    if let [command, path] = args {
        if command == "open" {
            return open_project(Path::new(path), None);
        }
    }
    if let [command, path, flag, executable] = args {
        if command == "open" && flag == "--omedit" {
            return open_project(Path::new(path), Some(Path::new(executable)));
        }
    }
    let (command, path, output) = match args {
        [command, path] if command == "validate" => (command.as_str(), path.as_str(), None),
        [command, path] if command == "simulate" => (command.as_str(), path.as_str(), None),
        [command, path, flag, output] if command == "simulate" && flag == "--output" => {
            (command.as_str(), path.as_str(), Some(PathBuf::from(output)))
        }
        _ => return Err(BackendError::InvalidInput("usage: omola project inspect MANIFEST.toml --format json | validate MANIFEST.toml | simulate MANIFEST.toml [--output PREFIX] | open MANIFEST.toml [--omedit PATH]".into())),
    };
    let project = load_project(Path::new(path))?;
    if command == "validate" {
        let result = Omc::discover()?.check_project_model(
            &project.model_file,
            &project.manifest.entry_model,
            &project.libraries,
            &project.package_roots,
        )?;
        return Ok(format_project_result("validated", &project, &result));
    }
    let backend = Omc::discover()?;
    backend.check_project_model(
        &project.model_file,
        &project.manifest.entry_model,
        &project.libraries,
        &project.package_roots,
    )?;
    let output = output.unwrap_or_else(|| project.root.join("out").join(&project.manifest.name));
    let parameters = &project.parameters;
    let started_at_unix_ms = now_unix_ms();
    let result = backend.simulate_project_model_with_parameters(
        &project.model_file,
        &project.manifest.entry_model,
        SimulationConfig {
            stop_time: project.manifest.simulation.stop_time,
            start_time: None,
            number_of_intervals: None,
            csv_output: None,
            tolerance: None,
            method: None,
            result: Some(&output),
            result_file: None,
            libraries: &project.libraries,
            package_roots: &project.package_roots,
            parameters,
            initial: &[],
        },
    )?;
    let metadata = crate::results::write_run_metadata(
        &result,
        &project.model_file,
        &project.manifest.entry_model,
        started_at_unix_ms,
        parameters,
        &[],
    )?;
    Ok(format!(
        "{}\nRun metadata: {}",
        format_project_result("simulated", &project, &result),
        metadata.display()
    ))
}

fn inspect_project(manifest_path: &Path) -> Result<String, BackendError> {
    let project = load_project(manifest_path)?;
    let inspection = ProjectInspection {
        format_version: 1,
        manifest_path: &project.manifest_path,
        project_root: &project.root,
        schema_version: project.manifest.schema_version,
        name: &project.manifest.name,
        model_file: &project.model_file,
        entry_model: &project.manifest.entry_model,
        package_roots: &project.package_roots,
        dependencies: &project.manifest.dependencies,
        simulation: simulation_inspection(&project)?,
    };
    serde_json::to_string_pretty(&inspection).map_err(|error| {
        BackendError::InvalidInput(format!("cannot encode project inspection: {error}"))
    })
}

#[derive(Serialize)]
struct ProjectInspection<'a> {
    format_version: u32,
    manifest_path: &'a Path,
    project_root: &'a Path,
    schema_version: u32,
    name: &'a str,
    model_file: &'a Path,
    entry_model: &'a str,
    package_roots: &'a [PathBuf],
    dependencies: &'a [LibraryPin],
    simulation: SimulationInspection<'a>,
}

#[derive(Serialize)]
struct SimulationInspection<'a> {
    stop_time: f64,
    parameters: BTreeMap<&'a str, Box<serde_json::value::RawValue>>,
}

fn simulation_inspection(
    project: &LoadedProject,
) -> Result<SimulationInspection<'_>, BackendError> {
    let parameters = project
        .parameters
        .iter()
        .map(|(name, value)| {
            // JSON numbers do not allow a leading plus. Preserve the exact
            // normalized decimal spelling otherwise, without an f64 round trip.
            let literal = value.strip_prefix('+').unwrap_or(value);
            let raw =
                serde_json::value::RawValue::from_string(literal.to_owned()).map_err(|error| {
                    BackendError::InvalidInput(format!("cannot encode parameter `{name}`: {error}"))
                })?;
            Ok((name.as_str(), raw))
        })
        .collect::<Result<_, BackendError>>()?;
    Ok(SimulationInspection {
        stop_time: project.manifest.simulation.stop_time,
        parameters,
    })
}

fn open_project(
    manifest_path: &Path,
    configured_omedit: Option<&Path>,
) -> Result<String, BackendError> {
    let project = load_project(manifest_path)?;
    let omc = Omc::discover()?;
    let omc_version = omc.version()?;
    let omedit_path = omedit::discover(configured_omedit)?;
    let version_status = omedit::verify_version(&omedit_path, &omc_version);
    if version_status.mismatch {
        return Err(BackendError::InvalidInput(
            version_status.warning.unwrap_or_else(|| {
                "OMEdit and OpenModelica versions do not match; install a matching pair".into()
            }),
        ));
    }
    if let Some(message) = &version_status.warning {
        eprintln!("omola: warning: {message}");
    }

    // Resolve exact manifest pins and project roots before opening the GUI so a
    // missing or wrong library version is diagnosed before opening the GUI.
    let check = omc.check_project_model(
        &project.model_file,
        &project.manifest.entry_model,
        &project.libraries,
        &project.package_roots,
    )?;
    if !project.libraries.is_empty() {
        eprintln!(
            "omola: notice: manifest library pins passed a preflight in a separate OMC process; OMEdit loads libraries independently, so the versions actually selected by its GUI session are unverified. Check OMEdit's messages and library browser."
        );
    }
    let modelica_path = omedit::project_library_path(&omc, &project.package_roots)?;
    let exit_code = omedit::launch(
        &omedit_path,
        &project.model_file,
        &project.root,
        &modelica_path,
    )?;
    if exit_code != 0 {
        return Err(BackendError::InvalidInput(format!(
            "OMEdit exited with status {exit_code}; check the OMEdit/OpenModelica installation and project diagnostics"
        )));
    }
    Ok(format!(
        "Project: {}\nModel: {} ({})\nOpenModelica: {}\nOMEdit: {}\nOMEdit exit code: {}\n{}\n{}\n{}",
        project.manifest.name,
        project.manifest.entry_model,
        normalize_display_path(&project.model_file),
        check.omc_version,
        version_status.display,
        exit_code,
        check.output,
        simulation_handoff(project.manifest.simulation.stop_time, &project.parameters),
        SIMULATION_HANDOFF_NOTICE
    ))
}

const SIMULATION_HANDOFF_NOTICE: &str = "Simulation settings: NOT transferred to OMEdit's simulation dialog. Stock OMEdit keeps its own defaults; run `omola project simulate MANIFEST.toml` to apply these settings through OMC, or use the patched OMEdit build once #16 lands.";

fn simulation_handoff(stop_time: f64, parameters: &[(String, String)]) -> String {
    let parameters: Vec<String> = parameters
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    let parameters = if parameters.is_empty() {
        "<none>".to_string()
    } else {
        parameters.join(", ")
    };
    format!(
        "Manifest simulation (for the CLI, not the stock GUI): stop_time={}, parameters={}",
        stop_time, parameters
    )
}

fn normalize_display_path(path: &Path) -> String {
    path.display().to_string().replace(r"\\?\", "")
}

fn format_project_result(action: &str, project: &LoadedProject, result: &CommandResult) -> String {
    format!(
        "Project: {} (schema {})\nModel: {} ({})\nOpenModelica: {}\nAction: {action}\nResult: {}\n{}",
        project.manifest.name,
        project.manifest.schema_version,
        project.manifest.entry_model,
        project.model_file.display(),
        result.omc_version,
        result
            .result_file
            .as_ref()
            .map_or_else(|| "<none>".into(), |path| path.display().to_string()),
        result.output
    )
}

fn load_project(path: &Path) -> Result<LoadedProject, BackendError> {
    let manifest_path = fs::canonicalize(path).map_err(|error| {
        BackendError::InvalidInput(format!(
            "cannot open project manifest {}: {error}",
            path.display()
        ))
    })?;
    let text = fs::read_to_string(&manifest_path)?;
    let manifest: Project = toml::from_str(&text).map_err(|error| {
        BackendError::InvalidInput(format!("invalid project manifest: {error}"))
    })?;
    if manifest.schema_version != 1 {
        return Err(BackendError::InvalidInput(format!(
            "unsupported project schema_version {}; supported version is 1",
            manifest.schema_version
        )));
    }
    if manifest.name.is_empty()
        || !manifest
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(BackendError::InvalidInput(
            "project name must contain only ASCII letters, digits, '-' and '_'".into(),
        ));
    }
    // Inspect, validate, simulate and open share the same manifest contract.
    // Reject an unusable entry class before returning JSON or discovering OMC.
    omola_core::validate_class_name(&manifest.entry_model)?;
    validate_stop_time(manifest.simulation.stop_time)?;
    let parameters = parameter_overrides(&manifest.simulation, &text)?;
    let root = manifest_path
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let model_file = resolve_project_path(&root, &manifest.model_file, "model_file", true)?;
    if manifest.package_roots.is_empty() {
        return Err(BackendError::InvalidInput(
            "at least one package_roots entry is required".into(),
        ));
    }
    let package_roots = manifest
        .package_roots
        .iter()
        .map(|package_root| resolve_project_path(&root, package_root, "package_roots entry", false))
        .collect::<Result<Vec<_>, _>>()?;
    let mut libraries = Vec::new();
    for pin in &manifest.dependencies {
        libraries.push((pin.name.clone(), pin.version.clone()));
    }
    let pins = libraries
        .iter()
        .map(|(name, _)| name)
        .collect::<std::collections::HashSet<_>>();
    if pins.len() != libraries.len() {
        return Err(BackendError::InvalidInput(
            "each dependency package may be pinned only once".into(),
        ));
    }
    // Validate package names and exact version syntax before invoking external tooling.
    omola_core::validate_library_pins(&libraries)?;
    Ok(LoadedProject {
        manifest,
        manifest_path,
        root,
        model_file,
        libraries,
        package_roots,
        parameters,
    })
}

fn now_unix_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn validate_stop_time(stop_time: f64) -> Result<(), BackendError> {
    if stop_time.is_finite() && stop_time > 0.0 {
        Ok(())
    } else {
        Err(BackendError::InvalidInput(
            "simulation.stop_time must be finite and greater than zero".into(),
        ))
    }
}

fn resolve_project_path(
    root: &Path,
    relative: &Path,
    field: &str,
    file: bool,
) -> Result<PathBuf, BackendError> {
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(BackendError::InvalidInput(format!(
            "{field} must be a relative path without parent traversal: {}",
            relative.display()
        )));
    }
    let path = fs::canonicalize(root.join(relative)).map_err(|error| {
        BackendError::InvalidInput(format!(
            "{field} path {} does not exist: {error}",
            relative.display()
        ))
    })?;
    if !path.starts_with(root) {
        return Err(BackendError::InvalidInput(format!(
            "{field} resolves outside project root: {}",
            relative.display()
        )));
    }
    if file && !path.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "model_file is not a file: {}",
            path.display()
        )));
    }
    if !file && !path.is_dir() {
        return Err(BackendError::InvalidInput(format!(
            "package root is not a directory: {}",
            path.display()
        )));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_schema_is_versioned_and_rejects_parent_paths() {
        let toml = r#"
schema_version = 1
name = "demo"
model_file = "../outside.mo"
entry_model = "Demo"
package_roots = ["."]
"#;
        let project: Project = toml::from_str(toml).unwrap();
        assert_eq!(project.schema_version, 1);
        assert!(
            resolve_project_path(Path::new("."), &project.model_file, "model_file", true).is_err()
        );
    }

    #[test]
    fn simulation_requires_positive_finite_stop_time() {
        assert!(validate_stop_time(0.0).is_err());
        assert!(validate_stop_time(-1.0).is_err());
        assert!(validate_stop_time(f64::INFINITY).is_err());
        assert!(validate_stop_time(0.1).is_ok());
    }

    #[test]
    fn simulation_manifest_accepts_numeric_parameter_overrides_and_rejects_unknown_fields() {
        let source = r#"
schema_version = 1
name = "demo"
model_file = "model.mo"
entry_model = "Demo"
package_roots = ["."]
[simulation]
stop_time = 1.0
parameters = { gain = 2.5, "Demo.offset" = -1 }
"#;
        let parsed: Project = toml::from_str(source).unwrap();
        assert_eq!(
            parameter_overrides(&parsed.simulation, source).unwrap(),
            [
                ("Demo.offset".into(), "-1".into()),
                ("gain".into(), "2.5".into())
            ]
        );
        let invalid_source = r#"
schema_version = 1
name = "demo"
model_file = "model.mo"
entry_model = "Demo"
package_roots = ["."]
[simulation]
stop_time = 1.0
parameters = { "gain;print(1)" = 2.5 }
"#;
        let invalid: Project = toml::from_str(invalid_source).unwrap();
        assert!(parameter_overrides(&invalid.simulation, invalid_source).is_err());
    }

    #[test]
    fn simulation_handoff_reports_settings_for_the_cli_not_the_stock_gui() {
        let parameters = [
            ("initialHeight".into(), "2.0".into()),
            ("restitution".into(), "0.65".into()),
        ];
        let line = simulation_handoff(3.0, &parameters);
        assert!(line.contains("stop_time=3"));
        assert!(line.contains("restitution=0.65"));
        assert!(line.contains("not the stock GUI"));
        assert!(SIMULATION_HANDOFF_NOTICE.contains("NOT transferred"));

        assert!(simulation_handoff(1.0, &[]).contains("<none>"));
    }

    #[test]
    fn inspect_json_exposes_canonical_manifest_model_and_simulation_settings() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project.toml");
        let json = inspect_project(&manifest).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value["format_version"], 1);
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["name"], "bouncing-ball");
        assert_eq!(value["entry_model"], "BouncingBall");
        assert!(Path::new(value["manifest_path"].as_str().unwrap()).is_absolute());
        assert!(Path::new(value["project_root"].as_str().unwrap()).is_absolute());
        assert!(Path::new(value["model_file"].as_str().unwrap()).is_absolute());
        assert_eq!(value["simulation"]["stop_time"], 3.0);
        assert_eq!(value["simulation"]["parameters"]["initialHeight"], 2.0);
        assert_eq!(value["simulation"]["parameters"]["restitution"], 0.65);
    }
}
