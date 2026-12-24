use omola_core::mat::read_csv_trajectory_file;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::SystemTime,
};
struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "omola-scalar-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let result = self.run(args);
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn selected_finite_scalars_or_diagnostic_with_original_unchanged() {
    let dir = Dir::new();
    let file = dir.0.join("samples.csv");
    let bytes=b"time,x,y\n0,3,0\n1,1.0000000000000002,4\n1,1.0000000000000002,5\n1,1.0000000000000002,4\n";
    fs::write(&file, bytes).unwrap();
    let read = |names| {
        dir.run(&[
            "results",
            "scalar-start",
            "samples.csv",
            "--variables",
            names,
        ])
    };
    let ok = read("x");
    assert!(ok.status.success(), "{ok:?}");
    let data: serde_json::Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(data["initial"], "x=1.0000000000000002");
    assert_eq!(data["start_time"], "1");
    for (names, msg) in [
        ("y", "ambiguous final event"),
        ("missing", "unknown variable"),
        ("x,x", "repeated"),
        ("time", "time is returned separately"),
    ] {
        let r = read(names);
        assert!(!r.status.success());
        assert!(String::from_utf8_lossy(&r.stderr).contains(msg), "{r:?}");
    }
    assert_eq!(fs::read(file).unwrap(), bytes);
}
#[test]
#[ignore = "requires real OpenModelica"]
fn explicit_scalar_restart_matches_full_and_analytic_linear_motion() {
    let dir = Dir::new();
    fs::write(
        dir.0.join("Drift.mo"),
        "model Drift\nReal x(start=2,fixed=true);\nequation der(x)=3;\nend Drift;\n",
    )
    .unwrap();
    let sim = |name: &str, start: &str, stop: &str, initial: Option<&str>| {
        let mut args = vec![
            "simulate",
            "--model",
            "Drift.mo",
            "--class",
            "Drift",
            "--start-time",
            start,
            "--stop-time",
            stop,
            "--output",
            name,
            "--result-format",
            "csv",
            "--output-interval",
            "0.25",
        ];
        if let Some(i) = initial {
            args.extend(["--initial", i]);
        }
        dir.ok(&args);
    };
    sim("full", "0", "2", None);
    sim("first", "0", "1", None);
    let first = dir.0.join("first_res.csv");
    let bytes = fs::read(&first).unwrap();
    let handoff: serde_json::Value = serde_json::from_str(&dir.ok(&[
        "results",
        "scalar-start",
        "first_res.csv",
        "--variables",
        "x",
    ]))
    .unwrap();
    sim(
        "second",
        handoff["start_time"].as_str().unwrap(),
        "2",
        Some(handoff["initial"].as_str().unwrap()),
    );
    let full = read_csv_trajectory_file(&dir.0.join("full_res.csv")).unwrap();
    let second = read_csv_trajectory_file(&dir.0.join("second_res.csv")).unwrap();
    assert_eq!(second.time.first(), Some(&1.));
    assert_eq!(second.time.last(), Some(&2.));
    for t in [1., 1.25, 1.5, 1.75, 2.] {
        for run in [&full, &second] {
            let i = run.time.iter().position(|x| *x == t).unwrap();
            assert!((run.series("x").unwrap()[i] - (2. + 3. * t)).abs() < 1e-7);
        }
    }
    assert_eq!(fs::read(first).unwrap(), bytes);
}

#[test]
fn mat_backed_inputs_preserve_requested_order_and_reject_known_parameters() {
    use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
    let dir = Dir::new();
    let variables = ["time", "b", "a", "p"]
        .map(|name| ResultVariable {
            name: name.to_owned(),
            description: String::new(),
            is_parameter: name == "p",
        })
        .to_vec();
    let data = TrajectoryResult {
        variables,
        time: vec![0., 2.],
        values: vec![vec![0., 2.], vec![4., 7.], vec![3., 5.], vec![8., 8.]],
    };
    let bytes = write_trajectory(&data).unwrap();
    for path in ["prior.mat", "prior.dsres"] {
        let target = dir.0.join(path);
        fs::write(&target, &bytes).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&dir.ok(&["results", "scalar-start", path, "--variables", "a,b"]))
                .unwrap();
        assert_eq!(json["initial"], "a=5,b=7");
        let r = dir.run(&["results", "scalar-start", path, "--variables", "p"]);
        assert!(!r.status.success());
        assert!(String::from_utf8_lossy(&r.stderr).contains("parameter `p`"));
        assert_eq!(fs::read(target).unwrap(), bytes);
    }
}

#[test]
fn malformed_mat_time_and_fractional_indices_never_become_restart_arguments() {
    use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
    let dir = Dir::new();
    // x is also monotonic, so a time-grid check alone cannot spot the wrong clock.
    let data = TrajectoryResult {
        variables: ["time", "temp", "x"]
            .map(|n| ResultVariable {
                name: n.into(),
                description: String::new(),
                is_parameter: false,
            })
            .to_vec(),
        time: vec![0., 2.],
        values: vec![vec![0., 2.], vec![3., 4.], vec![7., 11.]],
    };
    let original = write_trajectory(&data).unwrap();
    let info = original
        .windows(9)
        .position(|v| v == b"dataInfo\0")
        .unwrap()
        + 9;
    let name = original.windows(5).position(|v| v == b"name\0").unwrap() + 5;
    let test = |bytes: Vec<u8>, diagnostic: &str| {
        let file = dir.0.join("bad.mat");
        fs::write(&file, &bytes).unwrap();
        let result = dir.run(&["results", "scalar-start", "bad.mat", "--variables", "x"]);
        assert!(!result.status.success(), "{result:?}");
        assert!(result.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{result:?}"
        );
        assert_eq!(fs::read(file).unwrap(), bytes);
    };
    let mut bad = original.clone();
    bad[info..info + 4].copy_from_slice(&2_i32.to_le_bytes());
    bad[info + 4..info + 8].copy_from_slice(&3_i32.to_le_bytes());
    test(bad, "actual abscissa");
    let mut bad = original.clone();
    bad[name + 4..name + 8].copy_from_slice(b"time");
    test(bad, "exactly one");
    let mut bad = original.clone();
    bad[name..name + 4].copy_from_slice(b"none");
    test(bad, "exactly one");
    let mut bad = original.clone();
    bad[info + 36..info + 40].copy_from_slice(&(-1_i32).to_le_bytes());
    test(bad, "aliases the abscissa");
    let mut bad = original;
    bad[info - 29..info - 25].copy_from_slice(&10_i32.to_le_bytes());
    let (slots, _) = bad[info..info + 48].as_chunks_mut::<4>();
    for (i, slot) in slots.iter_mut().enumerate() {
        let value = if i == 9 {
            3.5
        } else {
            i32::from_le_bytes(*slot) as f32
        };
        slot.copy_from_slice(&value.to_le_bytes());
    }
    test(bad, "nonintegral");
}
