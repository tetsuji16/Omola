use serde_json::Value;
use std::{fs, path::Path, process::Command, time::SystemTime};

fn report(manifest: &Path, success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_omola"))
        .args(["compat", "run", "--manifest"])
        .arg(manifest)
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[ignore = "requires real OpenModelica 1.27.x"]
fn stiff_and_dae_match_independent_analytic_samples() {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/numerical/manifest.toml");
    let r = report(&manifest, true);
    assert_eq!(r["totals"], serde_json::json!({"pass":2,"fail":0,"skip":0}));
    for (id, times) in [("stiff-tracking", 9), ("nonlinear-constraint", 6)] {
        let fixture = r["fixtures"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap();
        let n = &fixture["numeric_comparison"];
        assert_eq!(n["time_samples_checked"], times);
        assert_eq!(n["values_compared"], 2 * times);
        println!("{id}: {n}");
    }
}

#[test]
#[ignore = "requires real OpenModelica 1.27.x"]
fn a_rounded_reference_cannot_pass_as_an_exact_observation() {
    let dir = std::env::temp_dir().join(format!(
        "omola-golden-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    fs::write(dir.join("Precision.mo"), "model Precision\n Real x(start=1.234567890123,fixed=true);\nequation der(x)=0;\nend Precision;\n").unwrap();
    let manifest = dir.join("manifest.toml");
    fs::write(
        &manifest,
        r#"schema_version=2
name="comparison precision"
modelica_spec_version="3.6"
[[fixtures]]
id="constant"
model="Precision.mo"
class="Precision"
operation="simulate"
expected="pass"
feature_tags=["numerical.precision"]
provenance="original analytic constant"
license="MIT"
libraries=[]
stop_time=1.0
[fixtures.comparison]
golden_csv="reference.csv"
variables=["x"]
units={ x="1" }
time_alignment="interpolate"
absolute_tolerance=1e-12
relative_tolerance=0.0
"#,
    )
    .unwrap();
    let csv = dir.join("reference.csv");
    fs::write(&csv, "time,x\n0,1.234567890123\n1,1.234567890123\n").unwrap();
    assert_eq!(report(&manifest, true)["totals"]["pass"], 1);
    fs::write(&csv, "time,x\n0,1.23457\n0.5,1.234567890123\n1,1.23457\n").unwrap();
    let r = report(&manifest, false);
    assert_eq!(r["totals"]["fail"], 1);
    let msg = r["fixtures"][0]["message"].as_str().unwrap();
    assert!(
        msg.contains("2 failing sampled interval(s)") && msg.contains("x [0, 0]; x [1, 1]"),
        "{msg}"
    );
}
