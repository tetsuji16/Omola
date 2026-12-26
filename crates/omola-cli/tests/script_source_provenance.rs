mod support;

use omola_core::mat::read_trajectory_file;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use support::TestDir;

const A: &str = "model A\r\n  Real x;\r\nequation\r\n  x = 3*time;\r\nend A;\r\n";
const B: &str = "model B\r\n  Real x;\r\nequation\r\n  x = 7*time;\r\nend B;\r\n";

fn models(dir: &TestDir, folder: &str) -> PathBuf {
    let p = dir.join(folder);
    fs::create_dir(&p).unwrap();
    fs::write(p.join("A.mo"), A).unwrap();
    fs::write(p.join("B.mo"), B).unwrap();
    p
}

fn mock(dir: &TestDir) -> PathBuf {
    let source = dir.join("fake.rs");
    let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    // Independent backend resolves the selected class from actual requested
    // input files, reads the coefficient in the source equation, and emits
    // the actual two-row trajectory from that coefficient. It records whether
    // the class source query was issued before simulate in the same script.
    fs::write(&source, r##"
use std::{env,fs,io::Write,path::PathBuf};
fn quoted(fragment:&str)->String {
    let mut out=String::new();let mut chars=fragment.chars();
    while let Some(c)=chars.next() {
        match c {'"'=>break,'\\'=>out.push(chars.next().unwrap()),c=>out.push(c)}
    }
    out
}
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
    header(&mut out,51,4,2,"name");out.extend_from_slice(b"time");out.extend_from_slice(b"x   ");
    header(&mut out,51,1,2,"description");out.extend_from_slice(b"  ");
    header(&mut out,20,4,2,"dataInfo");
    for v in [0_i32,1,0,-1,2,2,0,0] {out.extend_from_slice(&v.to_le_bytes());}
    header(&mut out,0,1,2,"data_1");
    for v in [0.0_f64,1.0] {out.extend_from_slice(&v.to_le_bytes());}
    header(&mut out,0,2,2,"data_2");
    for v in [0.0_f64,0.0,1.0,value] {out.extend_from_slice(&v.to_le_bytes());}
    out
}
fn main(){
    let folder=env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let arg=env::args().nth(1).unwrap();
    if arg=="--version"{println!("Fake OMC 1.27.1");return;}
    let script=fs::read_to_string(arg).unwrap();
    let class=script.split("simulate(").nth(1).unwrap().split(',').next().unwrap();
    let mut files=Vec::<PathBuf>::new();
    for fragment in script.split("loadFile(\"").skip(1) {
        let p=PathBuf::from(quoted(fragment));
        if !files.contains(&p){files.push(p);}
    }
    let defs:Vec<_>=files.iter().filter_map(|p| {
        let s=fs::read_to_string(p).unwrap();
        s.lines().any(|line|line==format!("model {class}")).then_some((p,s))
    }).collect();
    assert_eq!(defs.len(),1);
    let (owner,source)=&defs[0];
    let gain: f64=source.split("x = ").nth(1).unwrap().split("*time").next().unwrap().parse().unwrap();
    let queried=script.contains("getSourceFile(");
    if queried {
        let query=script.split("getSourceFile(").nth(1).unwrap().split(')').next().unwrap();
        assert_eq!(query,class);
        assert!(script.find("getSourceFile(").unwrap()<script.find("simulate(").unwrap());
        let report=quoted(script.split("writeFile(\"").nth(1).unwrap());
        assert!(report.ends_with("_class_source.txt"));
        let mode=env::var("SOURCE_REPORT_MODE").unwrap_or_default();
        match mode.as_str() {
            "missing"=>{},
            "empty"=>fs::write(report,"").unwrap(),
            "unrequested"=>fs::write(report,folder.join("Other.mo").to_string_lossy().as_bytes()).unwrap(),
            _=>fs::write(report,owner.to_string_lossy().as_bytes()).unwrap(),
        }
    }
    let names=files.iter().map(|p|p.file_name().unwrap().to_string_lossy()).collect::<Vec<_>>().join(",");
    writeln!(fs::OpenOptions::new().create(true).append(true).open(folder.join("trace")).unwrap(),"{class}:{names}:{}:{gain}:{queried}",owner.file_name().unwrap().to_string_lossy()).unwrap();
    let prefix=quoted(script.split("fileNamePrefix=\"").nth(1).unwrap());
    let result=format!("{prefix}_res.mat");
    fs::write(&result,mat(gain)).unwrap();
    println!("record SimulationResult\n    resultFile = \"{result}\"\nend SimulationResult;");
}
"##).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap()
        .success());
    exe
}

