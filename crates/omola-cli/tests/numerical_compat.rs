mod support;
use serde_json::Value;
use std::{fs, path::Path, process::Command};
use support::TestDir;

fn report(manifest: &Path, success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_omola"))
        .args(["compat", "run", "--manifest"])
        .arg(manifest)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[ignore = "requires real OpenModelica 1.27.x"]
fn stiff_and_dae_match_independent_analytic_samples() {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/numerical/manifest.toml");
    let r = report(&manifest, true);
    assert_eq!(r["totals"], serde_json::json!({"pass":2,"fail":0,"skip":0}));
    for (id, times) in [("stiff-tracking", 9), ("nonlinear-constraint", 6)] {
        let fixture = r["fixtures"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap();
        let n = &fixture["numeric_comparison"];
        assert_eq!(n["time_samples_checked"], times);
        assert_eq!(n["values_compared"], 2 * times);
        println!("{id}: {n}");
    }
}

#[test]
#[ignore = "requires real OpenModelica 1.27.x"]
fn a_rounded_reference_cannot_pass_as_an_exact_observation() {
    let dir = TestDir::new("golden");
    fs::write(dir.join("Precision.mo"), "model Precision\n Real x(start=1.234567890123,fixed=true);\nequation der(x)=0;\nend Precision;\n").unwrap();
    let manifest = dir.join("manifest.toml");
    fs::write(
        &manifest,
        r#"schema_version=2
name="comparison precision"
modelica_spec_version="3.6"
[[fixtures]]
id="constant"
model="Precision.mo"
class="Precision"
operation="simulate"
expected="pass"
feature_tags=["numerical.precision"]
provenance="original analytic constant"
license="MIT"
libraries=[]
stop_time=1.0
[fixtures.comparison]
golden_csv="reference.csv"
variables=["x"]
units={ x="1" }
time_alignment="interpolate"
absolute_tolerance=1e-12
relative_tolerance=0.0
"#,
    )
    .unwrap();
    let csv = dir.join("reference.csv");
    fs::write(&csv, "time,x\n0,1.234567890123\n1,1.234567890123\n").unwrap();
    assert_eq!(report(&manifest, true)["totals"]["pass"], 1);
    fs::write(&csv, "time,x\n0,1.23457\n0.5,1.234567890123\n1,1.23457\n").unwrap();
    let r = report(&manifest, false);
    assert_eq!(r["totals"]["fail"], 1);
    let msg = r["fixtures"][0]["message"].as_str().unwrap();
    assert!(
        msg.contains("2 failing sampled interval(s)") && msg.contains("x [0, 0]; x [1, 1]"),
        "{msg}"
    );
}

#[test]
#[ignore = "requires real OpenModelica 1.27.x"]
fn initialization_failure_reports_the_guard_without_publishing_a_partial_run() {
    let model =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/numerical/InitGuard.mo");
    let dir = TestDir::new("init");
    let run = |prefix: &str, value: &str| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .args(["simulate", "--model"])
            .arg(&model)
            .args([
                "--class",
                "InitGuard",
                "--output",
                prefix,
                "--parameters",
                value,
                "--result-format",
                "csv",
                "--number-of-intervals",
                "4",
            ])
            .output()
            .unwrap()
    };
    // The valid model crosses zero later: the assertion is *only* an initial guard.
    let ok = run("prior", "level=1");
    assert!(ok.status.success(), "{ok:?}");
    let prior = dir.join("prior_res.csv");
    let metadata = dir.join("prior_res.json");
    let trajectory = omola_core::mat::read_csv_trajectory_file(&prior).unwrap();
    assert_eq!(trajectory.time.first(), Some(&0.0));
    assert_eq!(trajectory.time.last(), Some(&1.0));
    let y = trajectory.series("inventory").unwrap();
    for (t, v) in trajectory.time.iter().zip(y) {
        assert!((v - (1.0 - 2.0 * t)).abs() < 1e-8);
    }
    let prior_bytes = fs::read(&prior).unwrap();
    let prior_metadata = fs::read(&metadata).unwrap();
    let bad = run("retry", "level=-1");
    assert!(!bad.status.success(), "{bad:?}");
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("OMOLA_D12_INIT_NONPOSITIVE"), "{stderr}");
    assert!(!String::from_utf8_lossy(&bad.stdout).contains("Run metadata:"));
    assert!(!dir.join("retry_res.csv").exists());
    assert!(!dir.join("retry_res.json").exists());
    assert_eq!(fs::read(&prior).unwrap(), prior_bytes);
    assert_eq!(fs::read(&metadata).unwrap(), prior_metadata);
    let retry = run("retry", "level=3");
    assert!(retry.status.success(), "{retry:?}");
    assert!(dir.join("retry_res.json").is_file());
    let restored = omola_core::mat::read_csv_trajectory_file(&dir.join("retry_res.csv")).unwrap();
    assert_eq!(restored.time, trajectory.time);
    for (t, v) in restored
        .time
        .iter()
        .zip(restored.series("inventory").unwrap())
    {
        assert!((v - (3.0 - 2.0 * t)).abs() < 1e-8);
    }
}

