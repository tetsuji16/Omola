//! `omola bridge` — a declared, measured subset of the Dymola scripting functions.
//!
//! Every mapping here names the Omola operation it stands for and the parameters it
//! does *not* carry. A function or parameter that is not listed fails with a message
//! naming the missing capability, so a ported script stops at the gap instead of
//! silently running with different semantics.

use omola_core::BackendError;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Serialize)]
struct Mapping {
    dymola_function: &'static str,
    status: &'static str,
    omola_equivalent: Option<&'static str>,
    limitation: &'static str,
    evidence_fixtures: &'static [&'static str],
}

const MAPPINGS: &[Mapping] = &[
    Mapping {
        dymola_function: "simulateModel",
        status: "partial",
        omola_equivalent: Some("omola simulate --model FILE.mo --class Modelica.Class [--start-time] [--stop-time] [--number-of-intervals | --output-interval] [--tolerance] [--method] [--parameters] [--initial] [--result-format] [--variable-filter] [--result-file] [--output]"),
        limitation: "Maps the model file, class, startTime, stopTime, numberOfIntervals, outputInterval, tolerance, __Dymola_Algorithm, parameter overrides, initialNames/initialValues (applied as OMC -override in this run), resultFormat, variableFilter and resultFile (the file name only; the directory comes from --output). Values changed inside the Dymola session, such as x.start = 2 after translateModel, must be passed explicitly as initialNames/initialValues; the session itself is not reproduced.",
        evidence_fixtures: &["bouncing-ball-simulate", "msl-first-order-blocks", "bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "translateModel",
        status: "partial",
        omola_equivalent: Some("omola translate --model FILE.mo --class Modelica.Class --output DIRECTORY"),
        limitation: "Runs OMC buildModel and reports the generated executable and init file. translateModel keeps no start values: each buildModel is a separate OMC process, so a later x.start = ... change must be passed to Dymola.simulateModel explicitly through initialNames/initialValues (omola simulate --initial). Dymola's in-memory translated state and changing start values afterwards without re-translating are not mapped.",
        evidence_fixtures: &["bouncing-ball-translate", "bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "RunScript",
        status: "partial",
        omola_equivalent: Some("omola run-script FILE.mos [--work-dir DIR]"),
        limitation: "Runs a Dymola .mos script with Omola's own parser (the script is never passed to OMC). Supported commands: cd, openModel, clear, checkModel, translateModel, simulateModel, plot, exportPlotAsImage and exit, with literal arguments (strings, numbers, true/false, {...} arrays), positional and named arguments, // and /* */ comments. Each command prints true or false; the script stops at the first false. Any other command, assignment (such as Advanced.* settings) or argument stops the script with FILE:LINE: unsupported Dymola command. simulateModel overwrites its result file as Dymola does.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "openModel",
        status: "partial",
        omola_equivalent: Some("openModel(path, mustRead, changeDirectory) inside omola run-script"),
        limitation: "Records the file for the commands that follow and, with changeDirectory=true (the default), changes the script's working directory to the file's folder. The file is parsed by OMC only when a later check, translate or simulate command loads it, so a syntax error is reported there. mustRead is accepted and has no effect, because every command reloads the opened files.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "clear",
        status: "partial",
        omola_equivalent: Some("clear, clear(); or clear; inside omola run-script"),
        limitation: "Detaches this script's opened-model, last-result and plot references. Leaves working directory and all files unchanged; standard library loading stays lazy. There is no persistent native Dymola model, flag or variable workspace to reset.",
        evidence_fixtures: &[],
    },
    Mapping {
        dymola_function: "cd",
        status: "partial",
        omola_equivalent: Some("cd(dir) inside omola run-script"),
        limitation: "Changes the script's working directory, which relative paths, translateModel output and simulateModel result files use. It does not change the directory of the omola process. A directory that does not exist returns false.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "checkModel",
        status: "partial",
        omola_equivalent: Some("checkModel(problem) inside omola run-script; omola check --model FILE.mo --class Modelica.Class"),
        limitation: "Runs OMC checkModel on the class after loading every opened file. simulate=true (check by translating) is not mapped; use translateModel.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "exit",
        status: "partial",
        omola_equivalent: Some("exit() inside omola run-script"),
        limitation: "Ends the script successfully. An exit status argument is not mapped.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "plot",
        status: "partial",
        omola_equivalent: Some("plot(y) inside omola run-script; omola results plot FILE.mat|FILE.csv --variables x,y --output FILE.svg"),
        limitation: "Plots the y variables of the last simulation result against time. Only the y argument is mapped; legends, colors, patterns, markers, thicknesses, subplots, plotInAll and x-axis selection are not. There is no interactive plot window: the plot is drawn when exportPlotAsImage is called.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "exportPlotAsImage",
        status: "partial",
        omola_equivalent: Some("exportPlotAsImage(fileName) inside omola run-script; omola results plot ... --output FILE.svg"),
        limitation: "Writes the current plot as a 640x400 SVG, replacing an existing file. Only fileName and id=-1 are mapped; PNG and other formats, includeInfo, includeVariables and onlyActiveSubwindow are not.",
        evidence_fixtures: &["bouncing-ball-run-script"],
    },
    Mapping {
        dymola_function: "simulateExtendedModel",
        status: "partial",
        omola_equivalent: Some("omola bridge call --function Dymola.simulateExtendedModel --model FILE.mo --class Modelica.Class --output NEW_DIR [--initial-names a,b --initial-values 1,2] [--final-names y,x]"),
        limitation: "One simulation with optional numeric start-value overrides. Optional finalNames records an ordered last stored sample in the one-row sweep.json, with failed simulation or missing final data explicitly marked. No native status/vector interface, session or other unlisted arguments. Output directory must be new.",
        evidence_fixtures: &[],
    },
    Mapping {
        dymola_function: "simulateMultiExtendedModel",
        status: "partial",
        omola_equivalent: Some("omola sweep runs: one omola simulate per row of initialValues, each in its own folder, listed in sweep.json"),
        limitation: "Maps the model file, class, startTime, stopTime, numberOfIntervals/outputInterval, tolerance, method and initialNames with one row of initialValues per run (applied as start values, as for simulateModel). Malformed or repeated initial names are rejected before output or compiler invocation. Original numeric spellings reach backend validation for each row; sweep.json records requested_values separately from numeric display values. Omitted startTime and tolerance and the zero numberOfIntervals sentinel match simulateModel. Optional finalNames returns ordered last stored samples per successful run in sweep.json, with failed rows explicitly marked. A native Dymola matrix is not returned. At most 100 runs.",
        evidence_fixtures: &["first-order-sweep"],
    },
    Mapping {
        dymola_function: "linearizeModel",
        status: "partial",
        omola_equivalent: Some("omola linearize --model FILE.mo --class Modelica.Class [--time SECONDS] [--output DIR]"),
        limitation: "Runs OMC linearize and reports the dimensions and the A, B, C and D matrices read from OMC's linear_<Class>.mo. The model file and class are mapped, and Omola's --time sets where OMC linearizes (default 0). Dymola's startTime, stopTime, method, tolerance and resultFile arguments are not mapped, and no dslin.mat is written.",
        evidence_fixtures: &["first-order-linearize"],
    },
    Mapping {
        dymola_function: "getLastError",
        status: "unsupported",
        omola_equivalent: None,
        limitation: "Omola returns diagnostics on the operation that produced them; it has no persistent Dymola session or stateful last-error query.",
        evidence_fixtures: &[],
    },
];

/// Options forwarded to `omola simulate`, in the order they are passed on.
const SIMULATE_OPTIONS: &[&str] = &[
    "--model",
    "--class",
    "--start-time",
    "--stop-time",
    "--number-of-intervals",
    "--output-interval",
    "--tolerance",
    "--method",
    "--parameters",
    "--result-format",
    "--variable-filter",
    "--result-file",
    "--output",
];

/// Options forwarded to `omola translate`.
const TRANSLATE_OPTIONS: &[&str] = &["--model", "--class", "--output"];

/// `simulateModel` parameters that exist in Dymola but cannot be honoured here.
const UNMAPPED_SIMULATE_OPTIONS: &[(&str, &str, &str)] = &[
    ("--problem", "problem", "a second model argument"),
    (
        "--simulator",
        "simulator",
        "choosing the simulator executable",
    ),
    ("--log-level", "logLevel", "Dymola log-level control"),
];

/// Options of `Dymola.plot` / `Dymola.exportPlotAsImage`, which draw a result file to SVG.
const PLOT_OPTIONS: &[&str] = &["--result", "--y", "--output", "--width", "--height"];

/// Options of `Dymola.linearizeModel`, forwarded to `omola linearize`.
const LINEARIZE_OPTIONS: &[&str] = &["--model", "--class", "--time", "--output"];

/// Dymola `initialNames` / `initialValues`, which name start values to apply in this run.
const INITIAL_OPTIONS: &[&str] = &["--initial-names", "--initial-values"];

/// Turn Dymola `initialNames={"x","y"}` and `initialValues={1,2}` into `--initial x=1,y=2`.
///
/// Dymola accepts both arguments together and they must have the same length; either
/// one alone is a script error, so it is reported instead of being ignored.
fn initial_overrides(values: &HashMap<String, String>) -> Result<Option<String>, BackendError> {
    let names = values
        .get("--initial-names")
        .map(|names| comma_list(names))
        .transpose()?;
    let numbers = values
        .get("--initial-values")
        .map(|numbers| comma_list(numbers))
        .transpose()?;
    match (names, numbers) {
        (None, None) => Ok(None),
        (Some(names), Some(numbers)) => {
            if names.len() != numbers.len() {
                return Err(BackendError::InvalidInput(format!(
                    "initialNames has {} names but initialValues has {} values",
                    names.len(),
                    numbers.len()
                )));
            }
            if names.is_empty() {
                return Err(BackendError::InvalidInput(
                    "initialNames and initialValues must not be empty".into(),
                ));
            }
            let pairs = names
                .iter()
                .zip(&numbers)
                .map(|(name, number)| format!("{name}={number}"))
                .collect::<Vec<_>>()
                .join(",");
            Ok(Some(pairs))
        }
        (Some(_), None) => Err(BackendError::InvalidInput(
            "initialNames requires initialValues in the same call".into(),
        )),
        (None, Some(_)) => Err(BackendError::InvalidInput(
            "initialValues requires initialNames in the same call".into(),
        )),
    }
}

/// Dymola `initialNames={"a","b"}` with `initialValues=[1,2;3,4]`: one run per row.
fn multi_runs(names: &str, rows: &str) -> Result<Vec<Vec<(String, String)>>, BackendError> {
    let names = comma_list(names)?;
    if names.is_empty() {
        return Err(BackendError::InvalidInput(
            "initialNames must not be empty".into(),
        ));
    }
    let rows = strip_outer_wrapper(rows)?;
    let runs = rows
        .split(';')
        .enumerate()
        .map(|(index, row)| {
            let numbers = comma_list(row)?;
            if numbers.len() != names.len() {
                return Err(BackendError::InvalidInput(format!(
                    "initialValues row {} has {} values but initialNames has {} names",
                    index + 1,
                    numbers.len(),
                    names.len()
                )));
            }
            names
                .iter()
                .zip(&numbers)
                .map(|(name, number)| {
                    number
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite())
                        .map(|_| (name.clone(), number.clone()))
                        .ok_or_else(|| {
                            BackendError::InvalidInput(format!(
                                "initialValues row {} has `{number}`, which is not a finite number",
                                index + 1
                            ))
                        })
                })
                .collect()
        })
        .collect::<Result<Vec<_>, _>>()?;
    if runs.len() > omola_core::sweep::DEFAULT_RUN_LIMIT {
        return Err(BackendError::InvalidInput(format!(
            "initialValues has {} rows, more than the limit of {} runs",
            runs.len(),
            omola_core::sweep::DEFAULT_RUN_LIMIT
        )));
    }
    Ok(runs)
}

fn matching_close(ch: char) -> Option<char> {
    match ch {
        '{' => Some('}'),
        '(' => Some(')'),
        '[' => Some(']'),
        _ => None,
    }
}

fn invalid_list(value: &str) -> BackendError {
    BackendError::InvalidInput(format!(
        "malformed Dymola list {value:?}: mismatched delimiters or unsupported comma inside an item"
    ))
}

/// Remove only one matching outer group that spans the entire list. An
/// adjacent group (e.g. [1,2];[3,4]) belongs to separate matrix rows.
fn strip_outer_wrapper(value: &str) -> Result<&str, BackendError> {
    let value = value.trim();
    if value.chars().next().and_then(matching_close).is_none() {
        return Ok(value);
    }
    let mut expected = Vec::new();
    let mut quote = None;
    for (index, ch) in value.char_indices() {
        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '"' | '\'') {
            quote = Some(ch);
        } else if let Some(close) = matching_close(ch) {
            expected.push(close);
        } else if matches!(ch, '}' | ')' | ']') {
            if expected.pop() != Some(ch) {
                return Err(invalid_list(value));
            }
            if expected.is_empty() {
                return if index + ch.len_utf8() == value.len() {
                    Ok(value[1..index].trim())
                } else {
                    Ok(value)
                };
            }
        }
    }
    Err(invalid_list(value))
}

