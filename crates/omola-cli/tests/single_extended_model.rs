mod support;
use std::{fs, path::PathBuf, process::Command};
use support::TestDir;

fn bridge(dir: &TestDir, fake: &std::path::Path, extra: &[&str]) -> std::process::Output {
    bridge_function(dir, fake, "Dymola.simulateExtendedModel", extra)
}

fn bridge_function(
    dir: &TestDir,
    fake: &std::path::Path,
    function: &str,
    extra: &[&str],
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", fake)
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
        ])
        .args(extra)
        .output()
        .unwrap()
}

fn fixture() -> (TestDir, PathBuf) {
    let dir = TestDir::new("single-extended");
    fs::write(
        dir.join("M.mo"),
        "model M parameter Real n=1; Real x; equation x=n*time; end M;",
    )
    .unwrap();
    let source = dir.join("fake.rs");
    let executable = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    fs::write(&source, r##"
use std::{env,fs,io::Write,path::PathBuf};
fn main() {
    let arg = env::args().nth(1).unwrap();
    if arg == "--version" { println!("Fake OMC 1.0"); return; }
    let script = fs::read_to_string(arg).unwrap();
    let trace = env::current_exe().unwrap().with_file_name("trace.txt");
    writeln!(fs::OpenOptions::new().create(true).append(true).open(trace).unwrap(), "RUN\n{script}").unwrap();
    if script.contains("stopTime=2,") { std::process::exit(7); }
    let prefix = script.split("fileNamePrefix=\"").nth(1).unwrap().split('"').next().unwrap();
    let path = PathBuf::from(format!("{prefix}_res.csv"));
    fs::write(&path, "time,x,y,x[1]\n0,1,2,7\n1,3,4,8\n1,5,6,9\n").unwrap();
    fs::write(format!("{prefix}_init.xml"), r#"<fmiModelDescription><ModelVariables><ScalarVariable name="n" variability="parameter" isValueChangeable="true"><Real/></ScalarVariable></ModelVariables></fmiModelDescription>"#).unwrap();
    println!("record SimulationResult\n    resultFile = \"{}\"\nend SimulationResult;", path.display());
}
"##).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap()
        .success());
    (dir, executable)
}

fn summary(dir: &TestDir, output: &str) -> serde_json::Value {
    serde_json::from_slice(&fs::read(dir.join(output).join("sweep.json")).unwrap()).unwrap()
}

#[test]
fn single_extended_runs_once_and_returns_ordered_terminal_values() {
    let (dir, fake) = fixture();
    let result = bridge(
        &dir,
        &fake,
        &[
            "--output",
            "one",
            "--initial-names",
            "n",
            "--initial-values",
            "2",
            "--number-of-intervals",
            "0",
            "--final-names",
            "y,x",
        ],
    );
    assert!(result.status.success(), "{result:?}");
    let json = summary(&dir, "one");
    assert_eq!(json["final_names"], serde_json::json!(["y", "x"]));
    let rows = json["runs"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "ok");
    assert_eq!(rows[0]["values"]["n"], 2.0);
    assert_eq!(rows[0]["final_time"], 1.0);
    assert_eq!(rows[0]["final_values"], serde_json::json!([6.0, 5.0]));
    let actual_result = PathBuf::from(rows[0]["result_file"].as_str().unwrap());
    let actual_metadata = PathBuf::from(rows[0]["run_metadata"].as_str().unwrap());
    assert_eq!(
        fs::canonicalize(&actual_result).unwrap(),
        fs::canonicalize(dir.join("one/run-001/M_res.csv")).unwrap()
    );
    assert_eq!(
        fs::canonicalize(&actual_metadata).unwrap(),
        fs::canonicalize(dir.join("one/run-001/M_res.json")).unwrap()
    );
    assert_eq!(
        fs::read(&actual_result).unwrap(),
        b"time,x,y,x[1]\n0,1,2,7\n1,3,4,8\n1,5,6,9\n"
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(rows[0]["run_metadata"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!(metadata["initial"], serde_json::json!(["n=2"]));
    let trace = fs::read_to_string(dir.join("trace.txt")).unwrap();
    assert_eq!(trace.matches("RUN\n").count(), 1);
    assert!(trace.contains("startTime=0") && trace.contains("tolerance=0.0001"));
    assert!(trace.contains("simflags=\"-override=n=2\""));
    assert!(!trace.contains("numberOfIntervals="));
    let before = fs::read(dir.join("one/sweep.json")).unwrap();
    let before_result = fs::read(&actual_result).unwrap();
    let before_metadata = fs::read(&actual_metadata).unwrap();
    let retry = bridge(&dir, &fake, &["--output", "one", "--final-names", "x"]);
    assert!(!retry.status.success());
    assert!(
        String::from_utf8_lossy(&retry.stderr)
            .contains("could not reserve new single extended-model output directory"),
        "{retry:?}"
    );
    assert_eq!(fs::read(dir.join("one/sweep.json")).unwrap(), before);
    assert_eq!(fs::read(&actual_result).unwrap(), before_result);
    assert_eq!(fs::read(&actual_metadata).unwrap(), before_metadata);
    assert_eq!(fs::read_to_string(dir.join("trace.txt")).unwrap(), trace);
}

#[test]
fn optional_overrides_and_missing_final_value_have_explicit_outcomes() {
    let (dir, fake) = fixture();
    let ok = bridge(&dir, &fake, &["--output", "without", "--final-names", "x"]);
    assert!(ok.status.success(), "{ok:?}");
    let row = &summary(&dir, "without")["runs"][0];
    assert_eq!(row["values"], serde_json::json!({}));
    assert_eq!(row["final_values"], serde_json::json!([5.0]));
    let err = bridge(
        &dir,
        &fake,
        &["--output", "failed", "--final-names", "missing"],
    );
    assert!(!err.status.success(), "{err:?}");
    let row = &summary(&dir, "failed")["runs"][0];
    assert_eq!(row["status"], "failed");
    assert!(row["final_values"].is_null());
    assert!(row["final_time"].is_null());
    assert!(row["error"].is_string());
    assert!(PathBuf::from(row["result_file"].as_str().unwrap()).is_file());
    let trace = fs::read_to_string(dir.join("trace.txt")).unwrap();
    assert_eq!(trace.matches("RUN\n").count(), 2);
    let run_failure = bridge(
        &dir,
        &fake,
        &[
            "--output",
            "compiler-failed",
            "--stop-time",
            "2",
            "--final-names",
            "x",
        ],
    );
    assert!(!run_failure.status.success(), "{run_failure:?}");
    let failed = summary(&dir, "compiler-failed");
    let row = &failed["runs"][0];
    assert_eq!(row["status"], "failed");
    assert!(row["result_file"].is_null() && row["final_values"].is_null());
    let no_finals = bridge(&dir, &fake, &["--output", "no-finals"]);
    assert!(no_finals.status.success(), "{no_finals:?}");
    assert!(summary(&dir, "no-finals")["runs"][0]["final_values"].is_null());
    let precise = bridge(
        &dir,
        &fake,
        &[
            "--output",
            "precise",
            "--initial-names",
            "n",
            "--initial-values",
            "1.00000000000000001",
            "--final-names",
            "x",
        ],
    );
    assert!(precise.status.success(), "{precise:?}");
    let record = summary(&dir, "precise");
    let metadata: serde_json::Value = serde_json::from_slice(
        &fs::read(record["runs"][0]["run_metadata"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        metadata["initial"],
        serde_json::json!(["n=1.00000000000000001"])
    );
    assert!(fs::read_to_string(dir.join("trace.txt"))
        .unwrap()
        .contains("-override=n=1.00000000000000001"));
    assert!(trace.contains("simflags=\"\""));
}

#[test]
fn invalid_vectors_and_options_stop_before_backend_or_output() {
    let (dir, fake) = fixture();
    for (extra, diagnostic) in [
        (
            vec!["--initial-names", "n"],
            "initialNames requires initialValues",
        ),
        (
            vec!["--initial-values", "1"],
            "initialValues requires initialNames",
        ),
        (
            vec!["--initial-names", "n", "--initial-values", "1;2"],
            "malformed Dymola list",
        ),
        (
            vec!["--initial-names", "n,n", "--initial-values", "1,2"],
            "start value override repeated: n",
        ),
        (
            vec!["--initial-names", "n", "--initial-values", "NaN"],
            "must have a finite numeric value",
        ),
        (
            vec!["--final-names", "x,x"],
            "finalNames must be distinct data variables",
        ),
        (
            vec!["--final-names", "time"],
            "finalNames must be distinct data variables",
        ),
        (
            vec!["--result-file", "custom"],
            "unsupported Dymola.simulateExtendedModel option",
        ),
        (
            vec!["--start-time", "2"],
            "start time must not be later than stop time",
        ),
        (
            vec!["--tolerance", "1"],
            "tolerance must be greater than 0 and smaller than 1",
        ),
        (
            vec!["--method", "Bogus"],
            "unknown Dymola integration algorithm",
        ),
        (
            vec!["--output-interval", "0.3"],
            "requires a partial final interval",
        ),
    ] {
        let mut args = vec!["--output", "invalid"];
        args.extend(extra);
        let result = bridge(&dir, &fake, &args);
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "expected {diagnostic}: {result:?}"
        );
        assert!(!dir.join("invalid").exists(), "{result:?}");
        assert!(!dir.join("trace.txt").exists(), "{result:?}");
    }
}

#[test]
fn indexed_final_name_is_not_truncated_in_single_or_multi() {
    for (function, initial_values) in [
        ("Dymola.simulateExtendedModel", "{2}"),
        ("Dymola.simulateMultiExtendedModel", "[2;3]"),
    ] {
        let (dir, fake) = fixture();
        let output = bridge_function(
            &dir,
            &fake,
            function,
            &[
                "--output",
                "indexed",
                "--initial-names",
                "{n}",
                "--initial-values",
                initial_values,
                "--final-names",
                "x[1]",
            ],
        );
        assert!(output.status.success(), "{function}: {output:?}");
        let result = summary(&dir, "indexed");
        assert_eq!(result["final_names"], serde_json::json!(["x[1]"]));
        for row in result["runs"].as_array().unwrap() {
            assert_eq!(row["final_values"], serde_json::json!([9.0]));
        }
    }
}

#[test]
fn mismatched_delimiters_and_multidimensional_items_do_not_start_any_run() {
    for function in [
        "Dymola.simulateExtendedModel",
        "Dymola.simulateMultiExtendedModel",
    ] {
        for (names, values, final_names) in [
            ("{n]", "2", "x"),
            ("n", "2]", "x"),
            ("n", "2", "{x]"),
            ("n", "2", "x[1,2]"),
            ("n", "2", "x[1"),
            ("n", "2", "x]"),
        ] {
            let (dir, fake) = fixture();
            let result = bridge_function(
                &dir,
                &fake,
                function,
                &[
                    "--output",
                    "bad",
                    "--initial-names",
                    names,
                    "--initial-values",
                    values,
                    "--final-names",
                    final_names,
                ],
            );
            assert!(
                !result.status.success(),
                "{function} {names} {values} {final_names}: {result:?}"
            );
            assert!(
                !dir.join("bad").exists(),
                "{function} {names} {values} {final_names}: {result:?}"
            );
            assert!(!dir.join("trace.txt").exists());
        }
    }
}
