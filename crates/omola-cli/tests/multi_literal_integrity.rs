mod support;
use std::{fs, path::PathBuf, process::Command};
use support::TestDir;

fn fixture(integer: bool) -> (TestDir, PathBuf) {
    let dir = TestDir::new("multi-literal-integer");
    fs::write(
        dir.join("M.mo"),
        if integer {
            "model M parameter Integer n=1; Real x; equation x=n*time; end M;"
        } else {
            "model M parameter Real n=1; Real x; equation x=n*time; end M;"
        },
    )
    .unwrap();
    let source = dir.join("fake.rs");
    let executable = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    let backend = r##"
use std::{env,fs,io::Write,path::PathBuf};
fn main() {
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {
        fs::write(env::current_exe().unwrap().with_file_name("invoked"), b"version").unwrap();
        println!("Fake OMC 1.27.1");return;
    }
    let script=fs::read_to_string(arg).unwrap();
    let literal=script.split("-override=n=").nth(1).unwrap().split('"').next().unwrap();
    let trace=env::current_exe().unwrap().with_file_name("trace.txt");
    writeln!(fs::OpenOptions::new().create(true).append(true).open(trace).unwrap(),"{literal}").unwrap();
    let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('"').next().unwrap();
    let result=PathBuf::from(format!("{prefix}_res.csv"));
    fs::write(&result,format!("time,x\n0,0\n1,{}\n",literal.parse::<f64>().unwrap())).unwrap();
    fs::write(format!("{prefix}_init.xml"),r#"<fmiModelDescription><ModelVariables><ScalarVariable name="n" variability="parameter" isValueChangeable="true"><Integer/></ScalarVariable></ModelVariables></fmiModelDescription>"#).unwrap();
    println!("record SimulationResult\n    resultFile = \"{}\"\nend SimulationResult;",result.display());
}
"##;
    let backend = if integer {
        backend.to_owned()
    } else {
        backend.replace("<Integer/>", "<Real/>")
    };
    fs::write(&source, backend).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap()
        .success());
    (dir, executable)
}
fn run(
    dir: &TestDir,
    compiler: &std::path::Path,
    function: &str,
    output: &str,
    literals: &str,
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", compiler)
        .args([
            "bridge",
            "call",
            "--function",
            function,
            "--model",
            "M.mo",
            "--class",
            "M",
            "--result-format",
            "csv",
            "--initial-names",
            "n",
            "--initial-values",
            literals,
            "--final-names",
            "x",
            "--output",
            output,
        ])
        .output()
        .unwrap()
}
fn read_summary(dir: &TestDir, output: &str) -> serde_json::Value {
    serde_json::from_slice(&fs::read(dir.join(output).join("sweep.json")).unwrap()).unwrap()
}

#[test]
fn multi_integer_rows_retain_decimal_spelling_and_isolate_partial_failure() {
    let (dir, fake) = fixture(true);
    let literals = [
        "2",
        "1.00000000000000001",
        "-2.00000000000000001",
        "1e-400",
        "3e0",
        "4",
    ];
    let single = run(
        &dir,
        &fake,
        "Dymola.simulateExtendedModel",
        "single",
        literals[1],
    );
    assert!(
        !single.status.success(),
        "single integer guard must reject the fractional literal"
    );
    assert_eq!(read_summary(&dir, "single")["runs"][0]["status"], "failed");
    fs::remove_file(dir.join("trace.txt")).unwrap();
    let result = run(
        &dir,
        &fake,
        "Dymola.simulateMultiExtendedModel",
        "multi",
        &literals.join(";"),
    );
    let summary = read_summary(&dir, "multi");
    let rows = summary["runs"].as_array().unwrap();
    assert_eq!(rows.len(), literals.len());
    let status = rows
        .iter()
        .map(|row| row["status"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        status,
        ["ok", "failed", "failed", "failed", "ok", "ok"],
        "status and compiler outcome: {result:?}"
    );
    assert!(!result.status.success(), "partial failure must be reported");
    let trace = fs::read_to_string(dir.join("trace.txt")).unwrap();
    assert_eq!(
        trace.lines().collect::<Vec<_>>(),
        [
            "2",
            "1.00000000000000001",
            "-2.00000000000000001",
            "1e-400",
            "3",
            "4"
        ]
    );
    let report = String::from_utf8_lossy(&result.stderr);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["requested_values"]["n"], literals[i]);
        assert_eq!(row["values"]["n"], literals[i].parse::<f64>().unwrap());
        assert!(report.contains(&format!("n={}", literals[i])), "{report}");
        if [1, 2, 3].contains(&i) {
            assert!(row["error"]
                .as_str()
                .unwrap()
                .contains("integer/enum overrides"));
            assert!(
                row["result_file"].is_null()
                    && row["run_metadata"].is_null()
                    && row["final_values"].is_null()
            );
            let path = dir.join("multi").join(format!("run-{:03}", i + 1));
            assert!(!path.join("M_res.csv").exists() && !path.join("M_res.json").exists());
        } else {
            let metadata: serde_json::Value =
                serde_json::from_slice(&fs::read(row["run_metadata"].as_str().unwrap()).unwrap())
                    .unwrap();
            assert_eq!(
                metadata["initial"],
                serde_json::json!([format!("n={}", literals[i])])
            );
            assert_eq!(
                row["final_values"],
                serde_json::json!([literals[i].parse::<f64>().unwrap()])
            );
            assert_eq!(row["final_time"], 1.0);
        }
    }
}

