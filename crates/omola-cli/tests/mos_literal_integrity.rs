mod support;

use omola_core::mat::read_trajectory_file;
use std::{fs, path::PathBuf, process::Command};
use support::TestDir;

fn fixture(integer: bool) -> (TestDir, PathBuf) {
    let dir = TestDir::new("mos-literal");
    let kind = if integer { "Integer" } else { "Real" };
    fs::write(
        dir.join("M.mo"),
        format!("model M parameter {kind} n=1; Real x; equation x=n*time; end M;"),
    )
    .unwrap();
    let source = dir.join("fake.rs");
    let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    let backend = r##"
use std::{env,fs,io::Write};
fn header(out:&mut Vec<u8>, kind:i32, rows:i32, cols:i32, name:&str) {
    for v in [kind,rows,cols,0,name.len() as i32+1] {out.extend_from_slice(&v.to_le_bytes());}
    out.extend_from_slice(name.as_bytes());out.push(0);
}
// Independent small MAT v4 trajectory populated from the actual received
// numeric override, not from the test's expected input or Omola's writer.
fn mat(value:f64)->Vec<u8> {
    let mut out=Vec::new();
    header(&mut out,51,4,11,"Aclass");
    for j in 0..11 {for row in ["Atrajectory","1.1","","binTrans"] {
        out.push(*row.as_bytes().get(j).unwrap_or(&b' '));
    }}
    header(&mut out,51,4,2,"name");
    out.extend_from_slice(b"time");out.extend_from_slice(b"n   ");
    header(&mut out,51,1,2,"description");out.extend_from_slice(b"  ");
    header(&mut out,20,4,2,"dataInfo");
    for v in [0_i32,1,0,-1,1,1,0,0] {out.extend_from_slice(&v.to_le_bytes());}
    header(&mut out,0,1,2,"data_1");
    for v in [value,value] {out.extend_from_slice(&v.to_le_bytes());}
    header(&mut out,0,1,2,"data_2");
    for v in [0.0_f64,1.0] {out.extend_from_slice(&v.to_le_bytes());}
    out
}
fn main() {
    let arg=env::args().nth(1).unwrap();
    let folder=env::current_exe().unwrap().parent().unwrap().to_path_buf();
    if arg=="--version" {fs::write(folder.join("invoked"),b"version").unwrap();println!("Fake OMC 1.27.1");return;}
    let script=fs::read_to_string(arg).unwrap();
    let literal=script.split("-override=n=").nth(1).unwrap().split('"').next().unwrap();
    writeln!(fs::OpenOptions::new().create(true).append(true).open(folder.join("trace")).unwrap(),"{literal}").unwrap();
    let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('"').next().unwrap();
    fs::write(format!("{prefix}_init.xml"),r#"<fmiModelDescription><ModelVariables><ScalarVariable name="n" variability="parameter" isValueChangeable="true"><Integer/></ScalarVariable></ModelVariables></fmiModelDescription>"#).unwrap();
    let result=format!("{prefix}_res.mat");
    fs::write(&result,mat(literal.parse::<f64>().unwrap())).unwrap();
    println!("record SimulationResult\n    resultFile = \"{result}\"\nend SimulationResult;");
}
"##.replace("<Integer/>", &format!("<{kind}/>"));
    fs::write(&source, backend).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap()
        .success());
    (dir, exe)
}

