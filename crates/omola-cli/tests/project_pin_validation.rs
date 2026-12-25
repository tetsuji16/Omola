#![cfg(unix)]

mod support;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use support::TestDir;

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn post_source_pin_drift_is_rejected_before_claiming_success_or_launching_gui() {
    let dir = TestDir::new("project-pin");
    let project = dir.join("project with spaces");
    fs::create_dir_all(project.join("packages")).unwrap();
    let manifest = project.join("project.toml");
    let source = project.join("Model.mo");
    fs::write(
        &manifest,
        r#"schema_version = 1
name = "pin-case"
model_file = "Model.mo"
entry_model = "Model"
package_roots = ["packages"]
dependencies = [{name="FixtureLib", version="1.0"}]
"#,
    )
    .unwrap();
    fs::write(
        &source,
        r#"model Model
  Real x;
equation
  der(x) = FixtureLib.rate;
  annotation(uses(FixtureLib(version="2.0")));
end Model;
"#,
    )
    .unwrap();
    let manifest_bytes = fs::read(&manifest).unwrap();
    let source_bytes = fs::read(&source).unwrap();
    let plausible_mat = dir.join("plausible.mat");
    let trajectory = omola_core::mat::TrajectoryResult {
        variables: ["time", "x"]
            .iter()
            .map(|name| omola_core::mat::ResultVariable {
                name: (*name).to_owned(),
                description: String::new(),
                is_parameter: false,
            })
            .collect(),
        time: vec![0.0, 1.0],
        values: vec![vec![0.0, 1.0], vec![0.0, 2.0]],
    };
    fs::write(
        &plausible_mat,
        omola_core::mat::write_trajectory(&trajectory).unwrap(),
    )
    .unwrap();
    let fake_omc = dir.join("fake-omc");
    // Fault-injection at the real CLI -> backend process boundary. This is
    // not evidence that a real OMC installation switches the loaded version.
    // The stand-in tracks exact initial selection and a controlled post-load
    // state, and answers a version guard only after the user source is loaded.
    executable(
        &fake_omc,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 'OpenModelica test stand-in'; exit 0; fi
cat "$1" >> "$PIN_SCRIPT_LOG"
if grep -q 'OMOLA_MODELICAPATH:' "$1"; then
    echo 'OMOLA_MODELICAPATH:/opt/standin-libraries'
    exit 0
fi
version=''
loaded=no
split=''
while IFS= read -r line; do
    case "$line" in
        *'loadModel(FixtureLib, {"1.0"}, requireExactVersion=true)'*)
            if [ "$PIN_CASE" = deny ]; then
                echo 'Error: exact library FixtureLib 1.0 could not be loaded'
                exit 0
            fi
            version=1.0
            ;;
        *'loadFile('*)
            if [ "$version" != 1.0 ] && [ "$loaded" != yes ]; then
                echo 'Error: stand-in did not receive the exact initial pin'
                exit 1
            fi
            loaded=yes
            case "$PIN_CASE" in
                drift|marker*|translate-marker*) version=2.0 ;;
                simulate-marker*)
                    if grep -Fq 'simulate(Model,' "$1"; then version=2.0; fi
                    ;;
            esac
            ;;
        *'getVersion(FixtureLib)'*'<> "1.0"'*)
            if [ "$loaded" = yes ] && [ "$version" != 1.0 ]; then
                case "$PIN_CASE" in
                    marker*|simulate-marker*|translate-marker*)
                        # Fault injection: status 0, only the reserved marker,
                        # and plausible normal completion/artifacts.
                        case "$PIN_CASE" in
                            *-stderr) split=stderr ;;
                            *-stdout) split=stdout ;;
                            *-quoted) split=quoted ;;
                            *) echo OMOLA_EXACT_LIBRARY_PIN_FAILED ;;
                        esac
                        ;;
                    *)
                        echo "Error: exact library FixtureLib 1.0 loaded version $version"
                        case "$line" in *'exit(1)'*) exit 1;; esac
                        ;;
                esac
            fi
            ;;
    esac
done < "$1"
if [ "$loaded" != yes ]; then
    echo 'Error: stand-in did not receive the model'
    exit 1
