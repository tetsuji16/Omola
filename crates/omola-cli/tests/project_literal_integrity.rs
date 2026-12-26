mod support;

use omola_core::mat::read_trajectory_file;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use support::TestDir;

const MODEL: &str = "model M parameter {kind} n=1; Real x; equation x=n*time; end M;\r\n";

fn fixture(integer: bool) -> (TestDir, PathBuf, PathBuf) {
    let dir = TestDir::new("project-literal");
    let project = dir.join("original project");
    fs::create_dir(&project).unwrap();
    let kind = if integer { "Integer" } else { "Real" };
    fs::write(project.join("M.mo"), MODEL.replace("{kind}", kind)).unwrap();
    let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    let source = dir.join("fake.rs");
    // Independent MAT v4 writer uses the actual observed compiler argument,
    // not expected values computed by the test or Omola's MAT writer.
    let backend = r##"
use std::{env,fs,io::Write};
fn header(out:&mut Vec<u8>,kind:i32,rows:i32,cols:i32,name:&str) {
    for v in [kind,rows,cols,0,name.len() as i32+1] {out.extend_from_slice(&v.to_le_bytes());}
    out.extend_from_slice(name.as_bytes());out.push(0);
}
fn mat(value:f64)->Vec<u8> {
    let mut out=Vec::new();
    header(&mut out,51,4,11,"Aclass");
    for j in 0..11 {for row in ["Atrajectory","1.1","","binTrans"] {
        out.push(*row.as_bytes().get(j).unwrap_or(&b' '));
    }}
    header(&mut out,51,4,2,"name");out.extend_from_slice(b"time");out.extend_from_slice(b"n   ");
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
    let folder=env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {fs::write(folder.join("invoked"),b"version").unwrap();println!("Fake OMC 1.27.1");return;}
    let script=fs::read_to_string(arg).unwrap();
    if script.contains("OMOLA_MODELICAPATH:") {
        println!("OMOLA_MODELICAPATH:{}",folder.display());return;
    }
    if script.contains("checkModel(") {println!("Check of M completed successfully.");return;}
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
    (dir, project, exe)
}

fn manifest(project: &Path, literal: &str, table_form: bool) -> Vec<u8> {
    let text = format!(
        "schema_version=1\r\nname=\"fixture\"\r\nmodel_file=\"M.mo\"\r\nentry_model=\"M\"\r\npackage_roots=[\".\"]\r\n[simulation]\r\nstop_time=1.0\r\n{}\r\n",
        if table_form {
            format!("[simulation.parameters]\r\nn = {literal} # authored numeric value")
        } else {
            format!("parameters={{n={literal}}}")
        }
    );
    fs::write(project.join("project.toml"), &text).unwrap();
    text.into_bytes()
}

fn run(dir: &TestDir, exe: &Path, project: &Path, command: &str, extra: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_omola"));
    cmd.current_dir(dir)
        .env("OMOLA_OMC", exe)
        .args(["project", command])
        .arg(project.join("project.toml"))
        .args(extra)
        .output()
        .unwrap()
}

#[derive(Deserialize)]
struct Inspection {
    simulation: Simulation,
}
#[derive(Deserialize)]
struct Simulation {
    parameters: BTreeMap<String, Box<RawValue>>,
}
fn inspect_literal(dir: &TestDir, exe: &Path, project: &Path) -> String {
    let out = run(dir, exe, project, "inspect", &["--format", "json"]);
    assert!(out.status.success(), "{out:?}");
    let typed: Inspection = serde_json::from_slice(&out.stdout).unwrap();
    typed.simulation.parameters["n"].get().to_owned()
}
fn artifact(project: &Path, prefix: &str, ext: &str) -> PathBuf {
    project.join(format!("{prefix}_res.{ext}"))
}
fn simulate(dir: &TestDir, exe: &Path, project: &Path, prefix: &str) -> Output {
    let output = project.join(prefix);
    run(
        dir,
        exe,
        project,
        "simulate",
        &["--output", output.to_str().unwrap()],
    )
}
fn check_success(project: &Path, prefix: &str, expected: &str, value: f64) {
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(artifact(project, prefix, "json")).unwrap()).unwrap();
    assert_eq!(
        meta["parameters"],
        serde_json::json!([format!("n={expected}")])
    );
    let data = read_trajectory_file(&artifact(project, prefix, "mat")).unwrap();
    assert_eq!(data.time, [0.0, 1.0]);
    let values = data.series("n").unwrap();
    assert_eq!(
        values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        [value.to_bits(); 2]
    );
}

