//! `omola compat msl-examples`: check and simulate the Modelica Standard Library examples
//! with OMC and count what passes.
//!
//! The classes are listed by OMC itself: every class of MSL 4.1.0 under a `.Examples.`
//! package that has an `experiment` annotation and is not partial. Each class then runs in
//! its own OMC process (load MSL, `checkModel`, `simulate` with the annotation's settings),
//! so one class that fails or hangs never stops the others. A class that runs longer than
//! the timeout is killed and recorded as a failure.

use omola_core::{BackendError, Omc};
use regex::Regex;
use serde::Serialize;
use std::{
    fs,
    path::PathBuf,
    sync::{atomic::AtomicBool, mpsc, Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const LIBRARY: &str = "Modelica";
const LIBRARY_VERSION: &str = "4.1.0";
const DEFAULT_TIMEOUT_SECONDS: u64 = 120;
const MESSAGE_LIMIT: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ClassResult {
    pub class: String,
    /// `pass`, `fail` or `skip`.
    pub outcome: &'static str,
    /// Where a failure happened: `load`, `check`, `simulate`, `timeout` or `omc`;
    /// `skip` for a class that was not started.
    pub stage: Option<&'static str>,
    pub seconds: f64,
    /// The first error line OMC printed, or why the class was skipped.
    pub message: Option<String>,
}

#[derive(Debug, Serialize)]
struct Totals {
    pass: usize,
    fail: usize,
    skip: usize,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    library: String,
    omc_version: String,
    date_utc: String,
    filter: Option<String>,
    timeout_seconds: u64,
    jobs: usize,
    classes_listed: usize,
    totals: Totals,
    classes: Vec<ClassResult>,
}

struct Options {
    filter: Option<String>,
    format: String,
    timeout: Duration,
    jobs: usize,
    limit: Option<usize>,
    budget: Option<Duration>,
    output_dir: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<Options, BackendError> {
    let mut options = Options {
        filter: None,
        format: "markdown".to_owned(),
        timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECONDS),
        jobs: std::thread::available_parallelism()
            .map(|count| count.get().min(4))
            .unwrap_or(1),
        limit: None,
        budget: None,
        output_dir: None,
    };
    let mut index = 0;
    while index < args.len() {
        let key = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        let whole = |what: &str| {
            value
                .parse::<u64>()
                .ok()
                .filter(|number| *number > 0)
                .ok_or_else(|| {
                    BackendError::InvalidInput(format!("{key} must be a positive whole {what}"))
                })
        };
        match key {
            "--filter" => options.filter = Some(value.clone()),
            "--format" => {
                if value != "json" && value != "markdown" {
                    return Err(BackendError::InvalidInput(
                        "--format must be json or markdown".into(),
                    ));
                }
                options.format = value.clone();
            }
            "--timeout" => options.timeout = Duration::from_secs(whole("number of seconds")?),
            "--jobs" => options.jobs = whole("number")? as usize,
            "--limit" => options.limit = Some(whole("number")? as usize),
            "--budget-minutes" => {
                options.budget = Some(Duration::from_secs(whole("number of minutes")? * 60))
            }
            "--output-dir" => options.output_dir = Some(PathBuf::from(value)),
            other => {
                return Err(BackendError::InvalidInput(format!(
                    "unknown option {other} for compat msl-examples"
                )))
            }
        }
        index += 2;
    }
    Ok(options)
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    let options = parse_args(args)?;
    let filter = options
        .filter
        .as_deref()
        .map(Regex::new)
        .transpose()
        .map_err(|error| BackendError::InvalidInput(format!("invalid --filter: {error}")))?;
    let omc = Omc::discover()?;
    let omc_version = omc.version()?;
    let listed = list_examples(&omc)?;
    let classes_listed = listed.len();
    let mut classes: Vec<String> = listed
        .into_iter()
        .filter(|class| filter.as_ref().is_none_or(|filter| filter.is_match(class)))
        .collect();
    if let Some(limit) = options.limit {
        classes.truncate(limit);
    }
    if classes.is_empty() {
        return Err(BackendError::InvalidInput(format!(
            "no MSL example matches the filter ({classes_listed} listed)"
        )));
    }
    let results = run_classes(
        &omc,
        &classes,
        options.timeout,
        options.jobs,
        options.budget,
        &class_script,
    );
    let report = Report {
        schema_version: 1,
        library: format!("{LIBRARY} {LIBRARY_VERSION}"),
        omc_version,
        date_utc: utc_date(SystemTime::now()),
        filter: options.filter.clone(),
        timeout_seconds: options.timeout.as_secs(),
        jobs: options.jobs,
        classes_listed,
        totals: totals(&results),
        classes: results,
    };
    let json = serde_json::to_string_pretty(&report)
        .map_err(|error| BackendError::InvalidInput(error.to_string()))?
        + "\n";
    let markdown = markdown(&report);
    if let Some(dir) = &options.output_dir {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("msl-examples.json"), &json)?;
        fs::write(dir.join("msl-examples.md"), &markdown)?;
    }
    Ok(if options.format == "json" {
        json
    } else {
        markdown
    })
}

fn load_script() -> String {
    format!(
        "clearMessages();\nif not loadModel({LIBRARY}, {{\"{LIBRARY_VERSION}\"}}) then\n  print(\"OMOLA_LOAD_FAILED\\n\" + getErrorString());\nelse\n"
    )
}

/// Ask OMC for every non-partial class with an `experiment` annotation in the library.
fn list_examples(omc: &Omc) -> Result<Vec<String>, BackendError> {
    let script = format!(
        "{}  omolaNames := getClassNames({LIBRARY}, recursive=true, sort=true);\n  for omolaName in omolaNames loop\n    if isExperiment(omolaName) and not isPartial(omolaName) then\n      print(\"OMOLA_EXAMPLE:\" + typeNameString(omolaName) + \"\\n\");\n    end if;\n  end for;\n  print(\"OMOLA_LIST_DONE\\n\");\nend if;\n",
        load_script()
    );
    let result = omc.run_query_script(&script)?;
    if !result.output.lines().any(|line| line == "OMOLA_LIST_DONE") {
        return Err(BackendError::InvalidCompilerResponse {
            version: result.omc_version,
            output: result.output,
        });
    }
    Ok(examples_from_listing(&result.output))
}

/// The `OMOLA_EXAMPLE:` lines of the listing that are inside an `Examples` package.
fn examples_from_listing(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.trim().strip_prefix("OMOLA_EXAMPLE:"))
        .filter(|class| class.split('.').any(|part| part == "Examples"))
        .map(str::to_owned)
        .collect()
}

