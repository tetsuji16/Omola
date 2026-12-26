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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    final_names: Vec<String>,
    runs: Vec<RunRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    objective_ranking: Option<ObjectiveRanking>,
}

#[derive(Debug, Serialize)]
struct RunRecord {
    run: String,
    values: BTreeMap<String, f64>,
    /// Exact initialValues spellings; numeric values above remain a display projection.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    requested_values: BTreeMap<String, String>,
    status: &'static str,
    result_file: Option<String>,
    run_metadata: Option<String>,
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    final_values: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    final_time: Option<f64>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Min,
    Max,
}

struct Objective {
    variable: String,
    direction: Direction,
    terminal_time: f64,
}

#[derive(Debug, Serialize)]
struct ObjectiveRanking {
    variable: String,
    direction: Direction,
    terminal_time: f64,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    best_candidate: Option<BestCandidate>,
}

#[derive(Debug, Serialize)]
struct BestCandidate {
    ordinal: usize,
    run: String,
    values: BTreeMap<String, f64>,
    objective: f64,
}

impl Objective {
    fn rank(&self, records: &[RunRecord]) -> Option<BestCandidate> {
        let mut best: Option<BestCandidate> = None;
        for (index, record) in records.iter().enumerate() {
            // Fail closed on incomplete or unverifiable runs, even if an earlier
            // candidate has a better objective than every other completed run.
            if record.status != "ok" || record.final_time != Some(self.terminal_time) {
                return None;
            }
            let values = record.final_values.as_deref()?;
            let [value] = values else { return None };
            if !value.is_finite() {
                return None;
            }
            if best.as_ref().is_none_or(|old| match self.direction {
                Direction::Min => *value < old.objective,
                Direction::Max => *value > old.objective,
            }) {
                best = Some(BestCandidate {
                    ordinal: index + 1,
                    run: record.run.clone(),
                    values: record.values.clone(),
                    objective: *value,
                });
            }
        }
        best
    }
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    let mut passthrough: Vec<(String, String)> = Vec::new();
    let mut parameters: Vec<(String, Vec<f64>)> = Vec::new();
    let mut output = None;
    let mut objective_final = None;
    let mut direction = None;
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
            "--objective-final" if objective_final.is_none() => {
                if value.trim().is_empty() || value == "time" {
                    return Err(BackendError::InvalidInput(
                        "--objective-final must name one nonempty scalar data variable, not time"
                            .into(),
                    ));
                }
                objective_final = Some(value.clone());
            }
            "--direction" if direction.is_none() => {
                direction = Some(match value.as_str() {
                    "min" => Direction::Min,
                    "max" => Direction::Max,
                    _ => {
                        return Err(BackendError::InvalidInput(
                            "--direction must be min or max".into(),
                        ))
                    }
                });
            }
            option @ ("--objective-final" | "--direction") => {
                return Err(BackendError::InvalidInput(format!(
                    "option repeated: {option}"
                )));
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
    match (objective_final, direction) {
        (None, None) => run_all(&passthrough, &runs, OverrideKind::Parameters, &output),
        (Some(variable), Some(direction)) => {
            let terminal_time = crate::simulation_stop_time(
                passthrough
                    .iter()
                    .find(|(key, _)| key == "--stop-time")
                    .map(|(_, value)| value.as_str()),
            )?;
            let objective = Objective {
                variable,
                direction,
                terminal_time,
            };
            run_with_options(
                &passthrough,
                &runs,
                OverrideKind::Parameters,
                &output,
                std::slice::from_ref(&objective.variable),
                Some(&objective),
            )
        }
        _ => Err(BackendError::InvalidInput(
            "--objective-final and --direction must be supplied together".into(),
        )),
    }
}

/// Simulate every run into `output/run-NNN` and write `output/sweep.json`.
pub(crate) fn run_all(
    passthrough: &[(String, String)],
    runs: &[Vec<(String, f64)>],
    kind: OverrideKind,
    output: &Path,
) -> Result<String, BackendError> {
    run_all_with_final_values(passthrough, runs, kind, output, &[])
}

/// Run an ordered sweep and, optionally, record the last stored post-event sample.
pub(crate) fn run_all_with_final_values(
    passthrough: &[(String, String)],
    runs: &[Vec<(String, f64)>],
    kind: OverrideKind,
    output: &Path,
    final_names: &[String],
) -> Result<String, BackendError> {
    run_with_options(passthrough, runs, kind, output, final_names, None)
}

fn run_with_options(
    passthrough: &[(String, String)],
    runs: &[Vec<(String, f64)>],
    kind: OverrideKind,
    output: &Path,
    final_names: &[String],
    objective: Option<&Objective>,
) -> Result<String, BackendError> {
    // Preserve the numeric sweep's exact round-trip serialization, including -0.
    let runs = runs
        .iter()
        .map(|run| {
            run.iter()
                .map(|(name, value)| (name.clone(), value.to_string()))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    run_value_rows(passthrough, &runs, kind, output, final_names, objective)
}

/// One extended run accepts original numeric spellings, just like simulateModel.
/// Do not round an override before the generated variable inventory checks it.
pub(crate) fn run_single_with_final_values(
    passthrough: &[(String, String)],
    initial: Vec<(String, String)>,
    output: &Path,
    final_names: &[String],
) -> Result<String, BackendError> {
    run_initial_rows_with_final_values(passthrough, &[initial], output, final_names)
}

/// Dymola single/multi bridges share lexical numeric input and typed backend validation.
pub(crate) fn run_initial_rows_with_final_values(
    passthrough: &[(String, String)],
    rows: &[Vec<(String, String)>],
    output: &Path,
    final_names: &[String],
) -> Result<String, BackendError> {
    run_value_rows(
        passthrough,
        rows,
        OverrideKind::Initial,
        output,
        final_names,
        None,
    )
}

fn run_value_rows(
    passthrough: &[(String, String)],
    runs: &[Vec<(String, String)>],
    kind: OverrideKind,
    output: &Path,
    final_names: &[String],
    objective: Option<&Objective>,
) -> Result<String, BackendError> {
    // All initial rows share the same lexical naming rules as a single
    // extended simulation. Refuse malformed/duplicate names before an
    // output directory is created, rather than collapse duplicate names
    // when recording requested_values for a failed run. Typed Integer/enum
    // validation still occurs separately for each run in the backend.
    if kind == OverrideKind::Initial {
        for row in runs {
            omola_core::validate_numeric_overrides(row, "start value")?;
        }
    }
    let summary_path = output.join("sweep.json");
    if summary_path.exists() {
        return Err(BackendError::InvalidInput(format!(
            "refusing to overwrite an earlier sweep: {} exists",
            summary_path.display()
        )));
    }
    // A malformed invocation is not an attempted experiment. Share the
    // ordinary simulation parser and settings validator before reserving any
    // output; backend/type errors specific to an individual row are handled
    // below and still belong in the sweep report.
    let common_arguments: Vec<String> = passthrough
        .iter()
        .flat_map(|(key, value)| [key.clone(), value.clone()])
        .collect();
    let (_, class, values) = crate::required_with_values(&common_arguments, true)?;
    omola_core::validate_class_name(&class)?;
    crate::simulation_settings(&values)?;
    let model = values["--model"].clone();
    fs::create_dir_all(output)?;
    let stem = class.rsplit('.').next().unwrap_or(&class).to_owned();
    let mut records = Vec::new();
    let mut report = String::new();
    for (number, run) in runs.iter().enumerate() {
        let name = format!("run-{:03}", number + 1);
        let mut arguments = common_arguments.clone();
        arguments.push("--output".into());
        arguments.push(output.join(&name).join(&stem).display().to_string());
        if !run.is_empty() {
            arguments.push(kind.flag().into());
            arguments.push(
                run.iter()
                    .map(|(parameter, value)| format!("{parameter}={value}"))
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        let numeric_run = run
            .iter()
            .map(|(name, value)| {
                value
                    .parse::<f64>()
                    .map(|number| (name.clone(), number))
                    .map_err(|_| {
                        BackendError::InvalidInput(format!("invalid sweep value for {name}"))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let requested_values: BTreeMap<String, String> = if kind == OverrideKind::Initial {
            run.iter().cloned().collect()
        } else {
            BTreeMap::new()
        };
        let label = if kind == OverrideKind::Initial {
            run.iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            sweep::run_label(&numeric_run)
        };
        let values = numeric_run.into_iter().collect();
        match crate::simulate_result(&arguments) {
            Ok((result, metadata)) => {
                let result_file = result
                    .result_file
                    .as_ref()
                    .map(|path| path.display().to_string());
                let final_sample = if final_names.is_empty() {
                    Ok(None)
                } else {
                    result.result_file
                        .as_deref()
                        .ok_or_else(|| "simulation returned no result path".to_owned())
                        .and_then(|path| final_sample(path, final_names))
                        .and_then(|(time, row)| {
                            if let Some(objective) = objective {
                                // No nearest timestamp, extrapolation or tolerance:
                                // the requested terminal sample must actually exist
                                // as the last stored event.
                                if time != objective.terminal_time {
                                    return Err(format!(
                                        "last stored time {time} does not equal requested terminal time {}",
                                        objective.terminal_time
                                    ));
                                }
                            }
                            Ok((time, row))
                        })
                        .map(Some)
                };
                let (status, error, final_values, final_time) = match final_sample {
                    Ok(Some((time, row))) => ("ok", None, Some(row), Some(time)),
                    Ok(None) => ("ok", None, None, None),
                    Err(error) => {
                        report.push_str(&format!("{name}: final values unavailable: {error}\n"));
                        ("failed", Some(error), None, None)
                    }
                };
                report.push_str(&format!(
                    "{name} {label}: {status}, {}\n",
                    result_file.as_deref().unwrap_or("<missing>")
                ));
                records.push(RunRecord {
                    run: name,
                    values,
                    requested_values,
                    status,
                    result_file,
                    run_metadata: Some(metadata.display().to_string()),
                    error,
                    final_values,
                    final_time,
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
                    requested_values,
                    status: "failed",
                    result_file: None,
                    run_metadata: None,
                    error: Some(message),
                    final_values: None,
                    final_time: None,
                });
            }
        }
    }
    let failed = records
        .iter()
        .filter(|record| record.status != "ok")
        .count();
    let objective_ranking = objective.map(|objective| {
        let best_candidate = objective.rank(&records);
        if let Some(best) = &best_candidate {
            report.push_str(&format!(
                "Finite-grid ranking complete: {} (candidate {}), {} = {} at t={}\n",
                best.run, best.ordinal, objective.variable, best.objective, objective.terminal_time
            ));
        } else {
            report.push_str("Finite-grid ranking incomplete: no best candidate selected\n");
        }
        ObjectiveRanking {
            variable: objective.variable.clone(),
            direction: objective.direction,
            terminal_time: objective.terminal_time,
            status: if best_candidate.is_some() {
                "complete"
            } else {
                "incomplete"
            },
            best_candidate,
        }
    });
    let ranking_incomplete = objective_ranking
        .as_ref()
        .is_some_and(|ranking| ranking.best_candidate.is_none());
    let summary = Summary {
        schema_version: 1,
        model,
        class: class.clone(),
        applied_as: match kind {
            OverrideKind::Parameters => "parameter overrides",
            OverrideKind::Initial => "start values (initialNames)",
        },
        final_names: final_names.to_vec(),
        runs: records,
        objective_ranking,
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
    if failed > 0 || ranking_incomplete {
        Err(BackendError::InvalidInput(text))
    } else {
        Ok(text)
    }
}

fn final_sample(path: &Path, names: &[String]) -> Result<(f64, Vec<f64>), String> {
    use omola_core::mat::{self, EventSide, Interpolation};
    let trajectory = match path.extension().and_then(|ext| ext.to_str()) {
        Some("csv") => mat::read_csv_trajectory_file(path),
        Some("mat" | "dsres") => mat::read_final_trajectory_file(path, names),
        _ => {
            return Err(format!(
                "unsupported final-value result: {}",
                path.display()
            ))
        }
    }
    .map_err(|error| error.to_string())?;
    let time = *trajectory
        .time
        .last()
        .ok_or_else(|| "no stored result samples".to_owned())?;
    let sampled = trajectory
        .sample_at(names, &[time], EventSide::After, Interpolation::Hold)
        .map_err(|error| error.to_string())?;
    let row = names
        .iter()
        .map(|name| {
            sampled
                .series(name)
                .and_then(|x| x.first())
                .copied()
                .ok_or_else(|| format!("final value unavailable for {name}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((time, row))
}

fn usage() -> BackendError {
    BackendError::InvalidInput(
        "usage: sweep --model FILE.mo --class Modelica.Class --parameter NAME=1,2,3|NAME=from:to:points [--parameter ...] --output DIR [--max-runs N] [--objective-final NAME --direction min|max] [--start-time S] [--stop-time S] [--number-of-intervals N | --output-interval S] [--tolerance T] [--method ALGORITHM] [--result-format mat|csv]".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &[&str]) -> Vec<String> {
        text.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn final_sample_preserves_requested_order_and_last_event_value() {
        let dir = std::env::temp_dir().join(format!("omola-final-row-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("result.csv");
        fs::write(&path, "time,x,y\n0,1,2\n1,3,4\n1,5,6\n").unwrap();
        let names = args(&["y", "x"]);
        assert_eq!(final_sample(&path, &names).unwrap(), (1.0, vec![6.0, 5.0]));
        assert!(final_sample(&path, &args(&["x", "missing"])).is_err());
        fs::write(&path, "time,x,y\n0,1,2\n1,3,4\n0.5,5,6\n").unwrap();
        assert!(final_sample(&path, &names).is_err());
        fs::remove_dir_all(dir).unwrap();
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
