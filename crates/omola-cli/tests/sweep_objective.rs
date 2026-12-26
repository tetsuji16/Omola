mod support;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use support::TestDir;

struct Fixture {
    dir: TestDir,
    exe: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TestDir::new("sweep-objective");
        fs::write(
            dir.join("Probe.mo"),
            "model Probe parameter Real p=1; output Real objective=(p-2)^2; end Probe;",
        )
        .unwrap();
        let source = dir.join("fake.rs");
        let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
        // Independent deterministic backend; the CLI still generates MOS,
        // validates the parameter override, finds and loads the real CSV.
        fs::write(&source, r#"
use std::{env, fs};
fn main() {
    let arg=env::args().nth(1).unwrap();
    let log=env::var_os("SWEEP_LOG").unwrap();
    if arg=="--version" {
        println!("Fake OMC 1.27.1");
        if env::var("SWEEP_MODE").unwrap()=="version-note" {
            println!("Result: {}", env::var("SWEEP_STALE").unwrap());
            println!("Run metadata: {}", env::var("SWEEP_STALE_META").unwrap());
        }
        return;
    }
    let script=fs::read_to_string(arg).unwrap();
    let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('"').next().unwrap();
    let p=script.split("-override=p=").nth(1).unwrap().split('"').next().unwrap().parse::<f64>().unwrap();
    use std::io::Write;
    writeln!(fs::OpenOptions::new().append(true).create(true).open(log).unwrap(), "{p}").unwrap();
    let mode=env::var("SWEEP_MODE").unwrap();
    let objective=(p-2.0).powi(2);
    if mode=="failed" && p==1.0 { std::process::exit(13); }
    let (name,time,value)=if p==1.0 {
        match mode.as_str(){
            "short"=>("objective","0.9999999999999999",objective.to_string()),
            "long"=>("objective","1.0000000000000002",objective.to_string()),
            "missing"=>("other","1",objective.to_string()),
            "nan"=>("objective","1","NaN".to_string()),
            "infinite"=>("objective","1","inf".to_string()),
            _=>("objective","1",objective.to_string()),
        }
    } else { ("objective","1",objective.to_string()) };
    fs::write(format!("{prefix}_init.xml"),"<fmiModelDescription><ModelVariables><ScalarVariable name=\"p\" isValueChangeable=\"true\" variability=\"parameter\"><Real/></ScalarVariable></ModelVariables></fmiModelDescription>").unwrap();
    if mode=="mat" {
        fs::copy(std::path::Path::new(&env::var("SWEEP_FIXTURES").unwrap()).join(format!("{p}.mat")),format!("{prefix}_res.mat")).unwrap();
        println!("record SimulationResult\n    resultFile = \"{prefix}_res.mat\"\nend SimulationResult;");
        return;
    }
    let csv=if mode=="event" {
        format!("time,objective\n0,0\n1,-100\n1,{objective}\n")
    } else if mode=="custom" {
        format!("time,objective\n0,0\n0.3,{objective}\n")
    } else if mode=="zero" {
        format!("time,objective\n0,{objective}\n")
    } else {
        format!("time,{name}\n0,0\n{time},{value}\n")
    };
    fs::write(format!("{prefix}_res.csv"),csv).unwrap();
    if mode=="core-note" {
        println!("Earlier diagnostic: resultFile = \"{}\"",env::var("SWEEP_STALE").unwrap());
    }
    println!("record SimulationResult\n    resultFile = \"{prefix}_res.csv\",\n    simulationOptions = \"startTime = 0.0, stopTime = 1.0\",\n    messages = \"LOG_SUCCESS       | info    | The simulation finished successfully.\n\"\nend SimulationResult;");
}
"#).unwrap();
        assert!(Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success());
        Self { dir, exe }
    }

    fn run(&self, mode: &str, grid: &str, output: &str, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&self.dir)
            .env("OMOLA_OMC", &self.exe)
            .env("SWEEP_MODE", mode)
            .env("SWEEP_STALE", self.dir.join("stale.csv"))
            .env("SWEEP_STALE_META", self.dir.join("stale.json"))
            .env("SWEEP_FIXTURES", &*self.dir)
            .env("SWEEP_LOG", self.dir.join(format!("{output}.log")))
            .args([
                "sweep",
                "--model",
                "Probe.mo",
                "--class",
                "Probe",
                "--parameter",
                grid,
                "--result-format",
                if mode == "mat" { "mat" } else { "csv" },
                "--output",
                output,
            ])
            .args(extra)
            .output()
            .unwrap()
    }

    fn summary(&self, output: &str) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.dir.join(output).join("sweep.json")).unwrap())
            .unwrap()
    }
}

