mod support;
use support::TestDir;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Dir(TestDir);
impl Dir {
    fn new() -> Self {
        Self(TestDir::new("dependent-build"))
    }
}
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/compat/fixtures")
        .join(name)
}
#[test]
fn dependency_options_are_checked_before_build() {
    let dir = Dir::new();
    let output = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir.0)
        .args([
            "translate",
            "--class",
            "TranslationStudy.DependentBuild",
            "--model",
        ])
        .arg(fixture("DependentBuild.mo"))
        .args(["--dependency", "no-file.mo", "--output", "out"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("dependency file is not readable"),
        "{output:?}"
    );
    assert!(!dir.0.join("out").exists());
}
#[test]
#[ignore = "requires real OpenModelica and MSL 4.1.0"]
fn dependent_translation_outputs_executable_without_simulation_then_runs_analytic_model() {
    let dir = Dir::new();
    let build = dir.0.join("build with spaces");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir.0)
            .args([
                "translate",
                "--class",
                "TranslationStudy.DependentBuild",
                "--model",
            ])
            .arg(fixture("DependentBuild.mo"))
            .arg("--dependency")
            .arg(fixture("TranslationDependency.mo"))
            .arg("--dependency")
            .arg(fixture("TranslationConstants.mo"))
            .args(["--library", "Modelica=4.1.0", "--output"])
            .arg(&build)
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let artifact = |prefix: &str| {
        PathBuf::from(
            stdout
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap(),
        )
    };
    let exe = artifact("Executable: ");
    let init = artifact("Init file: ");
    assert_eq!(
        artifact("Directory: ").canonicalize().unwrap(),
        exe.parent().unwrap().canonicalize().unwrap()
    );
    assert_eq!(
        exe.file_name().unwrap().to_str().unwrap(),
        if cfg!(windows) {
            "TranslationStudy.DependentBuild.exe"
        } else {
            "TranslationStudy.DependentBuild"
        }
    );

    assert!(exe.is_file() && init.is_file());
    assert!(fs::read_to_string(&init)
        .unwrap()
        .contains("fmiModelDescription"));
    let actual_build = exe.parent().unwrap();
    assert_eq!(
        actual_build.parent().unwrap().canonicalize().unwrap(),
        build.canonicalize().unwrap()
    );
    assert!(fs::read_dir(actual_build).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with("_res.mat")));
    // Rebuilding deterministic artifacts is legitimate: both must be rewritten, not just named.
    let first_bytes = fs::read(&exe).unwrap();
    let repeated = run();
    assert!(repeated.status.success(), "{repeated:?}");
    let repeated_stdout = String::from_utf8(repeated.stdout).unwrap();
    let second = PathBuf::from(
        repeated_stdout
            .lines()
            .find_map(|line| line.strip_prefix("Executable: "))
            .unwrap(),
    );
    assert_ne!(exe, second);
    assert_eq!(first_bytes, fs::read(&exe).unwrap());
    let actual_build = exe.parent().unwrap();
    assert_eq!(
        actual_build.parent().unwrap().canonicalize().unwrap(),
        build.canonicalize().unwrap()
    );
    let result = actual_build.join("explicit-run.mat");
    assert!(!result.exists());
    let actual = Command::new(&exe)
        .current_dir(actual_build)
        .arg("-r=explicit-run.mat")
        .output()
        .unwrap();
    assert!(actual.status.success(), "{actual:?}");
    let trajectory = omola_core::mat::read_trajectory_file(&result).unwrap();
    assert_eq!(trajectory.time.first(), Some(&0.0));
    assert_eq!(trajectory.time.last(), Some(&1.0));
    for (t, x) in trajectory.time.iter().zip(trajectory.series("x").unwrap()) {
        assert!((x - (1.0 + 2.0 * t)).abs() < 1e-8, "x={x} at t={t}");
    }
}