fn class_script(class: &str) -> String {
    // Only top-level statements and one-line `if`s, the forms the rest of Omola already
    // runs through OMC: a `checkModel` or `simulate` assignment inside a multi-line `if`
    // block made OMC reject the whole script ("Error processing file"), and the record a
    // `simulate` assignment returns has no readable fields. A bare `simulate` prints its
    // `SimulationResult` record, whose `resultFile` is empty when the run failed.
    format!(
        "clearMessages();\nomolaLoaded := loadModel({LIBRARY}, {{\"{LIBRARY_VERSION}\"}});\nif not omolaLoaded then print(\"OMOLA_LOAD_FAILED\\n\" + getErrorString()); end if;\nomolaCheck := checkModel({class});\nif omolaCheck == \"\" then print(\"OMOLA_CHECK_FAILED\\n\" + getErrorString()); else print(\"OMOLA_CHECK_OK\\n\"); end if;\nprint(\"OMOLA_SIMULATE\\n\");\nsimulate({class});\nprint(getErrorString());\n"
    )
}

/// Read the outcome of one class from the markers its script printed.
fn classify(output: &str) -> (&'static str, Option<&'static str>, Option<String>) {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    let marker = |name: &str| lines.iter().position(|line| *line == name);
    for (name, stage) in [
        ("OMOLA_LOAD_FAILED", "load"),
        ("OMOLA_CHECK_FAILED", "check"),
    ] {
        if let Some(at) = marker(name) {
            return ("fail", Some(stage), Some(first_error(&lines[at + 1..])));
        }
    }
    if marker("OMOLA_CHECK_OK").is_some() && marker("OMOLA_CHECK_ONLY").is_some() {
        return ("pass", None, None);
    }
    let simulated = marker("OMOLA_SIMULATE").map(|at| {
        let file = lines[at + 1..].iter().find_map(|line| {
            line.split_once("resultFile =")
                .map(|(_, value)| value.trim().trim_end_matches(',').trim_matches('"'))
        });
        (at, file)
    });
    match simulated {
        Some((_, Some(file))) if !file.is_empty() && marker("OMOLA_CHECK_OK").is_some() => {
            ("pass", None, None)
        }
        Some((at, _)) => {
            // Leave out the record's own lines so a run that failed without an error line
            // reports its `messages` text, not "record SimulationResult".
            let detail: Vec<&str> = lines[at + 1..]
                .iter()
                .filter(|line| {
                    !line.starts_with("record SimulationResult")
                        && !line.starts_with("end SimulationResult")
                        && !line.starts_with("resultFile =")
                        && !line.starts_with("simulationOptions =")
                        && !line.starts_with("timeFrontend =")
                })
                .map(|line| line.strip_prefix("messages = \"").unwrap_or(line))
                .collect();
            ("fail", Some("simulate"), Some(first_error(&detail)))
        }
        None => (
            "fail",
            Some("omc"),
            Some(format!(
                "OMC printed no result marker: {}",
                first_error(&lines)
            )),
        ),
    }
}