#[test]
fn analytic_min_max_and_ordered_exact_ties_use_post_event_values() {
    let f = Fixture::new();
    for (mode, grid, output, direction, ordinal, p, expected) in [
        ("normal", "p=-1:3:5", "min", "min", 4, 2.0, 0.0),
        ("normal", "p=-1:3:5", "max", "max", 1, -1.0, 9.0),
        ("event", "p=3,1", "tie", "min", 1, 3.0, 1.0),
        ("event", "p=1,2,3", "event", "min", 2, 2.0, 0.0),
    ] {
        let actual = f.run(
            mode,
            grid,
            output,
            &["--objective-final", "objective", "--direction", direction],
        );
        assert!(actual.status.success(), "{actual:?}");
        let summary = f.summary(output);
        let ranking = &summary["objective_ranking"];
        assert_eq!(ranking["status"], "complete");
        assert_eq!(ranking["variable"], "objective");
        assert_eq!(ranking["direction"], direction);
        assert_eq!(ranking["terminal_time"], 1.0);
        let best = &ranking["best_candidate"];
        assert_eq!(best["ordinal"], ordinal);
        assert_eq!(best["values"]["p"], p);
        assert_eq!(best["objective"], expected);
        assert_eq!(best["run"], format!("run-{ordinal:03}"));
        assert_eq!(
            summary["runs"].as_array().unwrap().len(),
            fs::read_to_string(f.dir.join(format!("{output}.log")))
                .unwrap()
                .lines()
                .count()
        );
    }
}

