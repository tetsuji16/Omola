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
    // Use actual OMC event samples as an independent oracle for D11.
    let event = mat
        .time
        .windows(2)
        .zip(velocity.windows(2))
        .position(|(t, v)| t[0] == t[1] && v[0] < 0. && v[1] > 0.)
        .unwrap();
    let t = mat.time[event];
    let first = mat.time.iter().position(|&x| x == t).unwrap();
    let last = mat.time.iter().rposition(|&x| x == t).unwrap();
    let query_time = t.to_string();
    for (side, expected) in [("before", velocity[first]), ("after", velocity[last])] {
        for input in ["Ball_res.mat", "Ball.csv"] {
            let output = format!("{input}-{side}.csv");
            fixture.cli(&[
                "results",
                "query",
                input,
                "--variables",
                "velocity",
                "--output",
                &output,
                "--at",
                &query_time,
                "--event-side",
                side,
            ]);
            let queried = read_csv_trajectory_file(&fixture.0.join(output)).unwrap();
            assert_same_samples(
                "OMC event query",
                &[expected],
                queried.series("velocity").unwrap(),
            );
        }
    }
}

#[test]
fn dsres_suffix_dispatches_by_mat_content_across_result_commands() {
    use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
    let fixture = Fixture::new();
    let data = TrajectoryResult {
        variables: vec![
            ResultVariable {
                name: "time".into(),
                description: "Time [s]".into(),
                is_parameter: false,
            },
            ResultVariable {
                name: "state".into(),
                description: "velocity [m/s]".into(),
                is_parameter: false,
            },
        ],
        time: vec![0.0, 0.5, 0.5, 1.0],
        values: vec![vec![0.0, 0.5, 0.5, 1.0], vec![1.25, -2.5, 2.0, 0.125]],
    };
    fs::write(
        fixture.0.join("event.DSRES"),
        write_trajectory(&data).unwrap(),
    )
    .unwrap();
    let inspected = fixture.cli(&["results", "inspect", "event.DSRES"]);
    assert!(inspected.contains("Rows: 4") && inspected.contains("state"));
    fixture.cli(&[
        "results",
        "export-csv",
        "event.DSRES",
        "--variables",
        "state",
        "--output",
        "event.csv",
    ]);
    let actual = read_csv_trajectory_file(&fixture.0.join("event.csv")).unwrap();
    assert_same_samples("times", &[0.0, 0.5, 0.5, 1.0], &actual.time);
    assert_same_samples(
        "signed event state",
        &[1.25, -2.5, 2.0, 0.125],
        actual.series("state").unwrap(),
    );
    fixture.cli(&[
        "results",
        "plot",
        "event.DSRES",
        "--variables",
        "state",
        "--output",
        "event.svg",
    ]);
    assert!(fs::read_to_string(fixture.0.join("event.svg"))
        .unwrap()
        .contains("<svg"));

    fs::write(fixture.0.join("bad.dsres"), b"time,state\n0,1\n").unwrap();
    for args in [
        vec!["results", "inspect", "bad.dsres"],
        vec![
            "results",
            "export-csv",
            "bad.dsres",
            "--variables",
            "state",
            "--output",
            "bad.csv",
        ],
        vec![
            "results",
            "plot",
            "bad.dsres",
            "--variables",
            "state",
            "--output",
            "bad.svg",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&fixture.0)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("invalid MAT trajectory"));
    }
    assert!(!fixture.0.join("bad.csv").exists());
    assert!(!fixture.0.join("bad.svg").exists());
}

#[test]
fn query_preserves_event_rows_and_uses_explicit_event_side() {
    use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
    let fixture = Fixture::new();
    let csv = "time,v,k\n0,2,9\n1,4,9\n1,99,9\n1,-2,9\n2,0,9\n";
    fs::write(fixture.0.join("input.csv"), csv).unwrap();
    let mut data = read_csv_trajectory_file(&fixture.0.join("input.csv")).unwrap();
    data.variables.insert(
        0,
        ResultVariable {
            name: "time".into(),
            description: "Time".into(),
            is_parameter: false,
        },
    );
    data.values.insert(0, data.time.clone());
    data.variables[2].is_parameter = true;
    fs::write(
        fixture.0.join("input.mat"),
        write_trajectory(&data).unwrap(),
    )
    .unwrap();
    fs::copy(fixture.0.join("input.mat"), fixture.0.join("input.dsres")).unwrap();
    use omola_core::mat::{read_trajectory, EventSide, Interpolation};
    let queried = data
        .sample_at(
            &["k".into(), "v".into()],
            &[0.5, 1., 1.5],
            EventSide::After,
            Interpolation::Linear,
        )
        .unwrap();
    let reloaded = read_trajectory(&write_trajectory(&queried).unwrap()).unwrap();
    assert_eq!(reloaded, queried);
    assert!(reloaded.variables[1].is_parameter);
    assert_eq!(reloaded.series("time").unwrap(), [0.5, 1., 1.5]);
    assert_eq!(reloaded.series("v").unwrap(), [3., -2., -1.]);
    let window = data.window(&["v".into()], 1., 1.).unwrap();
    assert_eq!(
        read_trajectory(&write_trajectory(&window).unwrap()).unwrap(),
        window
    );
    for source in ["input.csv", "input.mat", "input.dsres"] {
        for (side, exact) in [("before", 4.0), ("after", -2.0)] {
            let output = format!("{source}-{side}.csv");
            fixture.cli(&[
                "results",
                "query",
                source,
                "--variables",
                "k,v",
                "--output",
                &output,
                "--at",
                "0,0.5,1,1.5,2",
                "--event-side",
                side,
            ]);
            let path = fixture.0.join(output);
            assert_eq!(
                fs::read_to_string(&path).unwrap().lines().next(),
                Some("time,k,v")
            );
            let actual = read_csv_trajectory_file(&path).unwrap();
            assert_same_samples("times", &[0., 0.5, 1., 1.5, 2.], &actual.time);
            assert_same_samples(
                "signal",
                &[2., 3., exact, -1., 0.],
                actual.series("v").unwrap(),
            );
            assert_same_samples("constant", &[9.; 5], actual.series("k").unwrap());
        }
        let held = format!("{source}-hold.csv");
        fixture.cli(&[
            "results",
            "query",
            source,
            "--variables",
            "v",
            "--output",
            &held,
            "--at",
            "0.5,1,1.5",
            "--event-side",
            "after",
            "--interpolation",
            "hold",
        ]);
        let actual = read_csv_trajectory_file(&fixture.0.join(held)).unwrap();
        assert_same_samples(
            "held discrete values",
            &[2., -2., -2.],
            actual.series("v").unwrap(),
        );
        let output = format!("{source}-range.csv");
        fixture.cli(&[
            "results",
            "query",
            source,
            "--variables",
            "v",
            "--output",
            &output,
            "--range",
            "1,1",
        ]);
        let actual = read_csv_trajectory_file(&fixture.0.join(output)).unwrap();
        assert_same_samples("event rows", &[1., 1., 1.], &actual.time);
        assert_same_samples("event values", &[4., 99., -2.], actual.series("v").unwrap());
    }
    for (names, times) in [
        ("v", "-1"),
        ("v", "3"),
        ("v", "NaN"),
        ("v", "1,1"),
        ("v", "2,1"),
        ("v,v", "1"),
        ("missing", "1"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&fixture.0)
            .args([
                "results",
                "query",
                "input.mat",
                "--variables",
                names,
                "--output",
                "invalid.csv",
                "--at",
                times,
                "--event-side",
                "before",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{names}, {times}");
        assert!(!fixture.0.join("invalid.csv").exists());
    }
}
