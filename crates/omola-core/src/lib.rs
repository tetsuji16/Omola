//! Process boundary around an installed OpenModelica Compiler (OMC).
//! Modelica parsing, translation, and simulation remain the external backend's job.

mod binary64;
pub mod linear;
pub mod mat;
mod overrides;
pub mod plot;
pub mod session;
pub mod sweep;

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug)]
pub enum BackendError {
    MissingCompiler {
        searched: String,
    },
    InvalidConfiguredCompiler {
        path: PathBuf,
    },
    LaunchFailed {
        executable: PathBuf,
        source: io::Error,
    },
    Io(io::Error),
    InvalidInput(String),
    CompilerFailed {
        version: String,
        status: Option<i32>,
        stdout: String,
        stderr: String,
    },
    CompilerDiagnostic {
        version: String,
        output: String,
    },
    InvalidCompilerResponse {
        version: String,
        output: String,
    },
    Cancelled,
}

/// Requested text result: `outputFormat="csv"` in OMC `simulate(...)`.
///
/// Dymola writes one text result file with a row per output interval. OMC's CSV
/// writer produces the same shape when it is given `outputFormat="csv"`, so this is
/// the mapping behind `Result file format: CSV` in the Simulation Setup dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsvOutput<'a> {
    /// `variableFilter=`; OMC's default keeps every variable, as Dymola's default does.
    pub variable_filter: Option<&'a str>,
}

pub struct SimulationConfig<'a> {
    pub stop_time: f64,
    /// `startTime=` in `simulate(...)`; `None` keeps the OMC default.
    pub start_time: Option<f64>,
    /// `numberOfIntervals=` in `simulate(...)`; `None` keeps the OMC default.
    pub number_of_intervals: Option<u32>,
    /// `outputFormat="csv"` plus `variableFilter` in `simulate(...)`: write one CSV row
    /// per output interval. `None` writes OMC's default binary result.
    pub csv_output: Option<CsvOutput<'a>>,
    /// `tolerance=` in `simulate(...)`; `None` keeps the OMC default.
    pub tolerance: Option<f64>,
    /// `method=` in `simulate(...)`; must be one of [`SIMULATION_METHODS`].
    pub method: Option<&'a str>,
    pub result: Option<&'a Path>,
    /// Dymola `resultFile`: the exact name of the result file, without an extension.
    ///
    /// `None` keeps Omola's `<result prefix>_res` naming. When set, the file is written
    /// next to the result prefix as `<name>.mat` or `<name>.csv`, so a ported script
    /// that reads `run1.mat` afterwards finds it under the name it expects.
    pub result_file: Option<&'a str>,
    pub libraries: &'a [(String, String)],
    pub package_roots: &'a [PathBuf],
    pub parameters: &'a [(String, String)],
    /// Dymola `initialNames`/`initialValues`: start values applied as `-override` in
    /// the same run as the parameters, which is what a script that translated and then
    /// changed start values expects.
    pub initial: &'a [(String, String)],
}

/// Integration methods accepted by OpenModelica 1.27.1.
///
/// This is the list OMC itself prints when `simulate(..., method="bogus")` fails
/// ("current options are: ..."), minus the entries that do not run without extra
/// configuration: `symSolver` is reported as deprecated and `optimization` needs a
/// special setup, so neither is offered. Every name here was verified to complete a
/// simulation of `examples/BouncingBall.mo` with OMC 1.27.1.
pub const SIMULATION_METHODS: &[&str] = &[
    "dassl",
    "ida",
    "cvode",
    "gbode",
    "euler",
    "rungekutta",
    "symSolverSsc",
    "qss",
];

/// Algorithm names mapped without substituting a different solver family or
/// order. OMC's `rungekutta` is classical RK4, not Heun or RungeKutta34.
/// Unmapped algorithms are rejected until their exact configuration is supported.
pub const DYMOLA_METHOD_ALIASES: &[(&str, &str)] = &[
    ("dassl", "dassl"),
    ("ida", "ida"),
    ("cvode", "cvode"),
    ("euler", "euler"),
    ("rk4", "rungekutta"),
    ("rungekutta", "rungekutta"),
    ("gbode", "gbode"),
    ("symsolverssc", "symSolverSsc"),
    ("qss", "qss"),
];

/// Translate an explicitly requested algorithm to an OMC method.
/// Names are matched case-insensitively and underscores/hyphens are ignored.
/// Omitting the method is handled by callers; explicit unsupported methods
/// must not silently fall back to a default.
pub fn dymola_method_alias(name: &str) -> Result<Option<&'static str>, BackendError> {
    let key: String = name
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    DYMOLA_METHOD_ALIASES
        .iter()
        .find(|(alias, _)| *alias == key)
        .map(|(_, method)| Some(*method))
        .ok_or_else(|| {
            let names: Vec<&str> = DYMOLA_METHOD_ALIASES.iter().map(|(a, _)| *a).collect();
            BackendError::InvalidInput(format!(
                "unknown Dymola integration algorithm {name:?}; accepted names are {}",
                names.join(", ")
            ))
        })
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingCompiler { searched } => write!(f, "OpenModelica compiler `omc` was not found ({searched}). Install it with scripts/setup-windows.ps1, scripts/setup-linux.sh or scripts/setup-macos.sh (see docs/install.md), add its bin directory to PATH, or set OMOLA_OMC to the executable path."),
            Self::InvalidConfiguredCompiler { path } => write!(f, "OMOLA_OMC points to a missing or non-file path: {}", path.display()),
            Self::LaunchFailed { executable, source } => write!(f, "Could not launch OpenModelica at {}: {source}", executable.display()),
            Self::Io(source) => write!(f, "OMC adapter I/O failed: {source}"),
            Self::InvalidInput(message) => write!(f, "Invalid request: {message}"),
            Self::CompilerFailed { version, status, stdout, stderr } => write!(f, "OpenModelica {version} exited with status {status:?}.\nstdout:\n{stdout}\nstderr:\n{stderr}"),
            Self::CompilerDiagnostic { version, output } => write!(f, "OpenModelica {version} reported an error:\n{output}"),
            Self::InvalidCompilerResponse { version, output } => write!(f, "OpenModelica {version} returned no usable result:\n{output}"),
            Self::Cancelled => write!(f, "Operation cancelled by the user."),
        }
    }
}
impl std::error::Error for BackendError {}
impl From<io::Error> for BackendError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub omc_version: String,
    pub output: String,
    pub result_file: Option<PathBuf>,
}

