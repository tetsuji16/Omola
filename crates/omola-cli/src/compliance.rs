//! `omola compat modelica-compliance`: run a category of the Modelica Association's
//! Modelica-Compliance suite with OMC.
//!
//! Every test class carries `__ModelicaAssociation(TestCase(shouldPass = ...))`. A test
//! with `shouldPass = true` is met when `checkModel` succeeds, one with `shouldPass =
//! false` when `checkModel` rejects it. The suite is not part of this repository (it is
//! under the Modelica License 2); CI checks it out at a pinned commit.

use crate::msl::{percent, run_classes, utc_date, ClassResult};
use omola_core::{BackendError, Omc};
use regex::Regex;
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// The suite commit that the corpus manifest pins.
pub(crate) const PINNED_COMMIT: &str = "9734eb101c1adf3bc59ee2ec999e53fffbc13f4b";
/// Environment variable naming the `ModelicaCompliance` package directory.
pub(crate) const LIBRARY_ENV: &str = "OMOLA_MODELICA_COMPLIANCE";
const DEFAULT_TIMEOUT_SECONDS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestCase {
    pub class: String,
    pub should_pass: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TestResult {
    pub class: String,
    pub should_pass: bool,
    /// `pass` when OMC did what the test expects, `fail` otherwise.
    pub outcome: &'static str,
    /// What OMC did: `accepted`, `rejected`, or the stage that broke (`load`, `timeout`, `omc`).
    pub actual: &'static str,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CategoryReport {
    pub category: String,
    pub tests: usize,
    pub pass: usize,
    pub fail: usize,
    pub results: Vec<TestResult>,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u32,
    suite: String,
    omc_version: String,
    date_utc: String,
    categories: Vec<CategoryReport>,
}

/// The test classes of `category` (for example `Connections.Declarations`) under the
/// `ModelicaCompliance` package directory `library`, sorted by class name.
pub(crate) fn discover(library: &Path, category: &str) -> Result<Vec<TestCase>, BackendError> {
    if category.is_empty()
        || !category.split('.').all(|part| {
            !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    {
        return Err(BackendError::InvalidInput(format!(
            "category `{category}` must be a dotted package name such as Connections.Declarations"
        )));
    }
    let directory = category
        .split('.')
        .fold(library.to_path_buf(), |path, part| path.join(part));
    let should_pass =
        Regex::new(r"TestCase\s*\(\s*shouldPass\s*=\s*(true|false)").expect("valid pattern");
    let mut files = Vec::new();
    collect_mo_files(&directory, &mut files).map_err(|error| {
        BackendError::InvalidInput(format!(
            "could not read the Modelica-Compliance category {}: {error}",
            directory.display()
        ))
    })?;
    let mut cases = Vec::new();
    for file in files {
        if file.file_name().is_some_and(|name| name == "package.mo") {
            continue;
        }
        let text = fs::read_to_string(&file)?;
        let Some(expected) = should_pass.captures(&text) else {
            continue;
        };
        let within = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("within "))
            .map(|rest| rest.trim_end_matches(';').trim().to_owned())
            .unwrap_or_default();
        let name = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let class = if within.is_empty() {
            name.to_owned()
        } else {
            format!("{within}.{name}")
        };
        cases.push(TestCase {
            class,
            should_pass: &expected[1] == "true",
        });
    }
    cases.sort_by(|a, b| a.class.cmp(&b.class));
    if cases.is_empty() {
        return Err(BackendError::InvalidInput(format!(
            "no Modelica-Compliance test case in {}",
            directory.display()
        )));
    }
    Ok(cases)
}

fn collect_mo_files(directory: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_mo_files(&path, files)?;
        } else if path.extension().is_some_and(|ext| ext == "mo") {
            files.push(path);
        }
    }
    Ok(())
}

fn check_script(package: &Path, class: &str) -> String {
    let package = package
        .to_string_lossy()
        .replace('\\', "/")
        .replace('"', "\\\"");
    format!(
        "clearMessages();\nomolaLoaded := loadFile(\"{package}\");\nif not omolaLoaded then print(\"OMOLA_LOAD_FAILED\\n\" + getErrorString()); end if;\nomolaCheck := checkModel({class});\nif omolaCheck == \"\" then print(\"OMOLA_CHECK_FAILED\\n\" + getErrorString()); else print(\"OMOLA_CHECK_OK\\n\"); end if;\nprint(\"OMOLA_CHECK_ONLY\\n\");\n"
    )
}

/// Compare what OMC did with what the test case expects.
fn judge(case: &TestCase, run: &ClassResult) -> TestResult {
    let actual = match (run.outcome, run.stage) {
        ("pass", _) => "accepted",
        (_, Some("check")) => "rejected",
        (_, Some(stage)) => stage,
        _ => "omc",
    };
    let met = match actual {
        "accepted" => case.should_pass,
        "rejected" => !case.should_pass,
        _ => false,
    };
    TestResult {
        class: case.class.clone(),
        should_pass: case.should_pass,
        outcome: if met { "pass" } else { "fail" },
        actual,
        message: if met { None } else { run.message.clone() },
    }
}

