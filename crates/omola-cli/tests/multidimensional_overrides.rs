mod support;
use omola_core::mat::{read_trajectory_file, write_trajectory, ResultVariable, TrajectoryResult};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use support::TestDir;

const MODEL: &str = r#"model ArrayOverrides
  parameter Real weights[2,2] = [1,2;3,4];
  Real x[2,2](each start=1, each fixed=true);
  Real y;
equation
  der(x) = -x;
  y = weights[1,2]*x[2,1] + weights[2,2];
end ArrayOverrides;
"#;

fn backend() -> (TestDir, PathBuf) {
    let dir = TestDir::new("array-overrides");
    fs::write(dir.join("ArrayOverrides.mo"), MODEL).unwrap();
    let mat = TrajectoryResult {
        variables: [
            ("time", false),
            ("weights[1,2]", true),
            ("weights[2,2]", true),
            ("x[2,1]", false),
        ]
        .into_iter()
        .map(|(name, is_parameter)| ResultVariable {
            name: name.into(),
            description: String::new(),
            is_parameter,
        })
        .collect(),
        time: vec![0.0, 1.0],
        values: vec![
            vec![0.0, 1.0],
            vec![7.5, 7.5],
            vec![4.0, 4.0],
            vec![3.0, 3.0 * (-1.0_f64).exp()],
        ],
    };
    fs::write(dir.join("result.mat"), write_trajectory(&mat).unwrap()).unwrap();
    let source = dir.join("fake.rs");
    let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    fs::write(&source,r##"
use std::{env,fs};
fn main() {
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {println!("Fake OMC 1.0");return;}
    let script=fs::read_to_string(arg).unwrap();
    let source=env::current_exe().unwrap().parent().unwrap().to_path_buf();
    if !script.contains("simulate(") {println!("true");return;}
    fs::write(source.join("last-script"),&script).unwrap();
    let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('\"').next().unwrap();
    let xml=r#"<fmiModelDescription><ModelVariables>
<ScalarVariable name="weights[1,2]" isValueChangeable="true" variability="parameter"><Real/></ScalarVariable>
<ScalarVariable name="weights[2,2]" isValueChangeable="true" variability="parameter"><Real/></ScalarVariable>
<ScalarVariable name="x[2,1]" isValueChangeable="true" variability="continuous"><Real/></ScalarVariable>
</ModelVariables></fmiModelDescription>"#;
    fs::write(format!("{prefix}_init.xml"),xml).unwrap();
    let generated=format!("{prefix}_res.mat");
    fs::copy(source.join("result.mat"),&generated).unwrap();
    println!("record SimulationResult\n    resultFile = \"{generated}\"\nend SimulationResult;");
}
"##).unwrap();
    assert!(Command::new("rustc")
        .arg(source)
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap()
        .success());
    (dir, exe)
}

fn run(dir: &TestDir, exe: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", exe)
        .args(args)
        .output()
        .unwrap()
}

fn cli(
    dir: &TestDir,
    exe: &std::path::Path,
    route: &[&str],
    output: &str,
    options: &[&str],
) -> Output {
    let mut args = route.to_vec();
    args.extend([
        "--model",
        "ArrayOverrides.mo",
        "--class",
        "ArrayOverrides",
        "--output",
        output,
    ]);
    args.extend_from_slice(options);
    run(dir, exe, &args)
}

#[test]
fn multidimensional_parameters_and_initial_names_reach_actual_backend_boundary() {
    let (dir, exe) = backend();
    let output = cli(
        &dir,
        &exe,
        &["simulate"],
        "direct",
        &[
            "--parameters",
            "weights[1,2]=7.5e0,weights[2,2]=4",
            "--initial",
            "x[2,1]=3",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_to_string(dir.join("last-script"))
        .unwrap()
        .contains("simflags=\"-override=weights[1,2]=7.5e0,weights[2,2]=4,x[2,1]=3\""));
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("direct_res.json")).unwrap()).unwrap();
    assert_eq!(
        meta["parameters"],
        serde_json::json!(["weights[1,2]=7.5e0", "weights[2,2]=4"])
    );
    assert_eq!(meta["initial"], serde_json::json!(["x[2,1]=3"]));
    assert_eq!(meta["override_observations"][0]["observed_value"], 7.5);
    assert_eq!(meta["override_observations"][2]["observed_value"], 3.0);
    let output = cli(
        &dir,
        &exe,
        &["bridge", "call", "--function", "Dymola.simulateModel"],
        "bridge",
        &["--parameters", "weights[1,2]=7.5"],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_to_string(dir.join("last-script"))
        .unwrap()
        .contains("simflags=\"-override=weights[1,2]=7.5\""));
    let script = dir.join("run.mos");
    fs::write(&script,r#"openModel("ArrayOverrides.mo"); simulateModel("ArrayOverrides(weights[1,2]=7.5)", initialNames={"x[2,1]"}, initialValues={3}, resultFile="script");"#).unwrap();
    let output = run(&dir, &exe, &["run-script", "run.mos"]);
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_to_string(dir.join("last-script"))
        .unwrap()
        .contains("simflags=\"-override=weights[1,2]=7.5,x[2,1]=3\""));
    assert_eq!(
        read_trajectory_file(&dir.join("script.mat"))
            .unwrap()
            .series("x[2,1]")
            .unwrap()[0],
        3.0
    );
}

