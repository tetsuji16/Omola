use std::{fs, process::Command};

#[test]
fn early_compiler_or_validation_failure_leaves_no_automatic_output_directory() {
    let root = omola_core::TempDir::new_in(&std::env::temp_dir(), "cli-output").unwrap();
    let path = root.path();
    fs::write(path.join("A.mo"), "model A Real x; end A;").unwrap();
    // Discover accepts any existing regular file. Invalid class/time must fail
    // before invoking the compiler, so no real OMC is required for these cases.
    let dummy = path.join("unused-compiler");
    fs::write(&dummy, "must never execute").unwrap();
    let missing = path.join("missing-compiler");
    let explicit = path.join("explicit");
    fs::create_dir(&explicit).unwrap();
    fs::write(explicit.join("sentinel"), "untouched").unwrap();
    for (command, class, extra, compiler, message) in [
        (
            "linearize",
            "A",
            vec!["--time", "-1"],
            &dummy,
            "linearization time",
        ),
        (
            "linearize",
            "A;Bad",
            vec![],
            &dummy,
            "qualified Modelica name",
        ),
        ("linearize", "A", vec![], &missing, "OMOLA_OMC"),
        ("translate", "A", vec![], &missing, "OMOLA_OMC"),
    ] {
        for explicit_output in [false, true] {
            let mut invocation = Command::new(env!("CARGO_BIN_EXE_omola"));
            invocation
                .current_dir(path)
                .env("OMOLA_OMC", compiler)
                .args([command, "--model", "A.mo", "--class", class])
                .args(&extra);
            if explicit_output {
                invocation.args(["--output", "explicit"]);
            }
            let result = invocation.output().unwrap();
            assert!(!result.status.success());
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(stderr.contains(message), "{stderr}");
            assert_eq!(
                fs::read_to_string(explicit.join("sentinel")).unwrap(),
                "untouched"
            );
            assert!(
                !fs::read_dir(path).unwrap().any(|entry| {
                    let name = entry.unwrap().file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("omola-build-") || name.starts_with("omola-linearize-")
                }),
                "early {command} error leaked an automatic output directory: {stderr}"
            );
        }
    }
}