/// The first line that names an error, else the first non-empty line, shortened.
pub(crate) fn first_error(lines: &[&str]) -> String {
    let line = lines
        .iter()
        .find(|line| line.contains("Error") || line.contains("error"))
        .or_else(|| lines.iter().find(|line| !line.is_empty()))
        .copied()
        .unwrap_or("no message");
    let line = line.trim_matches('"');
    if line.chars().count() > MESSAGE_LIMIT {
        format!(
            "{}...",
            line.chars().take(MESSAGE_LIMIT).collect::<String>()
        )
    } else {
        line.to_owned()
    }
}

/// Run one class in its own OMC process, killed after `timeout`.
fn run_class(omc: &Omc, class: &str, script: &str, timeout: Duration) -> ClassResult {
    let started = Instant::now();
    let flag = Arc::new(AtomicBool::new(false));
    let (done, wait) = mpsc::channel::<()>();
    let timer_flag = flag.clone();
    let timer = std::thread::spawn(move || {
        if wait.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
            timer_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let result = omc.clone().with_cancel_flag(flag).run_query_script(script);
    drop(done);
    let _ = timer.join();
    let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let (outcome, stage, message) = match result {
        Ok(result) => classify(&result.output),
        Err(BackendError::Cancelled) => (
            "fail",
            Some("timeout"),
            Some(format!("stopped after {} seconds", timeout.as_secs())),
        ),
        Err(error) => (
            "fail",
            Some("omc"),
            Some(first_error(&error.to_string().lines().collect::<Vec<_>>())),
        ),
    };
    ClassResult {
        class: class.to_owned(),
        outcome,
        stage,
        seconds,
        message,
    }
}

/// Run every class on `jobs` worker threads, each with the OMC script that `script`
/// writes for it. [`classify`] reads the markers the script prints: `OMOLA_CHECK_OK` and a
/// `simulate` record with a result file (or `OMOLA_CHECK_ONLY` for a check-only script) for a
/// pass, else a failure marker. Classes not started before `budget` runs out
/// are recorded as skipped. The results keep the order of `classes`.
pub(crate) fn run_classes(
    omc: &Omc,
    classes: &[String],
    timeout: Duration,
    jobs: usize,
    budget: Option<Duration>,
    script: &(dyn Fn(&str) -> String + Sync),
) -> Vec<ClassResult> {
    let started = Instant::now();
    let next = Mutex::new(0usize);
    let results: Mutex<Vec<Option<ClassResult>>> = Mutex::new(vec![None; classes.len()]);
    std::thread::scope(|scope| {
        for _ in 0..jobs.clamp(1, classes.len().max(1)) {
            scope.spawn(|| loop {
                let index = {
                    let mut next = next.lock().unwrap_or_else(|error| error.into_inner());
                    let index = *next;
                    *next += 1;
                    index
                };
                let Some(class) = classes.get(index) else {
                    break;
                };
                let result = if budget.is_some_and(|budget| started.elapsed() >= budget) {
                    ClassResult {
                        class: class.clone(),
                        outcome: "skip",
                        stage: Some("skip"),
                        seconds: 0.0,
                        message: Some("not started: the time budget ran out".into()),
                    }
                } else {
                    run_class(omc, class, &script(class), timeout)
                };
                eprintln!(
                    "[{}/{}] {} {}",
                    index + 1,
                    classes.len(),
                    result.outcome,
                    result.class
                );
                results.lock().unwrap_or_else(|error| error.into_inner())[index] = Some(result);
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|error| error.into_inner())
        .into_iter()
        .flatten()
        .collect()
}

fn totals(results: &[ClassResult]) -> Totals {
    let count = |outcome: &str| results.iter().filter(|r| r.outcome == outcome).count();
    Totals {
        pass: count("pass"),
        fail: count("fail"),
        skip: count("skip"),
    }
}

pub(crate) fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        "0%".into()
    } else {
        format!("{:.1}%", part as f64 * 100.0 / whole as f64)
    }
}

fn markdown(report: &Report) -> String {
    let run = report.classes.len();
    let mut text = format!(
        "# {} examples with OpenModelica\n\n- Date: {} (UTC)\n- OMC: {}\n- Classes: {} run of {} listed (every non-partial class with an `experiment` annotation in an `Examples` package)\n- Filter: {}\n- Timeout: {} seconds per class\n\n| Result | Classes | Share |\n| --- | ---: | ---: |\n| Pass (check and simulate) | {} | {} |\n| Fail | {} | {} |\n| Skip | {} | {} |\n",
        report.library,
        report.date_utc,
        report.omc_version.lines().next().unwrap_or_default(),
        run,
        report.classes_listed,
        report.filter.as_deref().map_or("none".to_owned(), |f| format!("`{f}`")),
        report.timeout_seconds,
        report.totals.pass,
        percent(report.totals.pass, run),
        report.totals.fail,
        percent(report.totals.fail, run),
        report.totals.skip,
        percent(report.totals.skip, run),
    );
    let failures: Vec<&ClassResult> = report
        .classes
        .iter()
        .filter(|r| r.outcome != "pass")
        .collect();
    if !failures.is_empty() {
        text.push_str("\n## Not passing\n\n| Class | Stage | First error |\n| --- | --- | --- |\n");
        for result in failures {
            text.push_str(&format!(
                "| `{}` | {} | {} |\n",
                result.class,
                result.stage.unwrap_or("-"),
                result
                    .message
                    .as_deref()
                    .unwrap_or("")
                    .replace('|', "\\|")
                    .replace('`', "'")
            ));
        }
    }
    text
}

/// `YYYY-MM-DD` of `time` in UTC.
pub(crate) fn utc_date(time: SystemTime) -> String {
    let days = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listing_keeps_examples_only() {
        let output = "true\nOMOLA_EXAMPLE:Modelica.Blocks.Examples.PID_Controller\nOMOLA_EXAMPLE:Modelica.Blocks.Continuous.PID\nOMOLA_EXAMPLE:Modelica.Fluid.Examples.Tanks.EmptyTanks\nOMOLA_EXAMPLE:Modelica.ExamplesX.A\nOMOLA_LIST_DONE\n";
        assert_eq!(
            examples_from_listing(output),
            [
                "Modelica.Blocks.Examples.PID_Controller",
                "Modelica.Fluid.Examples.Tanks.EmptyTanks"
            ]
        );
    }

    #[test]
    fn outcomes_come_from_the_markers() {
        assert_eq!(
            classify("true\nOMOLA_CHECK_OK\nOMOLA_SIMULATE\nrecord SimulationResult\n    resultFile = \"/tmp/M_res.mat\",\n    messages = \"\"\nend SimulationResult;\n"),
            ("pass", None, None)
        );
        let (outcome, stage, message) = classify(
            "true\nOMOLA_CHECK_FAILED\n\"[a.mo:3:1-3:9:writable] Error: Variable x not found in scope M.\n\"\n",
        );
        assert_eq!((outcome, stage), ("fail", Some("check")));
        assert_eq!(
            message.unwrap(),
            "[a.mo:3:1-3:9:writable] Error: Variable x not found in scope M."
        );
        let (_, stage, message) = classify(
            "OMOLA_CHECK_OK\nOMOLA_SIMULATE\nrecord SimulationResult\n    resultFile = \"\",\n    messages = \"Simulation execution failed for model: M\nLOG_ASSERT | error | Division by zero\n\"\nend SimulationResult;\n",
        );
        assert_eq!(stage, Some("simulate"));
        assert_eq!(message.unwrap(), "LOG_ASSERT | error | Division by zero");
        let (_, stage, message) = classify(
            "OMOLA_CHECK_OK\nOMOLA_SIMULATE\nrecord SimulationResult\n    resultFile = \"\",\n    simulationOptions = \"startTime = 0.0\",\n    messages = \"Simulation execution failed for model: M\n\"\nend SimulationResult;\n",
        );
        assert_eq!(stage, Some("simulate"));
        assert_eq!(message.unwrap(), "Simulation execution failed for model: M");
        assert_eq!(classify("garbage\n").1, Some("omc"));
    }

    #[test]
    fn utc_dates_are_civil() {
        assert_eq!(utc_date(SystemTime::UNIX_EPOCH), "1970-01-01");
        let day = Duration::from_secs(86_400);
        assert_eq!(
            utc_date(SystemTime::UNIX_EPOCH + day * 20_437),
            "2025-12-15"
        );
        assert_eq!(
            utc_date(SystemTime::UNIX_EPOCH + day * 11_016),
            "2000-02-29"
        );
    }

    #[test]
    fn markdown_lists_failures_with_escaped_messages() {
        let report = Report {
            schema_version: 1,
            library: "Modelica 4.1.0".into(),
            omc_version: "OpenModelica 1.27.1".into(),
            date_utc: "2026-12-15".into(),
            filter: None,
            timeout_seconds: 120,
            jobs: 2,
            classes_listed: 3,
            totals: Totals {
                pass: 1,
                fail: 1,
                skip: 0,
            },
            classes: vec![
                ClassResult {
                    class: "A.Examples.Good".into(),
                    outcome: "pass",
                    stage: None,
                    seconds: 1.0,
                    message: None,
                },
                ClassResult {
                    class: "A.Examples.Bad".into(),
                    outcome: "fail",
                    stage: Some("check"),
                    seconds: 1.0,
                    message: Some("a | b".into()),
                },
            ],
        };
        let text = markdown(&report);
        assert!(
            text.contains("| Pass (check and simulate) | 1 | 50.0% |"),
            "{text}"
        );
        assert!(
            text.contains("| `A.Examples.Bad` | check | a \\| b |"),
            "{text}"
        );
        assert!(!text.contains("A.Examples.Good`"), "{text}");
    }

    /// A fake OMC that passes `Good`, fails `Broken` at check and hangs on `Slow`: one
    /// failure or timeout does not stop the other classes, and the hang is cut off.
    #[cfg(unix)]
    #[test]
    fn a_failing_or_hanging_class_does_not_stop_the_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("omola-msl-fake-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-omc");
        fs::write(
            &fake,
            "#!/bin/sh
if [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi
if grep -q 'checkModel(A.Examples.Slow)' \"$1\"; then sleep 30; fi
if grep -q 'checkModel(A.Examples.Broken)' \"$1\"; then
  echo OMOLA_CHECK_FAILED
  echo '[Broken.mo:1:1-1:2:writable] Error: Broken'
  exit 0
fi
echo OMOLA_CHECK_OK
echo OMOLA_SIMULATE
echo 'record SimulationResult'
echo '    resultFile = \"/tmp/Good_res.mat\",'
echo 'end SimulationResult;'
",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let omc = Omc::with_executable(fake);
        let classes: Vec<String> = ["A.Examples.Slow", "A.Examples.Broken", "A.Examples.Good"]
            .map(String::from)
            .to_vec();
        let started = Instant::now();
        let results = run_classes(
            &omc,
            &classes,
            Duration::from_secs(1),
            1,
            None,
            &class_script,
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        let outcomes: Vec<(&str, &str, Option<&str>)> = results
            .iter()
            .map(|r| (r.class.as_str(), r.outcome, r.stage))
            .collect();
        assert_eq!(
            outcomes,
            [
                ("A.Examples.Slow", "fail", Some("timeout")),
                ("A.Examples.Broken", "fail", Some("check")),
                ("A.Examples.Good", "pass", None),
            ]
        );
        assert_eq!(
            results[1].message.as_deref(),
            Some("[Broken.mo:1:1-1:2:writable] Error: Broken")
        );

        let skipped = run_classes(
            &omc,
            &classes[2..],
            Duration::from_secs(1),
            2,
            Some(Duration::ZERO),
            &class_script,
        );
        assert_eq!(skipped[0].outcome, "skip");
        let _ = fs::remove_dir_all(&dir);
    }
}
