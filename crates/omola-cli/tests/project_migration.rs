mod support;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use support::TestDir;

fn run(cwd: &Path, absent_compiler: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(cwd)
        .env("OMOLA_OMC", absent_compiler)
        .args(args)
        .output()
        .unwrap()
}

const MANIFEST: &str = r#"
schema_version = 1
name = "portable"
model_file = "models/Portable/package.mo"
entry_model = "Portable.Entry"
package_roots = ["models", "packages"]
dependencies = [{name = "FixtureLib", version = "1.0"}]
[simulation]
stop_time = 2.0
parameters = {gain = 2.5}
"#;

fn fixture(project: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let contents = [
        ("project.toml", MANIFEST.replace('\n', "\r\n").into_bytes()),
        (
            "models/Portable/package.mo",
            "package Portable\r\n// 日本語コメント\r\nend Portable;\r\n".as_bytes().to_vec(),
        ),
        (
            "models/Portable/Entry.mo",
            "within Portable;\r\nmodel Entry\r\n  parameter Real gain = 1;\r\n  Real x;\r\ninitial equation x = 2;\r\nequation der(x) = gain * FixtureLib.rate;\r\nend Entry;\r\n".as_bytes().to_vec(),
        ),
        ("models/Portable/package.order", b"Entry\r\n".to_vec()),
        (
            "packages/FixtureLib 1.0/package.mo",
            "package FixtureLib\r\n  constant Real rate = 3;\r\n  annotation(version=\"1.0\");\r\nend FixtureLib;\r\n".as_bytes().to_vec(),
        ),
    ];
    contents
        .into_iter()
        .map(|(name, bytes)| {
            let path = project.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &bytes).unwrap();
            (PathBuf::from(name), bytes)
        })
        .collect()
}

fn canonical_path(value: &Value) -> PathBuf {
    PathBuf::from(value.as_str().unwrap())
}

#[test]
fn inspection_relocates_moved_unicode_project_without_rewriting_source_or_pins() {
    let dir = TestDir::new("project-migration");
    let original = dir.join("original project");
    let bytes = fixture(&original);
    let absent = dir.join("compiler-not-installed");
    let inspect = |relative: &str, project: &Path| {
        let output = run(
            &dir,
            &absent,
            &["project", "inspect", relative, "--format", "json"],
        );
        assert!(output.status.success(), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["format_version"], 1);
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["name"], "portable");
        assert_eq!(value["entry_model"], "Portable.Entry");
        assert_eq!(
            canonical_path(&value["project_root"]),
            project.canonicalize().unwrap()
        );
        assert_eq!(
            canonical_path(&value["manifest_path"]),
            project.join("project.toml").canonicalize().unwrap()
        );
        assert_eq!(
            canonical_path(&value["model_file"]),
            project
                .join("models/Portable/package.mo")
                .canonicalize()
                .unwrap()
        );
        let roots = value["package_roots"].as_array().unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(
            canonical_path(&roots[0]),
            project.join("models").canonicalize().unwrap()
        );
        assert_eq!(
            canonical_path(&roots[1]),
            project.join("packages").canonicalize().unwrap()
        );
        assert_eq!(
            value["dependencies"],
            serde_json::json!([{"name":"FixtureLib", "version":"1.0"}])
        );
        assert_eq!(
            value["simulation"],
            serde_json::json!({"stop_time":2.0,"parameters":{"gain":2.5}})
        );
        for (name, expected) in &bytes {
            assert_eq!(fs::read(project.join(name)).unwrap(), *expected, "{name:?}");
        }
    };
    inspect("original project/project.toml", &original);
    let moved = dir.join("relocated project 日本語");
    fs::rename(&original, &moved).unwrap();
    assert!(!original.exists());
    inspect("relocated project 日本語/project.toml", &moved);
}

#[test]
fn all_project_entries_reject_invalid_class_before_backend_discovery() {
    let dir = TestDir::new("project-invalid-class");
    let project = dir.join("project");
    let bytes = fixture(&project);
    let absent = dir.join("compiler-not-installed");
    for invalid in [
        "",
        "Portable..Entry",
        "1Entry",
        "Portable.Entry;",
        "Portable.Entry ",
        "Portable.'Entry'",
    ] {
        let manifest = MANIFEST.replace(
            "entry_model = \"Portable.Entry\"",
            &format!("entry_model = \"{invalid}\""),
        );
        fs::write(project.join("project.toml"), &manifest).unwrap();
        for args in [
            vec![
                "project",
                "inspect",
                "project/project.toml",
                "--format",
                "json",
            ],
            vec!["project", "validate", "project/project.toml"],
            vec!["project", "simulate", "project/project.toml"],
            vec!["project", "open", "project/project.toml"],
        ] {
            let output = run(&dir, &absent, &args);
            assert!(!output.status.success(), "{invalid:?} {args:?}: {output:?}");
            assert!(output.stdout.is_empty(), "{invalid:?} {args:?}: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("class must be a qualified Modelica name"),
                "{invalid:?} {args:?}: {stderr}"
            );
            assert!(!project.join("out").exists());
        }
        // The same bad manifest and all model/package files remain intact.
        assert_eq!(
            fs::read(project.join("project.toml")).unwrap(),
            manifest.as_bytes()
        );
        for (name, expected) in bytes
            .iter()
            .filter(|(name, _)| name != Path::new("project.toml"))
        {
            assert_eq!(fs::read(project.join(name)).unwrap(), *expected, "{name:?}");
        }
    }
}
