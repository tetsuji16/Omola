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

// D12 timed-event oracle. All four event times are between the requested
// quarter-second output grid points; both event sides must be present in
// the stored trajectory rather than inferred by interpolation.
const CLOCK_EVENTS: [f64; 4] = [0.125, 0.375, 0.625, 0.875];
const CLOCK_REGULAR: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
const CLOCK_EVENT_ATOL: f64 = 1e-8;
const CLOCK_STATE_ATOL: f64 = 1e-8;
const CLOCK_STATE_RTOL: f64 = 1e-8;

fn clock_reference(t: f64) -> f64 {
    // Integral of one unit of slope plus one extra unit after each tick.
    t + CLOCK_EVENTS
        .iter()
        .map(|&event| (t - event).max(0.0))
        .sum::<f64>()
}

#[derive(Clone, Copy, Debug, Default)]
struct ClockEventEvidence {
    pre: Option<(f64, f64)>,
    post: Option<(f64, f64)>,
}

fn record_clock_side(range: &mut Option<(f64, f64)>, time: f64) {
    *range = Some(match *range {
        Some((first, last)) => (first.min(time), last.max(time)),
        None => (time, time),
    });
}

#[derive(Debug)]
struct ClockEvidence {
    rows: usize,
    events: [ClockEventEvidence; 4],
    max_event_abs_error: f64,
    max_state_abs_error: f64,
    terminal: f64,
    queried_equal_time_events: usize,
}

fn timed_clock_trace(
    times: &[f64],
    ticks: &[f64],
    states: &[f64],
) -> Result<ClockEvidence, String> {
    if times.len() != ticks.len() || times.len() != states.len() {
        return Err(format!(
            "inconsistent time/ticks/x lengths: {}/{}/{}",
            times.len(),
            ticks.len(),
            states.len()
        ));
    }
    if times.first() != Some(&0.0) || times.last() != Some(&1.0) {
        return Err(format!(
            "missing exact initial/terminal time: {:?}..{:?}",
            times.first(),
            times.last()
        ));
    }
    for &t in &CLOCK_REGULAR {
        if !times.contains(&t) {
            return Err(format!("missing requested output time {t}"));
        }
    }
    let mut events = [ClockEventEvidence::default(); 4];
    let mut max_event_abs_error = 0.0_f64;
    let mut max_state_abs_error = 0.0_f64;
    for (row, ((&t, &count), &x)) in times.iter().zip(ticks).zip(states).enumerate() {
        if !t.is_finite() || !count.is_finite() || !x.is_finite() {
            return Err(format!(
                "non-finite sample row {row}: time={t}, ticks={count}, x={x}"
            ));
        }
        if row > 0 && t < times[row - 1] {
            return Err(format!(
                "decreasing time at rows {}..{row}: {}..{t}",
                row - 1,
                times[row - 1]
            ));
        }
        let expected = clock_reference(t);
        let error = (x - expected).abs();
        max_state_abs_error = max_state_abs_error.max(error);
        if error > CLOCK_STATE_ATOL + CLOCK_STATE_RTOL * expected.abs() {
            return Err(format!("x mismatch at sample row {row}, t={t}: observed {x}, reference {expected}, error {error}"));
        }
        if let Some(index) = CLOCK_EVENTS
            .iter()
            .position(|event| (t - event).abs() <= CLOCK_EVENT_ATOL)
        {
            // The public Omola trajectory API defines Before as the first
            // equal-time sample and After as the last. Repeated same-side rows
            // are allowed; a reversal would give incorrect public event sides.
            let event = &mut events[index];
            if count == index as f64 {
                if event.post.is_some() {
                    return Err(format!(
                        "pre side follows post side for event {} at sample row {row}, t={t}",
                        index + 1
                    ));
                }
                record_clock_side(&mut event.pre, t);
            } else if count == (index + 1) as f64 {
                record_clock_side(&mut event.post, t);
            } else {
                return Err(format!("unexpected ticks={count} in event {} at sample row {row}, t={t}; expected {} or {}", index + 1, index, index + 1));
            }
            max_event_abs_error = max_event_abs_error.max((t - CLOCK_EVENTS[index]).abs());
        } else {
            let expected = CLOCK_EVENTS.iter().filter(|&&event| event < t).count() as f64;
            if count != expected {
                return Err(format!("ticks mismatch at sample row {row}, t={t}: observed {count}, reference {expected}"));
            }
        }
    }
    for (index, event) in events.iter().enumerate() {
        let (Some((_, pre_last)), Some((post_first, _))) = (event.pre, event.post) else {
            return Err(format!(
                "missing stored pre/post sides at event {} (t={}): {event:?}",
                index + 1,
                CLOCK_EVENTS[index]
            ));
        };
        if pre_last > post_first {
            return Err(format!(
                "pre side follows post side at distinct times for event {}: {event:?}",
                index + 1
            ));
        }
    }
    // Endpoints were checked as ordinary samples, including exact count 4.
    Ok(ClockEvidence {
        rows: times.len(),
        events,
        max_event_abs_error,
        max_state_abs_error,
        terminal: *states.last().unwrap(),
        queried_equal_time_events: 0,
    })
}