/// Split a comma-separated list with an optional matching outer wrapper.
/// Single-index references and balanced derivative names are preserved.
/// Commas within names/indices, nested lists and quoted identifier escapes
/// are outside this bridge's scalar subset and are rejected, not truncated.
fn comma_list(value: &str) -> Result<Vec<String>, BackendError> {
    let trimmed = strip_outer_wrapper(value)?;
    if trimmed.trim().is_empty() {
        return Ok(Vec::new());
    }
    trimmed
        .split(',')
        .map(|item| {
            let item = item.trim();
            let item = match item.chars().next() {
                Some(quote @ ('"' | '\'')) => item
                    .strip_prefix(quote)
                    .and_then(|item| item.strip_suffix(quote))
                    .ok_or_else(|| invalid_list(value))?
                    .trim(),
                _ => item,
            };
            if item.is_empty() {
                return Err(BackendError::InvalidInput(format!(
                    "Dymola list argument {value:?} has an empty item"
                )));
            }
            let mut expected = Vec::new();
            for ch in item.chars() {
                match ch {
                    '[' | '(' => expected.push(matching_close(ch).expect("matching delimiter")),
                    ']' | ')' => {
                        if expected.pop() != Some(ch) {
                            return Err(invalid_list(value));
                        }
                    }
                    '{' | '}' | '"' | '\'' | ';' => return Err(invalid_list(value)),
                    _ => {}
                }
            }
            if !expected.is_empty() || item.starts_with(['[', '(']) {
                return Err(invalid_list(value));
            }
            Ok(item.to_owned())
        })
        .collect()
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    match subcommand {
        "inventory" => inventory(&args[1..]),
        "call" => call(&args[1..]),
        _ => Err(usage()),
    }
}