/// Source provenance captured in the same compiler invocation as a script simulation.
/// An input list identifies requested files, not proof that every file was loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationSourceProvenance {
    pub model: Option<PathBuf>,
    pub requested_sources: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Omc {
    executable: PathBuf,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl Omc {
    /// Resolve the compiler: a non-empty `OMOLA_OMC` first, then `omc[.exe]` on PATH, then
    /// the standard OpenModelica installation locations (`OPENMODELICAHOME`, and on Windows
    /// `C:\Program Files\OpenModelica*\bin`, newest version first).
    pub fn discover() -> Result<Self, BackendError> {
        if let Some(configured) = env::var_os("OMOLA_OMC") {
            if !configured.is_empty() {
                let path = PathBuf::from(configured);
                if !path.is_file() {
                    return Err(BackendError::InvalidConfiguredCompiler { path });
                }
                return Ok(Self {
                    executable: path,
                    cancel: None,
                });
            }
        }
        let name = if cfg!(windows) { "omc.exe" } else { "omc" };
        if let Some(path) = find_on_path(name) {
            return Ok(Self {
                executable: path,
                cancel: None,
            });
        }
        let program_files = if cfg!(windows) {
            Some(
                env::var_os("ProgramFiles")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("C:\\Program Files")),
            )
        } else {
            None
        };
        let installed = installation_candidates(
            env::var_os("OPENMODELICAHOME").map(PathBuf::from),
            program_files.as_deref(),
            name,
        );
        if let Some(path) = installed.into_iter().find(|p| p.is_file()) {
            return Ok(Self {
                executable: path,
                cancel: None,
            });
        }
        Err(BackendError::MissingCompiler {
            searched: "checked OMOLA_OMC, PATH, OPENMODELICAHOME and the standard install folders"
                .into(),
        })
    }

    /// Use `executable` as the compiler, without the discovery that [`Omc::discover`] does.
    pub fn with_executable(executable: PathBuf) -> Self {
        Self {
            executable,
            cancel: None,
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn with_cancel_flag(mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.cancel = Some(flag);
        self
    }

    pub fn version(&self) -> Result<String, BackendError> {
        let out = self.invoke([OsString::from("--version")])?;
        let text = output_text(&out);
        if !out.status.success() {
            return Err(failed("unknown", out));
        }
        let version = text.trim().to_owned();
        if version.is_empty() {
            return Err(BackendError::InvalidCompilerResponse {
                version: "unknown".into(),
                output: text,
            });
        }
        Ok(version)
    }

    pub fn check_model(&self, source: &Path, class: &str) -> Result<CommandResult, BackendError> {
        self.check_model_with_libraries(source, class, &[])
    }

    pub fn check_model_with_libraries(
        &self,
        source: &Path,
        class: &str,
        libraries: &[(String, String)],
    ) -> Result<CommandResult, BackendError> {
        self.check_project_model(source, class, libraries, &[])
    }

    pub fn check_project_model(
        &self,
        source: &Path,
        class: &str,
        libraries: &[(String, String)],
        package_roots: &[PathBuf],
    ) -> Result<CommandResult, BackendError> {
        validate_class(class)?;
        let source = readable_model(source)?;
        let mut script = self.package_path_script(package_roots)?;
        script.push_str("clearMessages();\n");
        script.push_str(&load_libraries_script(libraries)?);
        script.push_str(&format!(
            "loaded := loadFile(\"{}\");\nif not loaded then print(getErrorString()); end if;\n",
            modelica_string(&source.to_string_lossy())
        ));
        script.push_str(&verify_loaded_library_versions_script(libraries));
        script.push_str(&format!(
            "if loaded then result := checkModel({class}); print(result); print(getErrorString()); end if;\n"
        ));
        let result = reject_failed_library_pin(self.run_script(&script)?, libraries)?;
        if contains_false(&result.output) {
            return Err(BackendError::CompilerDiagnostic {
                version: result.omc_version,
                output: result.output,
            });
        }
        Ok(result)
    }

    pub fn simulate(
        &self,
        source: &Path,
        class: &str,
        stop_time: f64,
        result: Option<&Path>,
    ) -> Result<CommandResult, BackendError> {
        self.simulate_with_libraries(source, class, stop_time, result, &[])
    }

    pub fn simulate_with_libraries(
        &self,
        source: &Path,
        class: &str,
        stop_time: f64,
        result: Option<&Path>,
        libraries: &[(String, String)],
    ) -> Result<CommandResult, BackendError> {
        self.simulate_project_model(source, class, stop_time, result, libraries, &[])
    }

    pub fn simulate_project_model(
        &self,
        source: &Path,
        class: &str,
        stop_time: f64,
        result: Option<&Path>,
        libraries: &[(String, String)],
        package_roots: &[PathBuf],
    ) -> Result<CommandResult, BackendError> {
        self.simulate_project_model_with_parameters(
            source,
            class,
            SimulationConfig {
                stop_time,
                start_time: None,
                number_of_intervals: None,
                csv_output: None,
                tolerance: None,
                method: None,
                result,
                result_file: None,
                libraries,
                package_roots,
                parameters: &[],
                initial: &[],
            },
        )
    }

    pub fn simulate_project_model_with_parameters(
        &self,
        source: &Path,
        class: &str,
        config: SimulationConfig<'_>,
    ) -> Result<CommandResult, BackendError> {
        self.simulate_class(Some(source), class, config)
    }

    /// Simulate `class`. With `source: None` the class must come from `config.libraries`
    /// (for example `Modelica.Blocks.Examples.PID_Controller`); no user file is loaded.
    pub fn simulate_class(
        &self,
        source: Option<&Path>,
        class: &str,
        config: SimulationConfig<'_>,
    ) -> Result<CommandResult, BackendError> {
        self.simulate_class_with_sources(
            &source
                .into_iter()
                .map(Path::to_path_buf)
                .collect::<Vec<_>>(),
            class,
            config,
        )
    }

    /// Simulate a user class after loading auxiliary user files separately. The last
    /// file must define `class`; earlier files are dependency documents.
    pub fn simulate_class_with_sources(
        &self,
        sources: &[PathBuf],
        class: &str,
        config: SimulationConfig<'_>,
    ) -> Result<CommandResult, BackendError> {
        self.simulate_sources(sources, class, config, false)
            .map(|(result, _)| result)
    }

    /// Simulate a class from an ordered script session. Capture its compiler-
    /// reported defining source without assuming that the last input owns it.
    pub fn simulate_class_with_source_provenance(
        &self,
        sources: &[PathBuf],
        class: &str,
        config: SimulationConfig<'_>,
    ) -> Result<(CommandResult, SimulationSourceProvenance), BackendError> {
        self.simulate_sources(sources, class, config, true)
    }

    fn simulate_sources(
        &self,
        sources: &[PathBuf],
        class: &str,
        config: SimulationConfig<'_>,
        capture_source: bool,
    ) -> Result<(CommandResult, SimulationSourceProvenance), BackendError> {
        let SimulationConfig {
            stop_time,
            result,
            result_file,
            libraries,
            package_roots,
            parameters,
            initial,
            ..
        } = config;
        validate_class(class)?;
        validate_parameter_overrides(parameters)?;
        validate_numeric_overrides(initial, "start value")?;
        reject_duplicate_overrides(parameters, initial)?;
        if let Some(name) = result_file {
            validate_result_file_name(name)?;
        }
        if let Some(csv) = config.csv_output {
            validate_variable_filter(csv.variable_filter)?;
        }
        let sources = sources
            .iter()
            .map(|path| readable_model(path))
            .collect::<Result<Vec<_>, _>>()?;
        if sources.is_empty() && libraries.is_empty() {
            return Err(BackendError::InvalidInput(
                "a model file or at least one library is required to simulate".into(),
            ));
        }
        if !stop_time.is_finite() || stop_time < 0.0 {
            return Err(BackendError::InvalidInput(
                "stop time must be finite and non-negative".into(),
            ));
        }
        let prefix = match result {
            Some(path) => absolute_output(path)?,
            None => env::current_dir()?.join(unique_name("result")),
        };
        // OMC writes `<prefix>_res.mat`, or `<prefix>_res.csv` for `outputFormat="csv"`.
        // A Dymola `resultFile` replaces the `<prefix>_res` part but keeps the directory.
        let extension = if config.csv_output.is_some() {
            "csv"
        } else {
            "mat"
        };
        let mut result_path =
            prefix.with_file_name(result_file_path(&prefix, result_file, extension));
        let automatic_result = config.result.is_none() && result_file.is_none();
        // With a Dymola `resultFile` the `<prefix>_res` file is never written, so only
        // the result file actually produced (and its run sidecar) counts as existing.
        let taken = match result_file {
            Some(_) => result_path.exists() || result_path.with_extension("json").exists(),
            None => prefix.exists() || result_path.exists(),
        };
        if taken && !automatic_result {
            return Err(BackendError::InvalidInput(format!(
                "simulation output already exists for prefix: {}",
                prefix.display()
            )));
        }
        if let Some(parent) = result_path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                BackendError::Io(io::Error::new(
                    error.kind(),
                    format!(
                        "could not create simulation output directory {}: {error}",
                        parent.display()
                    ),
                ))
            })?;
        }
        let output_prefix = unique_name("simulation");
        let mut script = self.package_path_script(package_roots)?;
        script.push_str("clearMessages();\n");
        script.push_str(&load_libraries_script(libraries)?);
        // Parameters and start values share one `-override` list; `reject_duplicate_overrides`
        // has already ruled out a name appearing in both.
        let overrides = parameters
            .iter()
            .chain(initial.iter())
            .map(|(name, value)| format!("{name}={}", overrides::runtime_value(value)))
            .collect::<Vec<_>>();
        let simflags = if overrides.is_empty() {
            String::new()
        } else {
            format!("-override={}", overrides.join(","))
        };
        script.push_str(&user_sources_script(&sources));
        script.push_str(&verify_loaded_library_versions_script(libraries));
        // Write the optional source report into this invocation's private
        // workspace, rather than infer a file from a diagnostic or load order.
        // getSourceFile returns an empty string when no filename is available.
        let source_report = format!("{output_prefix}_class_source.txt");
        if capture_source {
            script.push_str(&format!(
                "writeFile(\"{source_report}\", getSourceFile({class}));\n"
            ));
        }
        script.push_str(&simulate_call(class, &output_prefix, &config, &simflags)?);
        let (result, workspace, _cleanup) = self.run_script_in_temp(&script)?;
        let mut result = reject_failed_library_pin(result, libraries)?;
        let provenance = SimulationSourceProvenance {
            model: if capture_source {
                source_from_report(&workspace.join(&source_report), &sources)
            } else {
                None
            },
            requested_sources: sources,
        };
        // A simulation can complete after OMC ignores an override. Verify the
        // generated inventory before publishing the result.
        if !parameters.is_empty() || !initial.is_empty() {
            overrides::verify(
                &workspace.join(format!("{output_prefix}_init.xml")),
                parameters.iter().chain(initial),
                &result,
            )?;
        }
        let expected = workspace.join(format!("{output_prefix}_res.{extension}"));
        let (generated, quoted_result_field) =
            resolve_simulation_result(&result.output, &workspace, &expected).map_err(|reason| {
                BackendError::InvalidCompilerResponse {
                    version: result.omc_version.clone(),
                    output: format!("{reason}\n{}", result.output),
                }
            })?;
        let mut source_file = fs::File::open(&generated)?;
        let destination = if automatic_result {
            let parent = prefix.parent().expect("absolute automatic output prefix");
            reserve_automatic_result(parent, prefix.clone(), extension).map(
                |(allocated_path, file)| {
                    result_path = allocated_path;
                    file
                },
            )
        } else {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&result_path)
        };
        let mut destination = destination.map_err(|error| {
            BackendError::Io(io::Error::new(
                error.kind(),
                format!(
                    "could not create simulation result {}: {error}",
                    result_path.display()
                ),
            ))
        })?;
        if let Err(error) = io::copy(&mut source_file, &mut destination) {
            let _ = fs::remove_file(&result_path);
            return Err(BackendError::Io(io::Error::new(
                error.kind(),
                format!(
                    "could not copy simulation result to {}: {error}",
                    result_path.display()
                ),
            )));
        }
        // We located the exact native resultFile string while validating
        // ownership. Replace only that token after publication succeeds;
        // path-like substrings in diagnostic text and options are opaque.
        result
            .output
            .replace_range(quoted_result_field, &quote_result_destination(&result_path));
        result.result_file = Some(result_path);
        Ok((result, provenance))
    }

    /// Export one FMU through OMC and copy the resulting archive without overwriting.
    pub fn export_fmu(
        &self,
        source: &Path,
        class: &str,
        version: &str,
        fmu_type: &str,
        output: &Path,
    ) -> Result<CommandResult, BackendError> {
        validate_class(class)?;
        let source = readable_model(source)?;
        if !matches!(version, "1.0" | "2.0") {
            return Err(BackendError::InvalidInput(
                "supported export version selectors are 1.0 and 2.0; consult installed OMC capabilities".into(),
            ));
        }
        if !matches!(fmu_type, "me" | "cs" | "me_cs") {
            return Err(BackendError::InvalidInput(
                "FMU type must be me, cs, or me_cs".into(),
            ));
        }
        if version == "1.0" && fmu_type != "me" {
            return Err(BackendError::InvalidInput(
                "the documented FMI 1.0 export profile supports Model Exchange only".into(),
            ));
        }
        if output.extension().and_then(|extension| extension.to_str()) != Some("fmu") {
            return Err(BackendError::InvalidInput(
                "FMU output path must use the .fmu extension".into(),
            ));
        }
        let output = absolute_output(output)?;
        if output.exists() {
            return Err(BackendError::InvalidInput(format!(
                "refusing to overwrite existing FMU: {}",
                output.display()
            )));
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        // OMC emits C identifiers from the prefix; hyphens can make its
        // generated .c/.h names disagree and silently prevent FMU creation.
        let prefix = unique_name("fmu").replace('-', "_");
        let script = format!(
            "clearMessages();\nloaded := loadFile(\"{}\");\nif not loaded then print(\"OMOLA_FMI_LOAD_FAILED\\n\" + getErrorString()); end if;\nif loaded then fmu := buildModelFMU({}, version=\"{}\", fmuType=\"{}\", fileNamePrefix=\"{}\"); print(\"OMOLA_FMI_FILE:\" + fmu + \"\\n\"); end if;\n",
            modelica_string(&source.to_string_lossy()),
            class,
            version,
            fmu_type,
            prefix
        );
        let (mut result, workspace, _cleanup) = self.run_script_in_temp(&script)?;
        let generated = workspace.join(format!("{prefix}.fmu"));
        if result.output.contains("OMOLA_FMI_LOAD_FAILED") || !generated.is_file() {
            return Err(BackendError::InvalidCompilerResponse {
                version: result.omc_version,
                output: result.output,
            });
        }
        let mut source_file = fs::File::open(&generated)?;
        let mut destination_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)?;
        if let Err(error) = io::copy(&mut source_file, &mut destination_file) {
            let _ = fs::remove_file(&output);
            return Err(BackendError::Io(error));
        }
        result.output = result.output.replace(
            &generated.to_string_lossy().to_string(),
            &output.to_string_lossy(),
        );
        result.result_file = Some(output);
        Ok(result)
    }

    /// Import an FMU as a generated Modelica wrapper into a new directory.
    pub fn import_fmu(
        &self,
        archive: &Path,
        output_dir: &Path,
    ) -> Result<CommandResult, BackendError> {
        let archive = archive.canonicalize()?;
        if !archive.is_file() {
            return Err(BackendError::InvalidInput(format!(
                "FMU archive is not a file: {}",
                archive.display()
            )));
        }
        let output_dir = absolute_output(output_dir)?;
        if output_dir.exists() {
            return Err(BackendError::InvalidInput(format!(
                "refusing to write imported FMU into an existing directory: {}",
                output_dir.display()
            )));
        }
        if let Some(parent) = output_dir.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(&output_dir)?;
        let script = format!(
            "clearMessages();\nsetCommandLineOptions(\"--allowNonStandardModelica=reinitInAlgorithms\");\nimported := importFMU(\"{}\", workdir=\"{}\", fullPath=true);\nprint(\"OMOLA_IMPORTED_FMU:\" + imported + \"\\n\");\n",
            modelica_string(&archive.to_string_lossy()),
            modelica_string(&output_dir.to_string_lossy())
        );
        let mut result = self.run_script(&script)?;
        let generated = result
            .output
            .lines()
            .find_map(|line| line.trim().strip_prefix("OMOLA_IMPORTED_FMU:"))
            .map(str::trim)
            .filter(|path| !path.is_empty() && *path != "\"\"")
            .map(PathBuf::from)
            .ok_or_else(|| BackendError::InvalidCompilerResponse {
                version: result.omc_version.clone(),
                output: result.output.clone(),
            })?;
        if !generated.is_file() {
            return Err(BackendError::InvalidCompilerResponse {
                version: result.omc_version,
                output: result.output,
            });
        }
        result.result_file = Some(generated);
        Ok(result)
    }

    /// Run a script and return versioned command output. Scratch scripts are deleted on every exit.
    /// Translate `class` from `source` with `buildModel` into `directory` without running it.
    ///
    /// This is the shared implementation of `omola translate` (Dymola `translateModel`) and
    /// of the `translate` operation in the compatibility corpus. A build that produced no
    /// executable is reported as a compiler diagnostic with OMC's output.
    pub fn translate(
        &self,
        source: &Path,
        class: &str,
        directory: &Path,
    ) -> Result<Translation, BackendError> {
        self.translate_with_sources(&[source.to_owned()], &[], class, directory)
    }

    /// Translate `class` after loading every file in `sources` and the pinned `libraries`.
    pub fn translate_with_sources(
        &self,
        sources: &[PathBuf],
        libraries: &[(String, String)],
        class: &str,
        directory: &Path,
    ) -> Result<Translation, BackendError> {
        self.run_translation_build_with_pins(directory, class, libraries, |build| {
            translate_sources_script(sources, libraries, class, build)
        })
    }

    /// Build in a new atomically-created child directory. Repeating a translation
    /// into the same parent cannot reuse stale outputs or overwrite an earlier build.
    pub fn run_translation_build(
        &self,
        directory: &Path,
        class: &str,
        script: impl FnOnce(&Path) -> Result<String, BackendError>,
    ) -> Result<Translation, BackendError> {
        self.run_translation_build_with_pins(directory, class, &[], script)
    }

    fn run_translation_build_with_pins(
        &self,
        directory: &Path,
        class: &str,
        libraries: &[(String, String)],
        script: impl FnOnce(&Path) -> Result<String, BackendError>,
    ) -> Result<Translation, BackendError> {
        validate_class(class)?;
        let build = new_translation_directory(directory)?;
        let result =
            reject_failed_library_pin(self.run_query_script(&script(&build)?)?, libraries)?;
        parse_translation_for_class(result, &build, class)
    }

    /// Linearise `class` at `time` with OMC `linearize`, writing into `directory`.
    ///
    /// OMC simulates from 0 to `time`, linearises there and writes the linear model
    /// (`linearized_model.mo` with OMC 1.27.1) into the working directory. The matrices are read back from that file.
    pub fn linearize_with_sources(
        &self,
        sources: &[PathBuf],
        libraries: &[(String, String)],
        class: &str,
        time: f64,
        directory: &Path,
    ) -> Result<Linearization, BackendError> {
        validate_class(class)?;
        if !time.is_finite() || time < 0.0 {
            return Err(BackendError::InvalidInput(
                "linearization time must be a finite number of seconds, 0 or later".into(),
            ));
        }
        let sources = sources
            .iter()
            .map(|path| readable_model(path))
            .collect::<Result<Vec<_>, _>>()?;
        // OMC can generate either candidate name, plus incidental build artifacts.
        // Never let it write into a user directory containing a model or old result.
        let stage = TempDir::new("linearize")?;
        let stage_path = stage.path.canonicalize()?;
        let mut script = format!(
            "clearMessages();\ncd(\"{}\");\n",
            modelica_string(&stage_path.to_string_lossy())
        );
        script.push_str(&load_libraries_script(libraries)?);
        script.push_str(&user_sources_script(&sources));
        script.push_str(&verify_loaded_library_versions_script(libraries));
        script.push_str(&format!(
            "omolaLinear := linearize({class}, stopTime={time:?});\nprint(\"OMOLA_LINEARIZE_RESULT:\" + omolaLinear.resultFile + \"\\n\");\nprint(\"OMOLA_LINEARIZE_MESSAGES:\" + omolaLinear.messages + \"\\n\");\nprint(getErrorString());\n"
        ));
        // Even if a backend returns success despite the pin guard, never
        // parse or publish a linearization from the rejected environment.
        let result = reject_failed_library_pin(self.run_query_script(&script)?, libraries)?;
        let mut generated = Vec::new();
        for candidate in linear::candidate_files(&stage_path, class) {
            match fs::symlink_metadata(&candidate) {
                Ok(metadata) if metadata.is_file() => generated.push(candidate),
                Ok(_) => {
                    return Err(BackendError::InvalidCompilerResponse {
                        version: result.omc_version,
                        output: format!(
                            "linear model candidate is not a regular file: {}",
                            candidate.display()
                        ),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(BackendError::Io(error)),
            }
        }
        if generated.len() > 1 {
            return Err(BackendError::InvalidCompilerResponse {
                version: result.omc_version,
                output: format!(
                    "OMC wrote multiple ambiguous linear models in {}",
                    stage_path.display()
                ),
            });
        }
        let Some(staged_file) = generated.pop() else {
            let mut written: Vec<String> = fs::read_dir(&stage_path)?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| {
                    name.ends_with(".mo") || name.ends_with(".m") || name.ends_with(".mat")
                })
                .collect();
            written.sort();
            return Err(BackendError::CompilerDiagnostic {
                version: result.omc_version,
                output: format!(
                    "{}\nOMC wrote no linear model file ({}) in {}; model, script and result files there: {}",
                    result.output,
                    linear::candidate_files(&stage_path, class)
                        .iter()
                        .filter_map(|path| path.file_name())
                        .map(|name| name.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(" or "),
                    stage_path.display(),
                    if written.is_empty() { "none".to_owned() } else { written.join(", ") }
                ),
            });
        };
        let bytes = fs::read(&staged_file)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|error| BackendError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        let model = linear::parse_linear_model(text).map_err(|message| {
            BackendError::InvalidCompilerResponse {
                version: result.omc_version.clone(),
                output: format!("{}: {message}\n{}", staged_file.display(), result.output),
            }
        })?;
        let file = publish_linear_model(
            directory,
            staged_file.file_name().expect("linear model filename"),
            &bytes,
            |path, bytes| fs::write(path, bytes),
        )?;
        Ok(Linearization {
            omc_version: result.omc_version,
            output: result.output,
            file,
            model,
        })
    }

    /// `checkModel(class)` after loading every file in `sources` and the pinned `libraries`.
    pub fn check_with_sources(
        &self,
        sources: &[PathBuf],
        libraries: &[(String, String)],
        class: &str,
    ) -> Result<CommandResult, BackendError> {
        validate_class(class)?;
        let sources = sources
            .iter()
            .map(|path| readable_model(path))
            .collect::<Result<Vec<_>, _>>()?;
        let mut script = String::from("clearMessages();\n");
        script.push_str(&load_libraries_script(libraries)?);
        script.push_str(&user_sources_script(&sources));
        script.push_str(&verify_loaded_library_versions_script(libraries));
        // The source loader echoes `false` for its bookkeeping assignments, so success is
        // read from an explicit marker: checkModel returns an empty string on failure.
        script.push_str(&format!(
            "omolaCheck := checkModel({class});\nprint(omolaCheck + \"\\n\");\nif omolaCheck == \"\" then print(\"OMOLA_CHECK_FAILED\\n\" + getErrorString()); else print(\"OMOLA_CHECK_OK\\n\"); end if;\n"
        ));
        let result = reject_failed_library_pin(self.run_script(&script)?, libraries)?;
        if !result
            .output
            .lines()
            .any(|line| line.trim() == "OMOLA_CHECK_OK")
        {
            return Err(BackendError::CompilerDiagnostic {
                version: result.omc_version,
                output: result.output,
            });
        }
        Ok(result)
    }

    pub fn run_script(&self, script: &str) -> Result<CommandResult, BackendError> {
        self.run_script_in_temp(script).map(|(result, _, _)| result)
    }

    /// Run a read-only query script whose output may legitimately contain the text `Error:`
    /// (for example documentation HTML). Only a failed process is an error; the caller must
    /// interpret the output itself, typically through explicit markers it printed.
    pub fn run_query_script(&self, script: &str) -> Result<CommandResult, BackendError> {
        let version = self.version()?;
        let cleanup = TempDir::new("query")?;
        let path = cleanup.path.join("query.mos");
        let script = format!(
            "cd(\"{}\");\n{script}",
            modelica_string(&cleanup.path.to_string_lossy())
        );
        fs::write(&path, script)?;
        let out = self.invoke_in([path.as_os_str().to_owned()], Some(&cleanup.path))?;
        let text = output_text(&out);
        if !out.status.success() {
            return Err(failed(&version, out));
        }
        Ok(CommandResult {
            omc_version: version,
            output: text,
            result_file: None,
        })
    }

    /// Return the current project-safe Modelica path, prepending validated roots while
    /// retaining OpenModelica's installation defaults and user library directories.
    fn package_path_script(&self, roots: &[PathBuf]) -> Result<String, BackendError> {
        if roots.is_empty() {
            return Ok(String::new());
        }
        let current = self.run_script("print(\"OMOLA_MODELICAPATH:\" + getModelicaPath());\n")?;
        let current_path = current
            .output
            .lines()
            .find_map(|line| line.strip_prefix("OMOLA_MODELICAPATH:"))
            .ok_or_else(|| BackendError::InvalidCompilerResponse {
                version: current.omc_version.clone(),
                output: current.output.clone(),
            })?;
        let mut paths = roots.to_vec();
        paths.extend(env::split_paths(std::ffi::OsStr::new(current_path)));
        let joined = env::join_paths(paths).map_err(|error| BackendError::InvalidInput(format!("could not combine project package roots with OpenModelica's current library path: {error}")))?;
        let joined = joined.to_string_lossy();
        Ok(format!(
            "if not setModelicaPath(\"{}\") then print(getErrorString()); end if;\n",
            modelica_string(&joined)
        ))
    }

    fn run_script_in_temp(
        &self,
        script: &str,
    ) -> Result<(CommandResult, PathBuf, TempDir), BackendError> {
        let version = self.version()?;
        let cleanup = TempDir::new("command")?;
        let path = cleanup.path.join("command.mos");
        let script = format!(
            "cd(\"{}\");\n{script}",
            modelica_string(&cleanup.path.to_string_lossy())
        );
        fs::write(&path, script)?;
        let out = self.invoke_in([path.as_os_str().to_owned()], Some(&cleanup.path))?;
        let text = output_text(&out);
        if !out.status.success() {
            return Err(failed(&version, out));
        }
        if has_error_diagnostic(&text) {
            return Err(BackendError::CompilerDiagnostic {
                version,
                output: text,
            });
        }
        Ok((
            CommandResult {
                omc_version: version,
                output: text,
                result_file: None,
            },
            cleanup.path.clone(),
            cleanup,
        ))
    }

    fn invoke<I, S>(&self, args: I) -> Result<Output, BackendError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.invoke_in(args, None)
    }

    fn invoke_in<I, S>(&self, args: I, current_dir: Option<&Path>) -> Result<Output, BackendError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = Command::new(&self.executable);
        command.args(args);
        if let Some(dir) = current_dir {
            command.current_dir(dir);
        }
        let launch_failed = |source| BackendError::LaunchFailed {
            executable: self.executable.clone(),
            source,
        };
        let Some(flag) = &self.cancel else {
            return command.output().map_err(launch_failed);
        };
        use std::io::Read;
        use std::process::Stdio;
        use std::sync::atomic::Ordering;
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(launch_failed)?;
        #[cfg(windows)]
        let mut job = JobHandle::create();
        #[cfg(windows)]
        if job.as_ref().is_some_and(|job| !job.assign(&child)) {
            job = None;
        }
        let mut out = child.stdout.take().expect("stdout piped");
        let mut err = child.stderr.take().expect("stderr piped");
        let out_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.read_to_end(&mut b);
            b
        });
        let err_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err.read_to_end(&mut b);
            b
        });
        loop {
            if let Some(status) = child.try_wait()? {
                let stdout = out_t.join().unwrap_or_default();
                let stderr = err_t.join().unwrap_or_default();
                return Ok(std::process::Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if flag.load(Ordering::Relaxed) {
                #[cfg(windows)]
                kill_tree(&mut child, job.as_ref());
                #[cfg(not(windows))]
                kill_tree(&mut child);
                let _ = child.wait();
                return Err(BackendError::Cancelled);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

#[cfg(unix)]
fn kill_tree(child: &mut std::process::Child) {
    // `process_group(0)` made the child the leader of its own group, so its pid is the
    // group id. Signal the group directly: running `kill -TERM -<pid>` instead reached
    // procps-ng 3.3 (Ubuntu 22.04 and the OpenModelica images), which reads `-<pid>` as
    // `kill(-1)` and signals every process of the user.
    let Ok(group) = libc::pid_t::try_from(child.id()) else {
        let _ = child.kill();
        return;
    };
    if group > 1 {
        // SAFETY: `killpg` only sends a signal; `group` is the id of the group the child
        // leads, never 0 or 1.
        unsafe {
            libc::killpg(group, libc::SIGTERM);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        if child.try_wait().ok().flatten().is_none() {
            // SAFETY: as above.
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
}

#[cfg(windows)]
struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl JobHandle {
    fn create() -> Option<Self> {
        use std::{mem, ptr};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let handle = unsafe {
            // SAFETY: Null security attributes and name request a private unnamed job object.
            CreateJobObjectW(ptr::null(), ptr::null())
        };
        if handle.is_null() {
            return None;
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe {
            // SAFETY: The Windows limit-information C struct permits zero in every field.
            mem::zeroed()
        };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            // SAFETY: `limits` is initialized and its size matches the selected information class.
            windows_sys::Win32::System::JobObjects::SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &mut limits as *mut _ as *mut _,
                mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            unsafe {
                // SAFETY: `handle` was returned by CreateJobObjectW above and is owned here.
                windows_sys::Win32::Foundation::CloseHandle(handle);
            }
            return None;
        }
        Some(Self(handle))
    }

    fn assign(&self, child: &std::process::Child) -> bool {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            // SAFETY: The child handle remains owned by `child`; this call only assigns its process.
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                self.0,
                child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
            ) != 0
        }
    }

    fn terminate(&self) -> bool {
        unsafe {
            // SAFETY: `self.0` is a live job handle owned by this guard.
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) != 0
        }
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            // SAFETY: This guard uniquely owns the valid handle returned by CreateJobObjectW.
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn kill_tree(child: &mut std::process::Child, job: Option<&JobHandle>) {
    if !job.is_some_and(JobHandle::terminate) {
        // Job Object setup can be unavailable in restricted environments; retain legacy behavior.
        let _ = child.kill();
    }
}

/// A scratch directory owned exclusively by this operation.
pub struct TempDir {
    path: PathBuf,
}
impl TempDir {
    fn new(kind: &str) -> Result<Self, BackendError> {
        Ok(Self::new_in(&env::temp_dir(), kind)?)
    }

    /// Reserve a unique scratch directory in an existing parent directory.
    pub fn new_in(parent: &Path, kind: &str) -> io::Result<Self> {
        Ok(Self {
            path: create_unique_directory(parent, kind)?,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Relinquish automatic cleanup while preserving the caller-owned directory.
    pub fn persist(mut self) -> PathBuf {
        std::mem::take(&mut self.path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn source_from_report(report: &Path, sources: &[PathBuf]) -> Option<PathBuf> {
    let reported = fs::read_to_string(report).ok()?;
    let path = Path::new(&reported);
    // Missing/relative names (including interactive buffers) cannot establish
    // ownership. Do not treat an unrelated/library filename as an opened file.
    if !path.is_absolute() {
        return None;
    }
    let canonical = fs::canonicalize(path).ok()?;
    sources.iter().find(|source| **source == canonical).cloned()
}

fn readable_model(path: &Path) -> Result<PathBuf, BackendError> {
    let canonical = fs::canonicalize(path).map_err(|e| {
        BackendError::InvalidInput(format!(
            "model file is not readable at {}: {e}",
            path.display()
        ))
    })?;
    if !canonical.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "model path is not a file: {}",
            canonical.display()
        )));
    }
    Ok(canonical)
}

fn user_sources_script(sources: &[PathBuf]) -> String {
    let mut script = String::new();
    for index in 0..sources.len() {
        script.push_str(&format!("omolaSourceLoaded{index} := false;\n"));
    }
    script.push_str("omolaSourceProgress := true;\nwhile omolaSourceProgress loop\nomolaSourceProgress := false;\n");
    for (index, source) in sources.iter().enumerate() {
        script.push_str(&format!(
            "if not omolaSourceLoaded{index} then\nclearMessages();\nomolaSourceLoaded{index} := loadFile(\"{}\");\nif omolaSourceLoaded{index} then omolaSourceProgress := true; else clearMessages(); end if;\nend if;\n",
            modelica_string(&source.to_string_lossy())
        ));
    }
    script.push_str("end while;\n");
    if let Some(primary) = sources.len().checked_sub(1) {
        script.push_str(&format!(
            "if not omolaSourceLoaded{primary} then\nclearMessages();\nloaded := loadFile(\"{}\");\nif not loaded then print(getErrorString()); exit(1); end if;\nend if;\n",
            modelica_string(&sources[primary].to_string_lossy())
        ));
    }
    script
}
/// Validate a qualified Modelica class name (`A.B.C`) before embedding it in a script.
pub fn validate_class_name(class: &str) -> Result<(), BackendError> {
    validate_class(class)
}

/// Escape text for use inside a Modelica string literal in an OMC script.
pub fn escape_modelica_string(s: &str) -> String {
    modelica_string(s)
}

/// OMC's `variableFilter` is a regular expression over the flattened variable names.
///
/// Only characters that cannot end the surrounding Modelica string literal or break
/// out of the generated script are accepted; a filter with a quote, a backslash or a
/// newline is rejected instead of being escaped into something OMC would misread.
fn validate_variable_filter(filter: Option<&str>) -> Result<(), BackendError> {
    let Some(filter) = filter else {
        return Ok(());
    };
    if filter.is_empty() {
        return Err(BackendError::InvalidInput(
            "the variable filter must not be empty; omit it to keep every variable".into(),
        ));
    }
    if filter.len() > 512
        || !filter
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '"' && c != '\\')
    {
        return Err(BackendError::InvalidInput(
            "the variable filter may only use printable ASCII without quotes or backslashes".into(),
        ));
    }
    Ok(())
}

/// Files produced by [`Omc::translate`].
#[derive(Debug, Clone)]
pub struct Translation {
    pub omc_version: String,
    pub output: String,
    /// The generated simulation executable, inside the build directory.
    pub executable: PathBuf,
    /// The generated `_init.xml` start-value file, inside the build directory.
    pub init_file: PathBuf,
}

/// Resolve a unique artifact marker using the same rules as artifact
/// validation. The byte offset ends immediately after that line (LF or
/// CRLF), allowing the diagnostic reader to anchor to the verified envelope.
fn unique_translation_marker<'a>(output: &'a str, prefix: &str) -> Option<(usize, &'a str)> {
    let mut found = None;
    let mut end = 0;
    for line in output.split_inclusive('\n') {
        end += line.len();
        if let Some(value) = line.trim().strip_prefix(prefix) {
            if found.replace((end, value.trim())).is_some() {
                return None;
            }
        }
    }
    found
}

impl Translation {
    /// Diagnostics following the artifact pair in generated order. A marker
    /// in a compiler prelude or between the artifact lines does not own the
    /// diagnostics. Without a post-artifact marker there is no diagnostic
    /// section; later marker-like lines are part of its raw text.
    pub fn diagnostics(&self) -> &str {
        let Some((executable_end, _)) =
            unique_translation_marker(&self.output, "OMOLA_TRANSLATE_EXECUTABLE:")
        else {
            return "";
        };
        let Some((init_end, _)) = unique_translation_marker(&self.output, "OMOLA_TRANSLATE_INIT:")
        else {
            return "";
        };
        if executable_end >= init_end {
            return "";
        }
        let mut remaining = &self.output[init_end..];
        while let Some((line, next)) = remaining.split_once('\n') {
            if line.trim_end_matches('\r') == "OMOLA_TRANSLATE_ERRORS" {
                return next.trim();
            }
            remaining = next;
        }
        ""
    }
}

/// What [`Omc::linearize_with_sources`] produced.
#[derive(Debug, Clone)]
pub struct Linearization {
    pub omc_version: String,
    pub output: String,
    /// OMC's linear model file (`linearized_model.mo` with OMC 1.27.1).
    pub file: PathBuf,
    pub model: linear::LinearModel,
}

fn ordinary_translation_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
        let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
        if wide.starts_with(&unc) {
            let mut ordinary = vec![b'\\' as u16, b'\\' as u16];
            ordinary.extend_from_slice(&wide[unc.len()..]);
            return PathBuf::from(OsString::from_wide(&ordinary));
        }
        if wide.starts_with(&verbatim) && wide.get(verbatim.len() + 1) == Some(&(b':' as u16)) {
            return PathBuf::from(OsString::from_wide(&wide[verbatim.len()..]));
        }
    }
    path.to_path_buf()
}

fn new_translation_directory(directory: &Path) -> io::Result<PathBuf> {
    let parent = ordinary_translation_path(&directory.canonicalize()?);
    loop {
        let build = parent.join(unique_name("translation"));
        match fs::create_dir(&build) {
            Ok(()) => return Ok(build),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

/// Resolve only a regular, nonempty artifact in the chosen build folder.
fn translation_artifact(directory: &Path, value: &str, executable: bool) -> io::Result<PathBuf> {
    if value.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty build artifact marker",
        ));
    }
    let mut path = directory.join(value);
    // Some Windows OMC versions report the executable without the suffix. Append
    // instead of replacing the extension: a qualified Modelica class contains dots.
    if executable && cfg!(windows) && !path.is_file() {
        let mut candidate = path.into_os_string();
        candidate.push(".exe");
        path = PathBuf::from(candidate);
    }
    let metadata = fs::symlink_metadata(&path)?;
    let canonical = path.canonicalize()?;
    if !metadata.is_file() || metadata.len() == 0 || canonical.parent() != Some(directory) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid build artifact {}", path.display()),
        ));
    }
    Ok(ordinary_translation_path(&canonical))
}

fn invalid_artifact(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Reject unrelated files and executable-looking names that are not platform binaries.
fn validate_translation_executable(path: &Path) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path)?.permissions().mode() & 0o111 == 0 {
            return Err(invalid_artifact("generated executable is not executable"));
        }
    }
    let mut file = fs::File::open(path)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    if cfg!(windows) {
        if &header[..2] != b"MZ" {
            return Err(invalid_artifact("generated executable has no PE header"));
        }
        let offset = u32::from_le_bytes(header[60..64].try_into().expect("4 bytes")) as u64;
        file.seek(SeekFrom::Start(offset))?;
        let mut signature = [0u8; 4];
        file.read_exact(&mut signature)?;
        if signature != *b"PE\0\0" {
            return Err(invalid_artifact("generated executable has no PE signature"));
        }
    } else if cfg!(target_os = "macos") {
        if !matches!(
            &header[..4],
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xca, 0xfe, 0xba, 0xbf]
        ) {
            return Err(invalid_artifact(
                "generated executable has no Mach-O header",
            ));
        }
    } else if &header[..4] != b"\x7fELF"
        || !matches!(header[4], 1 | 2)
        || !matches!(header[5], 1 | 2)
        || header[6] != 1
    {
        return Err(invalid_artifact(
            "generated executable has no valid ELF header",
        ));
    } else {
        let kind = if header[5] == 1 {
            u16::from_le_bytes([header[16], header[17]])
        } else {
            u16::from_be_bytes([header[16], header[17]])
        };
        if !matches!(kind, 2 | 3) {
            return Err(invalid_artifact("ELF artifact is not executable or PIE"));
        }
    }
    Ok(())
}