#[test]
fn incomplete_candidate_prevents_any_best_candidate_and_preserves_all_runs() {
    let f = Fixture::new();
    for mode in ["short", "long", "failed", "missing", "nan", "infinite"] {
        let actual = f.run(
            mode,
            "p=0,1,2",
            mode,
            &["--objective-final", "objective", "--direction", "min"],
        );
        assert!(!actual.status.success(), "{mode}: {actual:?}");
        assert!(
            String::from_utf8_lossy(&actual.stderr).contains("ranking incomplete"),
            "{actual:?}"
        );
        let summary = f.summary(mode);
        let ranking = &summary["objective_ranking"];
        assert_eq!(ranking["status"], "incomplete", "{mode}: {summary}");
        assert!(ranking.get("best_candidate").is_none(), "{mode}: {summary}");
        let runs = summary["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0]["status"], "ok");
        assert_eq!(runs[1]["status"], "failed");
        assert_eq!(runs[2]["status"], "ok");
        assert!(runs[1]["error"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(
            fs::read_to_string(f.dir.join(format!("{mode}.log")))
                .unwrap()
                .lines()
                .count(),
            3
        );
    }
}

#[test]
fn explicit_terminal_time_and_no_objective_keep_distinct_contracts() {
    let f = Fixture::new();
    for (mode, terminal) in [("custom", "0.3"), ("zero", "0")] {
        let actual = f.run(
            mode,
            "p=1,2",
            mode,
            &[
                "--stop-time",
                terminal,
                "--objective-final",
                "objective",
                "--direction",
                "min",
            ],
        );
        assert!(actual.status.success(), "{actual:?}");
        let summary = f.summary(mode);
        assert_eq!(
            summary["objective_ranking"]["terminal_time"],
            terminal.parse::<f64>().unwrap()
        );
        assert_eq!(summary["objective_ranking"]["best_candidate"]["ordinal"], 2);
    }
    let normal = f.run("short", "p=0,1,2", "ordinary", &[]);
    assert!(normal.status.success(), "{normal:?}");
    let summary = f.summary("ordinary");
    assert!(summary.get("objective_ranking").is_none());
    assert!(summary.get("final_names").is_none());
    assert_eq!(summary["schema_version"], 1);
    for row in summary["runs"].as_array().unwrap() {
        assert_eq!(row["status"], "ok");
        assert!(row.get("final_values").is_none());
        assert!(row.get("final_time").is_none());
    }
}

#[test]
fn invalid_objective_options_fail_before_output_or_backend() {
    let f = Fixture::new();
    for (i, args) in [
        &["--objective-final", "objective"][..],
        &["--direction", "min"],
        &["--objective-final", "time", "--direction", "min"],
        &["--objective-final", "", "--direction", "min"],
        &["--objective-final", "objective", "--direction", "middle"],
        &[
            "--objective-final",
            "objective",
            "--objective-final",
            "other",
            "--direction",
            "min",
        ],
        &[
            "--objective-final",
            "objective",
            "--direction",
            "min",
            "--direction",
            "max",
        ],
        &[
            "--objective-final",
            "objective",
            "--direction",
            "min",
            "--stop-time",
            "NaN",
        ],
    ]
    .iter()
    .enumerate()
    {
        let out = format!("invalid-{i}");
        let actual = f.run("normal", "p=1,2", &out, args);
        assert!(!actual.status.success(), "{actual:?}");
        assert!(!f.dir.join(&out).exists());
        assert!(!f.dir.join(format!("{out}.log")).exists());
    }
}

#[test]
fn ranking_uses_owned_result_file_not_human_readable_compiler_note() {
    let f = Fixture::new();
    let stale_csv = b"time,objective\n0,0\n1,-123\n";
    let stale_json = b"{\"decoy\":true}\n";
    fs::write(f.dir.join("stale.csv"), stale_csv).unwrap();
    fs::write(f.dir.join("stale.json"), stale_json).unwrap();
    // Both the CLI's text report and the backend's own native record
    // ownership boundary are exercised on the composed current main.
    for mode in ["version-note", "core-note"] {
        let actual = f.run(
            mode,
            "p=0,1,2",
            mode,
            &["--objective-final", "objective", "--direction", "min"],
        );
        assert!(actual.status.success(), "{mode}: {actual:?}");
        let summary = f.summary(mode);
        assert_eq!(summary["objective_ranking"]["best_candidate"]["ordinal"], 3);
        assert_eq!(
            summary["objective_ranking"]["best_candidate"]["objective"],
            0.0
        );
        for (row, (ordinal, expected)) in
            summary["runs"]
                .as_array()
                .unwrap()
                .iter()
                .zip([(1, 4.0), (2, 1.0), (3, 0.0)])
        {
            let owned = f.dir.join(mode).join(format!("run-{ordinal:03}"));
            let result = PathBuf::from(row["result_file"].as_str().unwrap());
            let metadata = PathBuf::from(row["run_metadata"].as_str().unwrap());
            assert!(result.starts_with(&owned) && metadata.starts_with(&owned));
            assert_eq!(row["final_values"][0], expected);
            let csv = fs::read_to_string(&result).unwrap();
            assert_eq!(
                csv.lines()
                    .last()
                    .unwrap()
                    .split_once(',')
                    .unwrap()
                    .1
                    .parse::<f64>()
                    .unwrap(),
                expected
            );
            let sidecar: serde_json::Value =
                serde_json::from_slice(&fs::read(metadata).unwrap()).unwrap();
            assert_eq!(sidecar["output_result_file"], row["result_file"]);
        }
        assert_eq!(fs::read(f.dir.join("stale.csv")).unwrap(), stale_csv);
        assert_eq!(fs::read(f.dir.join("stale.json")).unwrap(), stale_json);
    }
}

#[test]
fn mat_terminal_event_reads_the_same_objective_contract() {
    use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
    let f = Fixture::new();
    // Independent literal expected values: pre-event objective -100 would
    // make every candidate tie; post-event minimum must be candidate two.
    for (p, objective) in [(1, 1.0), (2, 0.0), (3, 1.0)] {
        let result = TrajectoryResult {
            variables: [("time", false), ("p", true), ("objective", false)]
                .into_iter()
                .map(|(name, is_parameter)| ResultVariable {
                    name: name.into(),
                    description: String::new(),
                    is_parameter,
                })
                .collect(),
            time: vec![0.0, 1.0, 1.0],
            values: vec![
                vec![0.0, 1.0, 1.0],
                vec![p as f64; 3],
                vec![0.0, -100.0, objective],
            ],
        };
        fs::write(
            f.dir.join(format!("{p}.mat")),
            write_trajectory(&result).unwrap(),
        )
        .unwrap();
    }
    let actual = f.run(
        "mat",
        "p=1,2,3",
        "mat-ranked",
        &["--objective-final", "objective", "--direction", "min"],
    );
    assert!(actual.status.success(), "{actual:?}");
    let summary = f.summary("mat-ranked");
    assert_eq!(summary["objective_ranking"]["best_candidate"]["ordinal"], 2);
    assert_eq!(
        summary["objective_ranking"]["best_candidate"]["objective"],
        0.0
    );
    for row in summary["runs"].as_array().unwrap() {
        assert!(row["result_file"].as_str().unwrap().ends_with(".mat"));
    }
}

#[test]
fn ordinary_sweep_keeps_actual_run_result_and_sidecar_ownership() {
    let f = Fixture::new();
    let stale_csv = b"time,objective\n0,0\n1,-123\n";
    let stale_json = b"{\"decoy\":true}\n";
    fs::write(f.dir.join("stale.csv"), stale_csv).unwrap();
    fs::write(f.dir.join("stale.json"), stale_json).unwrap();
    let actual = f.run("version-note", "p=0,1,2", "actual", &[]);
    assert!(actual.status.success(), "{actual:?}");
    let summary = f.summary("actual");
    for (row, (ordinal, value)) in
        summary["runs"]
            .as_array()
            .unwrap()
            .iter()
            .zip([(1, 4.0), (2, 1.0), (3, 0.0)])
    {
        let owned = f.dir.join("actual").join(format!("run-{ordinal:03}"));
        let result = PathBuf::from(row["result_file"].as_str().unwrap());
        let sidecar = PathBuf::from(row["run_metadata"].as_str().unwrap());
        assert!(
            result.starts_with(&owned) && sidecar.starts_with(&owned),
            "result {result:?} or metadata {sidecar:?} not owned by {owned:?}"
        );
        let csv = fs::read_to_string(&result).unwrap();
        assert_eq!(
            csv.lines()
                .last()
                .unwrap()
                .split_once(',')
                .unwrap()
                .1
                .parse::<f64>()
                .unwrap(),
            value
        );
        let json: serde_json::Value = serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap();
        assert_eq!(json["output_result_file"], row["result_file"]);
    }
    assert_eq!(fs::read(f.dir.join("stale.csv")).unwrap(), stale_csv);
    assert_eq!(fs::read(f.dir.join("stale.json")).unwrap(), stale_json);
}

#[test]
#[ignore = "requires real OpenModelica 1.27.1"]
fn real_omc_finite_grid_terminal_objectives_match_analytic_values() {
    let dir = TestDir::new("real-sweep-objective");
    let model = b"model ObjectiveProbe\n  parameter Real p=1 annotation(Evaluate=false);\n  Real x(start=0,fixed=true);\n  output Real objective;\nequation\n  der(x)=1;\n  objective=(p-2)^2*x;\nend ObjectiveProbe;\n";
    fs::write(dir.join("ObjectiveProbe.mo"), model).unwrap();
    // x(0)=0 and der(x)=1, so the independent terminal reference at t=1
    // is just (p-2)^2. The backend computes the trajectories, not the oracle.
    let expected = [(-1.0, 9.0), (0.0, 4.0), (1.0, 1.0), (2.0, 0.0), (3.0, 1.0)];
    for (format, direction, best, objective) in [("csv", "min", 4, 0.0), ("mat", "max", 1, 9.0)] {
        let actual = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .args([
                "sweep",
                "--model",
                "ObjectiveProbe.mo",
                "--class",
                "ObjectiveProbe",
                "--parameter",
                "p=-1:3:5",
                "--stop-time",
                "1",
                "--number-of-intervals",
                "4",
                "--method",
                "dassl",
                "--tolerance",
                "1e-10",
                "--result-format",
                format,
                "--output",
                format,
                "--objective-final",
                "objective",
                "--direction",
                direction,
            ])
            .output()
            .unwrap();
        assert!(actual.status.success(), "{format}: {actual:?}");
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(format).join("sweep.json")).unwrap())
                .unwrap();
        assert_eq!(summary["objective_ranking"]["status"], "complete");
        assert_eq!(summary["objective_ranking"]["direction"], direction);
        assert_eq!(summary["objective_ranking"]["terminal_time"], 1.0);
        let ranking = &summary["objective_ranking"]["best_candidate"];
        assert_eq!(ranking["ordinal"], best);
        assert_eq!(ranking["values"]["p"], expected[best as usize - 1].0);
        assert!((ranking["objective"].as_f64().unwrap() - objective).abs() <= 1e-8);
        let rows = summary["runs"].as_array().unwrap();
        assert_eq!(rows.len(), expected.len());
        let mut observed = Vec::new();
        for (row, (p, value)) in rows.iter().zip(expected) {
            assert_eq!(row["status"], "ok");
            assert_eq!(row["values"]["p"], p);
            assert_eq!(row["final_time"], 1.0);
            let terminal = row["final_values"][0].as_f64().unwrap();
            assert!((terminal - value).abs() <= 1e-8, "{format}: {row}");
            let result = PathBuf::from(row["result_file"].as_str().unwrap());
            assert_eq!(result.extension().unwrap().to_str(), Some(format));
            assert!(result.is_file());
            let sidecar: serde_json::Value =
                serde_json::from_slice(&fs::read(row["run_metadata"].as_str().unwrap()).unwrap())
                    .unwrap();
            assert_eq!(sidecar["output_result_file"], row["result_file"]);
            let version = sidecar["backend_version"].as_str().unwrap();
            assert!(
                version.starts_with("OpenModelica")
                    && version
                        .split_whitespace()
                        .any(|word| word.trim_start_matches('v') == "1.27.1"),
                "{version}"
            );
            observed.push(terminal);
        }
        println!("OpenModelica 1.27.1 {format} {direction}: terminal objectives {observed:?}; selected ordinal {best}");
    }
    assert_eq!(fs::read(dir.join("ObjectiveProbe.mo")).unwrap(), model);
}
