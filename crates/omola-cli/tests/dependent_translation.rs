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
#[ignore = "requires the pinned real OpenModelica 1.27.1 compiler with FMI export support"]
fn fmi1_model_exchange_real_translation_produces_a_legacy_description() {
    // The Linux and Windows OMC CI run this ignored test target with the
    // pinned 1.27.1 compiler. Exercise real artifact creation,
    // never execute its binary and do not claim numerical equivalence.
    use std::io::Read;
    let dir = Dir::new();
    let source = dir.0.join("Fmi1Probe.mo");
    let fmu = dir.0.join("legacy-me.fmu");
    fs::write(&source,"model Fmi1Probe\n output Real x(start=2, fixed=true);\n equation der(x)=3;\nend Fmi1Probe;\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir.0)
        .args(["fmi", "export", "--model"])
        .arg(&source)
        .args([
            "--class",
            "Fmi1Probe",
            "--version",
            "1.0",
            "--type",
            "me",
            "--output",
        ])
        .arg(&fmu)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "real FMI 1.0 ME export failed: {output:?}"
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(fmu.with_extension("json")).unwrap()).unwrap();
    let version = meta["omc_version"]
        .as_str()
        .expect("recorded compiler version");
    assert!(
        version
            .split_whitespace()
            .any(|token| token.trim_start_matches('v') == "1.27.1"),
        "expected pinned compiler, got {version}"
    );
    assert_eq!(meta["fmi_version"], "1.0");
    assert_eq!(meta["fmu_type"], "me");
    assert_eq!(meta["class"], "Fmi1Probe");
    assert_eq!(
        meta["build_options"],
        serde_json::json!(["version=1.0", "fmuType=me"])
    );
    // Independently inspect the artifact's actual legacy declaration, not
    // just the CLI success/metadata. FMI for ME 1.0 §3.1 defines the root
    // modelIdentifier; a later-version or Co-Simulation child is incorrect.
    let mut archive = zip::ZipArchive::new(fs::File::open(&fmu).unwrap()).unwrap();
    let mut xml = String::new();
    archive
        .by_name("modelDescription.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let root = doc.root_element();
    assert_eq!(root.tag_name().name(), "fmiModelDescription");
    assert_eq!(root.tag_name().namespace(), None);
    assert_eq!(root.attribute("fmiVersion"), Some("1.0"));
    assert!(root
        .attribute("modelIdentifier")
        .is_some_and(|identifier| !identifier.is_empty()));
    assert!(!root
        .children()
        .filter(roxmltree::Node::is_element)
        .any(|child| matches!(
            child.tag_name().name(),
            "Implementation" | "CoSimulation" | "ModelExchange" | "ScheduledExecution"
        )));
    // Both required OMC integration legs use 64-bit hosts. FMI 1.0
    // specifies the platform directory and platform library suffix.
    let (platform, suffix) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("binaries/linux64/", ".so"),
        ("windows", "x86_64") => ("binaries/win64/", ".dll"),
        (os, arch) => {
            panic!("this pinned real OMC test supports Linux/Windows x86_64; got {os}/{arch}")
        }
    };
    let library = archive
        .file_names()
        .find(|name| name.starts_with(platform) && name.ends_with(suffix))
        .expect("the real compiler must produce a host-platform library")
        .to_owned();
    assert!(
        archive.by_name(&library).unwrap().size() > 0,
        "platform library must be nonempty"
    );
    let validation = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir.0)
        .args(["fmi", "validate"])
        .arg(&fmu)
        .output()
        .unwrap();
    assert!(validation.status.success(), "{validation:?}");
    let stdout = String::from_utf8_lossy(&validation.stdout);
    assert!(stdout.contains("FMI version: 1.0"));
    assert!(stdout.contains("Interfaces: Model Exchange"));
    println!("Verified generated FMI 1.0 Model Exchange archive and legacy description using {version}; binary was not executed");
}
