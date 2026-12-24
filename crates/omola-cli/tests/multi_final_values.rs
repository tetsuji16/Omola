use std::{fs, path::PathBuf, process::Command, time::SystemTime};
struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "omola-multi-final-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn run(&self, extra: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&self.0)
            .args([
                "bridge",
                "call",
                "--function",
                "Dymola.simulateMultiExtendedModel",
                "--model",
                "Drift.mo",
                "--class",
                "Drift",
                "--start-time",
                "0",
                "--stop-time",
                "1",
                "--initial-names",
                "n",
                "--initial-values",
                "2;2.5;4",
            ])
            .args(extra)
            .output()
            .unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn invalid_final_selection_rejected_before_creating_sweep() {
    let dir = Dir::new();
    for final_names in ["x,x", "time", "{}"] {
        let out = dir.run(&["--final-names", final_names, "--output", "out"]);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("finalNames must be distinct"),
            "{out:?}"
        );
        assert!(!dir.0.join("out").exists());
    }
}

#[test]
#[ignore = "requires real OpenModelica"]
fn ordered_final_values_and_failed_middle_run_on_real_omc() {
    let dir = Dir::new();
    fs::write(dir.0.join("Drift.mo"), "model Drift\nparameter Integer n=1;\nReal x(start=1,fixed=true);\nReal y;\nReal elapsed;\nReal reverse;\nequation der(x)=n; y=2*x; elapsed=time; reverse=-time;\nend Drift;\n").unwrap();
    for format in ["mat", "csv"] {
        // OMC CSV omits parameters, unlike MAT; do not manufacture a value from the requested override.
        let names = if format == "mat" {
            "y,x,elapsed,reverse,n"
        } else {
            "y,x,elapsed,reverse"
        };
        let out = dir.run(&[
            "--final-names",
            names,
            "--output",
            format,
            "--result-format",
            format,
        ]);
        assert!(!out.status.success(), "{out:?}");
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.0.join(format).join("sweep.json")).unwrap())
                .unwrap();
        assert_eq!(
            summary["final_names"],
            serde_json::json!(names.split(',').collect::<Vec<_>>())
        );
        let rows = summary["runs"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (i, n) in [(0, 2.0), (2, 4.0)] {
            let row = &rows[i];
            assert_eq!(row["status"], "ok", "{row}");
            assert_eq!(row["values"]["n"].as_f64(), Some(n));
            assert_eq!(row["final_time"].as_f64(), Some(1.0));
            let result_path = PathBuf::from(row["result_file"].as_str().unwrap());
            assert!(result_path.is_file());
            let metadata: serde_json::Value =
                serde_json::from_slice(&fs::read(row["run_metadata"].as_str().unwrap()).unwrap())
                    .unwrap();
            assert_eq!(metadata["initial"], serde_json::json!([format!("n={n}")]));
            assert_eq!(metadata["output_result_file"], row["result_file"]);
            let values = row["final_values"].as_array().unwrap();
            assert_eq!(values.len(), names.split(',').count());
            assert_eq!(values[2].as_f64(), Some(1.0), "{row}");
            assert_eq!(values[3].as_f64(), Some(-1.0), "{row}");
            if format == "mat" {
                assert_eq!(values[4].as_f64(), Some(n), "{row}");
            }
            assert!(
                (values[0].as_f64().unwrap() - 2.0 * (1.0 + n)).abs() < 1e-6,
                "{row}"
            );
            assert!(
                (values[1].as_f64().unwrap() - (1.0 + n)).abs() < 1e-6,
                "{row}"
            );
        }
        assert_eq!(rows[1]["values"]["n"].as_f64(), Some(2.5));
        assert_eq!(rows[1]["status"], "failed");
        assert!(rows[1]["error"].as_str().is_some_and(|e| !e.is_empty()));
        assert!(rows[1]["final_values"].is_null());
        assert!(rows[1]["final_time"].is_null());
    }
}