fn run(dir: &TestDir, project: &Path, script: &str, backend: Option<&Path>, mode: &str) -> Output {
    let mos = project.join("run.mos");
    fs::write(&mos, script).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_omola"));
    cmd.current_dir(dir).env("SOURCE_REPORT_MODE", mode);
    if let Some(exe) = backend {
        cmd.env("OMOLA_OMC", exe);
    }
    cmd.arg("run-script")
        .arg(&mos)
        .arg("--work-dir")
        .arg(project)
        .output()
        .unwrap()
}
fn script(order: &str, prefix: &str) -> String {
    let (first, second) = if order == "AB" {
        ("A", "B")
    } else {
        ("B", "A")
    };
    format!("openModel(\"{first}.mo\", changeDirectory=false);\nopenModel(\"{second}.mo\", changeDirectory=false);\nsimulateModel(\"A\", stopTime=1, numberOfIntervals=1, resultFile=\"{prefix}_A\");\nsimulateModel(\"B\", stopTime=1, numberOfIntervals=1, resultFile=\"{prefix}_B\");\n")
}
fn meta(project: &Path, prefix: &str, class: &str) -> Value {
    serde_json::from_slice(&fs::read(project.join(format!("{prefix}_{class}.json"))).unwrap())
        .unwrap()
}
fn expect_sources(meta: &Value, project: &Path, order: &str) {
    let expected: Vec<_> = order
        .chars()
        .map(|c| project.join(format!("{c}.mo")).canonicalize().unwrap())
        .collect();
    let actual: Vec<_> = meta["requested_sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| PathBuf::from(v.as_str().unwrap()))
        .collect();
    assert_eq!(actual, expected);
}
fn expect_result(project: &Path, prefix: &str, class: &str, gain: f64, exact_grid: bool) {
    let result = read_trajectory_file(&project.join(format!("{prefix}_{class}.mat"))).unwrap();
    if exact_grid {
        assert_eq!(result.time, [0., 1.]);
        assert_eq!(result.series("x").unwrap(), [0., gain]);
    } else {
        assert_eq!(result.time.first().copied(), Some(0.));
        assert_eq!(result.time.last().copied(), Some(1.));
        let values = result.series("x").unwrap();
        assert_eq!(values.len(), result.time.len());
        assert!((values[0]).abs() < 1e-9);
        assert!((values.last().unwrap() - gain).abs() < 1e-8);
    }
}
fn check_order(project: &Path, order: &str, prefix: &str, exact: bool) {
    for (class, gain) in [("A", 3.0), ("B", 7.0)] {
        expect_result(project, prefix, class, gain, exact);
        let metadata = meta(project, prefix, class);
        assert_eq!(metadata["class"], class);
        assert_eq!(
            PathBuf::from(metadata["model"].as_str().unwrap()),
            project.join(format!("{class}.mo")).canonicalize().unwrap()
        );
        expect_sources(&metadata, project, order);
    }
}
fn source_bytes_unchanged(project: &Path) {
    assert_eq!(fs::read(project.join("A.mo")).unwrap(), A.as_bytes());
    assert_eq!(fs::read(project.join("B.mo")).unwrap(), B.as_bytes());
}
#[test]
fn mos_source_provenance_follows_the_simulated_class_not_open_order() {
    let dir = TestDir::new("mos-provenance");
    let project = models(&dir, "source provenance 日本語");
    let exe = mock(&dir);
    for order in ["AB", "BA"] {
        let result = run(&dir, &project, &script(order, order), Some(&exe), "");
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "true\ntrue\ntrue\ntrue\n"
        );
        check_order(&project, order, order, true);
    }
    assert_eq!(
        fs::read_to_string(dir.join("trace"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "A:A.mo,B.mo:A.mo:3:true",
            "B:A.mo,B.mo:B.mo:7:true",
            "A:B.mo,A.mo:A.mo:3:true",
            "B:B.mo,A.mo:B.mo:7:true"
        ]
    );
    source_bytes_unchanged(&project);
}
#[test]
fn mos_missing_empty_or_unrequested_source_is_explicitly_unknown() {
    let dir = TestDir::new("mos-unknown-source");
    let project = models(&dir, "source provenance 日本語");
    let exe = mock(&dir);
    fs::write(dir.join("Other.mo"), "model Other end Other;").unwrap();
    // Populate a valid report first. A later missing report must never reuse
    // the previous compiler invocation's source ownership.
    let warm = run(&dir, &project, &script("AB", "warm"), Some(&exe), "");
    assert!(warm.status.success(), "{warm:?}");
    check_order(&project, "AB", "warm", true);
    for mode in ["missing", "empty", "unrequested"] {
        let result = run(&dir, &project, &script("AB", mode), Some(&exe), mode);
        assert!(result.status.success(), "{mode}: {result:?}");
        for (class, gain) in [("A", 3.0), ("B", 7.0)] {
            expect_result(&project, mode, class, gain, true);
            let metadata = meta(&project, mode, class);
            assert!(metadata["model"].is_null(), "{mode}: {metadata}");
            assert_eq!(metadata["class"], class);
            expect_sources(&metadata, &project, "AB");
        }
    }
    assert_eq!(
        fs::read_to_string(dir.join("trace"))
            .unwrap()
            .lines()
            .count(),
        8
    );
    source_bytes_unchanged(&project);
}

#[test]
fn direct_simulation_keeps_legacy_model_string_and_does_not_request_session_provenance() {
    let dir = TestDir::new("direct-source-provenance");
    let project = models(&dir, "source provenance");
    let exe = mock(&dir);
    let prefix = project.join("direct");
    let out = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir)
        .env("OMOLA_OMC", &exe)
        .args(["simulate", "--model"])
        .arg(project.join("A.mo"))
        .args(["--class", "A", "--stop-time", "1", "--output"])
        .arg(&prefix)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let metadata: Value =
        serde_json::from_slice(&fs::read(project.join("direct_res.json")).unwrap()).unwrap();
    assert_eq!(
        PathBuf::from(metadata["model"].as_str().unwrap()),
        project.join("A.mo").canonicalize().unwrap()
    );
    assert!(metadata.get("requested_sources").is_none());
    assert_eq!(
        fs::read_to_string(dir.join("trace")).unwrap().trim(),
        "A:A.mo:A.mo:3:false"
    );
    let result = read_trajectory_file(&project.join("direct_res.mat")).unwrap();
    assert_eq!(result.time, [0.0, 1.0]);
    assert_eq!(result.series("x").unwrap(), [0.0, 3.0]);
    source_bytes_unchanged(&project);
}

#[test]
#[ignore = "requires real OpenModelica 1.27.1"]
fn real_omc_mos_source_provenance_matches_two_model_definitions() {
    let dir = TestDir::new("real-mos-provenance");
    let project = models(&dir, "source provenance");
    for order in ["AB", "BA"] {
        let result = run(&dir, &project, &script(order, order), None, "");
        assert!(result.status.success(), "{result:?}");
        check_order(&project, order, order, false);
    }
    source_bytes_unchanged(&project);
}