// Literal independent reference rows, not the oracle generating its own observations.
const CLOCK_LITERAL_TRACE: [(f64, f64, f64); 13] = [
    (0.0, 0.0, 0.0),
    (0.125, 0.0, 0.125),
    (0.125, 1.0, 0.125),
    (0.25, 1.0, 0.375),
    (0.375, 1.0, 0.625),
    (0.375, 2.0, 0.625),
    (0.5, 2.0, 1.0),
    (0.625, 2.0, 1.375),
    (0.625, 3.0, 1.375),
    (0.75, 3.0, 1.875),
    (0.875, 3.0, 2.375),
    (0.875, 4.0, 2.375),
    (1.0, 4.0, 3.0),
];

#[test]
fn timed_clock_oracle_rejects_incomplete_and_wrong_event_traces() {
    let rows = CLOCK_LITERAL_TRACE.to_vec();
    let check = |rows: &[(f64, f64, f64)]| {
        let times: Vec<_> = rows.iter().map(|row| row.0).collect();
        let ticks: Vec<_> = rows.iter().map(|row| row.1).collect();
        let states: Vec<_> = rows.iter().map(|row| row.2).collect();
        timed_clock_trace(&times, &ticks, &states)
    };
    let reference = check(&rows).unwrap();
    assert_eq!(reference.rows, 13);
    assert_eq!(reference.max_event_abs_error, 0.0);
    assert_eq!(reference.max_state_abs_error, 0.0);
    assert_eq!(reference.terminal, 3.0);
    let mut repeated = rows.clone();
    repeated.insert(1, rows[1]);
    repeated.insert(3, rows[2]);
    assert!(check(&repeated).is_ok(), "same-side repetition is allowed");
    let mut reversed = rows.clone();
    reversed.swap(1, 2);
    assert!(check(&reversed)
        .unwrap_err()
        .contains("pre side follows post side"));
    let mut extra_transition = rows.clone();
    extra_transition.insert(3, rows[1]);
    extra_transition.insert(4, rows[2]);
    assert!(check(&extra_transition)
        .unwrap_err()
        .contains("pre side follows post side"));
    let mut nearby = rows.clone();
    nearby[1].0 -= CLOCK_EVENT_ATOL / 2.0;
    nearby[2].0 += CLOCK_EVENT_ATOL / 2.0;
    for row in &mut nearby[1..=2] {
        row.2 = clock_reference(row.0);
    }
    let near_evidence = check(&nearby).unwrap();
    assert!(near_evidence.max_event_abs_error > 0.0);
    assert!(near_evidence.max_event_abs_error <= CLOCK_EVENT_ATOL);
    for index in [1, 2, 4, 5, 7, 8, 10, 11] {
        let mut missing = rows.clone();
        missing.remove(index);
        assert!(check(&missing)
            .unwrap_err()
            .contains("missing stored pre/post sides"));
    }
    for index in [0, 3, 6, 9, 12] {
        let mut missing = rows.clone();
        missing.remove(index);
        assert!(check(&missing).is_err());
    }
    let mut shifted = rows.clone();
    for row in &mut shifted[1..=2] {
        row.0 += 1e-6;
        row.2 = clock_reference(row.0);
    }
    assert!(check(&shifted).unwrap_err().contains("ticks mismatch"));
    let mut wrong = rows.clone();
    wrong[2].1 = 2.0;
    assert!(check(&wrong).unwrap_err().contains("unexpected ticks"));
    wrong = rows.clone();
    wrong[6].2 += 1e-4;
    assert!(check(&wrong).unwrap_err().contains("x mismatch"));
    wrong = rows.clone();
    wrong[12].2 = 2.9;
    assert!(check(&wrong).unwrap_err().contains("x mismatch"));
    wrong = rows.clone();
    wrong[7].2 = f64::NAN;
    assert!(check(&wrong).unwrap_err().contains("non-finite"));
    wrong = rows.clone();
    wrong.swap(3, 4);
    assert!(check(&wrong).unwrap_err().contains("decreasing time"));
    wrong = rows.clone();
    wrong[1] = (
        0.125 - CLOCK_EVENT_ATOL / 2.0,
        1.0,
        clock_reference(0.125 - CLOCK_EVENT_ATOL / 2.0),
    );
    wrong[2] = (
        0.125 + CLOCK_EVENT_ATOL / 2.0,
        0.0,
        clock_reference(0.125 + CLOCK_EVENT_ATOL / 2.0),
    );
    assert!(check(&wrong)
        .unwrap_err()
        .contains("pre side follows post side"));
    assert!(timed_clock_trace(&[0.0, 1.0], &[0.0], &[0.0, 3.0])
        .unwrap_err()
        .contains("inconsistent"));
}