fi
if grep -Fq 'simulate(Model,' "$1"; then
    # Use the generated private prefix and native SimulationResult record;
    # valid artifacts must still succeed with the strict result ownership gate.
    prefix=$(sed -n 's/.*fileNamePrefix="\([^"]*\)".*/\1/p' "$1")
    [ -n "$prefix" ] || exit 1
    result="${prefix}_res.mat"
    cp "$PIN_MAT" "$result" || exit 1
    printf 'record SimulationResult\n    resultFile = "%s",\n    simulationOptions = "stopTime = 1.0",\n    messages = "LOG_SUCCESS: simulation finished successfully.",\n    timeTotal = 0.5\nend SimulationResult;\n' "$result"
elif grep -Fq 'buildModel(Model' "$1"; then
    stage=$(sed -n 's/^cd("\(.*\)");$/\1/p' "$1" | tail -n 1)
    cp "$PIN_EXECUTABLE" "$stage/Model"
    printf '<fmiModelDescription modelName="Model"><ModelVariables/></fmiModelDescription>\n' > "$stage/Model_init.xml"
    echo 'OMOLA_TRANSLATE_EXECUTABLE:Model'
    echo 'OMOLA_TRANSLATE_INIT:Model_init.xml'
fi
echo 'Check of Model completed successfully.'
echo OMOLA_CHECK_OK
case "$split" in
    stderr)
        printf 'stdout finished without LF'
        printf 'OMOLA_EXACT_LIBRARY_PIN_FAILED\n' >&2 ;;
    stdout)
        printf OMOLA_EXACT_LIBRARY_PIN_FAILED
        printf 'ordinary stderr line\n' >&2 ;;
    quoted)
        printf 'stdout finished without LF'
        printf '"OMOLA_EXACT_LIBRARY_PIN_FAILED"\r\n' >&2 ;;
esac
if [ "$PIN_CASE" = ordinary ]; then
    printf 'ordinary stdout'
    printf 'description contains OMOLA_EXACT_LIBRARY_PIN_FAILED as text\n' >&2
