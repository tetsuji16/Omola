//! Worker tests: fake `omc` scripts (unix) and ignored real-OMC tests.

use super::*;
use crate::library::LibrarySpec;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

/// `OMOLA_OMC` is process-wide; tests that point it at a fake `omc` take this lock.
#[cfg(unix)]
static FAKE_OMC: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `Translate` through the real adapter with a fake `omc` that prints the build section.
#[test]
#[cfg(unix)]
fn translate_job_reports_success_through_fake_omc() {
    let _env = FAKE_OMC.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("omola-gui-translate-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let fake = root.join("fake-omc");
    let build = root.join("work/run-1/build");
    let artifact = root.join("fixture-executable");
    std::fs::copy(std::env::current_exe().unwrap(), &artifact).unwrap();
    std::fs::write(
        &fake,
        format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi\nif grep -q 'buildModel(Broken)' \"$1\"; then printf 'OMOLA_TRANSLATE_ERRORS\\r\\nError: dependent translation failure sentinel\\r\\n'; exit 0; fi\nbuild=$(find '{}' -mindepth 1 -maxdepth 1 -type d)\ncp '{}' \"$build/M\"\nprintf '<fmiModelDescription modelName=\"M\"><ModelVariables/></fmiModelDescription>' > \"$build/M_init.xml\"\nprintf 'OMOLA_TRANSLATE_EXECUTABLE:M\\nOMOLA_TRANSLATE_INIT:M_init.xml\\nOMOLA_TRANSLATE_ERRORS\\r\\nWarning: dependent translation diagnostic sentinel\\r\\n'\n", build.display(), artifact.display()),
    ).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("OMOLA_OMC", &fake);

    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::Translate {
        class: "M".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: vec![],
            user_source: Some("model M Real x = 1; end M;".into()),
        },
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut finished = None;
    while finished.is_none() && Instant::now() < deadline {
        for event in worker.poll() {
            match event {
                Event::Log(LogTab::Translation, LogLevel::Info, message)
                    if message.contains("finished") =>
                {
                    finished = Some(message)
                }
                Event::Log(_, LogLevel::Error, message) => panic!("worker error: {message}"),
                Event::SimulationFinished(_) => panic!("Translate must not simulate"),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let message = finished.expect("translation finished");
    assert!(message.contains("Translation of M finished"), "{message}");
    assert!(message.contains("M_init.xml"), "{message}");
    assert!(
        message.ends_with("Warning: dependent translation diagnostic sentinel"),
        "{message}"
    );
    for prefix in ["Executable: ", "Init file: "] {
        let path = PathBuf::from(
            message
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap(),
        );
        assert!(path.is_file());
        assert_eq!(
            path.parent().unwrap().parent().unwrap(),
            build.canonicalize().unwrap()
        );
    }
    worker.submit(Job::Translate {
        class: "Broken".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: vec![],
            user_source: Some("model Broken Real x = 1; end Broken;".into()),
        },
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut failed = None;
    while failed.is_none() && Instant::now() < deadline {
        for event in worker.poll() {
            match event {
                Event::Log(LogTab::Translation, LogLevel::Error, message) => failed = Some(message),
                Event::Log(LogTab::Translation, LogLevel::Info, message)
                    if message.contains("finished") =>
                {
                    panic!("failed translation reported success: {message}")
                }
                Event::SimulationFinished(_) => panic!("Translate must not simulate"),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let failed = failed.expect("translation should report failure");
    assert!(
        failed.contains("Error: dependent translation failure sentinel"),
        "{failed}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_result_file_refuses_to_overwrite() {
    let dir = std::env::temp_dir().join(format!("omola-copy-result-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("M_res.mat");
    let dest = dir.join("kept.mat");
    std::fs::write(&source, b"result").unwrap();
    copy_result_file(&source, &dest, false).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"result");
    std::fs::write(&dest, b"other").unwrap();
    let error = copy_result_file(&source, &dest, false).unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(std::fs::read(&dest).unwrap(), b"other", "left untouched");
    copy_result_file(&source, &dest, true).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"result");
    assert!(
        copy_result_file(&source, &source, true).is_err(),
        "same file"
    );
    assert_eq!(std::fs::read(&source).unwrap(), b"result");
    assert!(copy_result_file(&dir.join("missing.mat"), &dest, true).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn translate_bouncing_ball_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping the real-OMC GUI backend test");
        return;
    }
    let root =
        std::env::temp_dir().join(format!("omola-gui-real-translate-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::Translate {
        class: "BouncingBall".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: vec![],
            user_source: Some(include_str!("../../../../examples/BouncingBall.mo").into()),
        },
    });
    let message = wait_for(&worker, 180, |event| match event {
        Event::Log(LogTab::Translation, LogLevel::Info, message)
            if message.contains("finished") =>
        {
            Some(message)
        }
        Event::SimulationFinished(_) => panic!("Translate must not simulate"),
        _ => None,
    });
    assert!(message.contains("BouncingBall"), "{message}");
    let _ = std::fs::remove_dir_all(&root);
}

/// The same dependent build as the CLI test, through the GUI worker rather than a physical GUI.
#[test]
#[ignore = "requires real OpenModelica and MSL 4.1.0"]
fn translate_dependent_model_with_real_omc() {
    std::env::var_os("OMOLA_OMC").expect("OMOLA_OMC required for real test");
    let root = std::env::temp_dir().join(format!("omola-gui-dependent-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::Translate {
        class: "TranslationStudy.DependentBuild".into(),
        context: ClassContext {
            libraries: vec![LibrarySpec::new("Modelica", Some("4.1.0"))],
            other_sources: vec![
                include_str!("../../../../tests/compat/fixtures/TranslationDependency.mo").into(),
                include_str!("../../../../tests/compat/fixtures/TranslationConstants.mo").into(),
            ],
            user_source: Some(
                include_str!("../../../../tests/compat/fixtures/DependentBuild.mo").into(),
            ),
        },
    });
    let message = wait_for(&worker, 180, |event| match event {
        Event::Log(LogTab::Translation, LogLevel::Info, message)
            if message.contains("finished") =>
        {
            Some(message)
        }
        Event::SimulationFinished(_) => panic!("Translate must not simulate"),
        _ => None,
    });
    assert!(
        message.contains("TranslationStudy.DependentBuild_init.xml"),
        "{message}"
    );
    let reported = |prefix: &str| {
        PathBuf::from(
            message
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap(),
        )
    };
    let exe = reported("Executable: ");
    let init = reported("Init file: ");
    let build = exe.parent().unwrap().to_path_buf();
    assert_eq!(
        build.parent().unwrap().canonicalize().unwrap(),
        root.join("work/run-1/build").canonicalize().unwrap()
    );
    assert!(exe.is_file() && init.is_file());
    assert!(std::fs::read_to_string(init)
        .unwrap()
        .contains("fmiModelDescription"));
    assert!(std::fs::read_dir(&build).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with("_res.mat")
    }));
    let output = std::process::Command::new(exe)
        .current_dir(&build)
        .arg("-r=explicit-run.mat")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let trajectory =
        omola_core::mat::read_trajectory_file(&build.join("explicit-run.mat")).unwrap();
    assert_eq!(trajectory.time.first(), Some(&0.0));
    assert_eq!(trajectory.time.last(), Some(&1.0));
    for (t, x) in trajectory.time.iter().zip(trajectory.series("x").unwrap()) {
        assert!((x - (1.0 + 2.0 * t)).abs() < 1e-8, "x={x} at t={t}");
    }
    let _ = std::fs::remove_dir_all(root);
}

/// Two runs of a sweep over `restitution` give different trajectories (G49).
#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn sweep_bouncing_ball_e_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping the real-OMC GUI backend test");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-real-sweep-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    let mut heights = Vec::new();
    for value in [0.5, 0.9] {
        worker.submit(Job::Simulate {
            class: "BouncingBall".into(),
            context: ClassContext {
                other_sources: Vec::new(),
                libraries: vec![],
                user_source: Some(include_str!("../../../../examples/BouncingBall.mo").into()),
            },
            setup: SimulationSetup {
                stop_time: 1.0,
                parameters: vec![("restitution".into(), value.to_string())],
                ..SimulationSetup::default()
            },
        });
        let outcome = wait_for(&worker, 180, |event| match event {
            Event::SimulationFinished(done) => Some(done),
            Event::SimulationFailed(class) => panic!("simulation of {class} failed"),
            _ => None,
        });
        heights.push(outcome.result.series("height").expect("height").to_vec());
    }
    assert_ne!(heights[0], heights[1], "restitution must change the result");
    let _ = std::fs::remove_dir_all(&root);
}

/// `Save in Model` (G48) replaces only `experiment`; the Icon annotation survives.
#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn set_experiment_keeps_other_annotations_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping the real-OMC GUI backend test");
        return;
    }
    let root =
        std::env::temp_dir().join(format!("omola-gui-real-experiment-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(1),
            doc_text: "model M\n  Real x;\nequation\n  x = 1;\n  annotation(Icon(graphics = {Rectangle(extent = {{-100, -100}, {100, 100}})}), experiment(StopTime = 1));\nend M;\n".into(),
            file_name: "M.mo".into(),
            class: "M".into(),
            ops: vec![EditOp::SetExperiment {
                start: 0.0,
                stop: 2.5,
                tolerance: 1e-6,
                interval: 0.005,
            }],
            libraries: vec![],
        });
    let text = wait_for(&worker, 120, |event| match event {
        Event::ModelEdited { result, .. } => Some(result.expect("set experiment")),
        _ => None,
    });
    assert!(text.contains("Rectangle"), "Icon annotation kept: {text}");
    assert!(text.contains("2.5"), "new StopTime stored: {text}");
    assert_eq!(text.matches("experiment(").count(), 1, "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// End-to-end through the real `omola-core` adapter with a fake `omc` executable that
/// copies a pre-built OpenModelica-style MAT file. Real OMC is covered by CI integration.
#[test]
#[cfg(unix)]
fn simulate_job_reads_result_through_fake_omc() {
    let _env = FAKE_OMC.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("omola-gui-test-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mat_path = root.join("fixture.mat");
    let var = |name: &str| mat::ResultVariable {
        name: name.into(),
        description: String::new(),
        is_parameter: false,
    };
    let fixture = mat::TrajectoryResult {
        variables: vec![var("time"), var("x")],
        time: vec![0.0, 0.5, 1.0],
        values: vec![vec![0.0, 0.5, 1.0], vec![1.0, 0.6, 0.3]],
    };
    std::fs::write(&mat_path, mat::write_trajectory(&fixture).unwrap()).unwrap();
    let fake = root.join("fake-omc");
    std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi\nprefix=$(sed -n 's/.*fileNamePrefix=\"\\([^\"]*\\)\".*/\\1/p' \"$1\")\ntest -n \"$prefix\" || exit 1\nresult=\"$prefix\"_res.mat\ncp '{}' \"$result\"\nprintf 'record SimulationResult\\n    resultFile = \"%s\"\\nend SimulationResult;\\n' \"$result\"\n",
                mat_path.display()
            ),
        )
        .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("OMOLA_OMC", &fake);

    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::Simulate {
        class: "M".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: vec![],
            user_source: Some("model M Real x(start=1); equation der(x) = -x; end M;".into()),
        },
        setup: SimulationSetup::default(),
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut outcome = None;
    while outcome.is_none() && Instant::now() < deadline {
        for event in worker.poll() {
            if let Event::SimulationFinished(done) = event {
                outcome = Some(done);
            } else if let Event::Log(_, LogLevel::Error, message) = event {
                panic!("worker error: {message}");
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let outcome = outcome.expect("simulation finished");
    assert_eq!(outcome.class, "M");
    assert_eq!(outcome.result.series("x").unwrap(), [1.0, 0.6, 0.3]);
    assert!(outcome.result_file.ends_with("M_res.mat"));
    let _ = std::fs::remove_dir_all(&root);
}

/// Real OpenModelica through the GUI worker. Ignored by default because it needs `omc`
/// and mutates nothing global (it only reads `OMOLA_OMC`); CI runs it on its own with
/// `cargo test -p omola-gui -- --ignored --test-threads=1 simulate_bouncing_ball_with_real_omc`.
#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn simulate_bouncing_ball_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping the real-OMC GUI backend test");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-real-omc-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::Simulate {
        class: "BouncingBall".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: vec![],
            user_source: Some(include_str!("../../../../examples/BouncingBall.mo").into()),
        },
        setup: SimulationSetup {
            stop_time: 3.0,
            ..SimulationSetup::default()
        },
    });
    // OMC translates and compiles C code, which can take a while on a cold CI runner.
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut outcome = None;
    while outcome.is_none() && Instant::now() < deadline {
        for event in worker.poll() {
            match event {
                Event::SimulationFinished(done) => outcome = Some(done),
                Event::Log(_, LogLevel::Error, message) => panic!("worker error: {message}"),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    let outcome = outcome.expect("simulation finished within 180 s");
    let result = &outcome.result;

    assert_eq!(result.time.first(), Some(&0.0));
    let last = *result.time.last().expect("time samples");
    assert!((last - 3.0).abs() < 1e-6, "last time was {last}");

    let height = result.series("height").expect("height variable");
    assert!(
        (height[0] - 1.0).abs() < 1e-6,
        "initial height was {}",
        height[0]
    );
    // BouncingBall has no Zeno handling: after the bounces converge (about t = 2.56 s)
    // `when height <= 0` never fires again and OMC lets the ball fall through the floor.
    // That is real model behavior, so physics is only checked before that point.
    let before_zeno: Vec<(f64, f64)> = result
        .time
        .iter()
        .cloned()
        .zip(height.iter().cloned())
        .filter(|(t, _)| *t <= 2.0)
        .collect();
    assert!(
        before_zeno.iter().all(|(_, h)| *h >= -1e-4),
        "ball went below the ground before t = 2 s: {:?}",
        before_zeno
            .iter()
            .find(|(_, h)| *h < -1e-4)
            .expect("a violating sample")
    );
    // First impact happens at sqrt(2 * 1 / 9.81) = 0.4515 s: an event sample sits on the floor.
    assert!(
        before_zeno
            .iter()
            .any(|(t, h)| (0.44..=0.47).contains(t) && h.abs() < 1e-3),
        "no floor contact near t = 0.4515 s"
    );
    // After the bounce (restitution 0.7) the ball rises again to about 0.49 m.
    let peak = before_zeno
        .iter()
        .filter(|(t, _)| (0.5..=0.8).contains(t))
        .map(|(_, h)| *h)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (0.4..=0.6).contains(&peak),
        "expected a rebound peak near 0.49 m, got {peak}"
    );

    let gravity = result.index_of("gravity").expect("gravity variable");
    assert!(result.variables[gravity].is_parameter);

    // Independently derive exact event boundaries from this real OMC result.
    let velocity = result.series("velocity").unwrap();
    let event = result
        .time
        .windows(2)
        .zip(velocity.windows(2))
        .position(|(t, v)| t[0] == t[1] && v[0] < 0. && v[1] > 0.)
        .unwrap();
    let t = result.time[event];
    let first = result.time.iter().position(|&x| x == t).unwrap();
    let last = result.time.iter().rposition(|&x| x == t).unwrap();
    let before = velocity[first].to_bits();
    let after = velocity[last].to_bits();
    let mut app = crate::app::OmolaApp::with_worker(worker);
    app.add_run_tagged(*outcome, None);
    let id = app.runs[0].id;
    *app.active_signals_mut() = vec![crate::app::PlotSignal {
        run_id: id,
        variable: "velocity".into(),
    }];
    app.request_query_csv();
    let mut settings = app.query_dialog.take().unwrap();
    // First export all stored rows as CSV, then query both MAT and CSV via the
    // same GUI backend and compare to the independently located event states.
    let csv_path = root.join("query-source.csv");
    std::fs::write(&csv_path, app.query_csv(&settings).unwrap()).unwrap();
    app.add_run_tagged(
        SimulationOutcome {
            class: "BouncingBallCsv".into(),
            result_file: csv_path.clone(),
            result: read_result_file(&csv_path).unwrap(),
            elapsed_seconds: 0.,
        },
        None,
    );
    let csv_id = app.runs.last().unwrap().id;
    settings.interpolate = true;
    settings.times = t.to_string();
    for run in [id, csv_id] {
        settings.run_id = run;
        for (side, expected) in [(true, before), (false, after)] {
            settings.before = side;
            let output = app.query_csv(&settings).unwrap();
            let actual = mat::read_csv_trajectory(&output).unwrap();
            assert_eq!(actual.time, [t]);
            assert_eq!(actual.series("velocity").unwrap()[0].to_bits(), expected);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn separate_open_documents_with_real_omc() {
    let omc = Omc::discover().expect("OpenModelica is required");
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "omola-multiple-docs-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let context = ClassContext {
        libraries: vec![],
        user_source: Some("within P; model Main Helper h; end Main;".into()),
        // Reverse order deliberately; the invalid unrelated buffer must be isolated.
        other_sources: vec![
            "within P; model Helper Real x = 1; end Helper;".into(),
            "model Draft".into(),
            "within; package P end P;".into(),
        ],
    };
    let files = write_user_files(&root, "P.Main", &context).unwrap();
    let script = library::check_script_with_user_files("P.Main", &[], &files).unwrap();
    let output = omc.run_query_script(&script).unwrap().output;
    assert!(output.contains("completed successfully"), "{output}");
    let result = omc
        .simulate_class_with_sources(
            &files,
            "P.Main",
            SimulationConfig {
                stop_time: 0.1,
                start_time: None,
                number_of_intervals: None,
                csv_output: None,
                tolerance: None,
                method: None,
                result: Some(&root.join("result")),
                result_file: None,
                libraries: &[],
                package_roots: &[],
                parameters: &[],
                initial: &[],
            },
        )
        .unwrap();
    assert!(result.result_file.unwrap().is_file());

    // A parent package can itself be the target and still load its child afterwards.
    let parent = ClassContext {
        libraries: vec![],
        user_source: Some("within; package P end P;".into()),
        other_sources: vec!["within P; model Helper Real x=1; end Helper;".into()],
    };
    let files = write_user_files(&root.join("parent"), "P", &parent).unwrap();
    let script = library::check_script_with_user_files("P.Helper", &[], &files).unwrap();
    let output = omc.run_query_script(&script).unwrap().output;
    assert!(output.contains("completed successfully"), "{output}");
    let broken_target = ClassContext {
        libraries: vec![],
        user_source: Some("model Main".into()),
        other_sources: vec!["model Main Real x = 1; end Main;".into()],
    };
    let files = write_user_files(&root.join("broken"), "Main", &broken_target).unwrap();
    let script = library::check_script_with_user_files("Main", &[], &files).unwrap();
    let error = omc.run_query_script(&script).unwrap_err().to_string();
    assert!(error.contains("Error"), "{error}");
}

#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn edit_model_adds_component_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping real-OMC edit test");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-edit-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(2),
        doc_text: "model A Real x; equation der(x)=-x; end A;".into(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![EditOp::AddComponent {
            name: "k".into(),
            type_name: "Modelica.Blocks.Sources.Constant".into(),
            extent: [[-10., -10.], [10., 10.]],
            origin: [0., 0.],
        }],
        libraries: vec![LibrarySpec::new("Modelica", Some("4.1.0"))],
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut result = None;
    while result.is_none() && Instant::now() < deadline {
        for event in worker.poll() {
            if let Event::ModelEdited { result: r, .. } = event {
                result = Some(r);
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(result.expect("edit result").unwrap().contains("Constant k"));
    let _ = std::fs::remove_dir_all(root);
}

/// Icon annotations of three Modelica Standard Library classes through the GUI worker:
/// `getModelInstanceAnnotation(..., {"Icon"})` is parsed into paintable shapes, and a
/// class without an Icon of its own inherits the one of its base class.
#[test]
#[ignore = "needs OpenModelica with MSL 4.1.0; run with --ignored and OMOLA_OMC set"]
fn icon_annotations_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-icons-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    let context = ClassContext {
        other_sources: Vec::new(),
        libraries: vec![LibrarySpec::new("Modelica", Some("4.1.0"))],
        user_source: None,
    };
    let load = |class: &str| {
        worker.submit(Job::LoadIcon {
            class: class.into(),
            context: context.clone(),
        });
        wait_for(&worker, 300, |e| match e {
            Event::Icon(_, result) => Some(result.expect("icon annotation")),
            _ => None,
        })
    };

    let resistor = load("Modelica.Electrical.Analog.Basic.Resistor");
    // Rectangle + two lines + two texts; the conditional `useHeatPort` line is dropped.
    assert_eq!(resistor.len(), 5, "{:?}", resistor.skipped);
    assert_eq!(resistor.coordinate_extent.x1, -100.0);

    let first_order = load("Modelica.Blocks.Continuous.FirstOrder");
    assert_eq!(first_order.len(), 9);

    let inertia = load("Modelica.Mechanics.Rotational.Components.Inertia");
    assert_eq!(inertia.len(), 15);

    // A model without an Icon of its own inherits the one of `Modelica.Blocks.Icons.Block`
    // through two `extends` levels (see `tests/fixtures/icon_InheritedBlock.json`).
    worker.submit(Job::LoadIcon {
        class: "InheritsBlockIcon".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: context.libraries.clone(),
            user_source: Some(include_str!("../../tests/fixtures/icon_InheritedBlock.mo").into()),
        },
    });
    let inherited = wait_for(&worker, 300, |e| match e {
        Event::Icon(_, result) => Some(result.expect("inherited icon")),
        _ => None,
    });
    assert!(!inherited.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "needs OpenModelica with MSL 4.1.0; run with --ignored and OMOLA_OMC set"]
fn one_instance_query_supplies_components_and_diagram_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-cache-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    let class = "Modelica.Blocks.Examples.PID_Controller";
    let context = ClassContext {
        other_sources: Vec::new(),
        libraries: vec![LibrarySpec::new("Modelica", Some("4.1.0"))],
        user_source: None,
    };
    worker.submit(Job::LoadInstance {
        class: class.into(),
        context: context.clone(),
        generation: 0,
    });
    let data = wait_for(&worker, 180, |event| match event {
        Event::Instance(_, _, result) => Some(result.expect("instance")),
        _ => None,
    });
    // The Component Browser and the Diagram layer are fed by this single answer, so the
    // diagram must be complete without a second OMC query.
    assert!(!data.components.is_empty());
    assert!(!data.diagram.components.is_empty());
    assert!(
        data.diagram.components.iter().any(|c| c.icon.is_some()),
        "component icons come from the instance JSON"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
fn diagram_loads_user_component_icon_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-user-icon-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    worker.submit(Job::LoadInstance {
        class: "A".into(),
        context: ClassContext {
            other_sources: Vec::new(),
            libraries: vec![],
            user_source: Some(
                r#"model A
  model Custom
    annotation(Icon(graphics={Rectangle(extent={{-100,-100},{100,100}})}));
  end Custom;
  Custom part annotation(Placement(transformation(extent={{-10,-10},{10,10}})));
end A;"#
                    .into(),
            ),
        },
        generation: 0,
    });
    let diagram = wait_for(&worker, 120, |event| match event {
        Event::Instance(_, _, result) => Some(result.expect("instance").diagram),
        _ => None,
    });
    let part = diagram
        .components
        .iter()
        .find(|c| c.name == "part")
        .expect("placed part");
    assert!(
        part.icon.as_ref().is_some_and(|icon| !icon.is_empty()),
        "user component icon: {:?}",
        part.icon
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Exercise the component editing flow used by G29-G32 against a real OMC installation.
/// This does not replace the GUI acceptance screenshots, but catches scripting API and
/// Modelica source regressions in placement, connection, rename, delete, check, and simulate.
#[test]
#[ignore = "needs OpenModelica with MSL 4.1.0; run with --ignored and OMOLA_OMC set"]
fn diagram_edit_flow_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping real-OMC diagram edit flow");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-diagram-flow-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    let libraries = vec![LibrarySpec::new("Modelica", Some("4.1.0"))];
    let context_for = |source: &str| ClassContext {
        other_sources: Vec::new(),
        libraries: libraries.clone(),
        user_source: Some(source.to_owned()),
    };
    let mut source = "model A end A;".to_owned();

    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(3),
        doc_text: source.clone(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![
            EditOp::AddComponent {
                name: "sine".into(),
                type_name: "Modelica.Blocks.Sources.Sine".into(),
                extent: [[-10.0, -10.0], [10.0, 10.0]],
                origin: [-40.0, 0.0],
            },
            EditOp::AddComponent {
                name: "firstOrder".into(),
                type_name: "Modelica.Blocks.Continuous.FirstOrder".into(),
                extent: [[-10.0, -10.0], [10.0, 10.0]],
                origin: [40.0, 0.0],
            },
        ],
        libraries: libraries.clone(),
    });
    source = wait_for(&worker, 60, |event| match event {
        Event::ModelEdited { result, .. } => Some(result.expect("add Sine and FirstOrder")),
        _ => None,
    });
    assert!(source.contains("Sine sine"), "{source}");
    assert!(source.contains("FirstOrder firstOrder"), "{source}");
    assert!(
        source.contains("Placement"),
        "component Placement missing: {source}"
    );

    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(4),
        doc_text: source.clone(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![EditOp::SetPlacement {
            component: "firstOrder".into(),
            type_name: "Modelica.Blocks.Continuous.FirstOrder".into(),
            extent: [[-10.0, -10.0], [10.0, 10.0]],
            origin: [60.0, 20.0],
            rotation: 90.0,
        }],
        libraries: libraries.clone(),
    });
    source = wait_for(&worker, 60, |event| match event {
        Event::ModelEdited { result, .. } => Some(result.expect("move FirstOrder")),
        _ => None,
    });
    assert!(source.contains("origin = {60, 20}"), "{source}");
    assert!(source.contains("rotation = 90"), "{source}");

    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(5),
        doc_text: source.clone(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![EditOp::AddConnection {
            from: "sine.y".into(),
            to: "firstOrder.u".into(),
            points: vec![[-30.0, 0.0], [0.0, 0.0], [30.0, 0.0]],
        }],
        libraries: libraries.clone(),
    });
    source = wait_for(&worker, 60, |event| match event {
        Event::ModelEdited { result, .. } => Some(result.expect("connect Sine to FirstOrder")),
        _ => None,
    });
    assert!(source.contains("connect(sine.y, firstOrder.u)"), "{source}");

    worker.submit(Job::Check {
        class: "A".into(),
        context: context_for(&source),
    });
    let check = wait_for(&worker, 60, |event| match event {
        Event::Log(LogTab::Syntax, LogLevel::Info, message)
            if message.contains("completed successfully") =>
        {
            Some(message)
        }
        _ => None,
    });
    assert!(check.contains("completed successfully"), "{check}");

    worker.submit(Job::Simulate {
        class: "A".into(),
        context: context_for(&source),
        setup: SimulationSetup {
            stop_time: 1.0,
            ..SimulationSetup::default()
        },
    });
    let outcome = wait_for(&worker, 180, |event| match event {
        Event::SimulationFinished(outcome) => Some(outcome),
        _ => None,
    });
    assert!(outcome.result.series("firstOrder.y").is_some());

    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(6),
        doc_text: source.clone(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![EditOp::RenameComponent {
            old: "firstOrder".into(),
            new: "filter".into(),
        }],
        libraries: libraries.clone(),
    });
    source = wait_for(&worker, 60, |event| match event {
        Event::ModelEdited { result, .. } => Some(result.expect("rename FirstOrder")),
        _ => None,
    });
    assert!(source.contains("connect(sine.y, filter.u)"), "{source}");

    worker.submit(Job::EditModel {
        request_id: crate::backend::RequestId(7),
        doc_text: source.clone(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![
            EditOp::DeleteConnection {
                from: "sine.y".into(),
                to: "filter.u".into(),
            },
            EditOp::DeleteComponent {
                name: "filter".into(),
            },
        ],
        libraries: libraries.clone(),
    });
    source = wait_for(&worker, 60, |event| match event {
        Event::ModelEdited { result, .. } => Some(result.expect("delete connected FirstOrder")),
        _ => None,
    });
    assert!(!source.contains("FirstOrder filter"), "{source}");
    assert!(!source.contains("connect(sine.y, filter.u)"), "{source}");

    worker.submit(Job::Check {
        class: "A".into(),
        context: context_for(&source),
    });
    let check = wait_for(&worker, 60, |event| match event {
        Event::Log(LogTab::Syntax, LogLevel::Info, message)
            if message.contains("completed successfully") =>
        {
            Some(message)
        }
        _ => None,
    });
    assert!(check.contains("completed successfully"), "{check}");
    let _ = std::fs::remove_dir_all(root);
}

/// Wait for the first event accepted by `pick`, failing on worker errors.
fn wait_for<T>(worker: &Worker, secs: u64, mut pick: impl FnMut(Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        for event in worker.poll() {
            if let Event::Log(_, LogLevel::Error, message) = &event {
                panic!("worker error: {message}");
            }
            if let Some(value) = pick(event) {
                return value;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out after {secs} s");
}

#[test]
#[ignore = "requires pinned OpenModelica; executed by native OMC CI"]
fn moving_connected_component_preserves_wire_annotation_with_real_omc() {
    assert!(
        std::env::var_os("OMOLA_OMC").is_some(),
        "configured native OMC required"
    );
    let root = std::env::temp_dir().join(format!("omola-wire-preservation-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = r#"model WireM
  connector Pin
    Real v;
    flow Real i;
  end Pin;
  model Part
    Pin p annotation(Placement(transformation(extent={{-10,-10},{10,10}})));
  end Part;
  Part a annotation(Placement(transformation(origin={0,0}, extent={{-10,-10},{10,10}})));
  Part b annotation(Placement(transformation(origin={30,0}, extent={{-10,-10},{10,10}})));
equation
  connect(a.p,b.p) "authored wire" annotation(
    Line(points={{0,0},{0,10},{30,10},{30,0}}, color={22,88,170},
         pattern=LinePattern.Dash, thickness=0.5, arrow={Arrow.None,Arrow.Open}),
    __OmolaNote="local note");
end WireM;"#;
    let file = root.join("WireM.mo");
    std::fs::write(&file, source).unwrap();
    let mut document = crate::model::Document::open(file.clone()).unwrap();
    let worker = Worker::spawn(root.join("work"), || {});
    let load = |text: String, generation: u64| {
        worker.submit(Job::LoadInstance {
            class: "WireM".into(),
            generation,
            context: ClassContext {
                other_sources: vec![],
                libraries: vec![],
                user_source: Some(text),
            },
        });
        wait_for(&worker, 120, |event| match event {
            Event::Instance(class, actual, result) if class == "WireM" && actual == generation => {
                Some(result.expect("wire instance").diagram)
            }
            _ => None,
        })
    };
    let old = load(document.text.clone(), 1);
    assert_eq!(old.connections.len(), 1);
    assert_eq!(old.connections[0].color, [22, 88, 170]);
    assert_eq!(
        old.connections[0].points,
        vec![[0., 0.], [0., 10.], [30., 10.], [30., 0.]]
    );
    let mut placement = old
        .components
        .iter()
        .find(|c| c.name == "a")
        .unwrap()
        .placement
        .clone();
    placement.origin = [4., 0.];
    let ops = crate::diagram::move_component_ops(&old, "a", &placement);
    assert!(matches!(
        ops.as_slice(),
        [
            EditOp::SetPlacement { .. },
            EditOp::RerouteConnection { .. }
        ]
    ));
    worker.submit(Job::EditModel {
        request_id: RequestId(41),
        doc_text: document.text.clone(),
        file_name: "WireM.mo".into(),
        class: "WireM".into(),
        ops,
        libraries: vec![],
    });
    let edited = wait_for(&worker, 120, |event| match event {
        Event::ModelEdited {
            request_id: RequestId(41),
            result,
            ..
        } => Some(result.expect("wire move")),
        _ => None,
    });
    document.text = crate::model::replace_class_text(&document.text, "WireM", &edited)
        .expect("graphical edit source");
    document.save().unwrap();
    let reopened = crate::model::Document::open(file).unwrap();
    assert!(
        reopened.text.contains("\"authored wire\""),
        "wire description changed: {}",
        reopened.text
    );
    assert!(
        reopened.text.contains("\"local note\""),
        "wire sibling annotation value changed"
    );
    let compact = reopened
        .text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>();
    for retained in [
        "color={22,88,170}",
        "pattern=LinePattern.Dash",
        "thickness=0.5",
        "arrow={Arrow.None,Arrow.Open}",
        "__OmolaNote=\"localnote\"",
    ] {
        assert!(
            compact.contains(retained),
            "missing annotation or description {retained}: {}",
            reopened.text
        );
    }
    let new = load(reopened.text, 2);
    assert_eq!(new.connections.len(), 1);
    assert_eq!(new.connections[0].from, "a.p");
    assert_eq!(new.connections[0].to, "b.p");
    assert_eq!(new.connections[0].color, [22, 88, 170]);
    assert_eq!(new.connections[0].points, vec![[4., 0.], [30., 0.]]);
    assert_eq!(
        new.components
            .iter()
            .find(|c| c.name == "a")
            .unwrap()
            .placement
            .origin,
        [4., 0.]
    );
    assert_eq!(
        new.components
            .iter()
            .find(|c| c.name == "b")
            .unwrap()
            .placement
            .origin,
        [30., 0.]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Modelica Standard Library 4.1.0 through the GUI worker: class index, the top-level
/// documentation shown in the Documentation layer (with its images), and simulating a
/// library example without any user file. Needs real OMC with MSL 4.1.0 installed.
#[test]
#[ignore = "needs OpenModelica with MSL 4.1.0; run with --ignored and OMOLA_OMC set"]
fn msl_browse_document_and_simulate_with_real_omc() {
    if std::env::var_os("OMOLA_OMC").is_none() {
        eprintln!("OMOLA_OMC is not set; skipping");
        return;
    }
    let root = std::env::temp_dir().join(format!("omola-gui-msl-{}", std::process::id()));
    let worker = Worker::spawn(root.join("work"), || {});
    let msl = LibrarySpec::new("Modelica", Some("4.1.0"));

    worker.submit(Job::LoadLibrary(msl.clone()));
    let lib = wait_for(&worker, 300, |e| match e {
        Event::LibraryLoaded(_, result) => Some(result.expect("MSL index")),
        _ => None,
    });
    assert_eq!(lib.version, "4.1.0");
    assert!(
        lib.classes.len() > 1000,
        "only {} classes",
        lib.classes.len()
    );
    let top: Vec<&str> = lib
        .children("Modelica")
        .iter()
        .map(|c| c.short_name())
        .collect();
    for expected in ["UsersGuide", "Blocks", "Electrical", "Mechanics"] {
        assert!(top.contains(&expected), "missing {expected} in {top:?}");
    }
    assert_eq!(
        lib.class("Modelica.Blocks.Examples.PID_Controller")
            .map(|c| c.restriction.as_str()),
        Some("model")
    );

    let context = ClassContext {
        other_sources: Vec::new(),
        libraries: vec![msl.clone()],
        user_source: None,
    };
    worker.submit(Job::LoadClassDoc {
        class: "Modelica".into(),
        context: context.clone(),
    });
    let doc = wait_for(&worker, 300, |e| match e {
        Event::ClassDoc(_, _, result) => Some(result.expect("Modelica documentation")),
        _ => None,
    });
    assert_eq!(doc.restriction, "package");
    assert_eq!(doc.comment, "Modelica Standard Library");
    assert!(doc.info_html.contains("Modelica_Libraries.svg"));
    let blocks = crate::html::parse(&doc.info_html);
    assert!(crate::html::plain_text(&blocks).contains("Modelica Standard Library"));
    for src in [
        "modelica://Modelica/Resources/Images/Logos/Modelica_Libraries.svg",
        "modelica://Modelica/Resources/Images/UsersGuide/ModelicaLibraries.png",
    ] {
        match crate::library::resolve_link(src, "Modelica", &doc.roots) {
            crate::library::LinkTarget::File(path) => {
                assert!(path.is_file(), "image not found: {}", path.display())
            }
            other => panic!("unexpected link target {other:?}"),
        }
    }

    worker.submit(Job::LoadClassDoc {
        class: "Modelica.Blocks.Examples.PID_Controller".into(),
        context: context.clone(),
    });
    let example = wait_for(&worker, 300, |e| match e {
        Event::ClassDoc(_, _, result) => Some(result.expect("example documentation")),
        _ => None,
    });
    let experiment = example.experiment.expect("experiment annotation");
    assert!((experiment.stop_time - 4.0).abs() < 1e-9, "{experiment:?}");

    worker.submit(Job::Simulate {
        class: "Modelica.Blocks.Examples.PID_Controller".into(),
        context,
        setup: SimulationSetup {
            stop_time: experiment.stop_time,
            ..SimulationSetup::default()
        },
    });
    let outcome = wait_for(&worker, 600, |e| match e {
        Event::SimulationFinished(done) => Some(done),
        _ => None,
    });
    let result = &outcome.result;
    assert!((result.time.last().copied().unwrap() - 4.0).abs() < 1e-6);
    let speed = result.series("inertia1.w").expect("inertia1.w");
    assert!(speed.iter().all(|v| v.is_finite()));
    assert!(
        speed.iter().cloned().fold(f64::MIN, f64::max) > 1.0,
        "drive never spun up"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn failed_model_edit_preserves_the_request_id() {
    let id = RequestId(654);
    let events = std::cell::RefCell::new(Vec::new());
    fail_job(
        Job::EditModel {
            request_id: id,
            doc_text: "model A end A;".into(),
            file_name: "A.mo".into(),
            class: "A".into(),
            ops: vec![],
            libraries: vec![],
        },
        "OMC missing".into(),
        &|event| events.borrow_mut().push(event),
    );
    assert!(events.borrow().iter().any(|event| matches!(event,Event::ModelEdited{request_id,class,result:Err(message)} if *request_id==id && class=="A" && message=="OMC missing")));
}

#[test]
#[cfg(unix)]
fn successful_model_edit_worker_echoes_request_id() {
    let _env = FAKE_OMC.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("omola-gui-edit-token-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let fake = root.join("fake-omc");
    std::fs::write(&fake,"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi\nprintf 'OMOLA_EDIT_BEGIN\\nmodel A Real y; end A;\\nOMOLA_EDIT_END\\n'\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let previous = std::env::var_os("OMOLA_OMC");
    std::env::set_var("OMOLA_OMC", &fake);
    let worker = Worker::spawn(root.join("work"), || {});
    let id = RequestId(789);
    worker.submit(Job::EditModel {
        request_id: id,
        doc_text: "model A Real x; end A;".into(),
        file_name: "A.mo".into(),
        class: "A".into(),
        ops: vec![],
        libraries: vec![],
    });
    let (returned, class, result) = wait_for(&worker, 20, |event| match event {
        Event::ModelEdited {
            request_id,
            class,
            result,
        } => Some((request_id, class, result)),
        _ => None,
    });
    match previous {
        Some(value) => std::env::set_var("OMOLA_OMC", value),
        None => std::env::remove_var("OMOLA_OMC"),
    }
    assert_eq!(returned, id);
    assert_eq!(class, "A");
    assert_eq!(result.unwrap(), "model A Real y; end A;");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_parameter_request_echoes_request_id_and_class() {
    let id = RequestId(991);
    let events = std::cell::RefCell::new(Vec::new());
    fail_job(
        Job::LoadParameters {
            request_id: id,
            component_type: "Real".into(),
            class: "A".into(),
            component: "x".into(),
            context: ClassContext {
                libraries: vec![],
                user_source: None,
                other_sources: vec![],
            },
        },
        "OMC missing".into(),
        &|event| events.borrow_mut().push(event),
    );
    assert!(events.borrow().iter().any(|event| matches!(event,Event::Parameters{request_id,class,component,result:Err(message)} if *request_id==id && class=="A" && component=="x" && message=="OMC missing")));
}

#[test]
#[cfg(unix)]
fn parameter_worker_success_echoes_request_id_and_class() {
    let _env = FAKE_OMC.lock().unwrap_or_else(|e| e.into_inner());
    let root =
        std::env::temp_dir().join(format!("omola-gui-parameter-token-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let fake = root.join("fake-omc");
    std::fs::write(&fake,"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'OpenModelica 1.27.1 (fake)'; exit 0; fi\nprintf 'OMOLA_BEGIN instance\\n{\"name\":\"A\",\"elements\":[]}\\nOMOLA_END instance\\n'\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let previous = std::env::var_os("OMOLA_OMC");
    std::env::set_var("OMOLA_OMC", &fake);
    let worker = Worker::spawn(root.join("work"), || {});
    let id = RequestId(992);
    worker.submit(Job::LoadParameters {
        request_id: id,
        component_type: "Real".into(),
        class: "A".into(),
        component: "x".into(),
        context: ClassContext {
            libraries: vec![],
            user_source: None,
            other_sources: vec![],
        },
    });
    let (returned, class, component, result) = wait_for(&worker, 20, |event| match event {
        Event::Parameters {
            request_id,
            class,
            component,
            result,
        } => Some((request_id, class, component, result)),
        _ => None,
    });
    match previous {
        Some(value) => std::env::set_var("OMOLA_OMC", value),
        None => std::env::remove_var("OMOLA_OMC"),
    }
    assert_eq!(returned, id);
    assert_eq!(class, "A");
    assert_eq!(component, "x");
    assert!(result.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(root);
}
