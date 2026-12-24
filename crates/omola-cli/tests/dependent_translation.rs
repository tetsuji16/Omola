use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "omola-dependent-build-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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