#[test]
fn relocated_integer_project_rejects_fractional_literals_and_preserves_exact_valid_inputs() {
    let (dir, old, exe) = fixture(true);
    let model = fs::read(old.join("M.mo")).unwrap();
    let initial = manifest(&old, "1.00000000000000001", false);
    let project = dir.join("relocated 日本語");
    fs::rename(&old, &project).unwrap();
    assert_eq!(fs::read(project.join("project.toml")).unwrap(), initial);
    let mut discrepancies = Vec::new();
    for (i, literal) in [
        "1.00000000000000001",
        "-2.00000000000000001",
        "1e-400",
        "-1e-400",
        "1.000_000_000_000_000_01",
    ]
    .iter()
    .enumerate()
    {
        let original = manifest(&project, literal, i % 2 == 1);
        let expected = literal.replace('_', "");
        if inspect_literal(&dir, &exe, &project) != expected {
            discrepancies.push(format!("inspection lost {literal}"));
        }
        let prefix = format!("invalid-{i}");
        let out = simulate(&dir, &exe, &project, &prefix);
        if out.status.success()
            || !String::from_utf8_lossy(&out.stderr).contains("integer/enum overrides")
            || artifact(&project, &prefix, "mat").exists()
            || artifact(&project, &prefix, "json").exists()
        {
            discrepancies.push(format!("invalid {literal}: {out:?}"));
        }
        // Project simulation intentionally refuses overwrite. Check both prior
        // files unchanged when the same invalid request targets existing output.
        let prior = format!("prior-{i}");
        fs::write(artifact(&project, &prior, "mat"), b"prior MAT").unwrap();
        fs::write(artifact(&project, &prior, "json"), b"prior metadata").unwrap();
        let out = simulate(&dir, &exe, &project, &prior);
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(
            fs::read(artifact(&project, &prior, "mat")).unwrap(),
            b"prior MAT"
        );
        assert_eq!(
            fs::read(artifact(&project, &prior, "json")).unwrap(),
            b"prior metadata"
        );
        assert_eq!(fs::read(project.join("project.toml")).unwrap(), original);
        assert_eq!(fs::read(project.join("M.mo")).unwrap(), model);
    }
    // TOML separators are removed; base-prefixed integers are converted from
    // their exact TOML integer value; ordinary decimal/exponent spelling remains.
    for (i, (literal, expected, value)) in [
        ("3e0", "3e0", 3.0),
        ("+4.0", "+4.0", 4.0),
        ("-2E0", "-2E0", -2.0),
        ("4_2", "42", 42.0),
        ("0x2a", "42", 42.0),
        ("0o52", "42", 42.0),
        ("0b10_1010", "42", 42.0),
    ]
    .into_iter()
    .enumerate()
    {
        let original = manifest(&project, literal, i % 2 == 1);
        if inspect_literal(&dir, &exe, &project) != expected.strip_prefix('+').unwrap_or(expected) {
            discrepancies.push(format!("inspection lost {literal}"));
        }
        let prefix = format!("valid-{i}");
        let out = simulate(&dir, &exe, &project, &prefix);
        assert!(out.status.success(), "{literal}: {out:?}");
        check_success(&project, &prefix, expected, value);
        assert_eq!(fs::read(project.join("project.toml")).unwrap(), original);
    }
    assert_eq!(fs::read(project.join("M.mo")).unwrap(), model);
    assert_eq!(
        fs::read_to_string(dir.join("trace"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "1.00000000000000001",
            "-2.00000000000000001",
            "1e-400",
            "-1e-400",
            "1.00000000000000001",
            "3",
            "4",
            "-2",
            "42",
            "42",
            "42",
            "42"
        ],
        "prior discrepancies: {discrepancies:?}"
    );
    assert!(discrepancies.is_empty(), "{discrepancies:?}");
}

#[test]
fn real_project_keeps_decimal_spelling_and_signed_zero_in_metadata_and_result() {
    let (dir, project, exe) = fixture(false);
    for (i, (literal, value)) in [
        ("1.00000000000000001", 1.0),
        ("-2.00000000000000001", -2.0),
        ("1e-400", 0.0),
        ("-1e-400", -0.0),
        ("-0.0", -0.0),
        ("+3e0", 3.0),
    ]
    .into_iter()
    .enumerate()
    {
        let original = manifest(&project, literal, i % 2 == 1);
        assert_eq!(
            inspect_literal(&dir, &exe, &project),
            literal.strip_prefix('+').unwrap_or(literal)
        );
        let prefix = format!("real-{i}");
        let out = simulate(&dir, &exe, &project, &prefix);
        assert!(out.status.success(), "{literal}: {out:?}");
        check_success(&project, &prefix, literal, value);
        assert_eq!(fs::read(project.join("project.toml")).unwrap(), original);
    }
    assert_eq!(
        fs::read_to_string(dir.join("trace"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "1.00000000000000001",
            "-2.00000000000000001",
            "1e-400",
            "-1e-400",
            "-0",
            "3"
        ]
    );
}

#[test]
fn invalid_project_parameter_types_and_nonfinite_values_fail_before_backend_discovery() {
    let (dir, project, exe) = fixture(false);
    for literal in ["inf", "-inf", "nan", "1e999", "true", "\"1\""] {
        let original = manifest(&project, literal, false);
        for command in ["inspect", "validate", "simulate", "open"] {
            let extra = if command == "inspect" {
                &["--format", "json"][..]
            } else {
                &[][..]
            };
            let out = run(&dir, &exe, &project, command, extra);
            assert!(!out.status.success(), "{literal} {command}: {out:?}");
            assert!(!dir.join("invoked").exists());
            assert!(!dir.join("trace").exists());
            assert!(!project.join("out").exists());
        }
        assert_eq!(fs::read(project.join("project.toml")).unwrap(), original);
    }
}
