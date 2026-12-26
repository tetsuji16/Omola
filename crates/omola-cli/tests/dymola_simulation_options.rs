mod support;
use std::{
    fs,
    process::{Command, Output},
};
use support::TestDir;

use omola_core::mat::{read_csv_trajectory_file, TrajectoryResult};

struct Fixture(TestDir);

impl Fixture {
    fn new() -> Self {
        let path = TestDir::new("dymola-simulation");
        fs::write(
            path.join("D04Timing.mo"),
            r#"model D04Timing
  Real y = 2 * time + 1;
  discrete Real marker(start=0, fixed=true);
equation
  when terminal() then
    marker = 1;
  end when;
  annotation(experiment(StartTime=0.4, StopTime=2.6, Tolerance=0.005));
end D04Timing;
"#,
        )
        .unwrap();
        Self(path)
    }

    fn bridge(&self, prefix: &str, options: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&self.0)
            .args([
                "bridge",
                "call",
                "--function",
                "Dymola.simulateModel",
                "--model",
                "D04Timing.mo",
                "--class",
                "D04Timing",
                "--result-format",
                "csv",
                "--output",
                prefix,
            ])
            .args(options)
            .output()
            .unwrap()
    }

    fn read(&self, prefix: &str) -> TrajectoryResult {
        read_csv_trajectory_file(&self.0.join(format!("{prefix}_res.csv"))).unwrap()
    }
}