fn inventory(args: &[String]) -> Result<String, BackendError> {
    let format = match args {
        [] => "markdown",
        [flag, format] if flag == "--format" => format.as_str(),
        _ => return Err(usage()),
    };
    let mut counts = [0usize; 3];
    for mapping in MAPPINGS {
        let index = match mapping.status {
            "implemented" => 0,
            "partial" => 1,
            _ => 2,
        };
        counts[index] += 1;
    }
    match format {
        "json" => serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "label": "Omola via OpenModelica",
            "compatibility_claim": "This inventory documents measured mappings only and does not claim Dymola parity.",
            "counts": {"implemented": counts[0], "partial": counts[1], "unsupported": counts[2]},
            "functions": MAPPINGS,
        }))
        .map_err(|error| BackendError::InvalidInput(format!("could not encode bridge inventory: {error}"))),
        "markdown" => {
            let mut text = format!(
                "# Dymola scripting bridge inventory\n\nLabel: Omola via OpenModelica  \nCounts: {} implemented, {} partial, {} unsupported\n\nThis inventory documents measured mappings only and does not claim Dymola parity.\n\n| Dymola function | Status | Omola equivalent | Limitations | Evidence fixtures |\n| --- | --- | --- | --- | --- |\n",
                counts[0], counts[1], counts[2]
            );
            for mapping in MAPPINGS {
                let evidence = mapping.evidence_fixtures.join(", ");
                text.push_str(&format!(
                    "| `{}` | {} | {} | {} | {} |\n",
                    mapping.dymola_function,
                    mapping.status,
                    mapping.omola_equivalent.unwrap_or("none"),
                    mapping.limitation,
                    if mapping.evidence_fixtures.is_empty() { "none" } else { &evidence }
                ));
            }
            Ok(text)
        }
        _ => Err(BackendError::InvalidInput(
            "bridge inventory format must be json or markdown".into(),
        )),
    }
}