fn checked_clock_result(
    trace: &omola_core::mat::TrajectoryResult,
    format: &str,
) -> Result<ClockEvidence, String> {
    let count = |name: &str| trace.variables.iter().filter(|v| v.name == name).count();
    for name in ["ticks", "x"] {
        if count(name) != 1 {
            return Err(format!("missing or ambiguous variable {name}"));
        }
    }
    // CSV's first column is validated as time and kept separately by the
    // reader. MAT retains the decoded abscissa in both the variable list
    // and trace.time. Validate the actual format contracts, not one common
    // assumed representation.
    match format {
        "csv" if count("time") == 0 => {}
        "mat" if count("time") == 1 && trace.series("time") == Some(trace.time.as_slice()) => {}
        _ => return Err(format!("missing or ambiguous {format} abscissa")),
    }
    let mut evidence = timed_clock_trace(
        &trace.time,
        trace.series("ticks").unwrap(),
        trace.series("x").unwrap(),
    )?;
    // Query only exact repeated timestamps that actually contain both sides.
    // If the two sides have distinct times, do not synthesize them with interpolation.
    use omola_core::mat::{EventSide, Interpolation};
    let names = ["ticks".to_owned(), "x".to_owned()];
    for (index, event) in evidence.events.iter().enumerate() {
        let (Some((_, pre_last)), Some((post_first, _))) = (event.pre, event.post) else {
            unreachable!("oracle verified every side")
        };
        if pre_last != post_first {
            continue;
        }
        assert!(trace.time.contains(&pre_last));
        for (side, expected_count) in [
            (EventSide::Before, index as f64),
            (EventSide::After, (index + 1) as f64),
        ] {
            let queried = trace
                .sample_at(&names, &[pre_last], side, Interpolation::Hold)
                .map_err(|err| format!("{format} query {side:?} at exact t={pre_last}: {err}"))?;
            if queried.time != [pre_last] || queried.series("ticks") != Some(&[expected_count]) {
                return Err(format!("{format} public {side:?} at exact event t={pre_last}: expected ticks={expected_count}, observed {:?}", queried.series("ticks")));
            }
            let Some(&x) = queried.series("x").and_then(|x| x.first()) else {
                return Err(format!(
                    "{format} missing queried x at exact event t={pre_last}"
                ));
            };
            let expected = clock_reference(pre_last);
            if !x.is_finite()
                || (x - expected).abs() > CLOCK_STATE_ATOL + CLOCK_STATE_RTOL * expected.abs()
            {
                return Err(format!("{format} public {side:?} x at exact event t={pre_last}: expected {expected}, observed {x}"));
            }
        }
        evidence.queried_equal_time_events += 1;
    }
    Ok(evidence)
}