fn validate_translation_init(path: &Path, class: &str) -> io::Result<()> {
    use quick_xml::{events::Event, Reader};
    let mut reader = Reader::from_file(path).map_err(io::Error::other)?;
    reader.config_mut().trim_text(true);
    let mut buffer = Vec::new();
    let mut depth = 0usize;
    let mut closed = false;
    let mut variables = false;
    loop {
        match reader
            .read_event_into(&mut buffer)
            .map_err(io::Error::other)?
        {
            Event::Start(tag) => {
                if depth == 0 {
                    if closed || tag.name().as_ref() != b"fmiModelDescription" {
                        return Err(invalid_artifact("init XML is not an fmiModelDescription"));
                    }
                    let model = tag
                        .try_get_attribute(b"modelName")
                        .map_err(io::Error::other)?
                        .ok_or_else(|| invalid_artifact("init XML has no modelName"))?;
                    let model = model
                        .decode_and_unescape_value(reader.decoder())
                        .map_err(io::Error::other)?;
                    if model != class {
                        return Err(invalid_artifact("init XML names a different model"));
                    }
                } else if depth == 1 && tag.name().as_ref() == b"ModelVariables" {
                    if variables {
                        return Err(invalid_artifact("duplicate ModelVariables"));
                    }
                    variables = true;
                }
                depth += 1;
            }
            Event::Empty(tag) if depth == 1 && tag.name().as_ref() == b"ModelVariables" => {
                if variables {
                    return Err(invalid_artifact("duplicate ModelVariables"));
                }
                variables = true;
            }
            Event::Empty(_) if depth == 0 => return Err(invalid_artifact("unexpected XML root")),
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| invalid_artifact("unbalanced init XML"))?;
                if depth == 0 {
                    closed = true;
                }
            }
            Event::Text(text) if depth == 0 && !text.is_empty() => {
                return Err(invalid_artifact("unexpected text outside XML root"))
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    if !closed || depth != 0 || !variables {
        return Err(invalid_artifact("incomplete init XML"));
    }
    Ok(())
}

/// Read shared markers, require the expected artifact pair and check their structure.
/// The execution path supplies a fresh directory, so old files cannot satisfy this check.
/// Parse a compiler answer when the expected class is not available to the caller.
/// The artifact pair must still match the class inferred from the executable name.
/// Production builds use `parse_translation_for_class` with the requested class.
pub fn parse_translation(
    result: CommandResult,
    directory: &Path,
) -> Result<Translation, BackendError> {
    let class = result
        .output
        .lines()
        .find_map(|line| line.trim().strip_prefix("OMOLA_TRANSLATE_EXECUTABLE:"))
        .and_then(|name| Path::new(name.trim()).file_name())
        .and_then(|name| name.to_str())
        .map(|name| {
            if cfg!(windows) {
                name.strip_suffix(".exe").unwrap_or(name)
            } else {
                name
            }
        })
        .unwrap_or_default()
        .to_owned();
    parse_translation_for_class(result, directory, &class)
}

pub fn parse_translation_for_class(
    result: CommandResult,
    directory: &Path,
    class: &str,
) -> Result<Translation, BackendError> {
    if validate_class(class).is_err() {
        return Err(BackendError::CompilerDiagnostic {
            version: result.omc_version,
            output: "invalid translation class".into(),
        });
    }
    let marker =
        |prefix: &str| unique_translation_marker(&result.output, prefix).map(|(_, value)| value);
    let verified = (|| -> io::Result<(PathBuf, PathBuf)> {
        if has_error_diagnostic(&result.output) {
            return Err(invalid_artifact("compiler reported an error"));
        }
        let directory = directory.canonicalize()?;
        let executable = translation_artifact(
            &directory,
            marker("OMOLA_TRANSLATE_EXECUTABLE:").unwrap_or_default(),
            true,
        )?;
        let init_file = translation_artifact(
            &directory,
            marker("OMOLA_TRANSLATE_INIT:").unwrap_or_default(),
            false,
        )?;
        let expected_exe = if cfg!(windows) {
            format!("{class}.exe")
        } else {
            class.to_owned()
        };
        if executable.file_name().and_then(|name| name.to_str()) != Some(expected_exe.as_str())
            || init_file.file_name().and_then(|name| name.to_str())
                != Some(format!("{class}_init.xml").as_str())
        {
            return Err(invalid_artifact(
                "compiler named unrelated translation artifacts",
            ));
        }
        validate_translation_executable(&executable)?;
        validate_translation_init(&init_file, class)?;
        Ok((executable, init_file))
    })();
    let (executable, init_file) = verified.map_err(|error| BackendError::CompilerDiagnostic {
        version: result.omc_version.clone(),
        output: format!(
            "translation artifacts not verified: {error}\n{}",
            result.output
        ),
    })?;
    Ok(Translation {
        omc_version: result.omc_version,
        output: result.output,
        executable,
        init_file,
    })
}

/// Shared build-only statement and artifact markers for CLI and GUI.
pub fn translation_build_statement(class: &str) -> Result<String, BackendError> {
    validate_class(class)?;
    Ok(format!(
        "omolaTranslate := buildModel({class});\nprint(\"OMOLA_TRANSLATE_EXECUTABLE:\" + omolaTranslate[1] + \"\\n\");\nprint(\"OMOLA_TRANSLATE_INIT:\" + omolaTranslate[2] + \"\\n\");\nprint(\"OMOLA_TRANSLATE_ERRORS\\n\" + getErrorString());\n"
    ))
}

/// Script that builds `class` in `directory` without running it.
///
/// `buildModel` returns `{"<executable>", "<init file>"}`; both entries are empty when
/// the translation or the C compilation failed. The markers carry them back to the
/// caller, which reports a failed build as a diagnostic instead of a success.
pub fn translate_script(
    source: &Path,
    class: &str,
    directory: &Path,
) -> Result<String, BackendError> {
    translate_sources_script(&[source.to_path_buf()], &[], class, directory)
}

/// [`translate_script`] for several user files plus pinned libraries.
///
/// Every file is loaded (in dependency order, as for simulation) before `class` is built,
/// so a script that opened a package and a model using it can translate either.
pub fn translate_sources_script(
    sources: &[PathBuf],
    libraries: &[(String, String)],
    class: &str,
    directory: &Path,
) -> Result<String, BackendError> {
    validate_class(class)?;
    let sources = sources
        .iter()
        .map(|path| readable_model(path))
        .collect::<Result<Vec<_>, _>>()?;
    let mut script = format!(
        "clearMessages();\ncd(\"{}\");\n",
        modelica_string(&directory.to_string_lossy())
    );
    script.push_str(&load_libraries_script(libraries)?);
    let sources = sources
        .iter()
        .map(|source| ordinary_translation_path(source))
        .collect::<Vec<_>>();
    script.push_str(&user_sources_script(&sources));
    script.push_str(&verify_loaded_library_versions_script(libraries));
    script.push_str(&translation_build_statement(class)?);
    Ok(script)
}

fn validate_class(class: &str) -> Result<(), BackendError> {
    let valid = !class.is_empty()
        && class.split('.').all(|part| {
            let mut chars = part.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
    if valid {
        Ok(())
    } else {
        Err(BackendError::InvalidInput(
            "class must be a qualified Modelica name using letters, digits, and underscores".into(),
        ))
    }
}

/// Result file written for a simulation prefix.
///
/// Without a Dymola `resultFile` this is Omola's `<prefix>_res.<ext>`. With one it is
/// `<name>.<ext>` in the prefix's directory, where `<ext>` follows the result format
/// (`mat` or `csv`).
fn result_file_path(prefix: &Path, result_file: Option<&str>, extension: &str) -> String {
    let stem = match result_file {
        Some(name) => name.to_owned(),
        None => format!(
            "{}_res",
            prefix.file_name().unwrap_or_default().to_string_lossy()
        ),
    };
    format!("{stem}.{extension}")
}

/// Validate a Dymola `resultFile` name.
///
/// Dymola treats the name as a file name, not a path: the directory comes from the
/// session. Accepting a separator would let a script write outside the output
/// directory, so only a single portable file-name segment is allowed.
pub fn validate_result_file_name(name: &str) -> Result<(), BackendError> {
    let invalid = || {
        BackendError::InvalidInput(format!(
            "result file name {name:?} must be a single file name without a path, an extension, or a reserved character"
        ))
    };
    if name.is_empty()
        || name.len() > 120
        || name == "."
        || name == ".."
        || name == "<undefined>"
        || name.starts_with('.')
        || name
            .chars()
            .any(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '.' && c != '+')
        || name.ends_with(".mat")
        || name.ends_with(".csv")
    {
        return Err(invalid());
    }
    Ok(())
}

/// Split comma-separated scalar override entries without splitting a literal
/// multidimensional subscript. This intentionally accepts only one bracket
/// level, matching the pinned OMC runtime tokenizer. Name and numeric-value
/// validation remain separate; no input spelling is rewritten here.
pub fn split_override_list<'a>(value: &'a str, kind: &str) -> Result<Vec<&'a str>, BackendError> {
    let invalid = || {
        BackendError::InvalidInput(format!("invalid {kind} list: expected comma-separated name=value numeric overrides with balanced scalar subscripts"))
    };
    let mut entries = Vec::new();
    let mut in_subscript = false;
    let mut start = 0;
    for (index, ch) in value.char_indices() {
        match ch {
            '[' if !in_subscript => in_subscript = true,
            ']' if in_subscript => in_subscript = false,
            '[' | ']' => return Err(invalid()),
            ',' if !in_subscript => {
                let item = &value[start..index];
                if item.trim().is_empty() {
                    return Err(invalid());
                }
                entries.push(item);
                start = index + 1;
            }
            _ => {}
        }
    }
    let last = &value[start..];
    if in_subscript || last.trim().is_empty() {
        return Err(invalid());
    }
    entries.push(last);
    Ok(entries)
}

pub fn validate_parameter_overrides(parameters: &[(String, String)]) -> Result<(), BackendError> {
    validate_numeric_overrides(parameters, "parameter")
}

/// Validate `name=value` pairs sent to OMC as `-override`.
///
/// `kind` names the caller's concept in diagnostics: `parameter` for `--parameters`,
/// `start value` for `--initial`. Both end up in the same `-override` list, so a name
/// may appear once across the two.
pub fn validate_numeric_overrides(
    overrides: &[(String, String)],
    kind: &str,
) -> Result<(), BackendError> {
    let mut seen = std::collections::HashSet::new();
    for (name, value) in overrides {
        overrides::validate_name(name).map_err(|_| {
            BackendError::InvalidInput(format!("invalid Modelica {kind} name: {name}"))
        })?;
        let number = value.parse::<f64>().map_err(|_| {
            BackendError::InvalidInput(format!("{kind} `{name}` must have a finite numeric value"))
        })?;
        if !number.is_finite() {
            return Err(BackendError::InvalidInput(format!(
                "{kind} `{name}` must have a finite numeric value"
            )));
        }
        if !seen.insert(name) {
            return Err(BackendError::InvalidInput(format!(
                "{kind} override repeated: {name}"
            )));
        }
    }
    Ok(())
}

/// Reject a name that is both a parameter override and a start value.
///
/// OMC's `-override` is a single list; two entries for one name would silently keep
/// the last, which is exactly the Dymola session-state ambiguity this mapping exists
/// to remove.
pub fn reject_duplicate_overrides(
    parameters: &[(String, String)],
    initial: &[(String, String)],
) -> Result<(), BackendError> {
    for (name, _) in initial {
        if parameters.iter().any(|(parameter, _)| parameter == name) {
            return Err(BackendError::InvalidInput(format!(
                "`{name}` is set both as a parameter and as a start value; keep one"
            )));
        }
    }
    Ok(())
}

const EXACT_LIBRARY_PIN_FAILED: &str = "OMOLA_EXACT_LIBRARY_PIN_FAILED";

fn exact_library_pin_failed(output: &str, libraries: &[(String, String)]) -> bool {
    !libraries.is_empty()
        && output.lines().any(|line| {
            let line = line.trim().trim_matches('"');
            line == EXACT_LIBRARY_PIN_FAILED
                || libraries.iter().any(|(name, version)| {
                    line.starts_with(&format!("Error: exact library {name} {version} "))
                })
        })
}

/// Only operations with explicit pins interpret the reserved guard response.
/// A backend may return success despite emitting the marker; never trust an
/// apparently successful result, artifact pair or check marker in that case.
fn reject_failed_library_pin(
    result: CommandResult,
    libraries: &[(String, String)],
) -> Result<CommandResult, BackendError> {
    if exact_library_pin_failed(&result.output, libraries) {
        Err(BackendError::CompilerDiagnostic {
            version: result.omc_version,
            output: format!("exact library pin validation failed\n{}", result.output),
        })
    } else {
        Ok(result)
    }
}

fn load_libraries_script(libraries: &[(String, String)]) -> Result<String, BackendError> {
    let mut script = String::new();
    for (name, version) in libraries {
        validate_class(name)?;
        if version.is_empty()
            || !version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
        {
            return Err(BackendError::InvalidInput(format!(
                "library {name} must use a non-empty, exact version identifier"
            )));
        }
        script.push_str(&format!(
            "packageLoaded := loadModel({}, {{\"{}\"}}, requireExactVersion=true);\nif not packageLoaded then print(getErrorString()); print(\"Error: exact library {} {} could not be loaded\\n{EXACT_LIBRARY_PIN_FAILED}\\n\"); exit(1); end if;\n",
            name,
            modelica_string(version),
            name,
            modelica_string(version)
        ));
    }
    Ok(script)
}

/// Recheck the actual selected version after all user sources (including their
/// uses annotations) have been loaded. `load_libraries_script` has already
/// validated the package names and version literals for these same pins.
fn verify_loaded_library_versions_script(libraries: &[(String, String)]) -> String {
    let mut script = String::new();
    for (name, version) in libraries {
        script.push_str(&format!(
            "if getVersion({name}) <> \"{version}\" then print(\"Error: exact library {name} {version} loaded version \" + getVersion({name}) + \"\\n{EXACT_LIBRARY_PIN_FAILED}\\n\"); exit(1); end if;\n",
            version = modelica_string(version),
        ));
    }
    script
}

/// Validate exact dependency versions without needing to start OpenModelica.
pub fn validate_library_pins(libraries: &[(String, String)]) -> Result<(), BackendError> {
    load_libraries_script(libraries).map(|_| ())
}

/// Build the `simulate(...)` statement used by [`Omc::simulate_class`].
///
/// Options that are `None` are left out entirely. Capture the returned record
/// explicitly and parse the native SimulationResult record.
fn simulate_call(
    class: &str,
    output_prefix: &str,
    config: &SimulationConfig<'_>,
    simflags: &str,
) -> Result<String, BackendError> {
    let mut call = format!(
        "omolaSimulationResult := simulate({}, stopTime={}",
        class, config.stop_time
    );
    if let Some(start_time) = config.start_time {
        if !start_time.is_finite() {
            return Err(BackendError::InvalidInput(
                "start time must be finite".into(),
            ));
        }
        if start_time > config.stop_time {
            return Err(BackendError::InvalidInput(format!(
                "start time ({start_time}) must not be later than the stop time ({})",
                config.stop_time
            )));
        }
        call.push_str(&format!(", startTime={start_time}"));
    }
    if let Some(intervals) = config.number_of_intervals {
        if intervals == 0 {
            return Err(BackendError::InvalidInput(
                "number of intervals must be at least 1".into(),
            ));
        }
        call.push_str(&format!(", numberOfIntervals={intervals}"));
    }
    if let Some(tolerance) = config.tolerance {
        if !tolerance.is_finite() || tolerance <= 0.0 || tolerance >= 1.0 {
            return Err(BackendError::InvalidInput(
                "tolerance must be greater than 0 and smaller than 1".into(),
            ));
        }
        call.push_str(&format!(", tolerance={tolerance}"));
    }
    if let Some(method) = config.method {
        if !SIMULATION_METHODS.contains(&method) {
            return Err(BackendError::InvalidInput(format!(
                "unsupported integration method {method:?}; expected one of {}",
                SIMULATION_METHODS.join(", ")
            )));
        }
        call.push_str(&format!(", method=\"{}\"", modelica_string(method)));
    }
    if let Some(csv) = config.csv_output {
        validate_variable_filter(csv.variable_filter)?;
        call.push_str(", outputFormat=\"csv\"");
        if let Some(filter) = csv.variable_filter {
            call.push_str(&format!(", variableFilter=\"{}\"", modelica_string(filter)));
        }
    }
    call.push_str(&format!(
        ", fileNamePrefix=\"{}\", simflags=\"{}\");\n",
        output_prefix,
        modelica_string(simflags)
    ));
    Ok(call)
}

// Write into an owned directory on the destination filesystem and publish
// atomically without replacing any existing entry. Unsupported hard links are
// an explicit error, never a fallback to a racy or partially visible write.
fn publish_linear_model(
    directory: &Path,
    name: &std::ffi::OsStr,
    bytes: &[u8],
    write: impl FnOnce(&Path, &[u8]) -> io::Result<()>,
) -> Result<PathBuf, BackendError> {
    fs::create_dir_all(directory)?;
    let directory = directory.canonicalize()?;
    let publish = TempDir::new_in(&directory, "linearize-publish")?;
    let staged = publish.path().join("model.mo");
    write(&staged, bytes)?;
    let destination = directory.join(name);
    fs::hard_link(&staged, &destination).map_err(|error| {
        BackendError::Io(io::Error::new(
            error.kind(),
            format!(
                "could not publish linear model {} atomically without overwriting: {error}",
                destination.display()
            ),
        ))
    })?;
    Ok(destination)
}

fn absolute_output(path: &Path) -> Result<PathBuf, BackendError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(env::current_dir()?.join(path))
    }
}
/// Candidate name for a temporary file or folder. Unique within this process,
/// even when the clock has not advanced; callers must reserve it atomically.
pub fn unique_name(kind: &str) -> String {
    unique_name_at(
        kind,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    )
}

