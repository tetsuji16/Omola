mod support;
use std::{fs, path::PathBuf, process::Command};
use support::TestDir;

const MODEL: &str = r#"model Linearized
parameter Integer n = 2;
parameter Integer m = 1;
parameter Integer p = 1;
parameter Real x0[n] = {3, -0.5};
parameter Real u0[m] = {2};
parameter Real A[2,2] = [-1,0;0,-2];
parameter Real B[2,1] = [1;2];
parameter Real C[1,2] = [1,0];
parameter Real D[1,1] = [0];
Real 'x_b' = x[2];
Real 'x_a' = x[1];
Real 'u_input' = u[1];
end Linearized;
"#;

fn fixture() -> (TestDir, PathBuf) {
    let dir = TestDir::new("linear-operating-point");
    fs::write(
        dir.join("M.mo"),
        "model M Real x(start=1,fixed=true); equation der(x)=-x; end M;",
    )
    .unwrap();
    let source = dir.join("fake.rs");
    let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    fs::write(&source,r#"
use std::{env,fs,path::PathBuf};
fn main() {
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {println!("Fake OMC 1.0");return;}
    let script=fs::read_to_string(arg).unwrap();
    let cwd=script.lines().filter_map(|line|line.strip_prefix("cd(\"").and_then(|line|line.strip_suffix("\");"))).last().unwrap().replace("\\\\","\\").replace("\\\"","\"");
    let artifact=env::current_exe().unwrap().with_file_name("artifact.mo");
    fs::copy(artifact,PathBuf::from(cwd).join("linearized_model.mo")).unwrap();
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

fn run(dir: &TestDir, exe: &std::path::Path, output: &str, model: &str) -> std::process::Output {
    fs::write(dir.join("artifact.mo"), model).unwrap();
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", exe)
        .args([
            "linearize",
            "--model",
            "M.mo",
            "--class",
            "M",
            "--time",
            "0.5",
            "--output",
            output,
        ])
        .output()
        .unwrap()
}

#[test]
fn reports_artifact_operating_point_in_matrix_order_and_preserves_bytes() {
    let (dir, exe) = fixture();
    let output = run(&dir, &exe, "valid", MODEL);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("States (n=2): a, b"), "{text}");
    assert!(text.contains("Inputs (m=1): input"), "{text}");
    assert!(text.contains("x0 (n=2) = [3, -0.5]"), "{text}");
    assert!(text.contains("u0 (m=1) = [2]"), "{text}");
    assert_eq!(
        fs::read_to_string(dir.join("valid/linearized_model.mo")).unwrap(),
        MODEL
    );
    let described = MODEL.replace(
        "parameter Real x0[n] = {3, -0.5};",
        r#"parameter Real x0[n] = {3, /* ignored ; " */ -0.5} "state point; with description";"#,
    );
    let output = run(&dir, &exe, "described", &described);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("x0 (n=2) = [3, -0.5]"));
    let first = MODEL
        .replace("parameter Real x0[n] = {3, -0.5};\n", "")
        .replace(
            "model Linearized\n",
            "model Linearized\nparameter Real x0[n] = {3, -0.5};\n",
        );
    let output = run(&dir, &exe, "first", &first);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("x0 (n=2) = [3, -0.5]"));
    let absent = MODEL.replace("parameter Real x0[n] = {3, -0.5};\n", "");
    let output = run(&dir, &exe, "absent", &absent);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("x0 (n=2) = (unavailable)"), "{text}");
    assert!(text.contains("u0 (m=1) = [2]"), "{text}");
}

#[test]
fn invalid_operating_points_are_rejected_without_publishing() {
    let (dir, exe) = fixture();
    for (i, bad) in [
        MODEL.replace("{3, -0.5}", "{3}"),
        MODEL.replace("{3, -0.5}", "{3, NaN}"),
        MODEL.replace("{2}", "fill(0.0, 2)"),
        MODEL.replace("x0[n]", "x0[m]"),
        MODEL.replace("{3, -0.5}", "{3, 1e400}"),
        MODEL.replace("{3, -0.5}", r#"{3, "ignored" -0.5}"#),
        MODEL.replace("x0[n]", r#"x0["junk" n]"#),
        MODEL.replace("{2}", r#"fill("junk" 2, m)"#),
        MODEL.replace("{2}", "zeros('junk' m)"),
        MODEL.replace("{2}", r#"{2} "documentation" "second""#),
    ]
    .iter()
    .enumerate()
    {
        let name = format!("bad-{i}");
        let output = run(&dir, &exe, &name, bad);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            !dir.join(name).join("linearized_model.mo").exists(),
            "{output:?}"
        );
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(text.contains("x0") || text.contains("u0"), "{text}");
    }
}
