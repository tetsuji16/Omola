//! `omola sweep`: simulate one model once per combination of parameter values.
//!
//! Every run is an ordinary `omola simulate` into its own folder (`run-001`, ...), so it
//! has its result file and run-metadata sidecar. `sweep.json` in the output folder lists
//! the runs, their values and what each produced. A failed run does not stop the others.

use omola_core::{sweep, BackendError};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Options passed unchanged to every `omola simulate` run.
pub(crate) const SIMULATE_OPTIONS: &[&str] = &[
    "--model",
    "--class",
    "--start-time",
    "--stop-time",
    "--tolerance",
    "--method",
    "--number-of-intervals",
    "--output-interval",
    "--result-format",
];

/// How a run's values reach OMC: as parameter overrides or as start values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverrideKind {
    Parameters,
    Initial,
}

impl OverrideKind {
    fn flag(self) -> &'static str {
        match self {
            OverrideKind::Parameters => "--parameters",
            OverrideKind::Initial => "--initial",
        }
    }
}

#[derive(Debug, Serialize)]
struct Summary {
    schema_version: u32,
    model: String,
    class: String,
    applied_as: &'static str,
    runs: Vec<RunRecord>,
}

#[derive(Debug, Serialize)]
struct RunRecord {
    run: String,
    values: BTreeMap<String, f64>,
    status: &'static str,
    result_file: Option<String>,
    run_metadata: Option<String>,
    error: Option<String>,
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    let mut passthrough: Vec<(String, String)> = Vec::new();
    let mut parameters: Vec<(String, Vec<f64>)> = Vec::new();
    let mut output = None;
    let mut limit = sweep::DEFAULT_RUN_LIMIT;
    let mut index = 0;
    while index < args.len() {
        let key = args[index].as_str();
        let value = args
            .get(index + 1)
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        match key {
            "--parameter" => {
                let (name, values) = value.split_once('=').ok_or_else(|| {
                    BackendError::InvalidInput(format!(
                        "--parameter `{value}` must be NAME=1,2,3 or NAME=from:to:points"
                    ))
                })?;
                let values = sweep::parse_values(values).map_err(|message| {
                    BackendError::InvalidInput(format!("--parameter {name}: {message}"))
                })?;
                parameters.push((name.trim().to_owned(), values));
            }
            "--output" if output.is_none() => output = Some(PathBuf::from(value)),
            "--max-runs" => {
                limit = value
                    .parse()
                    .ok()
                    .filter(|limit| *limit > 0)
                    .ok_or_else(|| {
                        BackendError::InvalidInput(
                            "--max-runs must be a positive whole number".into(),
                        )
                    })?;
            }
            option if SIMULATE_OPTIONS.contains(&option) => {
                if passthrough.iter().any(|(seen, _)| seen == option) {
                    return Err(BackendError::InvalidInput(format!(
                        "option repeated: {option}"
                    )));
                }
                passthrough.push((option.to_owned(), value.clone()));
            }
            _ => return Err(usage()),
        }
        index += 2;
    }
    let output = output.ok_or_else(usage)?;
    let names: Vec<(String, String)> = parameters
        .iter()
        .map(|(name, _)| (name.clone(), "0".to_owned()))
        .collect();
    omola_core::validate_parameter_overrides(&names)?;
    let runs = sweep::combinations(&parameters, limit).map_err(BackendError::InvalidInput)?;
    run_all(&passthrough, &runs, OverrideKind::Parameters, &output)
}

