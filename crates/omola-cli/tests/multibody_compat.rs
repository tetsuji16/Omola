use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};
fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/compat/numerical")
        .join(name)
}
fn run(path: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .args(["compat", "run", "--manifest"])
        .arg(path)
        .args(["--format", "json"])
        .output()
        .unwrap()
}
fn report(path: &Path, success: bool) -> Value {
    let result = run(path);
    assert_eq!(result.status.success(), success, "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}
struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "omola-multibody-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        for name in [
            "TorqueFreeRotor.mo",
            "TorqueFreeRotor.csv",
            "multibody.toml",
        ] {
            fs::copy(fixture_path(name), path.join(name)).unwrap();
        }
        Self(path)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reference_samples_are_closed_form_and_include_full_rotation() {
    let data =
        omola_core::mat::read_csv_trajectory_file(&fixture_path("TorqueFreeRotor.csv")).unwrap();
    assert_eq!(data.time.len(), 9);
    assert_eq!(data.time.first(), Some(&0.0));
    assert_eq!(data.time.last(), Some(&5.0));
    for (i, t) in data.time.iter().enumerate() {
        let theta = 0.2 + 1.5 * t;
        let expected = [
            ("angle", theta),
            ("angularSpeed", 1.5),
            ("positionX", 0.4 * theta.cos()),
            ("positionY", 0.4 * theta.sin()),
            ("positionZ", 0.0),
            ("velocityX", -0.6 * theta.sin()),
            ("velocityY", 0.6 * theta.cos()),
        ];
        for (name, want) in expected {
            assert!(
                (data.series(name).unwrap()[i] - want).abs() < 1e-14,
                "{name} at t={t}"
            );
        }
    }
    assert!(data.series("angle").unwrap().last().unwrap() > &std::f64::consts::TAU);
}
#[test]
fn unsupported_declared_solver_is_an_invalid_manifest() {
    let dir = Dir::new();
    let path = dir.0.join("multibody.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        manifest.replace("solver = \"dassl\"", "solver = \"not-a-solver\""),
    )
    .unwrap();
    let result = run(&path);
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("unsupported OpenModelica integration method"),
        "{result:?}"
    );
}

#[test]
fn skipped_solver_request_is_not_an_observed_solver() {
    let dir = Dir::new();
    let path = dir.0.join("multibody.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        manifest.replace(
            "expected = \"pass\"",
            "expected = \"skip\"\nskip_reason = \"control fixture\"",
        ),
    )
    .unwrap();
    let result = report(&path, true);
    assert_eq!(result["totals"]["skip"], 1);
    let f = &result["fixtures"][0];
    assert_eq!(f["requested_solver"], "dassl");
    assert!(f["solver"].is_null(), "{f}");
}
#[test]
#[ignore = "requires real OpenModelica and MSL 4.1.0"]
fn real_multibody_declared_solver_library_and_numeric_oracle() {
    let dir = Dir::new();
    let path = dir.0.join("multibody.toml");
    let original = fs::read_to_string(&path).unwrap();
    let result = report(&path, true);
    assert_eq!(
        result["totals"],
        serde_json::json!({"pass":1,"fail":0,"skip":0})
    );
    let f = &result["fixtures"][0];
    assert_eq!(f["solver"], "dassl", "{f}");
    assert_eq!(f["requested_solver"], "dassl", "{f}");
    assert_eq!(f["libraries"], serde_json::json!(["Modelica 4.1.0"]));
    assert_eq!(result["dymola_evidence"], "not-measured");
    assert_eq!(f["numeric_comparison"]["time_samples_checked"], 9);
    assert_eq!(f["numeric_comparison"]["values_compared"], 63);
    println!(
        "measured {}: {}",
        result["omc_version"], f["numeric_comparison"]
    );
    // A wrong library version must not pass using another installed Modelica.
    fs::write(
        &path,
        original.replace("Modelica 4.1.0", "Modelica 99.99.99"),
    )
    .unwrap();
    let wrong = report(&path, false);
    assert_eq!(wrong["totals"]["fail"], 1);
    assert_eq!(wrong["fixtures"][0]["requested_solver"], "dassl");
    assert!(wrong["fixtures"][0]["solver"].is_null(), "{wrong}");
    assert!(
        wrong["fixtures"][0]["message"]
            .as_str()
            .unwrap()
            .contains("exact library Modelica 99.99.99"),
        "{wrong}"
    );
    // A 0.1 rad physical initial-angle perturbation must fail against the unchanged
    // closed-form oracle, including both angular and Cartesian state.
    fs::write(&path, &original).unwrap();
    let model = dir.0.join("TorqueFreeRotor.mo");
    let reference = fs::read_to_string(&model).unwrap();
    assert!(reference.contains("phi(start=0.2"));
    fs::write(&model, reference.replace("phi(start=0.2", "phi(start=0.3")).unwrap();
    let changed = report(&path, false);
    assert_eq!(changed["totals"]["fail"], 1);
    let message = changed["fixtures"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("failing sampled interval")
            && message.contains("angle")
            && message.contains("positionX"),
        "{message}"
    );
}