fn successful_stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn solver_option(stdout: &str, name: &str) -> f64 {
    let options = stdout
        .split_once("simulationOptions = \"")
        .unwrap_or_else(|| panic!("no OpenModelica simulationOptions record: {stdout}"))
        .1
        .split('"')
        .next()
        .unwrap();
    options
        .split(',')
        .filter_map(|option| option.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .unwrap_or_else(|| panic!("OpenModelica did not report {name}: {options}"))
        .1
        .trim()
        .parse()
        .unwrap()
}

/// Both public CLI routes must reject a nonintegral decimal grid before
/// compiler discovery or result publication. An exact grid reaches discovery.
#[test]
fn near_integral_output_interval_is_rejected_before_compiler_or_result() {
    let fixture = Fixture::new();
    let missing = fixture.0.join("intentionally-missing-omc");
    for route in [
        vec!["simulate"],
        vec!["bridge", "call", "--function", "Dymola.simulateModel"],
    ] {
        let compiler_missing = "OMOLA_OMC points to a missing or non-file path";
        for (start, stop, diagnostic) in [
            ("0", "0.30000000000000004", "partial final interval"),
            ("0", "0.29999999999999993", "partial final interval"),
            ("0", "3e-1", compiler_missing),
            ("-1", "0", compiler_missing),
            ("-0.3", "0", compiler_missing),
            ("-1", "0.1", compiler_missing),
            ("-1", "0.10000000000000002", "partial final interval"),
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_omola"))
                .current_dir(&fixture.0)
                .env("OMOLA_OMC", &missing)
                .args(&route)
                .args([
                    "--model",
                    "D04Timing.mo",
                    "--class",
                    "D04Timing",
                    "--start-time",
                    start,
                    "--stop-time",
                    stop,
                    "--output-interval",
                    "1e-1",
                    "--result-format",
                    "csv",
                    "--output",
                    "untouched",
                ])
                .output()
                .unwrap();
            assert!(!output.status.success(), "{route:?} {stop}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains(diagnostic),
                "{route:?} {start}..{stop}: {stderr}"
            );
            assert!(!fixture.0.join("untouched_res.csv").exists());
            assert!(!fixture.0.join("untouched_res.json").exists());
        }
    }
}

#[test]
#[ignore = "requires a real OpenModelica installation via PATH or OMOLA_OMC"]
fn bridge_defaults_explicit_options_invalid_ranges_and_terminal_rows() {
    let fixture = Fixture::new();

    let stdout = successful_stdout(fixture.bridge("omitted", &[]));
    let omitted = fixture.read("omitted");
    assert_eq!(omitted.time.first(), Some(&0.0));
    assert_eq!(omitted.time.last(), Some(&1.0));
    assert_eq!(solver_option(&stdout, "tolerance"), 0.0001);

    successful_stdout(fixture.bridge("zero", &["--number-of-intervals", "0"]));
    assert_eq!(fixture.read("zero"), omitted, "zero means the default grid");

    let stdout = successful_stdout(fixture.bridge(
        "specified",
        &[
            "--start-time",
            "0.25",
            "--stop-time",
            "0.75",
            "--number-of-intervals",
            "4",
            "--tolerance",
            "0.000003",
        ],
    ));
    assert_eq!(solver_option(&stdout, "tolerance"), 0.000003);
    assert_eq!(solver_option(&stdout, "numberOfIntervals"), 4.0);
    let specified = fixture.read("specified");
    let mut grid = specified.time.clone();
    grid.dedup();
    assert_eq!(grid, [0.25, 0.375, 0.5, 0.625, 0.75]);
    let y = specified.series("y").unwrap();
    for (&time, &value) in specified.time.iter().zip(y) {
        assert!((value - (2.0 * time + 1.0)).abs() < 1e-8);
    }
    let marker = specified.series("marker").unwrap();
    let at_stop: Vec<_> = specified
        .time
        .iter()
        .zip(marker)
        .filter_map(|(&time, &value)| (time == 0.75).then_some(value))
        .collect();
    assert_eq!(
        at_stop.first(),
        Some(&0.0),
        "preserve the pre-event terminal sample: {at_stop:?}"
    );
    assert_eq!(
        at_stop.last(),
        Some(&1.0),
        "preserve the post-event terminal sample: {at_stop:?}"
    );

    let stdout = successful_stdout(fixture.bridge(
        "uniform-interval",
        &[
            "--start-time",
            "0.25",
            "--stop-time",
            "0.75",
            "--output-interval",
            "0.125",
            "--method",
            "Euler",
        ],
    ));
    assert_eq!(solver_option(&stdout, "numberOfIntervals"), 4.0);
    let uniform = fixture.read("uniform-interval");
    let mut grid = uniform.time.clone();
    grid.dedup();
    assert_eq!(grid, [0.25, 0.375, 0.5, 0.625, 0.75]);
    for (&time, &value) in uniform.time.iter().zip(uniform.series("y").unwrap()) {
        assert!((value - (2.0 * time + 1.0)).abs() < 1e-8);
    }

    for (index, (options, error)) in [
        (
            vec!["--start-time", "2", "--stop-time", "1"],
            "must not be later",
        ),
        (
            vec!["--tolerance", "1"],
            "tolerance must be greater than 0 and smaller than 1",
        ),
        (
            vec!["--stop-time", "1", "--output-interval", "0.3"],
            "partial final interval",
        ),
        (vec!["--method", "Heun"], "Heun"),
        (
            vec!["--number-of-intervals", "4294967296"],
            "--number-of-intervals",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let prefix = format!("bad-{index}");
        let output = fixture.bridge(&prefix, &options);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{options:?}: {stderr}");
        assert!(stderr.contains(error), "{options:?}: {stderr}");
        assert!(!fixture.0.join(format!("{prefix}_res.csv")).exists());
    }
}

#[test]
#[ignore = "requires a real OpenModelica installation via PATH or OMOLA_OMC"]
fn multi_bridge_matches_single_defaults_and_preserves_native_sweep_options() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("MultiDefaults.mo"),
        r#"model MultiDefaults
  parameter Real drift=2;
  Real x(start=1,fixed=true);
equation
  der(x)=drift;
  annotation(experiment(StartTime=0.4,StopTime=2.6,Tolerance=0.005));
end MultiDefaults;
"#,
    )
    .unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&fixture.0)
            .args(args)
            .output()
            .unwrap()
    };
    let bridge = |function: &str, prefix: &str, rows: &str, options: &[&str]| {
        let mut args = vec![
            "bridge",
            "call",
            "--function",
            function,
            "--model",
            "MultiDefaults.mo",
            "--class",
            "MultiDefaults",
            "--initial-names",
            "drift",
            "--initial-values",
            rows,
            "--output",
            prefix,
        ];
        if function == "Dymola.simulateMultiExtendedModel" {
            args.extend(["--final-names", "x"]);
        }
        args.extend_from_slice(options);
        cli(&args)
    };
    let successful = |result: Output| successful_stdout(result);
    let summary = |prefix: &str| -> serde_json::Value {
        serde_json::from_slice(&fs::read(fixture.0.join(prefix).join("sweep.json")).unwrap())
            .unwrap()
    };
    let settings = |path: &str, key: &str| -> f64 {
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(fixture.0.join(path)).unwrap()).unwrap();
        metadata["solver_settings"]
            .as_str()
            .unwrap()
            .split(',')
            .filter_map(|entry| entry.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .unwrap()
            .1
            .trim()
            .parse()
            .unwrap()
    };
    let single = successful(bridge("Dymola.simulateModel", "single", "2", &[]));
    assert_eq!(solver_option(&single, "startTime"), 0.0);
    assert_eq!(solver_option(&single, "tolerance"), 0.0001);
    let single_result =
        omola_core::mat::read_trajectory_file(&fixture.0.join("single_res.mat")).unwrap();
    for (prefix, options) in [
        ("default", vec![]),
        ("zero", vec!["--number-of-intervals", "0"]),
    ] {
        successful(bridge(
            "Dymola.simulateMultiExtendedModel",
            prefix,
            "2;3",
            &options,
        ));
        let report = summary(prefix);
        let rows = report["runs"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row["status"], "ok", "{row}");
            let drift = 2.0 + index as f64;
            assert_eq!(row["values"]["drift"].as_f64(), Some(drift));
            assert_eq!(row["final_time"].as_f64(), Some(1.0));
            assert!(
                (row["final_values"][0].as_f64().unwrap() - (1.0 + drift)).abs() < 1e-8,
                "{row}"
            );
            let path = row["run_metadata"].as_str().unwrap();
            assert_eq!(settings(path, "startTime"), 0.0);
            assert_eq!(settings(path, "tolerance"), 0.0001);
            let result = omola_core::mat::read_trajectory_file(
                &fixture.0.join(row["result_file"].as_str().unwrap()),
            )
            .unwrap();
            assert_eq!(result.time, single_result.time);
            for (t, x) in result.time.iter().zip(result.series("x").unwrap()) {
                assert!((x - (1.0 + drift * t)).abs() < 1e-8);
            }
        }
    }
    // Explicit values override defaults; zero is still a sentinel when an output
    // interval is explicitly supplied to the same call.
    for (prefix, interval) in [
        ("explicit", vec!["--number-of-intervals", "4"]),
        (
            "interval",
            vec!["--number-of-intervals", "0", "--output-interval", "0.125"],
        ),
    ] {
        let mut options = vec![
            "--start-time",
            "0.25",
            "--stop-time",
            "0.75",
            "--tolerance",
            "0.000003",
        ];
        options.extend(interval);
        successful(bridge(
            "Dymola.simulateMultiExtendedModel",
            prefix,
            "2;3",
            &options,
        ));
        for (index, row) in summary(prefix)["runs"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let path = row["run_metadata"].as_str().unwrap();
            assert_eq!(settings(path, "startTime"), 0.25);
            assert_eq!(settings(path, "stopTime"), 0.75);
            assert_eq!(settings(path, "tolerance"), 0.000003);
            assert_eq!(settings(path, "numberOfIntervals"), 4.0);
            assert_eq!(row["final_time"].as_f64(), Some(0.75));
            assert!(
                (row["final_values"][0].as_f64().unwrap() - (1.0 + (2.0 + index as f64) * 0.5))
                    .abs()
                    < 1e-8
            );
        }
    }
    successful(cli(&[
        "sweep",
        "--model",
        "MultiDefaults.mo",
        "--class",
        "MultiDefaults",
        "--parameter",
        "drift=2",
        "--output",
        "native",
    ]));
    let native = summary("native");
    let path = native["runs"][0]["run_metadata"].as_str().unwrap();
    assert_eq!(settings(path, "startTime"), 0.4);
    assert_eq!(settings(path, "tolerance"), 0.005);
    let rejected = bridge(
        "Dymola.simulateMultiExtendedModel",
        "unsupported",
        "2;3",
        &["--parameters", "drift=4"],
    );
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr)
        .contains("unsupported Dymola.simulateMultiExtendedModel option"));
    assert!(!fixture.0.join("unsupported").exists());
}