fi
"#,
    );
    let fake_omedit = dir.join("fake-omedit");
    executable(
        &fake_omedit,
        "#!/bin/sh\nprintf '%s\\n' \"$1\" > \"$PIN_GUI_MARKER\"\n",
    );
    let run = |case: &str, route: &str, args: &[&str]| {
        let log = dir.join(format!("{case}-{route}.log"));
        let marker = dir.join(format!("{case}-{route}.gui"));
        let result = Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&project)
            .env("OMOLA_OMC", &fake_omc)
            .env("OMOLA_OMEDIT", &fake_omedit)
            .env("PIN_CASE", case)
            .env("PIN_SCRIPT_LOG", &log)
            .env("PIN_GUI_MARKER", &marker)
            .env("PIN_MAT", &plausible_mat)
            .env("PIN_EXECUTABLE", std::env::current_exe().unwrap())
            .args(args)
            .output()
            .unwrap();
        (result, log, marker)
    };
    let assert_post_load_guard = |log: &Path| {
        let script = fs::read_to_string(log).unwrap();
        let pin = script
            .find("loadModel(FixtureLib, {\"1.0\"}, requireExactVersion=true)")
            .unwrap();
        let load = script.find("loadFile(").unwrap();
        let check = script.find("getVersion(FixtureLib)").unwrap();
        assert!(pin < load && load < check, "{script}");
    };
    let assert_mismatch = |result: &Output| {
        assert!(!result.status.success(), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("exact library FixtureLib 1.0 loaded version 2.0"),
            "{stderr}"
        );
        assert!(
            !stderr.contains("manifest library pins passed a preflight"),
            "{stderr}"
        );
    };
    for (route, args) in [
        ("validate", vec!["project", "validate", "project.toml"]),
        ("open", vec!["project", "open", "project.toml"]),
    ] {
        let (bad, log, marker) = run("drift", route, &args);
        assert_mismatch(&bad);
        assert_post_load_guard(&log);
        assert!(!marker.exists());
        let (ok, log, marker) = run("match", route, &args);
        assert!(ok.status.success(), "{ok:?}");
        assert_post_load_guard(&log);
        if route == "open" {
            assert_eq!(
                fs::read_to_string(&marker).unwrap().trim(),
                source.canonicalize().unwrap().to_str().unwrap()
            );
            assert!(String::from_utf8_lossy(&ok.stderr)
                .contains("manifest library pins passed a preflight"));
        } else {
            assert!(String::from_utf8_lossy(&ok.stdout).contains("Action: validated"));
            assert!(!marker.exists());
        }
    }
    let (denied, _, denied_gui) = run("deny", "open", &["project", "open", "project.toml"]);
    assert!(!denied.status.success(), "{denied:?}");
    let denied_error = String::from_utf8_lossy(&denied.stderr);
    assert!(
        denied_error.contains("exact library FixtureLib 1.0 could not be loaded"),
        "{denied_error}"
    );
    assert!(
        !denied_error.contains("manifest library pins passed a preflight"),
        "{denied_error}"
    );
    assert!(!denied_gui.exists());

    let prior = project.join("prior");
    fs::create_dir(&prior).unwrap();
    fs::write(prior.join("user-file.txt"), b"must not change").unwrap();
    let (failed_sim, sim_log, _) = run(
        "drift",
        "simulate",
        &[
            "project",
            "simulate",
            "project.toml",
            "--output",
            "prior/result",
        ],
    );
    assert_mismatch(&failed_sim);
    assert_post_load_guard(&sim_log);
    assert!(!prior.join("result_res.mat").exists());
    assert!(!prior.join("result_res.json").exists());
    let (failed_translate, translate_log, _) = run(
        "drift",
        "translate",
        &[
            "translate",
            "--model",
            "Model.mo",
            "--class",
            "Model",
            "--library",
            "FixtureLib=1.0",
            "--output",
            "prior",
        ],
    );
    assert_mismatch(&failed_translate);
    assert_post_load_guard(&translate_log);
    // Positive controls prove the stand-in can supply artifacts that the
    // real adapter accepts, rather than testing a malformed-artifact refusal.
    let (ok_sim, _, _) = run(
        "match",
        "simulate",
        &[
            "project",
            "simulate",
            "project.toml",
            "--output",
            "prior/good",
        ],
    );
    assert!(ok_sim.status.success(), "{ok_sim:?}");
    let good_mat = prior.join("good_res.mat");
    let good_meta = prior.join("good_res.json");
    let good_mat_bytes = fs::read(&good_mat).unwrap();
    let good_meta_bytes = fs::read(&good_meta).unwrap();
    assert_eq!(
        omola_core::mat::read_trajectory_file(&good_mat).unwrap(),
        trajectory
    );
    let translate_args = [
        "translate",
        "--model",
        "Model.mo",
        "--class",
        "Model",
        "--library",
        "FixtureLib=1.0",
        "--output",
        "prior",
    ];
    let (ok_build, _, _) = run("match", "translate", &translate_args);
    assert!(ok_build.status.success(), "{ok_build:?}");
    let good_build_stdout = String::from_utf8_lossy(&ok_build.stdout);
    let good_exe = good_build_stdout
        .lines()
        .find_map(|line| line.strip_prefix("Executable: "))
        .unwrap();
    let good_init = good_build_stdout
        .lines()
        .find_map(|line| line.strip_prefix("Init file: "))
        .unwrap();
    let good_exe_bytes = fs::read(good_exe).unwrap();
    let good_init_bytes = fs::read(good_init).unwrap();

    let ordinary = run(
        "ordinary",
        "validate",
        &["project", "validate", "project.toml"],
    )
    .0;
    assert!(ordinary.status.success(), "{ordinary:?}");
    let mut cases = Vec::new();
    for suffix in ["", "-stderr", "-stdout", "-quoted"] {
        let case = format!("marker{suffix}");
        let simulate_case = format!("simulate-marker{suffix}");
        let translate_case = format!("translate-marker{suffix}");
        let wrong = format!("prior/wrong{suffix}");
        cases.push((
            format!("{case}/validate"),
            run(&case, "validate", &["project", "validate", "project.toml"]),
        ));
        cases.push((
            format!("{case}/open"),
            run(&case, "open", &["project", "open", "project.toml"]),
        ));
        cases.push((
            format!("{case}/simulate"),
            run(
                &simulate_case,
                "simulate",
                &["project", "simulate", "project.toml", "--output", &wrong],
            ),
        ));
        cases.push((
            format!("{case}/translate"),
            run(&translate_case, "translate", &translate_args),
        ));
    }
    for (route, (result, _, marker)) in &cases {
        eprintln!(
            "marker-only {route}: exit={:?}, GUI marker={}",
            result.status.code(),
            marker.exists()
        );
    }
    for (route, (result, log, marker)) in cases {
        assert!(!result.status.success(), "{route}: {result:?}");
        assert!(result.stdout.is_empty(), "{route}: {result:?}");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("OMOLA_EXACT_LIBRARY_PIN_FAILED")
                && stderr.contains("exact library pin validation failed"),
            "{route}: {result:?}"
        );
        assert!(
            !String::from_utf8_lossy(&result.stderr)
                .contains("manifest library pins passed a preflight"),
            "{route}: {result:?}"
        );
        assert!(!marker.exists());
        assert_post_load_guard(&log);
    }
    for suffix in ["", "-stderr", "-stdout", "-quoted"] {
        assert!(!prior.join(format!("wrong{suffix}_res.mat")).exists());
        assert!(!prior.join(format!("wrong{suffix}_res.json")).exists());
    }
    assert_eq!(fs::read(&good_mat).unwrap(), good_mat_bytes);
    assert_eq!(fs::read(&good_meta).unwrap(), good_meta_bytes);
    assert_eq!(fs::read(good_exe).unwrap(), good_exe_bytes);
    assert_eq!(fs::read(good_init).unwrap(), good_init_bytes);
    assert_eq!(
        fs::read(prior.join("user-file.txt")).unwrap(),
        b"must not change"
    );
    assert_eq!(fs::read(&manifest).unwrap(), manifest_bytes);
    assert_eq!(fs::read(&source).unwrap(), source_bytes);
}