#[test]
fn real_rows_keep_requested_literals_without_changing_numeric_sweep_schema() {
    let (dir, fake) = fixture(false);
    let literals = [
        "1.00000000000000001",
        "-2.00000000000000001",
        "1e-400",
        "-0.0",
        "3e0",
    ];
    let result = run(
        &dir,
        &fake,
        "Dymola.simulateMultiExtendedModel",
        "real",
        &literals.join(";"),
    );
    assert!(result.status.success(), "{result:?}");
    let summary = read_summary(&dir, "real");
    let rows = summary["runs"].as_array().unwrap();
    assert_eq!(rows.len(), literals.len());
    for (row, literal) in rows.iter().zip(literals) {
        assert_eq!(row["status"], "ok");
        assert_eq!(row["requested_values"]["n"], literal);
        assert_eq!(row["values"]["n"], literal.parse::<f64>().unwrap());
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(row["run_metadata"].as_str().unwrap()).unwrap())
                .unwrap();
        assert_eq!(
            metadata["initial"],
            serde_json::json!([format!("n={literal}")])
        );
        assert_eq!(
            row["final_values"],
            serde_json::json!([literal.parse::<f64>().unwrap()])
        );
    }
    assert_eq!(
        fs::read_to_string(dir.join("trace.txt"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "1.00000000000000001",
            "-2.00000000000000001",
            "1e-400",
            "-0",
            "3"
        ]
    );
    let sweep = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir)
        .env("OMOLA_OMC", &fake)
        .args([
            "sweep",
            "--model",
            "M.mo",
            "--class",
            "M",
            "--parameter",
            "n=1,2",
            "--result-format",
            "csv",
            "--output",
            "sweep",
        ])
        .output()
        .unwrap();
    assert!(sweep.status.success(), "{sweep:?}");
    let summary = read_summary(&dir, "sweep");
    for (i, row) in summary["runs"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["values"]["n"], (i + 1) as f64);
        assert!(row.get("requested_values").is_none());
    }
}