#[test]
fn standalone_translation_retains_compiler_diagnostics_on_success() {
    let dir = Dir::new();
    let fake_source = dir.0.join("fake.rs");
    let fake = dir.0.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    fs::write(&fake_source,r#"
use std::{env,fs,path::PathBuf};
fn main() {
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {println!("Fake OMC 1.0");return;}
    let script=fs::read_to_string(arg).unwrap();
    assert!(script.contains("buildModel(TranslationStudy.DependentBuild)"));
    assert!(!script.contains("simulate("));
    let cwd=script.lines().filter_map(|line|line.strip_prefix("cd(\"").and_then(|line|line.strip_suffix("\");"))).last().unwrap().replace("\\\\","\\").replace("\\\"","\"");
    let build=PathBuf::from(cwd);
    let class="TranslationStudy.DependentBuild";
    let exe=if cfg!(windows){format!("{class}.exe")}else{class.to_owned()};
    let init=format!("{class}_init.xml");
    fs::copy(env::current_exe().unwrap(),build.join(&exe)).unwrap();
    fs::write(build.join(&init),format!("<fmiModelDescription modelName=\"{class}\"><ModelVariables/></fmiModelDescription>")).unwrap();
    let mode=env::var("DIAGNOSTIC_TEST_MODE").unwrap();
    let ending=if mode=="lf" {"\n"} else {"\r\n"};
    let diagnostic=match mode.as_str(){
      "error"=>"Error: dependent translation failure sentinel",
      "none"=>"",
      _=>"Warning: dependent translation diagnostic sentinel",
    };
    if matches!(mode.as_str(),"decoy"|"missing") {
        print!("OMOLA_TRANSLATE_ERRORS{ending}Warning: prelude decoy{ending}");
    }
    if mode=="reversed" {
        print!("OMOLA_TRANSLATE_INIT:{init}{ending}OMOLA_TRANSLATE_EXECUTABLE:{exe}{ending}");
    } else {
        print!("OMOLA_TRANSLATE_EXECUTABLE:{exe}{ending}");
        if mode=="between" {
            print!("OMOLA_TRANSLATE_ERRORS{ending}Warning: interposed decoy{ending}");
        }
        print!("OMOLA_TRANSLATE_INIT:{init}{ending}");
    }
    if mode!="missing" {
        print!("OMOLA_TRANSLATE_ERRORS{ending}{diagnostic}{ending}");
    }
    if mode=="later" {
        print!("OMOLA_TRANSLATE_ERRORS{ending}Notification: marker-like raw diagnostic{ending}");
    }
}
"#).unwrap();
    assert!(Command::new("rustc")
        .arg(fake_source)
        .arg("-o")
        .arg(&fake)
        .status()
        .unwrap()
        .success());
    for mode in [
        "crlf", "lf", "none", "error", "decoy", "missing", "between", "reversed", "later",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir.0)
            .env("OMOLA_OMC", &fake)
            .env("DIAGNOSTIC_TEST_MODE", mode)
            .args([
                "translate",
                "--class",
                "TranslationStudy.DependentBuild",
                "--model",
            ])
            .arg(fixture("DependentBuild.mo"))
            .args(["--dependency"])
            .arg(fixture("TranslationDependency.mo"))
            .args(["--dependency"])
            .arg(fixture("TranslationConstants.mo"))
            .args(["--library", "Modelica=4.1.0", "--output", mode])
            .output()
            .unwrap();
        if mode == "error" {
            assert!(!output.status.success(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("Error: dependent translation failure sentinel"),
                "{output:?}"
            );
            assert!(
                !String::from_utf8_lossy(&output.stdout).contains("Translation: succeeded"),
                "{output:?}"
            );
            continue;
        }
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("Translation: succeeded"), "{stdout}");
        assert!(
            stdout.contains("Executable: ")
                && stdout.contains("Init file: ")
                && stdout.contains("Directory: "),
            "{stdout}"
        );
        if matches!(mode, "none" | "missing" | "reversed") {
            assert_eq!(stdout.lines().count(), 5, "{stdout}");
        } else if mode == "later" {
            assert!(stdout.ends_with("Warning: dependent translation diagnostic sentinel\r\nOMOLA_TRANSLATE_ERRORS\r\nNotification: marker-like raw diagnostic\n"), "{stdout}");
        } else {
            assert!(
                stdout.ends_with("Warning: dependent translation diagnostic sentinel\n"),
                "{stdout}"
            );
        }
        assert!(
            !stdout.contains("prelude decoy") && !stdout.contains("interposed decoy"),
            "{stdout}"
        );
        assert!(
            !stdout.contains("OMOLA_TRANSLATE_EXECUTABLE:")
                && !stdout.contains("OMOLA_TRANSLATE_INIT:"),
            "{stdout}"
        );
        if mode != "later" {
            assert!(!stdout.contains("OMOLA_TRANSLATE_ERRORS"), "{stdout}");
        }
    }
}