fn call(args: &[String]) -> Result<String, BackendError> {
    let values = parse_options(args)?;
    let function = values.get("--function").ok_or_else(|| {
        BackendError::InvalidInput("missing --function Dymola.functionName".into())
    })?;
    if values.contains_key("--final-names")
        && !matches!(
            function.as_str(),
            "simulateMultiExtendedModel"
                | "Dymola.simulateMultiExtendedModel"
                | "simulateExtendedModel"
                | "Dymola.simulateExtendedModel"
        )
    {
        return Err(BackendError::InvalidInput(
            "--final-names is supported only for simulateExtendedModel or simulateMultiExtendedModel".into(),
        ));
    }
    match function.as_str() {
        "simulateModel" | "Dymola.simulateModel" => {
            for (option, parameter, capability) in UNMAPPED_SIMULATE_OPTIONS {
                if values.contains_key(*option) {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola.simulateModel parameter `{parameter}`: Omola does not map {capability}"
                    )));
                }
            }
            let mut arguments = simulate_model_arguments(&values);
            if let Some(initial) = initial_overrides(&values)? {
                arguments.push("--initial".to_owned());
                arguments.push(initial);
            }
            let output = super::simulate(&arguments)?;
            Ok(format!(
                "Partial mapping of Dymola.simulateModel through Omola simulate. Model file, class, startTime, stopTime, numberOfIntervals/outputInterval, tolerance, __Dymola_Algorithm, parameter overrides, initialNames/initialValues, resultFormat, variableFilter and resultFile are mapped; the translateModel session itself is not. This is not a Dymola implementation.\n{output}"
            ))
        }
        "translateModel" | "Dymola.translateModel" => {
            for option in values.keys() {
                if option != "--function" && !TRANSLATE_OPTIONS.contains(&option.as_str()) {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola.translateModel option `{option}`: Omola translate maps the model, class and output directory only"
                    )));
                }
            }
            let output = super::translate(&forwarded(&values, TRANSLATE_OPTIONS))?;
            Ok(format!(
                "Partial mapping of Dymola.translateModel through Omola translate. Only the generated code is reported; Dymola's in-memory translated state and start-value changes after translation are not mapped. This is not a Dymola implementation.\n{output}"
            ))
        }
        "plot" | "Dymola.plot" | "exportPlotAsImage" | "Dymola.exportPlotAsImage" => {
            for option in values.keys() {
                if option != "--function" && !PLOT_OPTIONS.contains(&option.as_str()) {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola plot option `{option}`: Omola maps --result, --y, --output, --width and --height only"
                    )));
                }
            }
            let (Some(result), Some(y), Some(output)) = (
                values.get("--result"),
                values.get("--y"),
                values.get("--output"),
            ) else {
                return Err(BackendError::InvalidInput(
                    "Dymola.plot and Dymola.exportPlotAsImage need --result FILE.mat|FILE.csv, --y x,y and --output FILE.svg: Omola has no plot window or session, so the result file is named explicitly".into(),
                ));
            };
            let mut arguments = vec![
                "plot".to_owned(),
                result.clone(),
                "--variables".to_owned(),
                y.clone(),
                "--output".to_owned(),
                output.clone(),
            ];
            for option in ["--width", "--height"] {
                if let Some(value) = values.get(option) {
                    arguments.push(option.to_owned());
                    arguments.push(value.clone());
                }
            }
            let output = super::results::run(&arguments)?;
            Ok(format!(
                "Partial mapping of Dymola.plot/exportPlotAsImage through Omola results plot. The y variables are drawn against time into an SVG; plot styling arguments and PNG export are not mapped. This is not a Dymola implementation.\n{output}"
            ))
        }
        "simulateExtendedModel" | "Dymola.simulateExtendedModel" => {
            const SINGLE_ONLY: &[&str] = &["--initial-names", "--initial-values", "--output", "--final-names"];
            for option in values.keys() {
                if option != "--function"
                    && !crate::sweep::SIMULATE_OPTIONS.contains(&option.as_str())
                    && !SINGLE_ONLY.contains(&option.as_str())
                {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola.simulateExtendedModel option `{option}`: Omola maps the model, class, simulation interval and tolerance, method, optional initialNames/initialValues, finalNames and new output directory"
                    )));
                }
            }
            let output = values.get("--output").filter(|value| !value.is_empty()).ok_or_else(||
                BackendError::InvalidInput("Dymola.simulateExtendedModel needs --output NEW_DIR".into()))?;
            let initial = initial_overrides(&values)?;
            let initial = super::parse_named_overrides(initial.as_ref(), "--initial")?;
            omola_core::validate_numeric_overrides(&initial, "start value")?;
            let final_names = extended_final_names(&values)?;
            let effective = effective_dymola_simulate_options(&values);
            let args = forwarded(&effective, crate::sweep::SIMULATE_OPTIONS);
            let (_, class, simulation_values) = super::required_with_values(&args, true)?;
            omola_core::validate_class_name(&class)?;
            super::simulation_settings(&simulation_values)?;
            let passthrough: Vec<(String, String)> = crate::sweep::SIMULATE_OPTIONS.iter()
                .filter_map(|option| effective.get(*option).map(|value| ((*option).to_owned(), value.clone())))
                .collect();
            // Reserve a new output directory, never reuse an old run or summary.
            let directory = std::path::Path::new(output);
            std::fs::create_dir(directory).map_err(|error| BackendError::Io(std::io::Error::new(
                error.kind(), format!("could not reserve new single extended-model output directory {}: {error}", directory.display())
            )))?;
            let output = crate::sweep::run_single_with_final_values(&passthrough, initial, directory, &final_names)?;
            Ok(format!("Partial mapping of Dymola.simulateExtendedModel through one Omola simulation. Optional finalNames records an ordered terminal vector in a one-row sweep.json; not a native Dymola status/vector interface.\n{output}"))
        }
        "simulateMultiExtendedModel" | "Dymola.simulateMultiExtendedModel" => {
            const MULTI_ONLY: &[&str] = &["--initial-names", "--initial-values", "--output", "--final-names"];
            for option in values.keys() {
                if option != "--function"
                    && !crate::sweep::SIMULATE_OPTIONS.contains(&option.as_str())
                    && !MULTI_ONLY.contains(&option.as_str())
                {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola.simulateMultiExtendedModel option `{option}`: Omola maps the model, class, simulation interval and tolerance, method, initialNames/initialValues, finalNames and the output directory"
                    )));
                }
            }
            let (Some(names), Some(rows), Some(output)) = (
                values.get("--initial-names"),
                values.get("--initial-values"),
                values.get("--output"),
            ) else {
                return Err(BackendError::InvalidInput(
                    "Dymola.simulateMultiExtendedModel needs --initial-names a,b, --initial-values \"1,2;3,4\" (one row per run) and --output DIR".into(),
                ));
            };
            let runs = multi_runs(names, rows)?;
            let effective = effective_dymola_simulate_options(&values);
            let passthrough: Vec<(String, String)> = crate::sweep::SIMULATE_OPTIONS
                .iter()
                .filter_map(|option| {
                    effective
                        .get(*option)
                        .map(|value| ((*option).to_owned(), value.clone()))
                })
                .collect();
            let final_names = extended_final_names(&values)?;
            let output = crate::sweep::run_initial_rows_with_final_values(
                &passthrough,
                &runs,
                std::path::Path::new(output),
                &final_names,
            )?;
            Ok(format!(
                "Partial mapping of Dymola.simulateMultiExtendedModel through Omola sweep: one simulation per row of initialValues. Optional finalNames records ordered final samples in sweep.json; this is not a native Dymola matrix. This is not a Dymola implementation.\n{output}"
            ))
        }
        "linearizeModel" | "Dymola.linearizeModel" => {
            for option in values.keys() {
                if option != "--function" && !LINEARIZE_OPTIONS.contains(&option.as_str()) {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola.linearizeModel option `{option}`: Omola linearize maps the model, class, linearization --time and output directory only"
                    )));
                }
            }
            let output = super::linearize(&forwarded(&values, LINEARIZE_OPTIONS))?;
            Ok(format!(
                "Partial mapping of Dymola.linearizeModel through Omola linearize (OMC linearize). The A, B, C and D matrices come from OMC's linear model file; Dymola's dslin.mat and time arguments are not mapped. This is not a Dymola implementation.\n{output}"
            ))
        }
        "getLastError" | "Dymola.getLastError" => unsupported(
            "getLastError",
            "persistent Dymola session state is unavailable; inspect the diagnostics from the failed Omola operation",
        ),
        other => Err(BackendError::InvalidInput(format!(
            "unsupported Dymola scripting function `{other}`: no Omola mapping is declared"
        ))),
    }
}