#[test]
fn timed_clock_synthetic_reader_controls_preserve_event_sides() {
    use omola_core::mat::{ResultVariable, TrajectoryResult};
    let mut csv = String::from("time,ticks,x\n");
    for (t, ticks, x) in CLOCK_LITERAL_TRACE {
        csv.push_str(&format!("{t},{ticks},{x}\n"));
    }
    let csv_trace = omola_core::mat::read_csv_trajectory(&csv).unwrap();
    let csv_evidence = checked_clock_result(&csv_trace, "csv").unwrap();
    assert_eq!(csv_evidence.rows, 13);
    assert_eq!(csv_evidence.queried_equal_time_events, 4);
    let time: Vec<_> = CLOCK_LITERAL_TRACE.iter().map(|row| row.0).collect();
    let source = TrajectoryResult {
        variables: ["time", "ticks", "x"]
            .into_iter()
            .map(|name| ResultVariable {
                name: name.into(),
                description: String::new(),
                is_parameter: false,
            })
            .collect(),
        time: time.clone(),
        values: vec![
            time,
            CLOCK_LITERAL_TRACE.iter().map(|row| row.1).collect(),
            CLOCK_LITERAL_TRACE.iter().map(|row| row.2).collect(),
        ],
    };
    // This is a synthetic Omola-written MAT control, not native OMC evidence.
    let mat_trace =
        omola_core::mat::read_trajectory(&omola_core::mat::write_trajectory(&source).unwrap())
            .unwrap();
    let mat_evidence = checked_clock_result(&mat_trace, "mat").unwrap();
    assert_eq!(mat_evidence.rows, 13);
    assert_eq!(mat_evidence.queried_equal_time_events, 4);
    let duplicate = csv.replace("time,ticks,x", "time,ticks,ticks");
    assert!(omola_core::mat::read_csv_trajectory(&duplicate).is_err());
    let duplicate_time = csv.replace("time,ticks,x", "time,time,x");
    assert!(omola_core::mat::read_csv_trajectory(&duplicate_time).is_err());
    let mut ambiguous = csv_trace.clone();
    ambiguous.variables[1].name = "ticks".into();
    assert!(checked_clock_result(&ambiguous, "csv").is_err());
    ambiguous.variables[1].name = "time".into();
    assert!(checked_clock_result(&ambiguous, "csv").is_err());
    assert!(checked_clock_result(&csv_trace, "mat").is_err());
}