fn unique_name_at(kind: &str, nanos: u128) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut observed = NEXT.load(Ordering::Relaxed);
    let sequence = loop {
        let next = observed
            .checked_add(1)
            .expect("unique name sequence exhausted");
        match NEXT.compare_exchange_weak(observed, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break observed,
            Err(current) => observed = current,
        }
    };
    format!("omola-{kind}-{nanos}-{}-{sequence}", std::process::id())
}

// Only an exclusive reservation is ownership. Collisions can still arise across
// processes/reused PIDs or when an earlier artifact remains in the parent.
const MAX_RESERVATION_ATTEMPTS: usize = 128;
fn reserve_unique_path<T>(
    mut candidate: impl FnMut() -> PathBuf,
    mut reserve: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    for _ in 0..MAX_RESERVATION_ATTEMPTS {
        let path = candidate();
        match reserve(&path) {
            Ok(value) => return Ok((path, value)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve a unique Omola output after 128 attempts",
    ))
}

/// Reserve a new directory in an existing parent; the caller owns its lifetime.
/// Never reuses an existing directory, file, or symlink.
pub fn create_unique_directory(parent: &Path, kind: &str) -> io::Result<PathBuf> {
    if kind.is_empty()
        || !kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid output kind",
        ));
    }
    reserve_unique_path(
        || parent.join(unique_name(kind)),
        |path| fs::create_dir(path),
    )
    .map(|(path, ())| path)
}