#[test]
#[ignore = "requires a real OpenModelica installation via PATH or OMOLA_OMC"]
fn overrides_require_a_changeable_quantity_before_result_publication() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join("D06Overrides.mo"),
        r#"
model D06Overrides
  type Mode=enumeration(eco,fast);
  model Part
    parameter Real k=2;
    Real x(start=1,fixed=true);
  equation
    der(x)=-k*x;
  end Part;
  Part part;
  parameter Real weights[2]={2,3};
  parameter Mode mode=Mode.eco;
  final parameter Real f=3;
  parameter Real m=2*part.k;
  parameter Integer n(min=0,max=20)=2;
  parameter Boolean enabled=true;
  parameter String label="default";
  Real y;
equation
  y=part.x*weights[1]+weights[2]+Integer(mode)+f*m+n+(if enabled then 1 else 0);
  assert(label<>"", "label cannot be empty");
end D06Overrides;
"#,
    )
    .unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&fixture.0)
            .args(args)
            .output()
            .unwrap()
    };
    let run = |options: &[&str]| {
        let mut args = vec![
            "bridge",
            "call",
            "--function",
            "Dymola.simulateModel",
            "--model",
            "D06Overrides.mo",
            "--class",
            "D06Overrides",
            "--stop-time",
            "0.1",
            "--output",
            "outputs/result",
        ];
        args.extend_from_slice(options);
        cli(&args)
    };
    successful_stdout(run(&[
        "--parameters",
        "part.k=4,weights[1]=7.5e0,mode=2e0,n=1e1",
        "--initial-names",
        "part.x",
        "--initial-values",
        "3",
        "--result-file",
        "good",
    ]));
    let path = fixture.0.join("outputs/good.mat");
    let trace = omola_core::mat::read_trajectory_file(&path).unwrap();
    assert_eq!(trace.series("part.k").unwrap()[0], 4.0);
    assert_eq!(trace.series("weights[1]").unwrap()[0], 7.5);
    assert_eq!(trace.series("mode").unwrap()[0], 2.0);
    assert_eq!(trace.series("part.x").unwrap()[0], 3.0);
    assert_eq!(trace.series("n").unwrap()[0], 10.0);
    assert_eq!(trace.series("y").unwrap()[0], 62.5);
    let final_x = 3.0 * (-0.4_f64).exp();
    assert!((trace.series("part.x").unwrap().last().unwrap() - final_x).abs() < 1e-3);
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(path.with_extension("json")).unwrap()).unwrap();
    let observations = meta["override_observations"].as_array().unwrap();
    assert_eq!(observations.len(), 5);
    for row in observations {
        let name = row["name"].as_str().unwrap();
        assert_eq!(row["source"], "mat_first_stored_sample");
        assert_eq!(row["observed_time"].as_f64(), Some(trace.time[0]));
        assert_eq!(
            row["observed_value"].as_f64(),
            Some(trace.series(name).unwrap()[0])
        );
    }
    let original = fs::read(&path).unwrap();
    let sidecar = fs::read(path.with_extension("json")).unwrap();
    for (name, option) in [
        ("unknown", vec!["--parameters", "absent=2"]),
        ("locked", vec!["--parameters", "f=4"]),
        ("derived", vec!["--parameters", "m=4"]),
        ("output", vec!["--parameters", "y=4"]),
        ("enum_fraction", vec!["--parameters", "mode=1.5"]),
        (
            "enum_rounded",
            vec!["--parameters", "mode=1.00000000000000001"],
        ),
        ("bool_numeric", vec!["--parameters", "enabled=1"]),
        ("string_numeric", vec!["--parameters", "label=1"]),
        ("int_range", vec!["--parameters", "n=21"]),
        ("int_precision", vec!["--parameters", "n=9007199254740993"]),
        ("enum_exponent", vec!["--parameters", "mode=1e-2"]),
        ("enum_overflow", vec!["--parameters", "mode=1e99"]),
        ("enum_upper", vec!["--parameters", "mode=3"]),
        ("enum_lower", vec!["--parameters", "mode=-1"]),
        ("bad_index", vec!["--parameters", "weights[3]=4"]),
        (
            "start",
            vec!["--initial-names", "absent", "--initial-values", "2"],
        ),
    ] {
        let mut options = option;
        options.extend(["--result-file", name]);
        let rejected = run(&options);
        assert!(!rejected.status.success(), "{name}: {rejected:?}");
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains("Cannot override"),
            "{name}: {rejected:?}"
        );
        assert!(!fixture.0.join(format!("outputs/{name}.mat")).exists());
        assert!(!fixture.0.join(format!("outputs/{name}.json")).exists());
    }
    assert!(!run(&["--parameters", "part.k=8", "--result-file", "good"])
        .status
        .success());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read(path.with_extension("json")).unwrap(), sidecar);
    // The script route has replace-on-success semantics, not delete-on-start.
    let script = fixture.0.join("run.mos");
    let script_run = |override_name: &str| {
        fs::write(&script,format!("openModel(\"D06Overrides.mo\");\nsimulateModel(\"D06Overrides({override_name}=4)\", stopTime=0.1, resultFile=\"script-result\");\n")).unwrap();
        cli(&[
            "run-script",
            "run.mos",
            "--work-dir",
            fixture.0.to_str().unwrap(),
        ])
    };
    successful_stdout(script_run("part.k"));
    let result = fixture.0.join("script-result.mat");
    let original = fs::read(&result).unwrap();
    let metadata = fs::read(result.with_extension("json")).unwrap();
    assert!(!script_run("missing").status.success());
    assert_eq!(fs::read(&result).unwrap(), original);
    assert_eq!(fs::read(result.with_extension("json")).unwrap(), metadata);
    successful_stdout(script_run("weights[1]"));
    assert_ne!(fs::read(&result).unwrap(), original);
    let replaced = omola_core::mat::read_trajectory_file(&result).unwrap();
    assert_eq!(replaced.series("weights[1]").unwrap()[0], 4.0);
    assert!(fs::read_dir(&fixture.0).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("omola-script-result-")));
}

