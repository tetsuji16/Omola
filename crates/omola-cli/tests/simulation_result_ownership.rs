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
        let dir = TestDir::new("result-owner");
        fs::write(
            dir.join("Probe.mo"),
            "model Probe parameter Real p=1; output Real x=(p-2)^2; end Probe;",
        )
        .unwrap();
        fs::write(dir.join("older.csv"), "time,x\n0,0\n1,-123\n").unwrap();
        let source = dir.join("fake.rs");
        let exe = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
        fs::write(&source,r#"
use std::{env,fs,path::PathBuf};
fn main(){
 let arg=env::args().nth(1).unwrap();
 if arg=="--version" {println!("Fake OMC 1.27.1");return;}
 let script=fs::read_to_string(arg).unwrap();
 assert!(script.contains("omolaSimulationResult := simulate("));
 assert!(script.contains("print(\"\\nOMOLA_RESULT_FILE:\" + omolaSimulationResult.resultFile + \"\\n\");"));
 let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('"').next().unwrap();
 let p=script.split("-override=p=").nth(1).map(|x|x.split('"').next().unwrap().parse::<f64>().unwrap()).unwrap_or(1.);
 let mode=env::var("RESULT_MODE").unwrap();
 let older=PathBuf::from(env::var_os("OLDER_RESULT").unwrap());
 let csv=script.contains("outputFormat=\"csv\"");
 let expected=format!("{prefix}_res.{}",if csv {"csv"} else {"mat"});
 fs::write(format!("{prefix}_init.xml"),"<fmiModelDescription><ModelVariables><ScalarVariable name=\"p\" isValueChangeable=\"true\" variability=\"parameter\"><Real/></ScalarVariable></ModelVariables></fmiModelDescription>").unwrap();
 let actual=format!("time,x\n0,0\n1,{}\n",(p-2.).powi(2));
 match mode.as_str(){
    "missing-file"=>{},
    "directory"=>fs::create_dir(&expected).unwrap(),
    #[cfg(unix)]
    "symlink"=>std::os::unix::fs::symlink(&older,&expected).unwrap(),
    _ if !csv=>{fs::copy(env::var_os("FIXTURE_MAT").unwrap(),&expected).unwrap();},
    _=>fs::write(&expected,actual).unwrap(),
 }
 let absolute=env::current_dir().unwrap().join(&expected);
 // Simulate OMC's ordinary diagnostic/record lines, then the explicit
 // script marker. A note is not an assertion of this run's result path.
 if mode=="earlier-log" {println!("Earlier diagnostic: resultFile = \"{}\"",older.display());}
 if mode=="embedded-marker" {println!("Earlier diagnostic: OMOLA_RESULT_FILE:{}",older.display());}
 if mode=="earlier-empty" {println!("Earlier diagnostic: resultFile = \"\"");}
 println!("record SimulationResult\n    resultFile = \"{}\",\nend SimulationResult;",absolute.display());
 match mode.as_str(){
    "absolute"|"earlier-log"|"embedded-marker"|"earlier-empty"=>println!("OMOLA_RESULT_FILE:{}", absolute.display()),
    "forward-absolute"=>println!("OMOLA_RESULT_FILE:{}",absolute.to_string_lossy().replace('\\',"/")),
    "case-alias"=>{
       let upper=expected.to_ascii_uppercase();
       // On a case-insensitive volume, this is the same existing file.
       // A case-sensitive directory has no such equivalent spelling.
       if PathBuf::from(&upper).is_file() {println!("OMOLA_RESULT_FILE:{upper}");}
       else {println!("OMOLA_RESULT_FILE:{expected}");}
    },
    "missing-marker"=>{},
    "empty-marker"=>println!("OMOLA_RESULT_FILE:"),
    "undefined-marker"=>println!("OMOLA_RESULT_FILE:<undefined>"),
    "outside"=>println!("OMOLA_RESULT_FILE:{}",older.display()),
    "duplicate"=>println!("OMOLA_RESULT_FILE:{expected}\nOMOLA_RESULT_FILE:{expected}"),
    "conflicting"=>println!("OMOLA_RESULT_FILE:{expected}\nOMOLA_RESULT_FILE:{}",older.display()),
    "wrong-prefix"=>{
       fs::copy(&expected,"unrelated_res.csv").unwrap();
       println!("OMOLA_RESULT_FILE:unrelated_res.csv");
    },
    "wrong-extension"=>{
       fs::copy(&expected,format!("{prefix}_res.mat")).unwrap();
       println!("OMOLA_RESULT_FILE:{prefix}_res.mat");
    },
    _=>println!("OMOLA_RESULT_FILE:{expected}"),
 }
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
    fn run(&self, mode: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&self.dir)
            .env("OMOLA_OMC", &self.exe)
            .env("RESULT_MODE", mode)
            .env("OLDER_RESULT", self.dir.join("older.csv"))
            .env("FIXTURE_MAT", self.dir.join("fixture.mat"))
            .args(args)
            .output()
            .unwrap()
    }
    fn simulate(&self, mode: &str, output: &str) -> Output {
        self.run(
            mode,
            &[
                "simulate",
                "--model",
                "Probe.mo",
                "--class",
                "Probe",
                "--parameters",
                "p=2",
                "--result-format",
                "csv",
                "--output",
                output,
            ],
        )
    }
    fn assert_decoy_unchanged(&self) {
        assert_eq!(
            fs::read(self.dir.join("older.csv")).unwrap(),
            b"time,x\n0,0\n1,-123\n"
        );
    }
}