/// Runs in the existing real OpenModelica numerical_compat CI target.
#[test]
#[ignore = "requires real OpenModelica 1.27.x"]
fn linearization_operating_point_matches_analytic_decay_at_requested_time() {
    let dir = TestDir::new("linear-point-analytic");
    let model =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/fixtures/FirstOrder.mo");
    for (name, time) in [("initial", 0.0_f64), ("later", 0.5_f64)] {
        let output = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .args(["linearize", "--model"])
            .arg(&model)
            .args(["--class", "FirstOrder", "--time"])
            .arg(time.to_string())
            .args(["--output", name])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let value = stdout
            .lines()
            .find_map(|line| line.strip_prefix("x0 (n=1) = ["))
            .and_then(|line| line.strip_suffix(']'))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_else(|| panic!("{stdout}"));
        assert!(
            (value - (-time).exp()).abs() < 2e-5,
            "{time}: {value}; {stdout}"
        );
        assert!(stdout.contains("u0 (m=0) = []"), "{stdout}");
        assert!(stdout.contains("States (n=1): x"), "{stdout}");
        let generated = fs::read_to_string(dir.join(name).join("linearized_model.mo")).unwrap();
        // Independently inspect the compiler's emitted literal instead of
        // using Omola's operating-vector parser as its own oracle.
        let emitted = generated
            .lines()
            .find_map(|line| line.trim().strip_prefix("parameter Real x0[n] = {"))
            .and_then(|line| line.strip_suffix("};"))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or_else(|| panic!("{generated}"));
        assert_eq!(value.to_bits(), emitted.to_bits());
    }
}

/// A known analytic trajectory, checked at all stored samples and every
/// requested output point. No interpolation or simulator-produced reference.
fn inherited_trace_matches(times: &[f64], states: &[f64], rate: f64) -> bool {
    const TOLERANCE: f64 = 1e-8;
    times.len() == states.len()
        && times.first() == Some(&0.0)
        && times.last() == Some(&1.0)
        && times.windows(2).all(|pair| pair[0] <= pair[1])
        && (0..=4).all(|i| times.contains(&(f64::from(i) / 4.0)))
        && times.iter().zip(states).all(|(&t, &x)| {
            t.is_finite() && x.is_finite() && (x - (2.0 + rate * t)).abs() <= TOLERANCE
        })
}

#[test]
fn inherited_trace_oracle_rejects_incomplete_and_wrong_samples() {
    let times = [0.0, 0.25, 0.5, 0.75, 1.0];
    let default = [2.0, 2.25, 2.5, 2.75, 3.0];
    let redeclared = [2.0, 2.75, 3.5, 4.25, 5.0];
    assert!(inherited_trace_matches(&times, &default, 1.0));
    assert!(inherited_trace_matches(&times, &redeclared, 3.0));
    assert!(!inherited_trace_matches(&times, &default, 3.0));
    assert!(!inherited_trace_matches(&[0.0, 1.0], &[2.0, 5.0], 3.0));
    assert!(!inherited_trace_matches(&times, &redeclared[..4], 3.0));
    let mut wrong = redeclared;
    wrong[0] = 0.0;
    assert!(!inherited_trace_matches(&times, &wrong, 3.0));
    wrong = redeclared;
    wrong[2] = f64::NAN;
    assert!(!inherited_trace_matches(&times, &wrong, 3.0));
    assert!(!inherited_trace_matches(
        &[0.0, 0.5, 0.25, 0.75, 1.0],
        &redeclared,
        3.0
    ));
}

#[test]
#[ignore = "requires real OpenModelica 1.27.1"]
fn inheritance_redeclare_and_initial_equations_match_independent_analytic_trace() {
    let model =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/language/LanguageStudy.mo");
    let dir = TestDir::new("language-study");
    let run = |operation: &str, class: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .args([operation, "--model"])
            .arg(&model)
            .args(["--class", class])
            .args(extra)
            .output()
            .unwrap()
    };
    let mut prior_files = Vec::new();
    for (class, prefix, rate) in [
        ("LanguageStudy.DefaultCase", "default", 1.0),
        ("LanguageStudy.RedeclaredCase", "redeclared", 3.0),
    ] {
        let checked = run("check", class, &[]);
        assert!(checked.status.success(), "{class}: {checked:?}");
        let result = run(
            "simulate",
            class,
            &[
                "--output",
                prefix,
                "--stop-time",
                "1",
                "--method",
                "dassl",
                "--number-of-intervals",
                "4",
                "--tolerance",
                "1e-10",
                "--result-format",
                "csv",
            ],
        );
        assert!(result.status.success(), "{class}: {result:?}");
        let csv = dir.join(format!("{prefix}_res.csv"));
        let metadata = dir.join(format!("{prefix}_res.json"));
        let trace = omola_core::mat::read_csv_trajectory_file(&csv).unwrap();
        let states = trace.series("holder.law.inheritedState").unwrap();
        assert!(
            inherited_trace_matches(&trace.time, states, rate),
            "{class}: times={:?}, states={states:?}",
            trace.time
        );
        println!(
            "{class}: {} real stored samples match x(t)=2+{rate}t",
            trace.time.len()
        );
        for path in [csv, metadata] {
            let bytes = fs::read(&path).unwrap();
            prior_files.push((path, bytes));
        }
    }
    // Both valid classes loaded from this exact source and simulated first.
    // Rejection must carry a compiler semantic diagnostic; a launch failure,
    // missing file or merely unsuccessful command is not a passing negative.
    for (class, names) in [
        (
            "LanguageStudy.InvalidRedeclaration",
            ["IncompatibleLaw", "inheritedState"],
        ),
        (
            "LanguageStudy.InvalidInitialEquation",
            ["invalidInitialState", "Boolean"],
        ),
    ] {
        let bad = run("check", class, &[]);
        assert!(!bad.status.success(), "{class}: {bad:?}");
        let stderr = String::from_utf8_lossy(&bad.stderr);
        assert!(
            stderr.lines().any(|line| line.contains("Error:") && names.iter().any(|name| line.contains(name))),
            "{class}: missing expected semantic diagnostic: {stderr}"
        );
        println!("{class}: semantic diagnostic observed");
    }
    for (path, bytes) in prior_files {
        assert_eq!(fs::read(&path).unwrap(), bytes, "{path:?}");
    }
}