#[test]
fn inferred_msl_pin_guard_protects_linearization_publication_and_mos_check() {
    let dir = TestDir::new("linear-pin");
    let source = dir.join("M.mo");
    fs::write(
        &source,
        "model M\n  Real x(start=1,fixed=true);\n  Modelica.Blocks.Sources.Constant c(k=1);\nequation der(x)=-x;\nend M;\n",
    )
    .unwrap();
    let source_before = fs::read(&source).unwrap();
    let artifact = dir.join("artifact.mo");
    let matrix = r#"model Linearized
parameter Integer n = 1;
parameter Integer m = 1;
parameter Integer p = 1;
parameter Real x0[n] = {1};
parameter Real u0[m] = {0};
parameter Real A[1,1] = [-1];
parameter Real B[1,1] = [0];
parameter Real C[1,1] = [1];
parameter Real D[1,1] = [0];
Real 'x_state' = x[1];
Real 'u_in' = u[1];
end Linearized;
"#;
    fs::write(&artifact, matrix).unwrap();
    let fake = dir.join("fake-omc");
    executable(
        &fake,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 'OpenModelica controlled stand-in'; exit 0; fi
cp "$1" "$PIN_SCRIPT_LOG"
if ! grep -Fq 'loadModel(Modelica, {"4.1.0"}, requireExactVersion=true)' "$1"; then
    echo 'Error: stand-in did not receive the exact MSL pin'; exit 1
fi
if ! grep -Fq 'loadFile(' "$1"; then
    echo 'Error: stand-in did not receive the user source'; exit 1
fi
if [ "$PIN_CASE" = deny-diagnostic ]; then
    echo 'Error: exact library Modelica 4.1.0 could not be loaded'
elif [ "$PIN_CASE" != match ] && [ "$PIN_CASE" != ordinary ] && grep -Fq 'getVersion(Modelica)' "$1"; then
    case "$PIN_CASE" in
        marker*) ;;
        *) echo 'Error: exact library Modelica 4.1.0 loaded version 4.0.0' ;;
    esac
    case "$PIN_CASE" in
        drift-diagnostic|marker-stderr|marker-stdout|marker-quoted) ;;
        *)
            if grep -Fq 'OMOLA_EXACT_LIBRARY_PIN_FAILED' "$1"; then
                echo OMOLA_EXACT_LIBRARY_PIN_FAILED
            fi
            ;;
    esac
    if [ "$PIN_CASE" = drift ] && grep -F 'getVersion(Modelica)' "$1" | grep -Fq 'exit(1)'; then exit 1; fi
    # Deliberately violate the backend's exit contract in another case:
    # a successful process emits a pin error *and* a plausible artifact.
    # Omola must still refuse to publish it.
fi
if grep -Fq 'omolaLinear := linearize(' "$1"; then
    stage=$(sed -n 's/^cd("\(.*\)");$/\1/p' "$1" | tail -n 1)
    cp "$PIN_ARTIFACT" "$stage/linearized_model.mo"
else
    echo OMOLA_CHECK_OK
fi
case "$PIN_CASE" in
    marker-stderr)
        printf 'stdout finished without LF'
        printf 'OMOLA_EXACT_LIBRARY_PIN_FAILED\n' >&2 ;;
    marker-stdout)
        printf OMOLA_EXACT_LIBRARY_PIN_FAILED
        printf 'ordinary stderr line\n' >&2 ;;
    marker-quoted)
        printf 'stdout finished without LF'
        printf '"OMOLA_EXACT_LIBRARY_PIN_FAILED"\r\n' >&2 ;;
    ordinary)
        printf 'ordinary stdout'
        printf 'description contains OMOLA_EXACT_LIBRARY_PIN_FAILED as text\n' >&2 ;;
