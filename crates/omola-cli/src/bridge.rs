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
        omola_equivalent: Some("omola simulate --model FILE.mo --class Modelica.Class [--start-time] [--stop-time] [--number-of-intervals | --output-interval] [--tolerance] [--method] [--parameters] [--result-format]"),
        limitation: "Maps the model file, class, startTime, stopTime, numberOfIntervals, outputInterval, tolerance, __Dymola_Algorithm, parameter overrides, resultFormat and variableFilter. Dymola session state (start values carried over from a previous translateModel) and the exact Dymola result-file naming are not mapped.",
        evidence_fixtures: &["bouncing-ball-simulate", "msl-first-order-blocks"],
    },
    Mapping {
        dymola_function: "translateModel",
        status: "partial",
        omola_equivalent: Some("omola translate --model FILE.mo --class Modelica.Class --output DIRECTORY"),
        limitation: "Runs OMC buildModel and reports the generated executable and init file. Dymola's in-memory translated state and the ability to change start values afterwards without re-translating are not mapped.",
        evidence_fixtures: &["bouncing-ball-translate"],
    },
    Mapping {
        dymola_function: "plot",
        status: "unsupported",
        omola_equivalent: None,
        limitation: "No scriptable plotting or plot export capability is implemented; the GUI plots interactively but is not driven by scripts.",
        evidence_fixtures: &[],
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
    "--output",
];

/// Options forwarded to `omola translate`.
const TRANSLATE_OPTIONS: &[&str] = &["--model", "--class", "--output"];

/// `simulateModel` parameters that exist in Dymola but cannot be honoured here.
const UNMAPPED_SIMULATE_OPTIONS: &[(&str, &str, &str)] = &[
    ("--problem", "problem", "a second model argument"),
    (
        "--initial-names",
        "initialNames",
        "start values carried over from translateModel",
    ),
    (
        "--initial-values",
        "initialValues",
        "start values carried over from translateModel",
    ),
    (
        "--simulator",
        "simulator",
        "choosing the simulator executable",
    ),
    (
        "--result-file",
        "resultFile",
        "the exact Dymola result-file name",
    ),
    ("--log-level", "logLevel", "Dymola log-level control"),
];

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
    match function.as_str() {
        "simulateModel" | "Dymola.simulateModel" => {
            for (option, parameter, capability) in UNMAPPED_SIMULATE_OPTIONS {
                if values.contains_key(*option) {
                    return Err(BackendError::InvalidInput(format!(
                        "unsupported Dymola.simulateModel parameter `{parameter}`: Omola does not map {capability}"
                    )));
                }
            }
            let output = super::simulate(&forwarded(&values, SIMULATE_OPTIONS))?;
            Ok(format!(
                "Partial mapping of Dymola.simulateModel through Omola simulate. Model file, class, startTime, stopTime, numberOfIntervals/outputInterval, tolerance, __Dymola_Algorithm, parameter overrides, resultFormat and variableFilter are mapped; Dymola session state and the exact result-file name are not. This is not a Dymola implementation.\n{output}"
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
        "plot" | "Dymola.plot" => unsupported(
            "plot",
            "interactive plotting and plot export are unavailable",
        ),
        "getLastError" | "Dymola.getLastError" => unsupported(
            "getLastError",
            "persistent Dymola session state is unavailable; inspect the diagnostics from the failed Omola operation",
        ),
        other => Err(BackendError::InvalidInput(format!(
            "unsupported Dymola scripting function `{other}`: no Omola mapping is declared"
        ))),
    }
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
    let mut options = vec!["--function"];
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
        "usage: bridge inventory [--format json|markdown] | bridge call --function Dymola.function [--model FILE.mo --class Modelica.Class] [--start-time S] [--stop-time S] [--number-of-intervals N | --output-interval S] [--tolerance T] [--method ALGORITHM] [--parameters name=value,...] [--result-format mat|csv] [--variable-filter REGEX] [--output PREFIX|DIRECTORY]".into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_counts_and_limits_are_explicit() {
        let report = inventory(&["--format".into(), "json".into()]).unwrap();
        assert!(report.contains("\"partial\": 2"));
        assert!(report.contains("\"unsupported\": 2"));
        assert!(report.contains("Dymola parity"));
    }

    #[test]
    fn unsupported_function_names_the_missing_capability() {
        let error = call(&["--function".into(), "plot".into()]).unwrap_err();
        assert!(error
            .to_string()
            .contains("Dymola scripting capability `plot`"));
        assert!(error.to_string().contains("interactive plotting"));
    }

    #[test]
    fn unknown_function_is_not_silently_accepted() {
        let error = call(&["--function".into(), "someVendorFunction".into()]).unwrap_err();
        assert!(error.to_string().contains("no Omola mapping is declared"));
    }

    #[test]
    fn session_parameters_that_cannot_be_mapped_are_named() {
        let error = call(&[
            "--function".into(),
            "Dymola.simulateModel".into(),
            "--initial-names".into(),
            "x".into(),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("parameter `initialNames`"));
        assert!(error.to_string().contains("translateModel"));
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
    fn forwarded_arguments_follow_the_declared_order() {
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