fn entry_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn reserve_automatic_result(
    parent: &Path,
    first_prefix: PathBuf,
    extension: &str,
) -> io::Result<(PathBuf, fs::File)> {
    let mut first = Some(first_prefix);
    let (prefix, file) = reserve_unique_path(
        || {
            first
                .take()
                .unwrap_or_else(|| parent.join(unique_name("result")))
        },
        |prefix| {
            let result = prefix.with_file_name(result_file_path(prefix, None, extension));
            if entry_exists(prefix)? || entry_exists(&result.with_extension("json"))? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(result)
        },
    )?;
    Ok((
        prefix.with_file_name(result_file_path(&prefix, None, extension)),
        file,
    ))
}
fn has_error_diagnostic(text: &str) -> bool {
    text.contains("Error:")
        || text.contains("Failed to build model:")
        || text.contains("Simulation execution failed for model:")
        || text.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("Error:")
                || trimmed.starts_with("Error ")
                || trimmed.starts_with("Notification: Error")
        })
}
fn contains_false(text: &str) -> bool {
    text.lines()
        .any(|line| matches!(line.trim(), "false" | "\"false\""))
}
// OpenModelica 1.27.1 prints simulate()'s SimulationResult record on both
// tested platforms. Read the resultFile member of that record only; arbitrary
// diagnostics and quoted message content are never result-file authority.
#[derive(Default)]
struct RecordQuotes {
    quoted: bool,
    escaped: bool,
}

impl RecordQuotes {
    fn feed(&mut self, ch: char) {
        if self.escaped {
            self.escaped = false;
        } else if self.quoted && ch == '\\' {
            self.escaped = true;
        } else if ch == '"' {
            self.quoted = !self.quoted;
        }
    }
}

fn record_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn record_start(line: &str) -> Option<&str> {
    let name = line.trim().strip_prefix("record ")?;
    name.split('.').all(record_identifier).then_some(name)
}

fn result_path_string(value: &str) -> Result<PathBuf, String> {
    let mut chars = value.trim().chars();
    if chars.next() != Some('"') {
        return Err("simulation resultFile is not a quoted string".into());
    }
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if chars.any(|ch| !ch.is_whitespace()) {
                    return Err("simulation resultFile has trailing syntax".into());
                }
                if path.is_empty() || path == "<undefined>" {
                    return Err("simulation resultFile has no file".into());
                }
                return Ok(PathBuf::from(path));
            }
            '\\' => path.push(match chars.next() {
                Some('\\') => '\\',
                Some('"') => '"',
                Some('\'') => '\'',
                Some('?') => '?',
                Some('a') => '\x07',
                Some('b') => '\x08',
                Some('f') => '\x0c',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('v') => '\x0b',
                _ => return Err("simulation resultFile contains an invalid escape".into()),
            }),
            ch => path.push(ch),
        }
    }
    Err("simulation resultFile string is unterminated".into())
}

// SimulationResult contains only scalar strings and timing numbers. Require
// one complete value per field; a missing comma must not hide another field
// inside an otherwise accepted value. Diagnostic strings remain opaque.
fn record_scalar(value: &str) -> bool {
    let value = value.trim();
    if !value.starts_with('"') {
        return value.parse::<f64>().is_ok();
    }
    let mut quotes = RecordQuotes::default();
    for (offset, ch) in value.char_indices() {
        quotes.feed(ch);
        if offset != 0 && !quotes.quoted {
            return value[offset + ch.len_utf8()..].trim().is_empty();
        }
    }
    false
}

struct LocatedResultFile {
    path: PathBuf,
    quoted_range: std::ops::Range<usize>,
}

// Encode just the displayed Modelica string, not the native path held in
// CommandResult or the run-metadata sidecar.
fn quote_result_destination(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for ch in path.to_string_lossy().chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\x07' => quoted.push_str("\\a"),
            '\x08' => quoted.push_str("\\b"),
            '\x0c' => quoted.push_str("\\f"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            '\x0b' => quoted.push_str("\\v"),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn simulation_record_path(body: &str) -> Result<LocatedResultFile, String> {
    let mut quotes = RecordQuotes::default();
    let mut start = 0;
    let mut fields = Vec::new();
    for (offset, ch) in body.char_indices() {
        if ch == ',' && !quotes.quoted {
            fields.push((start, &body[start..offset]));
            start = offset + 1;
        }
        quotes.feed(ch);
    }
    if quotes.quoted {
        return Err("simulation result record contains an unterminated string".into());
    }
    fields.push((start, &body[start..]));
    let mut seen = std::collections::BTreeSet::new();
    let mut result = None;
    for (field_start, field) in fields {
        let (raw_name, value) = field
            .split_once('=')
            .ok_or("simulation result record has a malformed field")?;
        let name = raw_name.trim();
        if !record_identifier(name) || !record_scalar(value) {
            return Err("simulation result record has a malformed field".into());
        }
        if !seen.insert(name) {
            return Err("simulation result record has a duplicate field".into());
        }
        if name == "resultFile" {
            let token_start =
                field_start + raw_name.len() + 1 + (value.len() - value.trim_start().len());
            result = Some(LocatedResultFile {
                path: result_path_string(value)?,
                quoted_range: token_start..token_start + value.trim().len(),
            });
        }
    }
    result.ok_or_else(|| "simulation result record has no resultFile field".into())
}

fn simulation_result_record(text: &str) -> Result<LocatedResultFile, String> {
    struct ActiveRecord<'a> {
        name: &'a str,
        end: String,
        body_start: usize,
        quotes: RecordQuotes,
    }

    let mut active: Option<ActiveRecord<'_>> = None;
    let mut outer_string = RecordQuotes::default();
    let mut result = None;
    let mut offset = 0;
    // Keep native line endings and UTF-8 bytes intact. The returned span
    // indexes the original stdout, not a newly constructed record string.
    for raw_line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if let Some(record) = &mut active {
            if !record.quotes.quoted && line.trim() == record.end {
                if record.name == "SimulationResult" {
                    let mut field = simulation_record_path(&text[record.body_start..line_start])?;
                    field.quoted_range.start += record.body_start;
                    field.quoted_range.end += record.body_start;
                    result = Some(field);
                }
                active = None;
                continue;
            }
            if record.name == "SimulationResult"
                && !record.quotes.quoted
                && record_start(line).is_some()
            {
                return Err("simulation result record is malformed or ambiguous".into());
            }
            for ch in raw_line.chars() {
                record.quotes.feed(ch);
            }
        } else if outer_string.quoted || line.trim_start().starts_with('"') {
            // OMC also prints standalone quoted scripting values (e.g. cd()).
            // A record-shaped line inside a multiline quoted value is data.
            for ch in raw_line.chars() {
                outer_string.feed(ch);
            }
        } else if let Some(name) = record_start(line) {
            if name == "SimulationResult" && result.is_some() {
                return Err("simulation result record is ambiguous".into());
            }
            active = Some(ActiveRecord {
                name,
                end: format!("end {name};"),
                body_start: offset,
                quotes: RecordQuotes::default(),
            });
        }
    }
    if active.is_some() || outer_string.quoted {
        return Err("simulation result record output is unterminated".into());
    }
    result.ok_or_else(|| "simulation result record missing".into())
}