#[test]
fn malformed_or_absent_indices_fail_without_publishing_or_mutating_prior_results() {
    let (dir, exe) = backend();
    let sentinel = dir.join("prior.mat");
    let metadata = dir.join("prior.json");
    fs::write(&sentinel, b"prior result").unwrap();
    fs::write(&metadata, b"prior metadata").unwrap();
    for (i, input) in [
        "weights[1,]=5",
        "weights[1,,2]=5",
        "weights[1,2=5",
        "weights[1,2]]=5",
        "weights[1,[2]]=5",
        "weights[0,2]=5",
        "weights[1,-2]=5",
        "weights[1,:]=5",
        "weights[1,1+1]=5",
        "weights[1, 2]=5",
        "weights[1,18446744073709551616]=5",
        "weights[1,2]=5,weights[1,2]=6",
        "weights[1,2]=NaN",
        "weights[1,2]=5,",
    ]
    .iter()
    .enumerate()
    {
        let prefix = format!("invalid-{i}");
        let output = cli(&dir, &exe, &["simulate"], &prefix, &["--parameters", input]);
        assert!(!output.status.success(), "{input}: {output:?}");
        assert!(!dir.join(format!("{prefix}_res.mat")).exists());
        assert!(!dir.join(format!("{prefix}_res.json")).exists());
        assert!(
            !dir.join("last-script").exists(),
            "invalid syntax invoked backend: {input}"
        );
    }
    let duplicate = cli(
        &dir,
        &exe,
        &["simulate"],
        "cross-list",
        &[
            "--parameters",
            "weights[1,2]=5",
            "--initial",
            "weights[1,2]=6",
        ],
    );
    assert!(!duplicate.status.success(), "{duplicate:?}");
    assert!(!dir.join("last-script").exists());
    let output = cli(
        &dir,
        &exe,
        &["simulate"],
        "unknown",
        &["--parameters", "weights[2,3]=5"],
    );
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("not found in the generated model-variable inventory"));
    assert!(!dir.join("unknown_res.mat").exists());
    assert!(!dir.join("unknown_res.json").exists());
    fs::write(dir.join("run.mos"),r#"openModel("ArrayOverrides.mo"); simulateModel("ArrayOverrides(weights[2,3]=7.5)", resultFile="prior");"#).unwrap();
    let output = run(&dir, &exe, &["run-script", "run.mos"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(fs::read(sentinel).unwrap(), b"prior result");
    assert_eq!(fs::read(metadata).unwrap(), b"prior metadata");
}