#[test]
#[ignore = "requires the pinned real OpenModelica 1.27.1 compiler"]
fn timed_discrete_clock_events_and_continuous_integral_match_analytic_trace() {
    let model =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/numerical/TimedClock.mo");
    let original = fs::read(&model).unwrap();
    let dir = TestDir::new("timed-clock");
    let mut prior = Vec::new();
    for format in ["csv", "mat"] {
        let prefix = format!("clock-{format}");
        let result = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .args(["simulate", "--model"])
            .arg(&model)
            .args([
                "--class",
                "TimedClock",
                "--output",
                &prefix,
                "--stop-time",
                "1",
                "--method",
                "dassl",
                "--tolerance",
                "1e-10",
                "--number-of-intervals",
                "4",
                "--result-format",
                format,
            ])
            .output()
            .unwrap();
        assert!(result.status.success(), "{format}: {result:?}");
        let path = dir.join(format!("{prefix}_res.{format}"));
        let metadata = path.with_extension("json");
        let trace = match format {
            "csv" => omola_core::mat::read_csv_trajectory_file(&path),
            "mat" => omola_core::mat::read_trajectory_file(&path),
            _ => unreachable!(),
        }
        .unwrap();
        let evidence = checked_clock_result(&trace, format)
            .unwrap_or_else(|why| panic!("{format} timed-event conformance: {why}"));
        assert!(evidence.queried_equal_time_events > 0, "{format}: no exact repeated event timestamp with both sides; public Before/After behavior was not measured");
        if format == "csv" {
            // The shared reader is exercised against a native OMC file through
            // all three public CLI routes, not just the in-process oracle.
            let run_result = |tail: &[&str]| {
                let output = Command::new(env!("CARGO_BIN_EXE_omola"))
                    .current_dir(&dir)
                    .args(["results", tail[0]])
                    .arg(&path)
                    .args(&tail[1..])
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{tail:?}: {output:?}");
                output
            };
            let native_before = fs::read(&path).unwrap();
            let inspect = run_result(&["inspect"]);
            assert!(String::from_utf8(inspect.stdout)
                .unwrap()
                .contains(&format!("Rows: {}\n", trace.time.len())));
            assert!(!dir.join("clock-native.svg").exists());
            assert!(!dir.join("clock-native-query.csv").exists());
            run_result(&[
                "plot",
                "--variables",
                "ticks,x",
                "--output",
                "clock-native.svg",
            ]);
            assert_eq!(
                fs::read_to_string(dir.join("clock-native.svg"))
                    .unwrap()
                    .matches("<polyline")
                    .count(),
                2
            );
            run_result(&[
                "query",
                "--variables",
                "ticks,x",
                "--output",
                "clock-native-query.csv",
                "--range",
                "0,1",
            ]);
            let queried =
                omola_core::mat::read_csv_trajectory_file(&dir.join("clock-native-query.csv"))
                    .unwrap();
            for (original, selected) in [
                (trace.time.as_slice(), queried.time.as_slice()),
                (
                    trace.series("ticks").unwrap(),
                    queried.series("ticks").unwrap(),
                ),
                (trace.series("x").unwrap(), queried.series("x").unwrap()),
            ] {
                assert_eq!(
                    original.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    selected.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
                );
            }
            let mut checked = 0;
            for (index, event) in evidence.events.iter().enumerate() {
                let (Some((_, pre_last)), Some((post_first, _))) = (event.pre, event.post) else {
                    unreachable!("oracle verified every side");
                };
                if pre_last != post_first {
                    continue;
                }
                let when = pre_last.to_string();
                for (side, expected_ticks, row) in [
                    (
                        "before",
                        index as f64,
                        trace.time.partition_point(|&t| t < pre_last),
                    ),
                    (
                        "after",
                        (index + 1) as f64,
                        trace.time.partition_point(|&t| t <= pre_last) - 1,
                    ),
                ] {
                    let output = format!("clock-native-{index}-{side}.csv");
                    assert!(!dir.join(&output).exists());
                    run_result(&[
                        "query",
                        "--variables",
                        "ticks,x",
                        "--output",
                        &output,
                        "--at",
                        &when,
                        "--event-side",
                        side,
                        "--interpolation",
                        "hold",
                    ]);
                    let result =
                        omola_core::mat::read_csv_trajectory_file(&dir.join(&output)).unwrap();
                    assert_eq!(result.time, [pre_last]);
                    assert_eq!(result.series("ticks").unwrap(), [expected_ticks]);
                    assert_eq!(
                        result.series("x").unwrap()[0].to_bits(),
                        trace.series("x").unwrap()[row].to_bits()
                    );
                }
                checked += 1;
            }
            assert_eq!(checked, evidence.queried_equal_time_events);
            assert_eq!(fs::read(&path).unwrap(), native_before);
        }
        let metadata_bytes = fs::read(&metadata).unwrap();
        let metadata_json: Value = serde_json::from_slice(&metadata_bytes).unwrap();
        assert_eq!(metadata_json["class"], "TimedClock");
        assert_eq!(
            Path::new(metadata_json["output_result_file"].as_str().unwrap()),
            path
        );
        let version = metadata_json["backend_version"].as_str().unwrap();
        assert!(
            version.starts_with("OpenModelica ")
                && version
                    .split_whitespace()
                    .any(|word| word.trim_start_matches('v') == "1.27.1"),
            "unverified backend version: {version}"
        );
        let settings = metadata_json["solver_settings"].as_str().unwrap();
        let solver = settings
            .split(',')
            .filter_map(|field| field.split_once('='))
            .find_map(|(key, value)| {
                (key.trim() == "method").then(|| value.trim().trim_matches(['\'', '"']))
            });
        assert_eq!(solver, Some("dassl"), "{settings}");
        println!("{format} {version}: {} stored rows, event sides {:?}, {} exact repeated events queried Before/After, max event time error {}, max state absolute error {}, terminal x={} (reference 3), ticks=4", evidence.rows, evidence.events, evidence.queried_equal_time_events, evidence.max_event_abs_error, evidence.max_state_abs_error, evidence.terminal);
        assert_eq!(fs::read(&model).unwrap(), original);
        prior.push((path.clone(), fs::read(path).unwrap()));
        prior.push((metadata, metadata_bytes));
    }
    for (path, bytes) in prior {
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "later format changed {}",
            path.display()
        );
    }
}