fn extended_final_names(values: &HashMap<String, String>) -> Result<Vec<String>, BackendError> {
    let names = values
        .get("--final-names")
        .map(|names| comma_list(names))
        .transpose()?
        .unwrap_or_default();
    let mut seen = std::collections::BTreeSet::new();
    if (values.contains_key("--final-names") && names.is_empty())
        || names
            .iter()
            .any(|name| name == "time" || !seen.insert(name))
    {
        return Err(BackendError::InvalidInput(
            "finalNames must be distinct data variables (time is recorded separately)".into(),
        ));
    }
    Ok(names)
}

/// Use the same Dymola defaults as the .mos entry point. A zero interval
/// count leaves the regular grid unspecified; unlike the native CLI, zero
/// in this argument is a sentinel, not an explicit grid with zero intervals.
fn simulate_model_arguments(values: &HashMap<String, String>) -> Vec<String> {
    forwarded(&effective_dymola_simulate_options(values), SIMULATE_OPTIONS)
}

/// Single and multi bridge calls share the same defaults and zero-interval
/// sentinel, without changing the ordinary native simulate/sweep options.
fn effective_dymola_simulate_options(values: &HashMap<String, String>) -> HashMap<String, String> {
    let mut effective = values.clone();
    effective
        .entry("--start-time".to_owned())
        .or_insert_with(|| super::DYMOLA_DEFAULT_START_TIME.to_string());
    effective
        .entry("--tolerance".to_owned())
        .or_insert_with(|| super::DYMOLA_DEFAULT_TOLERANCE.to_string());
    if effective
        .get("--number-of-intervals")
        .is_some_and(|value| value.parse::<u32>() == Ok(0))
    {
        effective.remove("--number-of-intervals");
    }
    effective
}

