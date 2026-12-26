#![cfg(unix)]

mod support;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use support::TestDir;

fn run(cwd: &Path, fake: &Path, library: &Path, via_env: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_omola"));
    command
        .current_dir(cwd)
        .env("OMOLA_OMC", fake)
        .env_remove("OMOLA_MODELICA_COMPLIANCE")
        .args(["compat", "modelica-compliance", "--format", "json"]);
    if via_env {
        command.env("OMOLA_MODELICA_COMPLIANCE", library);
    } else {
        command.arg("--library").arg(library);
    }
    command.output().unwrap()
}

#[test]
fn compliance_package_resolves_from_caller_not_omc_scratch_directory() {
    let dir = TestDir::new("compliance-path");
    let original = dir.join("original");
    let relative = Path::new("Suite With Spaces/ModelicaCompliance");
    let library = original.join(relative);
    let category = library.join("Connections/Declarations");
    fs::create_dir_all(&category).unwrap();
    fs::write(
        library.join("package.mo"),
        "package ModelicaCompliance\nend ModelicaCompliance;\n",
    )
    .unwrap();
    fs::write(
        category.join("Good.mo"),
        "within ModelicaCompliance.Connections.Declarations;\nmodel Good\n annotation(__ModelicaAssociation(TestCase(shouldPass=true)));\nend Good;\n",
    )
    .unwrap();
    fs::write(
        category.join("Bad.mo"),
        "within ModelicaCompliance.Connections.Declarations;\nmodel Bad\n annotation(__ModelicaAssociation(TestCase(shouldPass=false)));\nend Bad;\n",
    )
    .unwrap();
    let fake = dir.join("fake-omc");
    // Resolve the script's loadFile target from the actual compiler process cwd,
    // just as OMC does. Never count a load failure as a rejected negative case.
    fs::write(
        &fake,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo 'OpenModelica test stand-in'; exit 0; fi
package=$(sed -n 's/^omolaLoaded := loadFile("\([^"]*\)");$/\1/p' "$1")
if ! [ -f "$package" ]; then
    echo OMOLA_LOAD_FAILED
    echo "Error: package not found from compiler cwd: $package"
    exit 0
fi
if grep -q 'checkModel(ModelicaCompliance.Connections.Declarations.Bad)' "$1"; then
    echo OMOLA_CHECK_FAILED
    echo 'Error: invalid negative fixture'
else
    echo OMOLA_CHECK_OK
    echo OMOLA_CHECK_ONLY
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let assert_report = |output: Output| {
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let category = &report["categories"][0];
        assert_eq!(category["tests"], 2, "{report}");
        assert_eq!(category["pass"], 2, "{report}");
        assert_eq!(category["fail"], 0, "{report}");
        assert_eq!(category["results"][0]["actual"], "rejected");
        assert_eq!(category["results"][1]["actual"], "accepted");
    };
    assert_report(run(&original, &fake, &library, false));
    assert_report(run(&original, &fake, relative, false));
    let moved = dir.join("moved working directory");
    fs::rename(&original, &moved).unwrap();
    assert_report(run(&moved, &fake, relative, true));

    let missing = run(&moved, &fake, Path::new("absent"), false);
    assert!(!missing.status.success(), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("could not read the Modelica-Compliance category"),
        "{missing:?}"
    );
}