#[test]
fn actual_cli_uses_the_unique_result_for_both_simulate_and_sweep() {
    let f = Fixture::new();
    for mode in [
        "relative",
        "absolute",
        "forward-absolute",
        "case-alias",
        "earlier-log",
        "embedded-marker",
        "earlier-empty",
    ] {
        let output = format!("space dir/{mode}");
        let out = f.simulate(mode, &output);
        assert!(out.status.success(), "{mode}: {out:?}");
        let result = f.dir.join(format!("{output}_res.csv"));
        assert_eq!(
            fs::read_to_string(&result).unwrap().lines().last(),
            Some("1,0"),
            "{mode}"
        );
        let sidecar: serde_json::Value =
            serde_json::from_slice(&fs::read(result.with_extension("json")).unwrap()).unwrap();
        assert_eq!(
            PathBuf::from(sidecar["output_result_file"].as_str().unwrap()),
            result
        );
    }
    let out = f.run(
        "earlier-log",
        &[
            "sweep",
            "--model",
            "Probe.mo",
            "--class",
            "Probe",
            "--parameter",
            "p=0,1,2",
            "--result-format",
            "csv",
            "--output",
            "sweep",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(f.dir.join("sweep/sweep.json")).unwrap()).unwrap();
    for (i, value) in [4, 1, 0].into_iter().enumerate() {
        let row = &summary["runs"][i];
        assert_eq!(row["status"], "ok");
        assert_eq!(
            fs::read_to_string(row["result_file"].as_str().unwrap())
                .unwrap()
                .lines()
                .last()
                .unwrap(),
            format!("1,{value}")
        );
    }
    f.assert_decoy_unchanged();
}

#[test]
fn ambiguous_or_unowned_result_never_publishes_a_trajectory() {
    let f = Fixture::new();
    let modes = [
        "missing-marker",
        "empty-marker",
        "undefined-marker",
        "outside",
        "duplicate",
        "conflicting",
        "wrong-prefix",
        "wrong-extension",
        "missing-file",
        "directory",
    ];
    for mode in modes
        .into_iter()
        .chain(if cfg!(unix) { Some("symlink") } else { None })
    {
        let output = format!("bad/{mode}");
        let out = f.simulate(mode, &output);
        assert!(!out.status.success(), "{mode}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("simulation result"),
            "{mode}: {out:?}"
        );
        assert!(!f.dir.join(format!("{output}_res.csv")).exists(), "{mode}");
        assert!(!f.dir.join(format!("{output}_res.json")).exists(), "{mode}");
    }
    f.assert_decoy_unchanged();
}

#[test]
fn mat_and_explicit_result_name_preserve_owned_bytes_and_sidecar() {
    use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
    let f = Fixture::new();
    let fixture = TrajectoryResult {
        variables: [("time", false), ("p", true), ("x", false)]
            .into_iter()
            .map(|(name, is_parameter)| ResultVariable {
                name: name.into(),
                description: String::new(),
                is_parameter,
            })
            .collect(),
        time: vec![0.0, 1.0],
        values: vec![vec![0.0, 1.0], vec![2.0, 2.0], vec![0.0, 0.0]],
    };
    let bytes = write_trajectory(&fixture).unwrap();
    fs::write(f.dir.join("fixture.mat"), &bytes).unwrap();
    for (mode, output, custom) in [
        ("relative", "mat default/Probe", false),
        ("forward-absolute", "mat custom/Probe", true),
    ] {
        let mut args = vec![
            "simulate",
            "--model",
            "Probe.mo",
            "--class",
            "Probe",
            "--parameters",
            "p=2",
            "--output",
            output,
        ];
        if custom {
            args.extend(["--result-format", "mat", "--result-file", "chosen"]);
        }
        let out = f.run(mode, &args);
        assert!(out.status.success(), "{out:?}");
        let result = if custom {
            f.dir.join("mat custom/chosen.mat")
        } else {
            f.dir.join("mat default/Probe_res.mat")
        };
        assert_eq!(fs::read(&result).unwrap(), bytes);
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(result.with_extension("json")).unwrap()).unwrap();
        assert_eq!(
            PathBuf::from(metadata["output_result_file"].as_str().unwrap()),
            result
        );
    }
    assert_eq!(fs::read(f.dir.join("fixture.mat")).unwrap(), bytes);
    f.assert_decoy_unchanged();
}