/// Re-emit the options a function maps, in a fixed order, as CLI arguments.
fn forwarded(values: &HashMap<String, String>, options: &[&str]) -> Vec<String> {
    let mut arguments = Vec::new();
    for option in options {
        if let Some(value) = values.get(*option) {
            arguments.push((*option).to_owned());
            arguments.push(value.clone());
        }
    }
    arguments
}

fn unsupported<T>(function: &str, capability: &str) -> Result<T, BackendError> {
    Err(BackendError::InvalidInput(format!(
        "unsupported Dymola scripting capability `{function}`: {capability}"
    )))
}

fn known_options() -> Vec<&'static str> {
    let mut options = vec!["--function", "--final-names"];
    for option in SIMULATE_OPTIONS {
        options.push(option);
    }
    for option in TRANSLATE_OPTIONS {
        if !options.contains(option) {
            options.push(option);
        }
    }
    for (option, _, _) in UNMAPPED_SIMULATE_OPTIONS {
        options.push(option);
    }
    for option in INITIAL_OPTIONS {
        options.push(option);
    }
    for option in LINEARIZE_OPTIONS.iter().chain(PLOT_OPTIONS) {
        if !options.contains(option) {
            options.push(option);
        }
    }
    options
}

fn parse_options(args: &[String]) -> Result<HashMap<String, String>, BackendError> {
    let mut values = HashMap::new();
    let mut index = 0;
    while index < args.len() {
        let key = &args[index];
        if !known_options().contains(&key.as_str()) {
            return Err(BackendError::InvalidInput(format!(
                "unsupported bridge option: {key}"
            )));
        }
        let value = args
            .get(index + 1)
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        if values.insert(key.clone(), value.clone()).is_some() {
            return Err(BackendError::InvalidInput(format!(
                "option repeated: {key}"
            )));
        }
        index += 2;
    }
    Ok(values)
}