#[test]
fn duplicate_initial_names_refuse_before_creating_output_or_invoking_backend() {
    let (dir, fake) = fixture(true);
    for (function, rows, output) in [
        (
            "Dymola.simulateMultiExtendedModel",
            "1.00000000000000001,2;3,4",
            "duplicate-multi",
        ),
        (
            "Dymola.simulateExtendedModel",
            "1.00000000000000001,2",
            "duplicate-single",
        ),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .env("OMOLA_OMC", &fake)
            .args([
                "bridge",
                "call",
                "--function",
                function,
                "--model",
                "M.mo",
                "--class",
                "M",
                "--result-format",
                "csv",
                "--initial-names",
                "n,n",
                "--initial-values",
                rows,
                "--output",
                output,
            ])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("start value override repeated: n"),
            "{result:?}"
        );
        assert!(!dir.join("invoked").exists(), "compiler was invoked");
        assert!(!dir.join("trace.txt").exists(), "compiler ran a model");
        assert!(
            !dir.join(output).exists(),
            "created output for ambiguous duplicate names: {result:?}"
        );
    }
}
#[test]
fn malformed_initial_names_are_refused_before_any_runs() {
    let (dir, fake) = fixture(false);
    let result = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir)
        .env("OMOLA_OMC", &fake)
        .args([
            "bridge",
            "call",
            "--function",
            "Dymola.simulateMultiExtendedModel",
            "--model",
            "M.mo",
            "--class",
            "M",
            "--initial-names",
            "n bad",
            "--initial-values",
            "1;2",
            "--output",
            "invalid",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("invalid Modelica start value name: n bad"),
        "{result:?}"
    );
    assert!(!dir.join("invalid").exists());
    assert!(!dir.join("invoked").exists());
    assert!(!dir.join("trace.txt").exists());
}

#[test]
fn invalid_common_simulation_settings_do_not_manufacture_failed_run_artifacts() {
    let (dir, fake) = fixture(true);
    let mut created = Vec::new();
    let invalid = [
        (
            vec!["--stop-time", "NaN"],
            "--stop-time must be finite and non-negative",
        ),
        (
            vec!["--start-time", "2", "--stop-time", "1"],
            "start time must not be later than stop time",
        ),
        (
            vec!["--method", "Heun"],
            "unknown Dymola integration algorithm",
        ),
        (
            vec!["--output-interval", "0.3", "--stop-time", "1"],
            "requires a partial final interval",
        ),
        (
            vec!["--result-format", "unavailable"],
            "--result-format must be mat or csv",
        ),
    ];
    let mut wrong_diagnostics = Vec::new();
    for (case, (flags, expected)) in invalid.iter().enumerate() {
        for route in ["single", "multi", "sweep"] {
            let output = format!("{route}-{case}");
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_omola"));
            cmd.current_dir(&dir).env("OMOLA_OMC", &fake);
            if route == "sweep" {
                cmd.args([
                    "sweep",
                    "--model",
                    "M.mo",
                    "--class",
                    "M",
                    "--parameter",
                    "n=1,2",
                    "--output",
                    &output,
                ]);
            } else {
                let function = if route == "single" {
                    "Dymola.simulateExtendedModel"
                } else {
                    "Dymola.simulateMultiExtendedModel"
                };
                let values = if route == "single" { "1" } else { "1;2" };
                cmd.args([
                    "bridge",
                    "call",
                    "--function",
                    function,
                    "--model",
                    "M.mo",
                    "--class",
                    "M",
                    "--initial-names",
                    "n",
                    "--initial-values",
                    values,
                    "--output",
                    &output,
                ]);
            }
            let result = cmd.args(flags).output().unwrap();
            assert!(
                !result.status.success(),
                "{route} {flags:?} must reject invalid settings"
            );
            let path = dir.join(&output);
            let summary = path.join("sweep.json");
            let rows = if summary.exists() {
                read_summary(&dir, &output)["runs"]
                    .as_array()
                    .unwrap()
                    .len()
            } else {
                0
            };
            eprintln!("{route} {flags:?}: status={:?}, output_exists={}, summary_rows={rows}, diagnostic={}",
                result.status.code(),path.exists(),String::from_utf8_lossy(&result.stderr).lines().next().unwrap_or_default());
            if path.exists() {
                created.push((route, case, rows));
            }
            if !String::from_utf8_lossy(&result.stderr).contains(expected) {
                wrong_diagnostics.push((route, case));
            }
        }
    }
    assert!(
        !dir.join("invoked").exists(),
        "common lexical/solver validation must precede compiler discovery"
    );
    assert!(!dir.join("trace.txt").exists());
    assert!(
        created.is_empty(),
        "invalid invocation unexpectedly created run output: {created:?}"
    );
    assert!(
        wrong_diagnostics.is_empty(),
        "missing specific request diagnostic: {wrong_diagnostics:?}"
    );
}