fn two_state_linearization_matches_reference(model: &omola_core::linear::LinearModel) -> bool {
    let close = |a: f64, b: f64| a.is_finite() && (a - b).abs() < 2e-5;
    if (model.n, model.m, model.p) != (2, 1, 1) || model.inputs != ["u"] || model.outputs != ["y"] {
        return false;
    }
    let Some(i) = model.states.iter().position(|s| s == "x1") else {
        return false;
    };
    let Some(j) = model.states.iter().position(|s| s == "x2") else {
        return false;
    };
    let (Some(x0), Some(u0)) = (&model.x0, &model.u0) else {
        return false;
    };
    let a = [
        [model.a[i][i], model.a[i][j]],
        [model.a[j][i], model.a[j][j]],
    ];
    let b = [model.b[i][0], model.b[j][0]];
    let c = [model.c[0][i], model.c[0][j]];
    let d = model.d[0][0];
    if ![
        (a[0][0], -2.0),
        (a[0][1], 1.0),
        (a[1][0], -3.0),
        (a[1][1], -4.0),
        (b[0], 2.0),
        (b[1], 1.0),
        (c[0], 3.0),
        (c[1], -2.0),
        (d, 0.5),
        (x0[i], 2.0),
        (x0[j], -1.0),
    ]
    .iter()
    .all(|&(observed, expected)| close(observed, expected))
        || u0.len() != 1
        || !close(u0[0], 0.0)
    {
        return false;
    }
    // Characteristic polynomial of the observed A, with complex conjugate
    // poles -3 +/- sqrt(2)i. Compute from A rather than the reference matrix.
    let tr = a[0][0] + a[1][1];
    let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
    let imag = (det - tr * tr / 4.0).sqrt();
    if !close(tr / 2.0, -3.0) || !close(imag, 2.0_f64.sqrt()) {
        return false;
    }
    // Evaluate C(i*w I - A)^-1 B + D from the observed matrices.
    // Independent literal oracle: H(s) = 0.5 + (4s+35)/(s^2+6s+11).
    for (w, expected_re, expected_im) in [
        (0.0, 3.6818181818181817, 0.0),
        (1.0, 3.25, -1.25),
        (3.0, 1.3719512195121952, -1.847560975609756),
        (10.0, 0.4379394149813384, -0.4912767988889853),
    ] {
        let dr = det - w * w;
        let di = -tr * w;
        let nr =
            c[0] * (-a[1][1] * b[0] + a[0][1] * b[1]) + c[1] * (a[1][0] * b[0] - a[0][0] * b[1]);
        let ni = w * (c[0] * b[0] + c[1] * b[1]);
        let norm = dr * dr + di * di;
        let re = d + (nr * dr + ni * di) / norm;
        let im = (ni * dr - nr * di) / norm;
        if !close(re, expected_re) || !close(im, expected_im) {
            return false;
        }
    }
    true
}