fn usage() -> BackendError {
    BackendError::InvalidInput(
        "usage: bridge inventory [--format json|markdown] | bridge call --function Dymola.function [--model FILE.mo --class Modelica.Class] [--start-time S] [--stop-time S] [--number-of-intervals N | --output-interval S] [--tolerance T] [--method ALGORITHM] [--parameters name=value,...] [--result-format mat|csv] [--variable-filter REGEX] [--result-file NAME] [--initial-names a,b --initial-values 1,2] [--output PREFIX|DIRECTORY] | bridge call --function Dymola.simulateExtendedModel --model FILE.mo --class Modelica.Class --output NEW_DIR [--initial-names a,b --initial-values 1,2] [--final-names y,x] [simulate options] | bridge call --function Dymola.simulateMultiExtendedModel --model FILE.mo --class Modelica.Class --initial-names a,b --initial-values \"1,2;3,4\" --output DIR [simulate options] | bridge call --function Dymola.linearizeModel --model FILE.mo --class Modelica.Class [--time SECONDS] [--output DIR] | bridge call --function Dymola.plot|Dymola.exportPlotAsImage --result FILE.mat|FILE.csv --y x,y --output FILE.svg [--width PX] [--height PX]".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_evidence_fixture_is_in_the_compatibility_corpus() {
        let manifest = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/compat/manifest.toml"),
        )
        .unwrap();
        let manifest: toml::Value = toml::from_str(&manifest).unwrap();
        let ids: Vec<&str> = manifest["fixtures"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|fixture| fixture["id"].as_str())
            .collect();
        for mapping in MAPPINGS {
            for fixture in mapping.evidence_fixtures {
                assert!(
                    ids.contains(fixture),
                    "{} cites `{fixture}`, which is not in tests/compat/manifest.toml",
                    mapping.dymola_function
                );
            }
        }
    }

    #[test]
    fn inventory_counts_and_limits_are_explicit() {
        let report = inventory(&["--format".into(), "json".into()]).unwrap();
        assert!(report.contains("\"partial\": 13"));
        assert!(report.contains("\"unsupported\": 1"));
        assert!(report.contains("Dymola parity"));
    }

    #[test]
    fn unsupported_function_names_the_missing_capability() {
        let error = call(&["--function".into(), "getLastError".into()]).unwrap_err();
        assert!(error
            .to_string()
            .contains("Dymola scripting capability `getLastError`"));
    }

    #[test]
    fn list_wrappers_are_paired_and_do_not_consume_index_syntax() {
        assert_eq!(comma_list("x[1]").unwrap(), ["x[1]"]);
        assert_eq!(comma_list("{\"x[1]\",der(y)}").unwrap(), ["x[1]", "der(y)"]);
        assert_eq!(comma_list("(a,b)").unwrap(), ["a", "b"]);
        assert_eq!(multi_runs("n", "[2];[3]").unwrap().len(), 2);
        for malformed in [
            "{n]", "2]", "x[1", "x[1,2]", "n}", "{n", "\"n'", "'n", "{n}{x}", "[[n]]",
        ] {
            assert!(comma_list(malformed).is_err(), "{malformed}");
        }
    }

    #[test]
    fn multi_extended_runs_are_rows_of_initial_values() {
        let runs = multi_runs("{\"e\",\"h\"}", "[0.5,1;0.7,2]").unwrap();
        assert_eq!(
            runs,
            [
                vec![
                    ("e".to_owned(), "0.5".to_owned()),
                    ("h".to_owned(), "1".to_owned())
                ],
                vec![
                    ("e".to_owned(), "0.7".to_owned()),
                    ("h".to_owned(), "2".to_owned())
                ]
            ]
        );
        assert_eq!(
            multi_runs("e", "1.00000000000000001;1e-400;3e0").unwrap(),
            [
                vec![("e".to_owned(), "1.00000000000000001".to_owned())],
                vec![("e".to_owned(), "1e-400".to_owned())],
                vec![("e".to_owned(), "3e0".to_owned())]
            ]
        );
        let error = multi_runs("e,h", "1,2;3").unwrap_err().to_string();
        assert!(error.contains("row 2 has 1 values"), "{error}");
        let error = call(&[
            "--function".into(),
            "Dymola.simulateMultiExtendedModel".into(),
            "--model".into(),
            "m.mo".into(),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("one row per run"));
    }

    #[test]
    fn linearize_refuses_dymola_time_arguments() {
        let error = call(&[
            "--function".into(),
            "Dymola.linearizeModel".into(),
            "--stop-time".into(),
            "1".into(),
        ])
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("unsupported Dymola.linearizeModel option `--stop-time`"));
    }

    #[test]
    fn plot_needs_an_explicit_result_and_rejects_styling() {
        let error = call(&["--function".into(), "Dymola.plot".into()]).unwrap_err();
        assert!(error.to_string().contains("no plot window or session"));
        let error = call(&[
            "--function".into(),
            "Dymola.plot".into(),
            "--colors".into(),
            "red".into(),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("unsupported bridge option"));
    }

    #[test]
    fn unknown_function_is_not_silently_accepted() {
        let error = call(&["--function".into(), "someVendorFunction".into()]).unwrap_err();
        assert!(error.to_string().contains("no Omola mapping is declared"));
    }

    #[test]
    fn inventory_lists_the_result_file_and_initial_value_mappings() {
        let report = inventory(&["--format".into(), "json".into()]).unwrap();
        let json: serde_json::Value = serde_json::from_str(&report).unwrap();
        let functions = json["functions"].as_array().unwrap();
        let simulate = functions
            .iter()
            .find(|entry| entry["dymola_function"] == "simulateModel")
            .unwrap();
        let limitation = simulate["limitation"].as_str().unwrap();
        assert!(!limitation.contains("exact result-file"));
        assert!(!limitation.contains("start values carried over"));
        assert!(limitation.contains("resultFile"));
        assert!(limitation.contains("initialNames"));
        assert!(simulate["omola_equivalent"]
            .as_str()
            .unwrap()
            .contains("--result-file"));
        assert!(!report.contains("exact result-file name"));
        assert!(!report.contains("start values carried over"));
        // translateModel keeps no start values, and says how to pass them instead.
        let translate = functions
            .iter()
            .find(|entry| entry["dymola_function"] == "translateModel")
            .unwrap();
        let limitation = translate["limitation"].as_str().unwrap();
        assert!(limitation.contains("keeps no start values"));
        assert!(limitation.contains("initialNames/initialValues"));
    }

    #[test]
    fn initial_names_and_values_must_be_paired_and_the_same_length() {
        let only_names = call(&[
            "--function".into(),
            "Dymola.simulateModel".into(),
            "--initial-names".into(),
            "x".into(),
        ])
        .unwrap_err();
        assert!(only_names
            .to_string()
            .contains("initialNames requires initialValues"));
        let only_values = call(&[
            "--function".into(),
            "Dymola.simulateModel".into(),
            "--initial-values".into(),
            "1".into(),
        ])
        .unwrap_err();
        assert!(only_values
            .to_string()
            .contains("initialValues requires initialNames"));
        let mismatch = call(&[
            "--function".into(),
            "Dymola.simulateModel".into(),
            "--initial-names".into(),
            "a,b".into(),
            "--initial-values".into(),
            "1".into(),
        ])
        .unwrap_err();
        assert!(mismatch
            .to_string()
            .contains("2 names but initialValues has 1"));
        let empty_item = call(&[
            "--function".into(),
            "Dymola.simulateModel".into(),
            "--initial-names".into(),
            "a,,b".into(),
            "--initial-values".into(),
            "1,2,3".into(),
        ])
        .unwrap_err();
        assert!(empty_item.to_string().contains("empty item"));
        let empty = call(&[
            "--function".into(),
            "Dymola.simulateModel".into(),
            "--initial-names".into(),
            "{}".into(),
            "--initial-values".into(),
            "{}".into(),
        ])
        .unwrap_err();
        assert!(empty.to_string().contains("must not be empty"));
    }

    #[test]
    fn initial_names_and_values_become_cli_overrides() {
        let mut values = HashMap::new();
        values.insert(
            "--initial-names".to_owned(),
            "{\"height\",\"velocity\"}".to_owned(),
        );
        values.insert("--initial-values".to_owned(), "{1.5,3}".to_owned());
        assert_eq!(
            initial_overrides(&values).unwrap().as_deref(),
            Some("height=1.5,velocity=3")
        );
        let mut values = HashMap::new();
        values.insert("--initial-names".to_owned(), "[a, b.start]".to_owned());
        values.insert("--initial-values".to_owned(), "(1, 2)".to_owned());
        assert_eq!(
            initial_overrides(&values).unwrap().as_deref(),
            Some("a=1,b.start=2")
        );
    }

    #[test]
    fn translate_model_rejects_options_it_cannot_honour() {
        let error = call(&[
            "--function".into(),
            "Dymola.translateModel".into(),
            "--model".into(),
            "missing.mo".into(),
            "--class".into(),
            "M".into(),
            "--output".into(),
            "out".into(),
            "--tolerance".into(),
            "1e-6".into(),
        ])
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("unsupported Dymola.translateModel option"));
    }

    #[test]
    fn simulate_model_applies_defaults_without_discarding_explicit_or_invalid_options() {
        let mut values = HashMap::from([
            ("--model".to_owned(), "m.mo".to_owned()),
            ("--class".to_owned(), "M".to_owned()),
        ]);
        assert_eq!(
            simulate_model_arguments(&values),
            [
                "--model",
                "m.mo",
                "--class",
                "M",
                "--start-time",
                "0",
                "--tolerance",
                "0.0001",
            ]
        );
        values.insert("--number-of-intervals".into(), "0".into());
        values.insert("--output-interval".into(), "0.2".into());
        assert_eq!(
            simulate_model_arguments(&values),
            [
                "--model",
                "m.mo",
                "--class",
                "M",
                "--start-time",
                "0",
                "--output-interval",
                "0.2",
                "--tolerance",
                "0.0001",
            ]
        );
        values.remove("--output-interval");
        values.insert("--start-time".into(), "0.25".into());
        values.insert("--tolerance".into(), "0.000003".into());
        for count in ["4", "-1", "1.5", "4294967296"] {
            values.insert("--number-of-intervals".into(), count.into());
            assert_eq!(
                simulate_model_arguments(&values),
                [
                    "--model",
                    "m.mo",
                    "--class",
                    "M",
                    "--start-time",
                    "0.25",
                    "--number-of-intervals",
                    count,
                    "--tolerance",
                    "0.000003",
                ]
            );
        }
    }

    #[test]
    fn forwarded_arguments_follow_the_declared_order() {
        // --result-file and --initial are forwarded to `omola simulate` like the others.
        let mut values = HashMap::new();
        values.insert("--stop-time".to_owned(), "2".to_owned());
        values.insert("--class".to_owned(), "M".to_owned());
        values.insert("--model".to_owned(), "m.mo".to_owned());
        assert_eq!(
            forwarded(&values, SIMULATE_OPTIONS),
            vec!["--model", "m.mo", "--class", "M", "--stop-time", "2"]
        );
    }
}
