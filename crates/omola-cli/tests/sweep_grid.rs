mod support;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use support::TestDir;

fn fixture() -> (TestDir, PathBuf) {
    let dir = TestDir::new("sweep-grid");
    fs::write(
        dir.join("Probe.mo"),
        "model Probe parameter Real p=1; output Real x=p; end Probe;",
    )
    .unwrap();
    let source = dir.join("fake.rs");
    let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    // A deterministic stand-in tests exact values passed to and returned
    // from the compiler boundary without claiming real numerical OMC behavior.
    fs::write(&source,r#"
use std::{env,fs,io::Write};
fn main(){
 let arg=env::args().nth(1).unwrap();
 let mut log=fs::OpenOptions::new().create(true).append(true).open(env::var_os("SWEEP_LOG").unwrap()).unwrap();
 if arg=="--version" {writeln!(log,"version").unwrap();println!("Fake OMC 1.27.1");return;}
 let script=fs::read_to_string(arg).unwrap();
 let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('"').next().unwrap();
 let value=script.split("-override=p=").nth(1).unwrap().split('"').next().unwrap().parse::<f64>().unwrap();
 assert!(value.is_finite());
 writeln!(log,"{:016x}",value.to_bits()).unwrap();
 fs::write(format!("{prefix}_init.xml"),"<fmiModelDescription><ModelVariables><ScalarVariable name=\"p\" isValueChangeable=\"true\" variability=\"parameter\"><Real/></ScalarVariable></ModelVariables></fmiModelDescription>").unwrap();
 fs::write(format!("{prefix}_res.csv"),format!("time,x\n0,{value:e}\n1,{value:e}\n")).unwrap();
 println!("record SimulationResult\n    resultFile = \"{prefix}_res.csv\"\nend SimulationResult;");
}
"#).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap()
        .success());
    (dir, exe)
}
fn run(dir: &TestDir, exe: &Path, spec: &str, output: &str, log: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", exe)
        .env("SWEEP_LOG", dir.join(log))
        .args([
            "sweep",
            "--model",
            "Probe.mo",
            "--class",
            "Probe",
            "--parameter",
            spec,
            "--result-format",
            "csv",
            "--output",
            output,
        ])
        .output()
        .unwrap()
}

#[test]
fn impossible_binary64_grid_is_rejected_before_output_or_backend() {
    let (dir, exe) = fixture();
    let prior = dir.join("prior");
    fs::create_dir(&prior).unwrap();
    fs::write(prior.join("sweep.json"), b"prior summary").unwrap();
    fs::write(prior.join("sentinel"), b"unrelated").unwrap();
    for (i, spec) in [
        "p=1:1.0000000000000002:3",
        "p=1.0000000000000002:1:3",
        "p=0:5e-324:3",
        "p=-5e-324:0:3",
    ]
    .iter()
    .enumerate()
    {
        let fresh = format!("fresh-{i}");
        for output in [&fresh[..], "prior"] {
            let rejected = run(&dir, &exe, spec, output, "invalid.log");
            assert!(!rejected.status.success(), "{rejected:?}");
            assert!(
                String::from_utf8_lossy(&rejected.stderr)
                    .contains("distinct ordered binary64 points"),
                "{rejected:?}"
            );
        }
        assert!(
            !dir.join(&fresh).exists(),
            "invalid experiment created output"
        );
        assert!(
            !dir.join("invalid.log").exists(),
            "invalid experiment reached backend"
        );
        assert_eq!(
            fs::read(prior.join("sweep.json")).unwrap(),
            b"prior summary"
        );
        assert_eq!(fs::read(prior.join("sentinel")).unwrap(), b"unrelated");
    }
}

#[test]
fn real_cli_preserves_exact_ordered_grid_and_roundtrip_labels() {
    let (dir, exe) = fixture();
    let min = f64::from_bits(1);
    let next = 1.0f64.next_up();
    for (i, (spec, expected)) in [
        ("p=-1e308:1e308:3".to_owned(), vec![-1e308, 0.0, 1e308]),
        ("p=1e308:-1e308:3".to_owned(), vec![1e308, 0.0, -1e308]),
        (
            format!("p={min:e}:{:e}:5", min * 5.0),
            vec![min, min * 2.0, min * 3.0, min * 4.0, min * 5.0],
        ),
        (format!("p=1:{next}:2"), vec![1.0, next]),
        ("p=-0:1:2".to_owned(), vec![-0.0, 1.0]),
        (
            format!("p={:e}:{min:e}:3", -min * 2.0),
            vec![-min * 2.0, -0.0, min],
        ),
        ("p=1:3:3".to_owned(), vec![1.0, 2.0, 3.0]),
    ]
    .into_iter()
    .enumerate()
    {
        let output = format!("out-{i}");
        let log = format!("run-{i}.log");
        let actual = run(&dir, &exe, &spec, &output, &log);
        assert!(actual.status.success(), "{spec}: {actual:?}");
        let calls = fs::read_to_string(dir.join(&log)).unwrap();
        assert_eq!(
            calls.lines().filter(|line| *line == "version").count(),
            expected.len()
        );
        assert_eq!(
            calls
                .lines()
                .filter(|line| *line != "version")
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|value| format!("{:016x}", value.to_bits()))
                .collect::<Vec<_>>()
        );
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(&output).join("sweep.json")).unwrap())
                .unwrap();
        let rows = summary["runs"].as_array().unwrap();
        assert_eq!(rows.len(), expected.len());
        let stdout = String::from_utf8_lossy(&actual.stdout);
        let labels = stdout
            .lines()
            .filter(|line| line.starts_with("run-"))
            .map(|line| {
                line.split_once(" p=")
                    .unwrap()
                    .1
                    .split_once(": ok")
                    .unwrap()
                    .0
            })
            .collect::<Vec<_>>();
        assert_eq!(labels.len(), expected.len());
        for (j, (row, value)) in rows.iter().zip(&expected).enumerate() {
            assert_eq!(row["status"], "ok");
            assert_eq!(
                row["values"]["p"].as_f64().unwrap().to_bits(),
                value.to_bits()
            );
            assert_eq!(labels[j].parse::<f64>().unwrap().to_bits(), value.to_bits());
            let result = fs::read_to_string(row["result_file"].as_str().unwrap()).unwrap();
            let last = result
                .lines()
                .last()
                .unwrap()
                .split_once(',')
                .unwrap()
                .1
                .parse::<f64>()
                .unwrap();
            assert_eq!(last.to_bits(), value.to_bits());
        }
        assert_eq!(
            labels
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            expected.len()
        );
    }
}
