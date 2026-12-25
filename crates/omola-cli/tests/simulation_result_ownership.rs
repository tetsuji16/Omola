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
 assert!(!script.contains("OMOLA_RESULT_FILE:"));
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
 if mode=="display-alias" {
    let alias=format!("{}/./{expected}",env::current_dir().unwrap().to_string_lossy().replace('\\',"/"));
    let before=format!("Note 日本語: current backend result {alias}; filename {expected}\r\nrecord SimulationResult\r\n    resultFile = ");
    let after=format!(",\r\n    simulationOptions = \"stopTime = 1.0, result note {expected}\",\r\n    messages = \"LOG_SUCCESS: generated {alias}; filename {expected}\r\nsecond line with quote \\\"{expected}\\\"\",\r\n    timeTotal = 0.5\r\nend SimulationResult;\r\nNote: diagnostic path {alias}\r\n");
    fs::write(env::var_os("DISPLAY_BEFORE").unwrap(),&before).unwrap();
    fs::write(env::var_os("DISPLAY_AFTER").unwrap(),&after).unwrap();
    print!("{before}\"{alias}\"{after}");
    return;
 }
 // Native 1.27.1 prints the complete record (no explicit marker). Keep
 // any diagnostic-like text from earlier output distinct from that record.
 if mode=="earlier-log" {println!("Earlier diagnostic: resultFile = \"{}\"",older.display());}
 if mode=="embedded-marker" {println!("Earlier diagnostic: OMOLA_RESULT_FILE:{}",older.display());}
 if mode=="earlier-empty" {println!("Earlier diagnostic: resultFile = \"\"");}
 if mode=="quoted-outer" {
    println!("\"A standalone multiline scripting value:\nrecord SimulationResult\n    resultFile = \\\"{}\\\"\nend SimulationResult;\n\"",older.to_string_lossy().replace('\\',"/"));
 }
 if mode=="unrelated-record" {
    println!("record OtherRecord\n    resultFile = \"{}\",\n    message = \"Note in unrelated record:\nrecord SimulationResult\nend SimulationResult;\n\"\nend OtherRecord;",older.to_string_lossy().replace('\\',"/"));
 }
 let reported=match mode.as_str(){
    "relative"=>expected.clone(),
    "case-alias"=>{
       let upper=expected.to_ascii_uppercase();
       if PathBuf::from(&upper).is_file() {upper} else {expected.clone()}
    },
    "outside"=>older.to_string_lossy().replace('\\',"/"),
    "wrong-prefix"=>{
       fs::copy(&expected,"unrelated_res.csv").unwrap();
       "unrelated_res.csv".into()
    },
    "wrong-extension"=>{
       fs::copy(&expected,format!("{prefix}_res.mat")).unwrap();
       format!("{prefix}_res.mat")
    },
    "empty-file"=>String::new(),
    "undefined-file"=>"<undefined>".into(),
    "escaped-windows"=>absolute.to_string_lossy().replace('\\',"\\\\"),
    _=>absolute.to_string_lossy().replace('\\',"/"),
 };
 let record=|path:&str, extra:&str| {
    // Physical Linux/Windows CI log shape: quoted options and multiline
    // messages followed by numeric timings, with no OMOLA_RESULT_FILE.
    format!("true\nfalse\ntrue\n\nrecord SimulationResult\n    resultFile = \"{}\",\n    simulationOptions = \"startTime = 0.0, stopTime = 1.0, fileNamePrefix = '{}', outputFormat = '{}'\",\n    messages = \"LOG_SUCCESS       | info    | The initialization finished successfully without homotopy method.\nLOG_SUCCESS       | info    | The simulation finished successfully.\n{}\",\n    timeFrontend = 0.001,\n    timeBackend = 0.002,\n    timeSimCode = 4.9e-4,\n    timeTemplates = 0.001,\n    timeCompile = 0.4,\n    timeSimulation = 0.01,\n    timeTotal = 0.5\nend SimulationResult;",path,prefix,if csv {"csv"} else {"mat"},extra)
 };
 match mode.as_str(){
    "missing-record"=>println!("resultFile = \"{reported}\"\nOMOLA_RESULT_FILE:{reported}"),
    "duplicate"=>println!("{}\n{}",record(&reported,""),record(&reported,"")),
    "conflicting"=>println!("{}\n{}",record(&older.to_string_lossy().replace('\\',"/"),""),record(&reported,"")),
    "unfinished-record"=>println!("{}",record(&reported,"").replace("end SimulationResult;","")),
    "duplicate-field"=>println!("{}",record(&reported,"").replace("    simulationOptions =", &format!("    resultFile = \"{reported}\",\n    simulationOptions ="))),
    "missing-field"=>println!("{}",record(&reported,"").replace("resultFile =", "otherField =")),
    "malformed-field"=>println!("{}",record(&reported,"").replace("    timeTotal = 0.5","    timeTotal = 0.5 resultFile = \"extra.mat\"")),
    "missing-separator"=>println!("{}",record(&reported,"").replace("timeFrontend = 0.001,","timeFrontend = 0.001")),
    "unquoted-field"=>println!("{}",record(&reported,"").replace(&format!("resultFile = \"{reported}\""),&format!("resultFile = {reported}"))),
    "malformed-quote"=>println!("{}",record(&reported,"").replace(&format!("resultFile = \"{reported}\""),&format!("resultFile = \"{reported}"))),
    "quoted-decoy"=>println!("{}",record(&reported, &format!("quoted diagnostic contains a quote: \\\"\nresultFile = \\\"{}\\\"\nend SimulationResult;\nrecord SimulationResult\n",older.to_string_lossy().replace('\\',"/")))),
    _=>println!("{}",record(&reported,"")),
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
            .env("DISPLAY_BEFORE", self.dir.join("display-before.txt"))
            .env("DISPLAY_AFTER", self.dir.join("display-after.txt"))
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
        "unrelated-record",
        "quoted-outer",
        "quoted-decoy",
        "escaped-windows",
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
        assert!(sidecar["solver_settings"]
            .as_str()
            .unwrap()
            .contains("stopTime = 1.0"));
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("The simulation finished successfully.")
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
        "missing-record",
        "empty-file",
        "undefined-file",
        "unfinished-record",
        "duplicate-field",
        "missing-field",
        "malformed-field",
        "missing-separator",
        "unquoted-field",
        "malformed-quote",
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

#[test]
fn pinned_omc_native_record_without_extra_marker_is_successful() {
    let f = Fixture::new();
    let out = f.simulate("native-record-only", "native");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(f.dir.join("native_res.csv"))
            .unwrap()
            .lines()
            .last(),
        Some("1,0")
    );
}