fn resolve_simulation_result(
    text: &str,
    workspace: &Path,
    expected: &Path,
) -> Result<(PathBuf, std::ops::Range<usize>), String> {
    let LocatedResultFile {
        path: reported,
        quoted_range,
    } = simulation_result_record(text)?;
    let reported = if reported.is_absolute() {
        reported
    } else {
        workspace.join(reported)
    };
    // A regular file must exist at the privately allocated expected result
    // filename. Do not follow a final symlink, and never open an arbitrary
    // path just because the compiler printed it.
    let expected_metadata = fs::symlink_metadata(expected).map_err(|error| {
        format!(
            "simulation result file unavailable at {}: {error}",
            expected.display()
        )
    })?;
    if !expected_metadata.file_type().is_file() {
        return Err("simulation result is not an owned regular file".into());
    }
    let canonical_expected = fs::canonicalize(expected)
        .map_err(|error| format!("could not resolve expected simulation result: {error}"))?;
    let canonical_workspace = fs::canonicalize(workspace)
        .map_err(|error| format!("could not resolve simulation workspace: {error}"))?;
    if canonical_expected.parent() != Some(canonical_workspace.as_path()) {
        return Err("simulation result is outside its private workspace".into());
    }
    // Use the filesystem's canonical path comparison (relative/absolute,
    // Windows drive spelling and path separators) rather than string prefix
    // checks. The actual file opened below is always the expected path.
    let canonical_reported = fs::canonicalize(&reported)
        .map_err(|error| format!("reported simulation result unavailable: {error}"))?;
    if canonical_reported != canonical_expected {
        return Err("reported simulation result does not match the owned result file".into());
    }
    // Even an alias resolving to the right target must not be a symlink.
    if !fs::symlink_metadata(&reported)
        .map_err(|error| format!("reported simulation result unavailable: {error}"))?
        .file_type()
        .is_file()
    {
        return Err("reported simulation result is not a regular file".into());
    }
    Ok((expected.to_path_buf(), quoted_range))
}
fn failed(version: &str, out: Output) -> BackendError {
    BackendError::CompilerFailed {
        version: version.into(),
        status: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}
fn output_text(out: &Output) -> String {
    join_process_output(&out.stdout, &out.stderr)
}

fn join_process_output(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stdout).into_owned();
    // Each pipe is an independent stream. If stdout's last line was not
    // terminated, do not fuse it with the first stderr line (which can be
    // an exact compiler protocol marker). Preserve existing separators
    // and single-stream output; insert only the missing line boundary.
    if !stdout.is_empty()
        && !stdout.ends_with(b"\n")
        && !stderr.is_empty()
        && !stderr.starts_with(b"\n")
        && !stderr.starts_with(b"\r\n")
    {
        text.push('\n');
    }
    text.push_str(&String::from_utf8_lossy(stderr));
    text
}
fn modelica_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
/// Candidate `omc` locations outside PATH, in priority order: `<OPENMODELICAHOME>/bin`,
/// then `<program_files>/OpenModelica*/bin` sorted by version, newest first.
fn installation_candidates(
    openmodelica_home: Option<PathBuf>,
    program_files: Option<&Path>,
    name: &str,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = openmodelica_home.filter(|h| !h.as_os_str().is_empty()) {
        out.push(home.join("bin").join(name));
    }
    if let Some(root) = program_files {
        let mut dirs: Vec<(Vec<u64>, PathBuf)> = fs::read_dir(root)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let rest = file_name.strip_prefix("OpenModelica")?;
                let version: Vec<u64> = rest
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|p| !p.is_empty())
                    .map(|p| p.parse().unwrap_or(0))
                    .collect();
                Some((version, entry.path().join("bin").join(name)))
            })
            .collect();
        dirs.sort_by(|a, b| b.0.cmp(&a.0));
        out.extend(dirs.into_iter().map(|(_, p)| p));
    }
    out
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_loading_retries_only_unresolved_files_and_reports_primary_failure() {
        let script = user_sources_script(&[
            PathBuf::from("/tmp/P/Helper.mo"),
            PathBuf::from("/tmp/P.mo"),
            PathBuf::from("/tmp/P/Main.mo"),
        ]);
        assert_eq!(script.matches("loadFile(\"/tmp/P/Helper.mo\")").count(), 1);
        assert_eq!(script.matches("loadFile(\"/tmp/P.mo\")").count(), 1);
        assert_eq!(script.matches("loadFile(\"/tmp/P/Main.mo\")").count(), 2);
        assert!(script.contains("while omolaSourceProgress loop"));
        assert!(script.contains("if not omolaSourceLoaded0 then"));
        assert!(script.contains("if not omolaSourceLoaded1 then"));
        assert!(script.contains("if not omolaSourceLoaded2 then\nclearMessages();\nloaded := loadFile(\"/tmp/P/Main.mo\")"));
        assert!(script
            .ends_with("if not loaded then print(getErrorString()); exit(1); end if;\nend if;\n"));
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn installation_candidates_prefer_home_then_newest_version() {
        let root = env::temp_dir().join(unique_name("pf"));
        for dir in [
            "OpenModelica1.26.3-64bit",
            "OpenModelica1.27.1-64bit",
            "OpenModelica1.9.0",
            "Other",
        ] {
            fs::create_dir_all(root.join(dir).join("bin")).unwrap();
        }
        let found = installation_candidates(Some(PathBuf::from("/om")), Some(&root), "omc.exe");
        assert_eq!(found[0], PathBuf::from("/om").join("bin").join("omc.exe"));
        let names: Vec<String> = found[1..]
            .iter()
            .map(|p| {
                p.parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names,
            [
                "OpenModelica1.27.1-64bit",
                "OpenModelica1.26.3-64bit",
                "OpenModelica1.9.0"
            ]
        );
        assert!(installation_candidates(None, None, "omc").is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validates_qualified_names_and_stop_times_before_creating_script() {
        assert!(validate_class("Pkg.Valid_2").is_ok());
        assert!(validate_class("Pkg..Bad").is_err());
        assert!(validate_class("2Bad").is_err());
        assert!(validate_class("Pkg; print(1)").is_err());
        assert!(BackendError::InvalidInput("stop".into())
            .to_string()
            .contains("Invalid request"));
    }

    #[test]
    fn exact_library_pins_reject_injection_and_accept_literal_versions() {
        assert!(validate_library_pins(&[("FixtureLib".into(), "1.0".into())]).is_ok());
        assert!(
            validate_library_pins(&[("FixtureLib".into(), "1.0\") ; print(1)".into())]).is_err()
        );
        assert!(validate_library_pins(&[("Bad;Name".into(), "1.0".into())]).is_err());
    }

    #[test]
    fn independent_process_streams_preserve_marker_line_boundaries() {
        let marker = EXACT_LIBRARY_PIN_FAILED.as_bytes();
        let joined = join_process_output(b"stdout without LF", marker);
        assert_eq!(
            joined,
            format!("stdout without LF\n{EXACT_LIBRARY_PIN_FAILED}")
        );
        assert!(exact_library_pin_failed(
            &joined,
            &[("FixtureLib".into(), "1.0".into())]
        ));
        let joined = join_process_output(marker, b"ordinary stderr");
        assert_eq!(
            joined,
            format!("{EXACT_LIBRARY_PIN_FAILED}\nordinary stderr")
        );
        for (stdout, stderr, expected) in [
            (b"a\n".as_slice(), b"b".as_slice(), "a\nb"),
            (b"a\r\n", b"b", "a\r\nb"),
            (b"a", b"\nb", "a\nb"),
            (b"a", b"\r\nb", "a\r\nb"),
            (b"a", b"", "a"),
            (b"", b"b", "b"),
            (b"", b"", ""),
        ] {
            assert_eq!(join_process_output(stdout, stderr), expected);
        }
    }

    #[test]
    fn reserved_pin_result_marker_is_scoped_to_pinned_operations() {
        let pins = [("FixtureLib".into(), "1.0".into())];
        let result = |output: &str| CommandResult {
            omc_version: "test".into(),
            output: output.into(),
            result_file: None,
        };
        let marker = "OMOLA_EXACT_LIBRARY_PIN_FAILED";
        assert!(reject_failed_library_pin(result(marker), &pins).is_err());
        assert_eq!(
            reject_failed_library_pin(result(marker), &[])
                .unwrap()
                .output,
            marker
        );
        let ordinary = "a description containing OMOLA_EXACT_LIBRARY_PIN_FAILED as text";
        assert!(reject_failed_library_pin(result(ordinary), &pins).is_ok());
        assert!(reject_failed_library_pin(
            result("Error: exact library FixtureLib 1.0 loaded version 2.0"),
            &pins,
        )
        .is_err());
    }

    #[test]
    fn parameter_overrides_are_numeric_unique_and_identifier_bounded() {
        assert!(validate_parameter_overrides(&[("gravity".into(), "9.81".into())]).is_ok());
        assert!(validate_parameter_overrides(&[("Demo.gravity".into(), "-1e2".into())]).is_ok());
        assert!(validate_parameter_overrides(&[("gravity".into(), "NaN".into())]).is_err());
        assert!(validate_parameter_overrides(&[("gravity".into(), "1,foo=2".into())]).is_err());
        assert!(validate_parameter_overrides(&[("x;print(1)".into(), "2".into())]).is_err());
        assert!(validate_parameter_overrides(&[
            ("x".into(), "1".into()),
            ("x".into(), "2".into())
        ])
        .is_err());
    }

    #[test]
    fn detects_compiler_failure_text_even_when_process_status_is_success() {
        assert!(has_error_diagnostic("Error: broken model\n"));
        assert!(has_error_diagnostic(
            "messages = \"Failed to build model: Missing\"\n"
        ));
        assert!(!has_error_diagnostic("true\n"));
        assert!(contains_false("false\n"));
    }

    #[test]
    fn simulation_result_record_rejects_ambiguous_and_nonrecord_result_paths() {
        for invalid in [
            "",
            "Note: resultFile = \"older.mat\"",
            "OMOLA_RESULT_FILE:older.mat",
            "\"record-like scripting value:\nrecord SimulationResult\nresultFile = \\\"x.mat\\\"\nend SimulationResult;\n\"",
            "record SimulationResult\n resultFile = \"x.mat\"",
            "record SimulationResult\n resultFile = \"x.mat\",\nend SimulationResult;",
            "record SimulationResult\n resultFile = x.mat\nend SimulationResult;",
            "record SimulationResult\n resultFile = \"\"\nend SimulationResult;",
            "record SimulationResult\n messages = \"resultFile = x.mat\"\nend SimulationResult;",
            "record SimulationResult\n resultFile = \"x.mat\", resultFile = \"x.mat\"\nend SimulationResult;",
            "record SimulationResult\n resultFile = \"x.mat\"\nend SimulationResult;\nrecord SimulationResult\n resultFile = \"y.mat\"\nend SimulationResult;",
            "record SimulationResult\n resultFile = \"x.mat\", messages = \"unterminated\nend SimulationResult;",
            "record SimulationResult\n resultFile = \"x.mat\", messages = \"text\" resultFile = \"other.mat\"\nend SimulationResult;",
            "record SimulationResult\n resultFile = \"x.mat\", timeTotal = 1.0 resultFile = \"other.mat\"\nend SimulationResult;",
        ] {
            assert!(simulation_result_record(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn simulation_result_record_reads_only_a_structural_field_outside_quoted_text() {
        let native = concat!(
            "Note: resultFile = \"older.mat\"\r\n",
            "\"standalone multiline scripting value:\r\n",
            "record SimulationResult\r\nresultFile = \\\"older.mat\\\"\r\n",
            "end SimulationResult;\r\n\"\r\n",
            "record Unrelated\r\n    resultFile = \"older.mat\",\r\n",
            "    messages = \"record SimulationResult\r\n",
            "end SimulationResult;\r\n\"\r\nend Unrelated;\r\n",
            "record SimulationResult\r\n",
            "    resultFile = \"path with spaces/run_res.mat\",\r\n",
            "    simulationOptions = \"startTime = 0.0, stopTime = 1.0\",\r\n",
            "    messages = \"a quote: \\\"\r\nresultFile = \\\"older.mat\\\"\r\n",
            "record SimulationResult\r\nend SimulationResult;\r\n\",\r\n",
            "    timeFrontend = 0.001\r\nend SimulationResult;\r\n"
        );
        let field = simulation_result_record(native).unwrap();
        assert_eq!(field.path, PathBuf::from("path with spaces/run_res.mat"));
        assert_eq!(
            &native[field.quoted_range],
            "\"path with spaces/run_res.mat\""
        );
        let windows = r#"record SimulationResult
    resultFile = "C:\\a space\\run_res.mat"
end SimulationResult;"#;
        let field = simulation_result_record(windows).unwrap();
        assert_eq!(field.path, PathBuf::from(r"C:\a space\run_res.mat"));
        assert_eq!(
            &windows[field.quoted_range],
            r#""C:\\a space\\run_res.mat""#
        );
    }

    #[test]
    fn displayed_result_destination_is_a_modelica_quoted_string() {
        let windows = PathBuf::from(r#"D:\a space\quote"name.mat"#);
        let quoted = quote_result_destination(&windows);
        assert_eq!(quoted, r#""D:\\a space\\quote\"name.mat""#);
        assert_eq!(result_path_string(&quoted).unwrap(), windows);
        let controls = PathBuf::from("a\tb\r\nc\x07\x08\x0c\x0b");
        let quoted = quote_result_destination(&controls);
        assert_eq!(quoted, r#""a\tb\r\nc\a\b\f\v""#);
        assert_eq!(result_path_string(&quoted).unwrap(), controls);
    }

    #[test]
    fn modelica_paths_escape_quotes_and_backslashes() {
        assert_eq!(
            modelica_string(r#"C:\a \"quoted\" folder\m.mo"#),
            r#"C:\\a \\\"quoted\\\" folder\\m.mo"#
        );
    }

    fn simulate_config(
        start_time: Option<f64>,
        number_of_intervals: Option<u32>,
        tolerance: Option<f64>,
        method: Option<&'static str>,
    ) -> SimulationConfig<'static> {
        SimulationConfig {
            stop_time: 2.0,
            start_time,
            number_of_intervals,
            csv_output: None,
            tolerance,
            method,
            result: None,
            result_file: None,
            libraries: &[],
            package_roots: &[],
            parameters: &[],
            initial: &[],
        }
    }

    #[test]
    fn result_file_names_are_a_single_safe_segment() {
        for valid in ["run1", "BouncingBall", "case-01", "v1.2", "a+b"] {
            assert!(
                validate_result_file_name(valid).is_ok(),
                "{valid:?} must be accepted"
            );
        }
        for invalid in [
            "",
            ".",
            "..",
            "<undefined>",
            "../run1",
            "dir/run1",
            "dir\\run1",
            ".hidden",
            "run1.mat",
            "run1.csv",
            "run 1",
            "run;1",
            "a\"b",
            &"x".repeat(121),
        ] {
            assert!(
                validate_result_file_name(invalid).is_err(),
                "{invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn result_file_name_replaces_the_prefix_res_name_and_keeps_the_directory() {
        let dir = Path::new("out dir");
        let prefix = dir.join("Ball");
        assert_eq!(
            result_file_path(&prefix, None, "mat"),
            "Ball_res.mat",
            "the default name stays <prefix>_res"
        );
        assert_eq!(result_file_path(&prefix, None, "csv"), "Ball_res.csv");
        assert_eq!(result_file_path(&prefix, Some("run1"), "mat"), "run1.mat");
        assert_eq!(result_file_path(&prefix, Some("run1"), "csv"), "run1.csv");
        assert_eq!(
            prefix.with_file_name(result_file_path(&prefix, Some("run1"), "mat")),
            dir.join("run1.mat")
        );
    }

    #[test]
    fn initial_values_are_numeric_unique_and_do_not_repeat_a_parameter() {
        assert!(
            validate_numeric_overrides(&[("height".into(), "1.5".into())], "start value").is_ok()
        );
        assert!(
            validate_numeric_overrides(&[("Demo.x.start".into(), "-2".into())], "start value")
                .is_ok()
        );
        let text = validate_numeric_overrides(&[("x".into(), "NaN".into())], "start value")
            .unwrap_err()
            .to_string();
        assert!(text.contains("start value `x`"), "{text}");
        let name = validate_numeric_overrides(&[("x;print(1)".into(), "2".into())], "start value")
            .unwrap_err()
            .to_string();
        assert!(name.contains("invalid Modelica start value name"), "{name}");
        let repeated = validate_numeric_overrides(
            &[("x".into(), "1".into()), ("x".into(), "2".into())],
            "start value",
        )
        .unwrap_err()
        .to_string();
        assert!(
            repeated.contains("start value override repeated: x"),
            "{repeated}"
        );
        let parameters = [("restitution".to_owned(), "0.6".to_owned())];
        let initial = [("restitution".to_owned(), "0.5".to_owned())];
        let both = reject_duplicate_overrides(&parameters, &initial)
            .unwrap_err()
            .to_string();
        assert!(
            both.contains("both as a parameter and as a start value"),
            "{both}"
        );
        assert!(reject_duplicate_overrides(&parameters, &[("height".into(), "2".into())]).is_ok());
    }

    #[test]
    fn simulate_call_assigns_record_without_unrequested_options() {
        let call = simulate_call("M", "run", &simulate_config(None, None, None, None), "").unwrap();
        assert_eq!(
            call,
            "omolaSimulationResult := simulate(M, stopTime=2, fileNamePrefix=\"run\", simflags=\"\");\n"
        );
    }

    #[test]
    fn simulate_call_passes_every_setting() {
        let call = simulate_call(
            "Modelica.Blocks.Examples.PID_Controller",
            "run",
            &simulate_config(Some(0.0), Some(10), Some(1e-6), Some("euler")),
            "-override=k=2",
        )
        .unwrap();
        assert_eq!(
            call,
            "omolaSimulationResult := simulate(Modelica.Blocks.Examples.PID_Controller, stopTime=2, startTime=0, numberOfIntervals=10, tolerance=0.000001, method=\"euler\", fileNamePrefix=\"run\", simflags=\"-override=k=2\");\n"
        );
    }

    #[test]
    fn simulate_call_rejects_unsafe_or_inconsistent_options() {
        let injected = "dassl\"); system(\"x";
        assert!(simulate_call(
            "M",
            "run",
            &simulate_config(None, None, None, Some(injected)),
            ""
        )
        .is_err());
        assert!(simulate_call(
            "M",
            "run",
            &simulate_config(None, None, None, Some("bogus")),
            ""
        )
        .is_err());
        assert!(simulate_call(
            "M",
            "run",
            &simulate_config(Some(3.0), None, None, None),
            ""
        )
        .is_err());
        assert!(simulate_call(
            "M",
            "run",
            &simulate_config(Some(f64::NAN), None, None, None),
            ""
        )
        .is_err());
        assert!(
            simulate_call("M", "run", &simulate_config(None, Some(0), None, None), "").is_err()
        );
        assert!(simulate_call(
            "M",
            "run",
            &simulate_config(None, None, Some(0.0), None),
            ""
        )
        .is_err());
        assert!(simulate_call(
            "M",
            "run",
            &simulate_config(None, None, Some(1.0), None),
            ""
        )
        .is_err());
    }

    #[test]
    fn every_listed_method_is_accepted() {
        for method in SIMULATION_METHODS {
            assert!(
                simulate_call(
                    "M",
                    "run",
                    &simulate_config(None, None, None, Some(*method)),
                    ""
                )
                .is_ok(),
                "{method}"
            );
        }
    }

    #[test]
    fn dymola_algorithm_names_map_to_the_omc_method_family() {
        assert_eq!(dymola_method_alias("Dassl").unwrap(), Some("dassl"));
        assert_eq!(dymola_method_alias("DASSL").unwrap(), Some("dassl"));
        assert_eq!(dymola_method_alias("CVode").unwrap(), Some("cvode"));
        assert_eq!(dymola_method_alias("Euler").unwrap(), Some("euler"));
        assert_eq!(dymola_method_alias("Rk4").unwrap(), Some("rungekutta"));
        for algorithm in ["Heun", "Radau5", "RungeKutta34", "Dassl2", "None", "auto"] {
            let error = dymola_method_alias(algorithm).unwrap_err().to_string();
            assert!(error.contains(algorithm), "{error}");
        }
        let error = dymola_method_alias("simpson").unwrap_err().to_string();
        assert!(error.contains("unknown Dymola integration algorithm"));
        assert!(error.contains("dassl"));
    }

    #[test]
    fn every_alias_resolves_to_an_offered_method() {
        for (alias, method) in DYMOLA_METHOD_ALIASES {
            assert_eq!(
                dymola_method_alias(alias).unwrap(),
                Some(*method),
                "{alias}"
            );
            assert!(SIMULATION_METHODS.contains(method), "{alias} -> {method}");
        }
    }

    #[test]
    fn csv_output_adds_the_format_and_the_filter() {
        let mut config = simulate_config(None, None, None, None);
        config.csv_output = Some(CsvOutput {
            variable_filter: None,
        });
        assert!(simulate_call("M", "run", &config, "")
            .unwrap()
            .contains("outputFormat=\"csv\", fileNamePrefix"));

        config.csv_output = Some(CsvOutput {
            variable_filter: Some("height|velocity"),
        });
        assert!(simulate_call("M", "run", &config, "")
            .unwrap()
            .contains("outputFormat=\"csv\", variableFilter=\"height|velocity\", fileNamePrefix"));
    }

    #[test]
    fn variable_filters_that_could_break_the_script_are_rejected() {
        for filter in ["", "a\"b", "a\\b", "a\nb", "ünïcode"] {
            let mut config = simulate_config(None, None, None, None);
            config.csv_output = Some(CsvOutput {
                variable_filter: Some(filter),
            });
            assert!(
                simulate_call("M", "run", &config, "").is_err(),
                "filter {filter:?} must be rejected"
            );
        }
    }

    #[test]
    fn csv_trajectory_reader_keeps_event_rows_and_rejects_bad_values() {
        let text = "\"time\",\"height\",\"velocity\"\n0,1,0\n0.45,0,3.1\n0.45,0,3.1\n1,0.1,-9.8\n";
        let trajectory = mat::read_csv_trajectory(text).unwrap();
        assert_eq!(trajectory.time, vec![0.0, 0.45, 0.45, 1.0]);
        assert_eq!(
            trajectory
                .variables
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>(),
            vec!["height", "velocity"]
        );
        assert_eq!(
            trajectory.series("velocity").unwrap(),
            &[0.0, 3.1, 3.1, -9.8]
        );
        assert!(mat::read_csv_trajectory("t,x\n0,1\n").is_err());
        assert!(mat::read_csv_trajectory("time,x\n0,1\n1\n").is_err());
        assert!(mat::read_csv_trajectory("time,x\n0,1\n1,NaN\n").is_err());
        assert!(mat::read_csv_trajectory("time\n0\n").is_err());
    }

    #[test]
    fn csv_trajectory_reader_keeps_quoted_variable_names() {
        // OpenModelica quotes names that contain a comma or a quote; splitting on
        // commas would produce two columns and reject every data row as ragged.
        let text = "\"time\",\"plant, output\",\"a\"\"b\"\r\n0,1.5,2\r\n1,3.5,4\r\n";
        let trajectory = mat::read_csv_trajectory(text).unwrap();
        assert_eq!(
            trajectory
                .variables
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>(),
            vec!["plant, output", "a\"b"]
        );
        assert_eq!(trajectory.series("plant, output").unwrap(), &[1.5, 3.5]);
        assert_eq!(trajectory.series("a\"b").unwrap(), &[2.0, 4.0]);
        // A record that ends inside a quote, or continues after the closing quote, is broken.
        assert!(mat::read_csv_trajectory("time,\"a\n0,1\n").is_err());
        assert!(mat::read_csv_trajectory("time,\"a\"x\n0,1\n").is_err());
    }

    #[test]
    fn translation_diagnostics_use_owned_marker_and_line_endings() {
        for (output, expected) in [
            ("OMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_INIT:M_init.xml\nOMOLA_TRANSLATE_ERRORS\nWarning: note\n", "Warning: note"),
            ("OMOLA_TRANSLATE_EXECUTABLE:M\r\nOMOLA_TRANSLATE_INIT:M_init.xml\r\nOMOLA_TRANSLATE_ERRORS\r\nWarning: note\r\nNotification: more\r\n", "Warning: note\r\nNotification: more"),
            ("OMOLA_TRANSLATE_ERRORS\nprelude\nOMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_ERRORS\ninterposed\nOMOLA_TRANSLATE_INIT:M_init.xml\nOMOLA_TRANSLATE_ERRORS\nreal\nOMOLA_TRANSLATE_ERRORS\nlater raw text\n", "real\nOMOLA_TRANSLATE_ERRORS\nlater raw text"),
            ("OMOLA_TRANSLATE_ERRORS\nprelude\nOMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_INIT:M_init.xml\n", ""),
            ("OMOLA_TRANSLATE_INIT:M_init.xml\nOMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_ERRORS\nwrong order\n", ""),
            ("OMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_INIT:M_init.xml\nOMOLA_TRANSLATE_ERRORS\nduplicate\n", ""),
            ("OMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_ERRORS\nmissing init\n", ""),
            ("OMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_INIT:M_init.xml\nmessage OMOLA_TRANSLATE_ERRORS\nnot a diagnostic\n", ""),
            ("OMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_INIT:M_init.xml\nOMOLA_TRANSLATE_ERRORS\n\n", ""),
            ("OMOLA_TRANSLATE_EXECUTABLE:M\nOMOLA_TRANSLATE_INIT:M_init.xml\nOMOLA_TRANSLATE_ERRORS", ""),
        ] {
            let built = Translation {
                omc_version: "test".into(),
                output: output.into(),
                executable: "M".into(),
                init_file: "M_init.xml".into(),
            };
            assert_eq!(built.diagnostics(), expected);
        }
    }

    #[test]
    fn missing_build_artifact_markers_do_not_count_as_translation() {
        let directory = TempDir::new("missing-build").unwrap();
        let result = CommandResult {
            omc_version: "Fake OMC".into(),
            output: "OMOLA_TRANSLATE_EXECUTABLE:Ball\nOMOLA_TRANSLATE_INIT:Ball_init.xml\n".into(),
            result_file: None,
        };
        assert!(
            parse_translation_for_class(result, &directory.path, "Ball").is_err(),
            "compiler claimed artifacts that were never created"
        );
    }

    #[test]
    fn earlier_build_artifacts_cannot_satisfy_fresh_build_markers() {
        let parent = TempDir::new("stale-build").unwrap();
        let first = new_translation_directory(&parent.path).unwrap();
        let second = new_translation_directory(&parent.path).unwrap();
        assert_ne!(first, second);
        let exe = first.join(if cfg!(windows) { "Ball.exe" } else { "Ball" });
        let init = first.join("Ball_init.xml");
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        fs::write(
            &init,
            b"<fmiModelDescription modelName=\"Ball\"><ModelVariables/></fmiModelDescription>",
        )
        .unwrap();
        let result = CommandResult {
            omc_version: "Fake OMC".into(),
            output: format!(
                "OMOLA_TRANSLATE_EXECUTABLE:{}\nOMOLA_TRANSLATE_INIT:{}\n",
                exe.display(),
                init.display()
            ),
            result_file: None,
        };
        assert!(parse_translation_for_class(result, &second, "Ball").is_err());
        assert!(exe.is_file() && init.is_file());
    }

    #[test]
    fn unrelated_and_invalid_artifacts_are_not_successful_builds() {
        let temp = TempDir::new("wrong-artifacts").unwrap();
        let build = &temp.path;
        fs::write(build.join("build.log"), b"not an executable").unwrap();
        fs::write(build.join("notes.xml"), b"<notes/>").unwrap();
        let result = |text: &str| CommandResult {
            omc_version: "fake".into(),
            output: text.into(),
            result_file: None,
        };
        assert!(parse_translation_for_class(
            result("OMOLA_TRANSLATE_EXECUTABLE:build.log\nOMOLA_TRANSLATE_INIT:notes.xml\n"),
            build,
            "Ball"
        )
        .is_err());
        let exe = build.join(if cfg!(windows) { "Ball.exe" } else { "Ball" });
        let init = build.join("Ball_init.xml");
        fs::write(&exe, b"invalid binary").unwrap();
        fs::write(
            &init,
            b"<fmiModelDescription modelName=\"Ball\"><ModelVariables/></fmiModelDescription>",
        )
        .unwrap();
        assert!(parse_translation_for_class(
            result("OMOLA_TRANSLATE_EXECUTABLE:Ball\nOMOLA_TRANSLATE_INIT:Ball_init.xml\n"),
            build,
            "Ball"
        )
        .is_err());
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        fs::write(
            &init,
            b"<fmiModelDescription modelName=\"Other\"><ModelVariables/></fmiModelDescription>",
        )
        .unwrap();
        assert!(parse_translation_for_class(
            result("OMOLA_TRANSLATE_EXECUTABLE:Ball\nOMOLA_TRANSLATE_INIT:Ball_init.xml\n"),
            build,
            "Ball"
        )
        .is_err());
    }

    #[test]
    fn translation_markers_name_both_files_or_report_a_diagnostic() {
        let temp = TempDir::new("translation-marker").unwrap();
        let directory = temp.path.as_path();
        let exe = directory.join(if cfg!(windows) { "Ball.exe" } else { "Ball" });
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        fs::write(
            directory.join("Ball_init.xml"),
            b"<fmiModelDescription modelName=\"Ball\"><ModelVariables/></fmiModelDescription>",
        )
        .unwrap();
        let output = |text: &str| CommandResult {
            omc_version: "OpenModelica 1.27.1".into(),
            output: text.into(),
            result_file: None,
        };
        let built = parse_translation_for_class(
            output("OMOLA_TRANSLATE_EXECUTABLE:Ball\nOMOLA_TRANSLATE_INIT:Ball_init.xml\n"),
            directory,
            "Ball",
        )
        .unwrap();
        assert_eq!(
            built.executable.canonicalize().unwrap(),
            exe.canonicalize().unwrap()
        );
        assert_eq!(
            built.init_file.canonicalize().unwrap(),
            directory.join("Ball_init.xml").canonicalize().unwrap()
        );
        for failed in [
            "OMOLA_TRANSLATE_EXECUTABLE:\nOMOLA_TRANSLATE_INIT:\nOMOLA_TRANSLATE_ERRORS\nError: x",
            "OMOLA_TRANSLATE_EXECUTABLE:Ball\n",
            "",
        ] {
            assert!(
                matches!(
                    parse_translation_for_class(output(failed), directory, "Ball"),
                    Err(BackendError::CompilerDiagnostic { .. })
                ),
                "{failed:?} must be a failed build"
            );
        }
    }

    #[test]
    fn qualified_build_artifact_keeps_dotted_name_and_legacy_parser() {
        let temp = TempDir::new("qualified-build-marker").unwrap();
        // The allocator kind is a safe identifier; the actual build path still
        // exercises spaces independently of that reservation contract.
        let directory = temp.path.join("qualified build marker");
        fs::create_dir(&directory).unwrap();
        let name = "Demo.Model";
        let exe = directory.join(if cfg!(windows) {
            "Demo.Model.exe"
        } else {
            "Demo.Model"
        });
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        fs::write(directory.join("Demo.Model_init.xml"), b"<fmiModelDescription modelName=\"Demo.Model\"><ModelVariables/></fmiModelDescription>").unwrap();
        let result = || CommandResult {
            omc_version: "fake".into(),
            output:
                "OMOLA_TRANSLATE_EXECUTABLE:Demo.Model\nOMOLA_TRANSLATE_INIT:Demo.Model_init.xml\n"
                    .into(),
            result_file: None,
        };
        let expected = exe.canonicalize().unwrap();
        assert_eq!(
            parse_translation_for_class(result(), &directory, name)
                .unwrap()
                .executable
                .canonicalize()
                .unwrap(),
            expected
        );
        assert_eq!(
            parse_translation(result(), &directory)
                .unwrap()
                .executable
                .canonicalize()
                .unwrap(),
            expected
        );
    }

    #[test]
    fn translate_script_builds_without_simulating() {
        // Resolve the fixture from the crate root: `cargo test --workspace` runs the
        // binary with the workspace root as cwd, where `examples/` does not exist.
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/BouncingBall.mo");
        let script = translate_script(&model, "BouncingBall", Path::new("/tmp/build")).unwrap();
        assert!(script.contains("omolaTranslate := buildModel(BouncingBall);"));
        assert!(script.contains("OMOLA_TRANSLATE_EXECUTABLE:"));
        assert!(script.contains("OMOLA_TRANSLATE_INIT:"));
        assert!(!script.contains("simulate("));
        assert!(translate_script(&model, "Bad;Name", Path::new("/t")).is_err());
    }

    #[test]
    fn fixed_clock_names_and_parallel_directory_reservations_are_unique() {
        let root = TempDir::new("reservation-test").unwrap();
        let mut names = std::collections::HashSet::new();
        for _ in 0..100 {
            assert!(names.insert(unique_name_at("query", 42)));
        }
        let barrier = std::sync::Barrier::new(16);
        let owners = std::thread::scope(|scope| {
            let workers = (0..16)
                .map(|i| {
                    let parent = root.path();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        let scratch = TempDir::new_in(parent, "query").unwrap();
                        fs::write(scratch.path().join("owner"), i.to_string()).unwrap();
                        (i, scratch)
                    })
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        // Keep every guard alive while independently observing all owners.
        let paths = owners
            .iter()
            .map(|(i, scratch)| {
                assert_eq!(
                    fs::read_to_string(scratch.path().join("owner")).unwrap(),
                    i.to_string()
                );
                scratch.path().to_owned()
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(paths.len(), 16);
        drop(owners);
        assert!(paths.iter().all(|path| !path.exists()));
    }

    #[test]
    fn exclusive_reservation_skips_existing_entries_and_propagates_other_errors() {
        let root = TempDir::new("collision-test").unwrap();
        let occupied = root.path().join("existing-directory");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("sentinel"), "untouched").unwrap();
        let file = root.path().join("existing-file");
        fs::write(&file, "untouched file").unwrap();
        let available = root.path().join("available");
        let mut candidates = [occupied.clone(), file.clone(), available.clone()].into_iter();
        let (path, ()) =
            reserve_unique_path(|| candidates.next().unwrap(), |path| fs::create_dir(path))
                .unwrap();
        assert_eq!(path, available);
        let owner = TempDir { path };
        drop(owner);
        assert!(!available.exists());
        assert_eq!(
            fs::read_to_string(occupied.join("sentinel")).unwrap(),
            "untouched"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "untouched file");
        let mut attempts = 0;
        let err = reserve_unique_path(
            || {
                attempts += 1;
                occupied.clone()
            },
            |path| fs::create_dir(path),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(attempts, MAX_RESERVATION_ATTEMPTS);
        let missing = root.path().join("missing-parent");
        assert_eq!(
            create_unique_directory(&missing, "build")
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            create_unique_directory(root.path(), "../outside")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            create_unique_directory(root.path(), "qualified build marker")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let persistent = create_unique_directory(root.path(), "build").unwrap();
        assert!(persistent.is_dir());
        assert_ne!(persistent, occupied);
    }

    #[test]
    fn automatic_result_reservation_does_not_touch_existing_result_or_sidecar() {
        let root = TempDir::new("result-collision").unwrap();
        for suffix in ["mat", "json"] {
            let candidate = root.path().join(format!("existing-{suffix}"));
            let destination = root.path().join(format!("existing-{suffix}_res.{suffix}"));
            fs::write(&destination, "existing").unwrap();
            let (path, mut file) = reserve_automatic_result(root.path(), candidate, "mat").unwrap();
            use std::io::Write;
            file.write_all(b"new").unwrap();
            drop(file);
            assert_ne!(path, destination);
            assert!(path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("_res.mat"));
            assert_eq!(fs::read_to_string(path).unwrap(), "new");
            assert_eq!(fs::read_to_string(destination).unwrap(), "existing");
        }
    }

    #[test]
    fn linearization_publishes_only_fresh_parsed_model_without_overwriting() {
        let fixture = TempDir::new("linearize-publication").unwrap();
        let fake_source = fixture.path.join("stand_in.rs");
        let fake_executable = fixture.path.join(if cfg!(windows) {
            "stand in.exe"
        } else {
            "stand in"
        });
        // Deterministic backend exercises the production script/cwd/publication
        // boundary, not the numerical correctness of an actual OMC run.
        fs::write(
            &fake_source,
            r#"
use std::{env, fs, path::PathBuf, process};
fn main() {
    let arg = env::args().nth(1).unwrap();
    if arg == "--version" { println!("Fake OMC 1.0"); return; }
    let script = fs::read_to_string(arg).unwrap();
    let cwd = script.lines().filter_map(|line|
        line.strip_prefix("cd(\"").and_then(|line| line.strip_suffix("\");"))
    ).last().unwrap().replace("\\\\", "\\").replace("\\\"", "\"");
    let cwd = PathBuf::from(cwd);
    fs::write(env::current_exe().unwrap().with_file_name("last-stage"), cwd.to_string_lossy().as_bytes()).unwrap();
    if script.contains("linearize(Missing,") { return; }
    let model = if script.contains("linearize(Malformed,") {
        "not a valid linear model"
    } else {
        "model Linearized\nparameter Integer n = 1;\nparameter Integer m = 0;\nparameter Integer p = 0;\nparameter Real A[1,1] = [-1];\nparameter Real B[1,0] = zeros(1,0);\nparameter Real C[0,1] = zeros(0,1);\nparameter Real D[0,0] = zeros(0,0);\nend Linearized;\n"
    };
    let name = if script.contains("linearize(Alternate,") {
        "linear_Alternate.mo"
    } else {
        "linearized_model.mo"
    };
    fs::write(cwd.join(name), model).unwrap();
    if script.contains("linearize(Ambiguous,") {
        fs::write(cwd.join("linear_Ambiguous.mo"), model).unwrap();
    }
    #[cfg(unix)]
    if script.contains("linearize(Symlink,") {
        fs::remove_file(cwd.join(name)).unwrap();
        std::os::unix::fs::symlink("absent", cwd.join(name)).unwrap();
    }
    fs::write(cwd.join("incidental.c"), "private scratch").unwrap();
    if script.contains("linearize(Failure,") { process::exit(7); }
}
"#,
        )
        .unwrap();
        assert!(Command::new("rustc")
            .args([
                "--edition=2021",
                fake_source.to_str().unwrap(),
                "-o",
                fake_executable.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success());
        let omc = Omc::with_executable(fake_executable);
        let output = fixture.path.join("output with spaces");
        fs::create_dir(&output).unwrap();
        let source = output.join("linearized_model.mo");
        let original = b"model Original\n Real x;\nequation der(x)=-x;\nend Original;\n";
        fs::write(&source, original).unwrap();
        let sentinel = output.join("unrelated.txt");
        fs::write(&sentinel, "sentinel").unwrap();

        let assert_stage_cleaned = || {
            let stage = PathBuf::from(fs::read_to_string(fixture.path.join("last-stage")).unwrap());
            assert_ne!(stage, output.canonicalize().unwrap());
            assert!(!stage.exists(), "private stage remains: {stage:?}");
        };
        // Even if the backend writes a result before failing, or writes no
        // result at all, the original source and unrelated files survive.
        for class in ["Failure", "Missing", "Malformed", "Ambiguous", "Success"] {
            let result =
                omc.linearize_with_sources(std::slice::from_ref(&source), &[], class, 0.0, &output);
            assert!(result.is_err(), "{class}: {result:?}");
            if class == "Success" {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("without overwriting"));
            }
            assert_eq!(fs::read(&source).unwrap(), original);
            assert_eq!(fs::read_to_string(&sentinel).unwrap(), "sentinel");
            assert_eq!(fs::read_dir(&output).unwrap().count(), 2);
            assert_stage_cleaned();
        }
        #[cfg(unix)]
        {
            assert!(omc
                .linearize_with_sources(std::slice::from_ref(&source), &[], "Symlink", 0.0, &output)
                .is_err());
            assert_eq!(fs::read(&source).unwrap(), original);
            assert_stage_cleaned();
        }
        // Both backend filename conventions work, and the report/file
        // contain the same numeric result parsed from the fresh stage.
        for (class, filename) in [
            ("Success", "linearized_model.mo"),
            ("Alternate", "linear_Alternate.mo"),
        ] {
            let fresh = fixture.path.join(class);
            let linear = omc
                .linearize_with_sources(std::slice::from_ref(&source), &[], class, 0.0, &fresh)
                .unwrap();
            assert_eq!(linear.file, fresh.canonicalize().unwrap().join(filename));
            assert_eq!(linear.model.a, vec![vec![-1.0]]);
            let bytes = fs::read(&linear.file).unwrap();
            assert_eq!(
                linear::parse_linear_model(std::str::from_utf8(&bytes).unwrap()).unwrap(),
                linear.model
            );
            assert_eq!(fs::read_dir(&fresh).unwrap().count(), 1);
            let repeated =
                omc.linearize_with_sources(std::slice::from_ref(&source), &[], class, 0.0, &fresh);
            assert!(repeated.is_err());
            assert_eq!(fs::read(&linear.file).unwrap(), bytes);
            assert_stage_cleaned();
        }
        // An alternative filename may be emitted alongside a previously
        // existing, unrelated model; neither candidate is deleted.
        let linear = omc
            .linearize_with_sources(
                std::slice::from_ref(&source),
                &[],
                "Alternate",
                0.0,
                &output,
            )
            .unwrap();
        assert_eq!(
            linear.file,
            output.canonicalize().unwrap().join("linear_Alternate.mo")
        );
        assert_eq!(fs::read(&source).unwrap(), original);
        assert_stage_cleaned();
    }

    #[test]
    fn linear_model_atomic_publication_preserves_existing_entries_and_write_failures() {
        let root = TempDir::new("linear-publication-failure").unwrap();
        let destination = root.path.join("linearized_model.mo");
        let unrelated = root.path.join("original.mo");
        fs::write(&unrelated, b"untouched").unwrap();
        let name = destination.file_name().unwrap();
        let failure = publish_linear_model(&root.path, name, b"complete model", |path, _| {
            assert!(!destination.exists(), "partial output became visible");
            fs::write(path, b"partial")?;
            Err(io::Error::other("injected write failure"))
        });
        assert!(failure.is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(&root.path).unwrap().count(), 1);
        let publish = || {
            publish_linear_model(&root.path, name, b"complete model", |path, bytes| {
                fs::write(path, bytes)
            })
        };
        fs::hard_link(&unrelated, &destination).unwrap();
        assert!(publish().is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"untouched");
        fs::remove_file(&destination).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&unrelated, &destination).unwrap();
            assert!(publish().is_err());
            assert_eq!(fs::read(&destination).unwrap(), b"untouched");
            fs::remove_file(&destination).unwrap();
            std::os::unix::fs::symlink(root.path.join("missing.mo"), &destination).unwrap();
            assert!(publish().is_err());
            assert!(fs::symlink_metadata(&destination)
                .unwrap()
                .file_type()
                .is_symlink());
            assert!(!destination.exists());
            fs::remove_file(&destination).unwrap();
        }
        fs::create_dir(&destination).unwrap();
        assert!(publish().is_err());
        assert!(destination.is_dir());
        fs::remove_dir(&destination).unwrap();
        let result = publish().unwrap();
        assert_eq!(result, root.path.canonicalize().unwrap().join(name));
        assert_eq!(fs::read(&destination).unwrap(), b"complete model");
        assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(&root.path).unwrap().count(), 2);
    }

    #[test]
    fn fake_executable_receives_script_and_is_cleaned_after_success_and_failure() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        struct RestoreEnv(Vec<(&'static str, Option<OsString>)>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                for (key, value) in &self.0 {
                    if let Some(value) = value {
                        env::set_var(key, value);
                    } else {
                        env::remove_var(key);
                    }
                }
            }
        }

        let fixture = TempDir::new("fake-omc").unwrap();
        let source = fixture.path.join("fake_omc.rs");
        let executable = fixture.path.join(if cfg!(windows) {
            "fake omc.exe"
        } else {
            "fake omc"
        });
        let log = fixture.path.join("arguments log.txt");
        fs::write(
            &source,
            r#"
use std::{env, fs, path::PathBuf, process};
fn main() {
    let argument = env::args().nth(1).unwrap_or_default();
    if argument == "--version" { println!("Fake OMC 1.0"); return; }
    fs::write(env::var_os("OMOLA_FAKE_LOG").unwrap(), &argument).unwrap();
    print!("{}", fs::read_to_string(PathBuf::from(&argument)).unwrap());
    match env::var("OMOLA_FAKE_MODE").as_deref() {
        Ok("diagnostic") => print!("Error: injected failure\\n"),
        Ok("exit") => { eprintln!("fake nonzero exit"); process::exit(7); },
        _ => (),
    }
}
"#,
        )
        .unwrap();
        assert!(Command::new("rustc")
            .args([
                "--edition=2021",
                source.to_str().unwrap(),
                "-o",
                executable.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success());

        let keys = ["OMOLA_OMC", "OMOLA_FAKE_LOG", "OMOLA_FAKE_MODE"];
        let _restore = RestoreEnv(keys.iter().map(|key| (*key, env::var_os(key))).collect());
        env::set_var("OMOLA_OMC", &executable);
        env::set_var("OMOLA_FAKE_LOG", &log);
        env::set_var("OMOLA_FAKE_MODE", "diagnostic");
        let omc = Omc::discover().unwrap();
        assert_eq!(omc.executable(), executable);
        let failed_run = omc.run_script("print(1);");
        assert!(
            matches!(&failed_run, Err(BackendError::CompilerDiagnostic { .. })),
            "unexpected fake compiler result: {failed_run:?}"
        );
        let mos = PathBuf::from(fs::read_to_string(&log).unwrap());
        assert!(!mos.exists());
        assert!(!mos.parent().unwrap().exists());

        env::set_var("OMOLA_FAKE_MODE", "success");
        let result = omc.run_script("print(1);").unwrap();
        assert_eq!(result.omc_version, "Fake OMC 1.0");
        assert!(result.output.contains("print(1);"));
        let mos = PathBuf::from(fs::read_to_string(&log).unwrap());
        assert!(!mos.exists());
        assert!(!mos.parent().unwrap().exists());

        // Concurrent real query entry points each use their own scratch script
        // and working directory, even when requests start together.
        let paths = std::thread::scope(|scope| {
            let handles = (0..8)
                .map(|i| {
                    let omc = &omc;
                    scope.spawn(move || {
                        let marker = format!("print({i});");
                        let result = omc.run_query_script(&marker).unwrap();
                        assert!(result.output.contains(&marker));
                        result.output.lines().next().unwrap().to_owned()
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<std::collections::HashSet<_>>()
        });
        assert_eq!(paths.len(), 8);

        env::set_var("OMOLA_FAKE_MODE", "exit");
        let failed_run = omc.run_script("print(2);");
        assert!(matches!(
            &failed_run,
            Err(BackendError::CompilerFailed {
                status: Some(7),
                ..
            })
        ));
        let mos = PathBuf::from(fs::read_to_string(&log).unwrap());
        assert!(!mos.exists());
        assert!(!mos.parent().unwrap().exists());
    }

    #[cfg(unix)]
    #[test]
    fn cancel_flag_stops_long_running_fake_omc_within_two_seconds() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("cancel").unwrap();
        let fake = dir.path.join("fake-omc");
        fs::write(
            &fake,
            "#!/bin/sh
if [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi
sleep 30 &
echo $! > \"$(dirname \"$0\")/sleep.pid\"
wait
",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let old = env::var_os("OMOLA_OMC");
        env::set_var("OMOLA_OMC", &fake);
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag_setter = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            flag_setter.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let omc = Omc::discover().unwrap().with_cancel_flag(flag);
        let started = std::time::Instant::now();
        let result = omc.run_script("print(1);");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
        assert!(
            matches!(result, Err(BackendError::Cancelled)),
            "unexpected: {result:?}"
        );
        // The fake's own child is in its process group and goes with it.
        let sleep_pid = fs::read_to_string(dir.path.join("sleep.pid")).unwrap();
        let proc_dir = Path::new("/proc").join(sleep_pid.trim());
        if Path::new("/proc/self").exists() {
            let gone = (0..20).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                // A killed child that its exited parent left behind is reaped by init; a
                // zombie still shows as state Z.
                fs::read_to_string(proc_dir.join("stat"))
                    .map(|stat| stat.split_whitespace().nth(2) == Some("Z"))
                    .unwrap_or(true)
            });
            assert!(gone, "the fake's sleep child survived the cancel");
        }
        if let Some(old) = old {
            env::set_var("OMOLA_OMC", old);
        } else {
            env::remove_var("OMOLA_OMC");
        }
    }

    #[cfg(windows)]
    #[test]
    fn cancel_flag_terminates_job_object_children_on_windows() {
        struct RestoreOmola(Option<OsString>);
        impl Drop for RestoreOmola {
            fn drop(&mut self) {
                if let Some(value) = &self.0 {
                    env::set_var("OMOLA_OMC", value);
                } else {
                    env::remove_var("OMOLA_OMC");
                }
            }
        }

        let _env_lock = ENV_LOCK.lock().unwrap();
        let dir = TempDir::new("cancel-job-object").unwrap();
        let fake = dir.path.join("fake-omc.bat");
        fs::write(
            &fake,
            "@echo off\r\nif \"%~1\"==\"--version\" (echo OpenModelica 1.27.1 fake & exit /b 0)\r\ncmd /C ping -n 30 127.0.0.1 > NUL\r\n",
        )
        .unwrap();
        let _restore = RestoreOmola(env::var_os("OMOLA_OMC"));
        env::set_var("OMOLA_OMC", &fake);
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag_setter = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            flag_setter.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let omc = Omc::discover().unwrap().with_cancel_flag(flag);
        let started = std::time::Instant::now();
        let result = omc.run_script("print(1);");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "cancellation took {:?}",
            started.elapsed()
        );
        assert!(matches!(result, Err(BackendError::Cancelled)), "{result:?}");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let tasks = Command::new("tasklist")
                .args(["/FI", "IMAGENAME eq PING.EXE", "/FO", "CSV", "/NH"])
                .output()
                .unwrap();
            let listing = String::from_utf8_lossy(&tasks.stdout).to_ascii_uppercase();
            if !listing.contains("PING.EXE") || std::time::Instant::now() >= deadline {
                assert!(
                    !listing.contains("PING.EXE"),
                    "ping.exe remained after cancellation: {listing}"
                );
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