fn mos(dir: &TestDir, exe: &std::path::Path, literal: &str, result: &str) -> std::process::Output {
    fs::write(
        dir.join("run.mos"),
        format!(r#"openModel("M.mo"); simulateModel("M", stopTime=1.0, initialNames={{"n"}}, initialValues={{{literal}}}, resultFile="{result}");"#),
    ).unwrap();
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", exe)
        .args(["run-script", "run.mos"])
        .output()
        .unwrap()
}

#[test]
fn mos_integer_initial_values_do_not_round_fractional_literals_to_integers() {
    let (dir, exe) = fixture(true);
    let mut discrepancies = Vec::new();
    for (i, literal) in [
        "1.00000000000000001",
        "-2.00000000000000001",
        "1e-400",
        "- 1e-400",
    ]
    .iter()
    .enumerate()
    {
        let result = format!("invalid-{i}");
        let previous_mat = dir.join(format!("{result}.mat"));
        let previous_json = dir.join(format!("{result}.json"));
        fs::write(&previous_mat, b"prior result").unwrap();
        fs::write(&previous_json, b"prior sidecar").unwrap();
        let run = mos(&dir, &exe, literal, &result);
        let stdout = String::from_utf8_lossy(&run.stdout);
        let stderr = String::from_utf8_lossy(&run.stderr);
        if run.status.success()
            || stdout != "true\nfalse\n"
            || !stderr.contains("integer/enum overrides")
            || fs::read(&previous_mat).unwrap() != b"prior result"
            || fs::read(&previous_json).unwrap() != b"prior sidecar"
        {
            discrepancies.push(format!("{literal}: {run:?}"));
        }
    }
    let missing = mos(&dir, &exe, "1.00000000000000001", "must-not-exist");
    if missing.status.success()
        || dir.join("must-not-exist.mat").exists()
        || dir.join("must-not-exist.json").exists()
    {
        discrepancies.push(format!("new invalid output was published: {missing:?}"));
    }
    // The corrected bridge route provides an independent positive control
    // for the same generated Integer inventory and the same invalid literal.
    let bridge = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir)
        .env("OMOLA_OMC", &exe)
        .args([
            "bridge",
            "call",
            "--function",
            "Dymola.simulateExtendedModel",
            "--model",
            "M.mo",
            "--class",
            "M",
            "--initial-names",
            "n",
            "--initial-values",
            "1.00000000000000001",
            "--final-names",
            "n",
            "--output",
            "bridge",
        ])
        .output()
        .unwrap();
    assert!(!bridge.status.success(), "{bridge:?}");
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("bridge/sweep.json")).unwrap()).unwrap();
    assert_eq!(summary["runs"][0]["status"], "failed", "{bridge:?}");
    assert!(
        summary["runs"][0]["error"]
            .as_str()
            .unwrap()
            .contains("integer/enum overrides"),
        "{summary}"
    );
    assert!(summary["runs"][0]["result_file"].is_null());
    assert!(summary["runs"][0]["run_metadata"].is_null());
    for (i, literal) in ["3e0", "+ 4.0", "-2e0"].iter().enumerate() {
        let result = format!("valid-{i}");
        let run = mos(&dir, &exe, literal, &result);
        assert!(run.status.success(), "{literal}: {run:?}");
        let meta: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(format!("{result}.json"))).unwrap()).unwrap();
        let expected = literal.replace(' ', "");
        if meta["initial"] != serde_json::json!([format!("n={expected}")]) {
            discrepancies.push(format!(
                "metadata lost literal {literal}: {}",
                meta["initial"]
            ));
        }
        let mat = read_trajectory_file(&dir.join(format!("{result}.mat"))).unwrap();
        assert_eq!(
            mat.series("n").unwrap(),
            [expected.parse::<f64>().unwrap(); 2]
        );
    }
    let trace = fs::read_to_string(dir.join("trace")).unwrap();
    assert_eq!(
        trace.lines().collect::<Vec<_>>(),
        [
            "1.00000000000000001",
            "-2.00000000000000001",
            "1e-400",
            "-1e-400",
            "1.00000000000000001",
            "1.00000000000000001",
            "3",
            "4",
            "-2"
        ],
        "actual backend lexemes; prior discrepancies: {discrepancies:#?}",
    );
    assert!(discrepancies.is_empty(), "{discrepancies:#?}");
}

#[test]
fn mos_real_initial_values_keep_decimal_spelling_and_numeric_result() {
    let (dir, exe) = fixture(false);
    let mut discrepancies = Vec::new();
    for (i, literal) in [
        "1.00000000000000001",
        "-2.00000000000000001",
        "1e-400",
        "-1e-400",
        "-0.0",
        "+ 3e0",
    ]
    .iter()
    .enumerate()
    {
        let result = format!("real-{i}");
        let run = mos(&dir, &exe, literal, &result);
        assert!(run.status.success(), "{literal}: {run:?}");
        let meta: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(format!("{result}.json"))).unwrap()).unwrap();
        let expected = literal.replace(' ', "");
        if meta["initial"] != serde_json::json!([format!("n={expected}")]) {
            discrepancies.push(format!(
                "metadata lost literal {literal}: {}",
                meta["initial"]
            ));
        }
        let mat = read_trajectory_file(&dir.join(format!("{result}.mat"))).unwrap();
        assert_eq!(
            mat.series("n").unwrap(),
            [expected.parse::<f64>().unwrap(); 2]
        );
    }
    let trace = fs::read_to_string(dir.join("trace")).unwrap();
    assert_eq!(
        trace.lines().collect::<Vec<_>>(),
        [
            "1.00000000000000001",
            "-2.00000000000000001",
            "1e-400",
            "-1e-400",
            "-0",
            "3"
        ],
        "actual backend lexemes; prior discrepancies: {discrepancies:#?}",
    );
    assert!(discrepancies.is_empty(), "{discrepancies:#?}");
}

#[test]
fn nonfinite_solver_options_are_still_rejected_before_backend_discovery() {
    let (dir, exe) = fixture(false);
    for option in [
        "startTime=-1e999",
        "stopTime=1e999",
        "numberOfIntervals=1e999",
        "outputInterval=1e999",
        "tolerance=1e999",
        "fixedstepsize=1e999",
    ] {
        fs::write(
            dir.join("run.mos"),
            format!(r#"openModel("M.mo"); simulateModel("M", {option}, resultFile="missing");"#),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .env("OMOLA_OMC", &exe)
            .args(["run-script", "run.mos"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{option}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(option.split('=').next().unwrap()) && stderr.contains("number"),
            "{option}: {stderr}"
        );
        for path in ["invoked", "trace", "missing.mat", "missing.json"] {
            assert!(!dir.join(path).exists(), "{option} created {path}");
        }
    }
}