#[test]
#[ignore = "requires real OpenModelica 1.27.1 via PATH or OMOLA_OMC"]
fn multidimensional_scalar_overrides_match_analytic_trajectory_and_metadata() {
    let dir = TestDir::new("d06-multidimensional");
    fs::write(
        dir.join("ArrayOverrides.mo"),
        r#"model ArrayOverrides
  parameter Real weights[2,2] = [1,2;3,4];
  Real x[2,2](each start=1, each fixed=true);
  Real y;
equation
  der(x) = -x;
  y = weights[1,2]*x[2,1] + weights[2,2];
end ArrayOverrides;
"#,
    )
    .unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap()
    };
    successful_stdout(cli(&[
        "simulate",
        "--model",
        "ArrayOverrides.mo",
        "--class",
        "ArrayOverrides",
        "--output",
        "direct",
        "--parameters",
        "weights[1,2]=7.5,weights[2,2]=4",
        "--initial",
        "x[2,1]=3",
        "--stop-time",
        "0.5",
        "--tolerance",
        "1e-7",
    ]));
    let check = |name: &str, expected: &[(&str, &str, &str, f64)]| {
        let path = dir.join(name);
        let trace = omola_core::mat::read_trajectory_file(&path).unwrap();
        assert_eq!(trace.series("weights[1,2]").unwrap()[0], 7.5);
        assert_eq!(trace.series("weights[2,2]").unwrap()[0], 4.0);
        assert_eq!(trace.series("x[2,1]").unwrap()[0], 3.0);
        assert!(trace.time.len() >= 2);
        assert_eq!(trace.time.first(), Some(&0.0));
        assert_eq!(trace.time.last(), Some(&0.5));
        let y_values = trace.series("y").unwrap();
        assert_eq!(y_values.len(), trace.time.len());
        for (t, y) in trace.time.iter().zip(y_values) {
            assert!((y - (22.5 * (-t).exp() + 4.0)).abs() < 2e-4, "{t}: {y}");
        }
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(path.with_extension("json")).unwrap()).unwrap();
        let observations = metadata["override_observations"].as_array().unwrap();
        assert_eq!(observations.len(), expected.len());
        for (row, &(var, kind, requested, observed)) in observations.iter().zip(expected) {
            assert_eq!(row["name"], var);
            assert_eq!(row["kind"], kind);
            assert_eq!(row["requested"], requested);
            assert_eq!(row["source"], "mat_first_stored_sample");
            assert_eq!(row["observed_time"].as_f64(), Some(trace.time[0]));
            assert_eq!(row["observed_value"].as_f64(), Some(observed));
            assert_eq!(trace.series(var).unwrap()[0], observed);
        }
    };
    check(
        "direct_res.mat",
        &[
            ("weights[1,2]", "parameter", "7.5", 7.5),
            ("weights[2,2]", "parameter", "4", 4.0),
            ("x[2,1]", "initial", "3", 3.0),
        ],
    );
    fs::write(dir.join("run.mos"),r#"openModel("ArrayOverrides.mo"); simulateModel("ArrayOverrides(weights[1,2]=7.5)", initialNames={"x[2,1]"}, initialValues={3}, stopTime=0.5, tolerance=1e-7, resultFile="script");"#).unwrap();
    successful_stdout(cli(&["run-script", "run.mos"]));
    check(
        "script.mat",
        &[
            ("weights[1,2]", "parameter", "7.5", 7.5),
            ("x[2,1]", "initial", "3", 3.0),
        ],
    );
    let before = fs::read(dir.join("script.mat")).unwrap();
    let meta = fs::read(dir.join("script.json")).unwrap();
    // Test a fresh destination to exclude accidental name-collision refusal,
    // then the script's replace-on-success route against an existing result.
    for destination in ["invalid-index", "script"] {
        fs::write(
            dir.join("run.mos"),
            format!(
                r#"openModel("ArrayOverrides.mo"); simulateModel("ArrayOverrides(weights[3,2]=7.5)", resultFile="{destination}");"#
            ),
        )
        .unwrap();
        let rejected = cli(&["run-script", "run.mos"]);
        assert!(!rejected.status.success(), "{destination}: {rejected:?}");
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains(
                "Cannot override 'weights[3,2]': not found in the generated model-variable inventory"
            ),
            "{destination}: {rejected:?}"
        );
        assert!(!dir.join("invalid-index.mat").exists());
        assert!(!dir.join("invalid-index.json").exists());
        assert_eq!(fs::read(dir.join("script.mat")).unwrap(), before);
        assert_eq!(fs::read(dir.join("script.json")).unwrap(), meta);
    }
}