esac
"#,
    );
    let run = |case: &str, args: &[&str], log: &Path| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .env("OMOLA_OMC", &fake)
            .env("PIN_CASE", case)
            .env("PIN_SCRIPT_LOG", log)
            .env("PIN_ARTIFACT", &artifact)
            .args(args)
            .output()
            .unwrap()
    };
    let linearize = |case: &str, output: &str| {
        run(
            case,
            &[
                "linearize",
                "--model",
                "M.mo",
                "--class",
                "M",
                "--output",
                output,
            ],
            &dir.join(format!("{case}-linear.log")),
        )
    };
    for mode in [
        "drift",
        "drift-success",
        "drift-diagnostic",
        "deny-diagnostic",
        "marker",
    ] {
        let result = linearize(mode, mode);
        assert!(!result.status.success(), "{mode}: {result:?}");
        let expected = match mode {
            "deny-diagnostic" => "exact library Modelica 4.1.0 could not be loaded",
            "marker" => "OMOLA_EXACT_LIBRARY_PIN_FAILED",
            _ => "exact library Modelica 4.1.0 loaded version 4.0.0",
        };
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
        assert!(!dir.join(mode).join("linearized_model.mo").exists());
        assert_eq!(fs::read(&source).unwrap(), source_before);
    }
    let valid = linearize("match", "good");
    assert!(valid.status.success(), "{valid:?}");
    let published = dir.join("good/linearized_model.mo");
    assert_eq!(fs::read_to_string(&published).unwrap(), matrix);
    let log = fs::read_to_string(dir.join("match-linear.log")).unwrap();
    assert!(log.find("loadFile(").unwrap() < log.find("getVersion(Modelica)").unwrap());
    assert!(
        log.find("getVersion(Modelica)").unwrap() < log.find("omolaLinear := linearize(").unwrap()
    );
    let failed = linearize("drift-success", "good");
    assert!(!failed.status.success(), "{failed:?}");
    assert_eq!(fs::read_to_string(&published).unwrap(), matrix);

    fs::write(
        dir.join("check.mos"),
        "openModel(\"M.mo\", changeDirectory=false);\ncheckModel(\"M\");\n",
    )
    .unwrap();
    let ok = run(
        "match",
        &["run-script", "check.mos"],
        &dir.join("mos-match.log"),
    );
    assert!(ok.status.success(), "{ok:?}");
    let bad = run(
        "drift",
        &["run-script", "check.mos"],
        &dir.join("mos-drift.log"),
    );
    assert!(!bad.status.success(), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr)
            .contains("exact library Modelica 4.1.0 loaded version 4.0.0"),
        "{bad:?}"
    );
    let marker_only = run(
        "marker",
        &["run-script", "check.mos"],
        &dir.join("mos-marker.log"),
    );
    assert!(!marker_only.status.success(), "{marker_only:?}");
    assert!(
        String::from_utf8_lossy(&marker_only.stderr).contains("OMOLA_EXACT_LIBRARY_PIN_FAILED"),
        "{marker_only:?}"
    );
    let ordinary = run(
        "ordinary",
        &["run-script", "check.mos"],
        &dir.join("mos-ordinary.log"),
    );
    assert!(ordinary.status.success(), "{ordinary:?}");
    let split_cases = ["marker-stderr", "marker-stdout", "marker-quoted"].map(|mode| {
        let linear = linearize(mode, mode);
        let mos = run(
            mode,
            &["run-script", "check.mos"],
            &dir.join(format!("mos-{mode}.log")),
        );
        eprintln!(
            "{mode}: linearize={:?}, MOS={:?}",
            linear.status.code(),
            mos.status.code()
        );
        (mode, linear, mos)
    });
    for (mode, linear, mos) in split_cases {
        for result in [linear, mos] {
            assert!(!result.status.success(), "{mode}: {result:?}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("OMOLA_EXACT_LIBRARY_PIN_FAILED"),
                "{result:?}"
            );
        }
        assert!(!dir.join(mode).join("linearized_model.mo").exists());
    }
    assert_eq!(fs::read_to_string(&published).unwrap(), matrix);
    assert_eq!(fs::read(&source).unwrap(), source_before);
}