#[test]
fn printed_result_file_rewrites_only_owned_field_and_preserves_raw_diagnostics() {
    let f = Fixture::new();
    let output_dir = if cfg!(windows) {
        "display space"
    } else {
        "display quote\" slash\\ tab\t"
    };
    // Deliberately pass a forward slash to exercise mixed path separators on Windows.
    let output = format!("{output_dir}/Probe");
    let actual = f.simulate("display-alias", &output);
    assert!(actual.status.success(), "{actual:?}");
    // The published file has a native separator before its basename. Construct
    // the expected destination from independent path components, not the CLI spelling.
    let result = f.dir.join(output_dir).join("Probe_res.csv");
    let metadata = result.with_extension("json");
    assert_eq!(fs::read(&result).unwrap(), b"time,x\n0,0\n1,0\n");
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    assert_eq!(
        PathBuf::from(json["output_result_file"].as_str().unwrap()),
        result
    );
    let before = fs::read_to_string(f.dir.join("display-before.txt")).unwrap();
    let after = fs::read_to_string(f.dir.join("display-after.txt")).unwrap();
    let destination = result
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\t', "\\t");
    // Fake compiler independently records the original prefix/suffix bytes,
    // including repeated private-path/filename mentions, Unicode and CRLF.
    // Only the resultFile scalar between them may change.
    let expected = format!(
        "Fake OMC 1.27.1\nResult: {}\nRun metadata: {}\n{before}\"{destination}\"{after}",
        result.display(),
        metadata.display()
    );
    assert_eq!(String::from_utf8(actual.stdout).unwrap(), expected);
    let settings = after
        .split_once("simulationOptions = \"")
        .unwrap()
        .1
        .split_once('"')
        .unwrap()
        .0;
    assert_eq!(json["solver_settings"], settings);
    f.assert_decoy_unchanged();
}
