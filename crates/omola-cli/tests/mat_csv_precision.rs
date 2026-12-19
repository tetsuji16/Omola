use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use omola_core::mat::{read_csv_trajectory_file, read_trajectory_file};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let path = std::env::temp_dir().join(format!(
            "omola-mat-csv-{}-{}",
            std::process::id(),
            now.as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cli(&self, args: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_same_samples(label: &str, mat: &[f64], csv: &[f64]) {
    assert_eq!(mat.len(), csv.len(), "{label} sample count");
    for (index, (mat, csv)) in mat.iter().zip(csv).enumerate() {
        assert_eq!(
            mat.to_bits(),
            csv.to_bits(),
            "MAT-to-CSV precision loss: {label} sample {index}: {mat:.17e} != {csv:.17e}"
        );
    }
}

#[test]
#[ignore = "requires a real OpenModelica installation via PATH or OMOLA_OMC"]
fn omc_mat_export_preserves_exact_samples_and_event_multiplicity() {
    let fixture = Fixture::new();
    let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/BouncingBall.mo");
    fixture.cli(&[
        "simulate",
        "--model",
        model.to_str().unwrap(),
        "--class",
        "BouncingBall",
        "--stop-time",
        "1.75",
        "--number-of-intervals",
        "37",
        "--output",
        "Ball",
    ]);
    fixture.cli(&[
        "results",
        "export-csv",
        "Ball_res.mat",
        "--variables",
        "velocity,height",
        "--output",
        "Signals.csv",
    ]);
    let mat = read_trajectory_file(&fixture.0.join("Ball_res.mat")).unwrap();
    let signals = read_csv_trajectory_file(&fixture.0.join("Signals.csv")).unwrap();
    assert_eq!(mat.time.first(), Some(&0.0));
    assert_eq!(mat.time.last(), Some(&1.75));
    assert!(mat.time.len() >= 38);
    let velocity = mat.series("velocity").unwrap();
    let bounces = mat
        .time
        .windows(2)
        .zip(velocity.windows(2))
        .filter(|(time, v)| time[0] == time[1] && v[0] < 0.0 && v[1] > 0.0)
        .count();
    assert!(bounces > 0, "fixture must contain both states at a bounce");
    println!(
        "{} rows and {bounces} same-time bounce transitions",
        mat.time.len()
    );

    assert_same_samples("time", &mat.time, &signals.time);
    for name in ["velocity", "height"] {
        assert_same_samples(
            name,
            mat.series(name).unwrap(),
            signals.series(name).unwrap(),
        );
    }

    // Parameters are a separate assertion: the old adapter could omit them
    // before any precision comparison had a chance to run.
    fixture.cli(&[
        "results",
        "export-csv",
        "Ball_res.mat",
        "--variables",
        "velocity,height,restitution,gravity",
        "--output",
        "Ball.csv",
    ]);
    let csv = read_csv_trajectory_file(&fixture.0.join("Ball.csv")).unwrap();
    assert_same_samples("time", &mat.time, &csv.time);
    let ordered: Vec<&str> = csv.variables.iter().map(|var| var.name.as_str()).collect();
    assert_eq!(ordered, ["velocity", "height", "restitution", "gravity"]);
    for name in ordered {
        assert_same_samples(name, mat.series(name).unwrap(), csv.series(name).unwrap());
    }
    fixture.cli(&["results", "inspect", "Ball.csv"]);
}