/// Run every test of `category` with OMC and compare each with its `shouldPass`.
pub(crate) fn run_category(
    omc: &Omc,
    library: &Path,
    category: &str,
    timeout: Duration,
    jobs: usize,
) -> Result<CategoryReport, BackendError> {
    let cases = discover(library, category)?;
    let package = library.join("package.mo");
    if !package.is_file() {
        return Err(BackendError::InvalidInput(format!(
            "{} is not the ModelicaCompliance package (no package.mo)",
            library.display()
        )));
    }
    // OMC's read-only query runs from its own private scratch directory.
    // Resolve the caller's path before passing it across that process boundary.
    // Unlike canonicalize(), absolute() does not add a Windows verbatim prefix
    // or resolve symlinks away from the supplied package location.
    let package = std::path::absolute(package)?;
    let classes: Vec<String> = cases.iter().map(|case| case.class.clone()).collect();
    let script = |class: &str| check_script(&package, class);
    let runs = run_classes(omc, &classes, timeout, jobs, None, &script);
    let results: Vec<TestResult> = cases
        .iter()
        .zip(&runs)
        .map(|(case, run)| judge(case, run))
        .collect();
    let pass = results.iter().filter(|r| r.outcome == "pass").count();
    Ok(CategoryReport {
        category: category.to_owned(),
        tests: results.len(),
        pass,
        fail: results.len() - pass,
        results,
    })
}

/// The `ModelicaCompliance` directory from `--library`, else from the environment.
pub(crate) fn library_from(option: Option<&str>) -> Option<PathBuf> {
    option
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(LIBRARY_ENV).map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
}

pub fn run(args: &[String]) -> Result<String, BackendError> {
    let mut library = None;
    let mut categories = Vec::new();
    let mut format = "markdown".to_owned();
    let mut output_dir = None;
    let mut timeout = Duration::from_secs(DEFAULT_TIMEOUT_SECONDS);
    let mut jobs = std::thread::available_parallelism()
        .map(|count| count.get().min(4))
        .unwrap_or(1);
    let mut index = 0;
    while index < args.len() {
        let key = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| BackendError::InvalidInput(format!("missing value for {key}")))?;
        let positive = || {
            value
                .parse::<u64>()
                .ok()
                .filter(|number| *number > 0)
                .ok_or_else(|| {
                    BackendError::InvalidInput(format!("{key} must be a positive whole number"))
                })
        };
        match key {
            "--library" => library = Some(value.clone()),
            "--category" => categories.push(value.clone()),
            "--format" if value == "json" || value == "markdown" => format = value.clone(),
            "--format" => {
                return Err(BackendError::InvalidInput(
                    "--format must be json or markdown".into(),
                ))
            }
            "--output-dir" => output_dir = Some(PathBuf::from(value)),
            "--timeout" => timeout = Duration::from_secs(positive()?),
            "--jobs" => jobs = positive()? as usize,
            other => {
                return Err(BackendError::InvalidInput(format!(
                    "unknown option {other} for compat modelica-compliance"
                )))
            }
        }
        index += 2;
    }
    let library = library_from(library.as_deref()).ok_or_else(|| {
        BackendError::InvalidInput(format!(
            "give --library DIR (the ModelicaCompliance package directory of a checkout of commit {PINNED_COMMIT}) or set {LIBRARY_ENV}"
        ))
    })?;
    if categories.is_empty() {
        categories.push("Connections.Declarations".to_owned());
    }
    let omc = Omc::discover()?;
    let omc_version = omc.version()?;
    let categories = categories
        .iter()
        .map(|category| run_category(&omc, &library, category, timeout, jobs))
        .collect::<Result<Vec<_>, _>>()?;
    let report = Report {
        schema_version: 1,
        suite: format!("Modelica-Compliance (expected commit {PINNED_COMMIT})"),
        omc_version,
        date_utc: utc_date(std::time::SystemTime::now()),
        categories,
    };
    let json = serde_json::to_string_pretty(&report)
        .map_err(|error| BackendError::InvalidInput(error.to_string()))?
        + "\n";
    let markdown = markdown(&report);
    if let Some(dir) = &output_dir {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("modelica-compliance.json"), &json)?;
        fs::write(dir.join("modelica-compliance.md"), &markdown)?;
    }
    Ok(if format == "json" { json } else { markdown })
}