#[test]
fn two_state_linearization_oracle_accepts_permuted_axes_but_rejects_wrong_coefficients() {
    use omola_core::linear::LinearModel;
    // Deliberately use x2, x1 order rather than the source declaration order.
    let model = LinearModel {
        n: 2,
        m: 1,
        p: 1,
        a: vec![vec![-4.0, -3.0], vec![1.0, -2.0]],
        b: vec![vec![1.0], vec![2.0]],
        c: vec![vec![-2.0, 3.0]],
        d: vec![vec![0.5]],
        x0: Some(vec![-1.0, 2.0]),
        u0: Some(vec![0.0]),
        states: vec!["x2".into(), "x1".into()],
        inputs: vec!["u".into()],
        outputs: vec!["y".into()],
    };
    assert!(two_state_linearization_matches_reference(&model));
    let mut wrong = model.clone();
    wrong.states.swap(0, 1);
    assert!(!two_state_linearization_matches_reference(&wrong));
    wrong = model.clone();
    wrong.b[0][0] = -1.0;
    assert!(!two_state_linearization_matches_reference(&wrong));
    wrong = model.clone();
    wrong.d[0][0] = 0.0;
    assert!(!two_state_linearization_matches_reference(&wrong));
    wrong = model.clone();
    wrong.u0 = Some(vec![1.0]);
    assert!(!two_state_linearization_matches_reference(&wrong));
    wrong = model;
    wrong.u0 = None;
    assert!(!two_state_linearization_matches_reference(&wrong));
}

/// Runs in the pinned real OMC numerical compatibility CI target. The
/// frequency-response calculation is a test oracle, not a product API.
#[test]
#[ignore = "requires the pinned real OpenModelica 1.27.1 compiler"]
fn linearized_two_state_system_matches_analytic_poles_and_frequency_response() {
    let dir = TestDir::new("two-state-linearization");
    let model = dir.join("AnalyticLinearSystem.mo");
    let source = r#"model AnalyticLinearSystem
  input Real u(start=0);
  Real x1(start=2, fixed=true);
  Real x2(start=-1, fixed=true);
  output Real y;
equation
  der(x1) = -2*x1 + x2 + 2*u;
  der(x2) = -3*x1 - 4*x2 + u;
  y = 3*x1 - 2*x2 + 0.5*u;
end AnalyticLinearSystem;
"#;
    fs::write(&model, source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir)
        .args(["linearize", "--model"])
        .arg(&model)
        .args([
            "--class",
            "AnalyticLinearSystem",
            "--time",
            "0",
            "--output",
            "linear",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(
        stdout
            .split_whitespace()
            .any(|word| word.trim_start_matches('v') == "1.27.1"),
        "unverified backend: {stdout}"
    );
    let artifact = fs::read_to_string(dir.join("linear/linearized_model.mo")).unwrap();
    let actual = omola_core::linear::parse_linear_model(&artifact).unwrap();
    assert!(
        two_state_linearization_matches_reference(&actual),
        "analytic reference mismatch: {actual:?}; {stdout}"
    );
    for (label, dims, matrix) in [
        ("A", "2x2", &actual.a),
        ("B", "2x1", &actual.b),
        ("C", "1x2", &actual.c),
        ("D", "1x1", &actual.d),
    ] {
        assert!(
            stdout.lines().any(|line| {
                line == format!(
                    "{label} ({dims}) = {}",
                    omola_core::linear::format_matrix(matrix)
                )
            }),
            "CLI did not report {label} from the artifact: {stdout}"
        );
    }
    assert_eq!(fs::read_to_string(model).unwrap(), source);
    println!("OMC 1.27.1: {actual:?}; analytic poles -3 +/- sqrt(2)i and 4 complex frequency samples verified");
}