/// Simulate every run into `output/run-NNN` and write `output/sweep.json`.
pub(crate) fn run_all(
    passthrough: &[(String, String)],
    runs: &[Vec<(String, f64)>],
    kind: OverrideKind,
    output: &Path,
) -> Result<String, BackendError> {
    let model = passthrough
        .iter()
        .find(|(key, _)| key == "--model")
        .map(|(_, value)| value.clone())
        .ok_or_else(|| BackendError::InvalidInput("missing --model PATH".into()))?;
    let class = passthrough
        .iter()
        .find(|(key, _)| key == "--class")
        .map(|(_, value)| value.clone())
        .ok_or_else(|| BackendError::InvalidInput("missing --class Modelica.Class".into()))?;
    omola_core::validate_class_name(&class)?;
    let summary_path = output.join("sweep.json");
    if summary_path.exists() {
        return Err(BackendError::InvalidInput(format!(
            "refusing to overwrite an earlier sweep: {} exists",
            summary_path.display()
        )));
    }
    fs::create_dir_all(output)?;
    let stem = class.rsplit('.').next().unwrap_or(&class).to_owned();
    let mut records = Vec::new();
    let mut report = String::new();
    for (number, run) in runs.iter().enumerate() {
        let name = format!("run-{:03}", number + 1);
        let mut arguments: Vec<String> = passthrough
            .iter()
            .flat_map(|(key, value)| [key.clone(), value.clone()])
            .collect();
        arguments.push("--output".into());
        arguments.push(output.join(&name).join(&stem).display().to_string());
        arguments.push(kind.flag().into());
        arguments.push(
            run.iter()
                .map(|(parameter, value)| format!("{parameter}={value}"))
                .collect::<Vec<_>>()
                .join(","),
        );
        let label = sweep::run_label(run);
        let values = run.iter().cloned().collect();
        match crate::simulate(&arguments) {
            Ok(text) => {
                let line = |prefix: &str| {
                    text.lines()
                        .find_map(|line| line.strip_prefix(prefix))
                        .map(str::to_owned)
                };
                let result_file = line("Result: ");
                report.push_str(&format!(
                    "{name} {label}: ok, {}\n",
                    result_file.as_deref().unwrap_or("<missing>")
                ));
                records.push(RunRecord {
                    run: name,
                    values,
                    status: "ok",
                    result_file,
                    run_metadata: line("Run metadata: "),
                    error: None,
                });
            }
            Err(error) => {
                let message = error.to_string();
                report.push_str(&format!(
                    "{name} {label}: failed, {}\n",
                    message.lines().next().unwrap_or_default()
                ));
                records.push(RunRecord {
                    run: name,
                    values,
                    status: "failed",
                    result_file: None,
                    run_metadata: None,
                    error: Some(message),
                });
            }
        }
    }
    let failed = records
        .iter()
        .filter(|record| record.status != "ok")
        .count();
    let summary = Summary {
        schema_version: 1,
        model,
        class: class.clone(),
        applied_as: match kind {
            OverrideKind::Parameters => "parameter overrides",
            OverrideKind::Initial => "start values (initialNames)",
        },
        runs: records,
    };
    let json = serde_json::to_string_pretty(&summary)
        .map_err(|error| BackendError::InvalidInput(error.to_string()))?;
    fs::write(&summary_path, json + "\n")?;
    let text = format!(
        "Sweep of {class}: {} runs, {} succeeded, {failed} failed\n{report}Summary: {}\n",
        runs.len(),
        runs.len() - failed,
        summary_path.display()
    );
    if failed > 0 {
        Err(BackendError::InvalidInput(text))
    } else {
        Ok(text)
    }
}

fn usage() -> BackendError {
    BackendError::InvalidInput(
        "usage: sweep --model FILE.mo --class Modelica.Class --parameter NAME=1,2,3|NAME=from:to:points [--parameter ...] --output DIR [--max-runs N] [--start-time S] [--stop-time S] [--number-of-intervals N | --output-interval S] [--tolerance T] [--method ALGORITHM] [--result-format mat|csv]".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &[&str]) -> Vec<String> {
        text.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn bad_sweeps_fail_before_anything_runs() {
        let dir = std::env::temp_dir().join(format!("omola-sweep-{}", std::process::id()));
        let out = dir.join("out");
        let base = ["--model", "m.mo", "--class", "M", "--output"];
        for (extra, message) in [
            (&["--parameter", "a"][..], "must be NAME=1,2,3"),
            (
                &["--parameter", "a=1,x"][..],
                "--parameter a: `x` is not a finite number",
            ),
            (
                &["--parameter", "a=1", "--parameter", "a=2"][..],
                "repeated: a",
            ),
            (
                &["--parameter", "a=0:1:11", "--parameter", "b=0:1:11"][..],
                "121 runs, more than the limit of 100",
            ),
            (
                &["--parameter", "a=1,2", "--max-runs", "1"][..],
                "more than the limit of 1",
            ),
            (&["--parameter", "a b=1"][..], "parameter"),
            (&["--result-file", "x"][..], "usage: sweep"),
        ] {
            let mut list = args(&base);
            list.push(out.display().to_string());
            list.extend(args(extra));
            let error = run(&list).unwrap_err().to_string();
            assert!(error.contains(message), "{extra:?}: {error}");
        }
        assert!(!out.exists(), "nothing is written before the runs start");
    }

    #[test]
    fn an_earlier_sweep_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("omola-sweep-again-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("sweep.json"), "{}").unwrap();
        let passthrough = [
            ("--model".to_owned(), "m.mo".to_owned()),
            ("--class".to_owned(), "M".to_owned()),
        ];
        let error = run_all(
            &passthrough,
            &[vec![("a".into(), 1.0)]],
            OverrideKind::Parameters,
            &dir,
        )
        .unwrap_err();
        assert!(error.to_string().contains("refusing to overwrite"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