fn markdown(report: &Report) -> String {
    let mut text = format!(
        "# Modelica-Compliance with OpenModelica\n\n- Date: {} (UTC)\n- OMC: {}\n- Suite: {}\n\n| Category | Tests | As expected | Not as expected |\n| --- | ---: | ---: | ---: |\n",
        report.date_utc,
        report.omc_version.lines().next().unwrap_or_default(),
        report.suite
    );
    for category in &report.categories {
        text.push_str(&format!(
            "| `{}` | {} | {} ({}) | {} |\n",
            category.category,
            category.tests,
            category.pass,
            percent(category.pass, category.tests),
            category.fail
        ));
    }
    for category in &report.categories {
        let failures: Vec<&TestResult> = category
            .results
            .iter()
            .filter(|result| result.outcome == "fail")
            .collect();
        if failures.is_empty() {
            continue;
        }
        text.push_str(&format!(
            "\n## Not as expected in {}\n\n| Test | Expected | OMC | First error |\n| --- | --- | --- | --- |\n",
            category.category
        ));
        for result in failures {
            text.push_str(&format!(
                "| `{}` | {} | {} | {} |\n",
                result.class,
                if result.should_pass {
                    "accepted"
                } else {
                    "rejected"
                },
                result.actual,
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

/// Short summary of a category run for the corpus report.
pub(crate) fn summary(report: &CategoryReport) -> String {
    let mismatches: Vec<String> = report
        .results
        .iter()
        .filter(|result| result.outcome == "fail")
        .map(|result| {
            format!(
                "{} (expected {}, OMC {})",
                result.class.rsplit('.').next().unwrap_or(&result.class),
                if result.should_pass {
                    "accepted"
                } else {
                    "rejected"
                },
                result.actual
            )
        })
        .collect();
    let mut text = format!(
        "{}: {} of {} tests as expected",
        report.category, report.pass, report.tests
    );
    if !mismatches.is_empty() {
        text.push_str(&format!("; not as expected: {}", mismatches.join(", ")));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite(dir: &Path) {
        let category = dir.join("Connections").join("Declarations");
        fs::create_dir_all(&category).unwrap();
        fs::write(
            dir.join("package.mo"),
            "package ModelicaCompliance\nend ModelicaCompliance;\n",
        )
        .unwrap();
        fs::write(
            category.join("package.mo"),
            "within ModelicaCompliance.Connections;\npackage Declarations\nend Declarations;\n",
        )
        .unwrap();
        fs::write(
            category.join("Good.mo"),
            "within ModelicaCompliance.Connections.Declarations;\nmodel Good\n  annotation(__ModelicaAssociation(TestCase(shouldPass = true, section = {\"9.1\"})));\nend Good;\n",
        )
        .unwrap();
        fs::write(
            category.join("Bad.mo"),
            "within ModelicaCompliance.Connections.Declarations;\nmodel Bad\n  annotation(__ModelicaAssociation(TestCase(shouldPass=false, section = {\"9.2\"})));\nend Bad;\n",
        )
        .unwrap();
        fs::write(
            category.join("Helper.mo"),
            "within ModelicaCompliance.Connections.Declarations;\nconnector Helper\nend Helper;\n",
        )
        .unwrap();
    }

    #[test]
    fn test_cases_come_from_should_pass() {
        let dir = std::env::temp_dir().join(format!("omola-compliance-{}", std::process::id()));
        suite(&dir);
        let cases = discover(&dir, "Connections.Declarations").unwrap();
        assert_eq!(
            cases,
            [
                TestCase {
                    class: "ModelicaCompliance.Connections.Declarations.Bad".into(),
                    should_pass: false
                },
                TestCase {
                    class: "ModelicaCompliance.Connections.Declarations.Good".into(),
                    should_pass: true
                },
            ]
        );
        assert!(discover(&dir, "Connections/../x").is_err());
        assert!(discover(&dir, "Missing").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rejected_negative_test_passes_and_a_load_failure_never_does() {
        let run = |outcome, stage| ClassResult {
            class: "C".into(),
            outcome,
            stage,
            seconds: 0.0,
            message: Some("Error: x".into()),
        };
        let positive = TestCase {
            class: "C".into(),
            should_pass: true,
        };
        let negative = TestCase {
            class: "C".into(),
            should_pass: false,
        };
        assert_eq!(judge(&positive, &run("pass", None)).outcome, "pass");
        assert_eq!(judge(&negative, &run("pass", None)).outcome, "fail");
        assert_eq!(
            judge(&negative, &run("fail", Some("check"))).outcome,
            "pass"
        );
        assert_eq!(
            judge(&positive, &run("fail", Some("check"))).outcome,
            "fail"
        );
        let load = judge(&negative, &run("fail", Some("load")));
        assert_eq!((load.outcome, load.actual), ("fail", "load"));
        assert_eq!(
            judge(&negative, &run("fail", Some("timeout"))).outcome,
            "fail"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_category_runs_against_a_fake_omc() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("omola-compliance-run-{}", std::process::id()));
        suite(&dir);
        let fake = dir.join("fake-omc");
        fs::write(
            &fake,
            "#!/bin/sh
if [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi
if grep -q 'checkModel(ModelicaCompliance.Connections.Declarations.Bad)' \"$1\"; then
  echo OMOLA_CHECK_FAILED
  echo 'Error: connect equation is not allowed'
  exit 0
fi
echo OMOLA_CHECK_OK
echo OMOLA_CHECK_ONLY
",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let omc = Omc::with_executable(fake);
        let report = run_category(
            &omc,
            &dir,
            "Connections.Declarations",
            Duration::from_secs(5),
            2,
        )
        .unwrap();
        assert_eq!((report.tests, report.pass, report.fail), (2, 2, 0));
        assert_eq!(report.results[0].actual, "rejected");
        assert_eq!(
            summary(&report),
            "Connections.Declarations: 2 of 2 tests as expected"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
