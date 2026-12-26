mod support;
use omola_core::mat::{
    read_csv_trajectory_file, write_trajectory, ResultVariable, TrajectoryResult,
};
use std::{
    fs,
    process::{Command, Output},
};
use support::TestDir;

fn cli(dir: &TestDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", dir.join("must-not-run-omc"))
        .args(args)
        .output()
        .unwrap()
}
fn success(dir: &TestDir, args: &[&str]) {
    let out = cli(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
fn reject(dir: &TestDir, args: &[&str], diagnostic: &str) {
    let out = cli(dir, args);
    assert!(!out.status.success(), "{args:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(diagnostic),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn csv_exact_names_select_correct_curves_and_values() {
    let dir = TestDir::new("exact-csv");
    let source = r#"time,x," x ","plant, output","測定""値","line
name"
0,1,92,17,41,71
1,2,91,18,42,72
"#;
    fs::write(dir.join("input.csv"), source).unwrap();
    for command in ["plot", "query", "export-csv"] {
        let out = if command == "plot" {
            "bad.svg"
        } else {
            "bad.csv"
        };
        let mut args = vec![
            "results",
            command,
            "input.csv",
            "--variables",
            " x ",
            "--output",
            out,
        ];
        if command == "query" {
            args.extend(["--range", "0,1"]);
        }
        reject(&dir, &args, "ambiguous");
        assert!(!dir.join(out).exists());
    }
    let names = [" x ", "x", "plant, output", "測定\"値", "line\nname"];
    let expected = [
        [92.0, 91.0],
        [1.0, 2.0],
        [17.0, 18.0],
        [41.0, 42.0],
        [71.0, 72.0],
    ];
    for command in ["plot", "query", "export-csv"] {
        let out = match command {
            "plot" => "exact.svg",
            "query" => "query.csv",
            _ => "export.csv",
        };
        let mut args = vec!["results", command, "input.csv"];
        for name in names {
            args.extend(["--variable", name]);
        }
        args.extend(["--output", out]);
        if command == "query" {
            args.extend(["--range", "0,1"]);
        }
        success(&dir, &args);
        if command == "plot" {
            let svg = fs::read_to_string(dir.join(out)).unwrap();
            let xml = roxmltree::Document::parse(&svg).unwrap();
            let curves = xml
                .descendants()
                .filter(|n| n.has_tag_name("polyline"))
                .collect::<Vec<_>>();
            assert_eq!(
                curves
                    .iter()
                    .map(|n| n.attribute("data-variable").unwrap())
                    .collect::<Vec<_>>(),
                names
            );
            let coords = |i: usize| {
                curves[i]
                    .attribute("points")
                    .unwrap()
                    .split_whitespace()
                    .map(|point| point.split_once(',').unwrap().1.parse::<f64>().unwrap())
                    .collect::<Vec<_>>()
            };
            assert!(coords(0)[0] < coords(0)[1], "92 to 91 must slope down");
            assert!(coords(1)[0] > coords(1)[1], "1 to 2 must slope up");
            assert!(coords(0)[0] < coords(1)[0], "92 must plot above 1");
            let legend = xml
                .descendants()
                .find(|n| n.attribute("class") == Some("legend"))
                .unwrap();
            assert_eq!(
                legend
                    .children()
                    .filter(|n| n.has_tag_name("text"))
                    .map(|n| n.text().unwrap())
                    .collect::<Vec<_>>(),
                names
            );
        } else {
            let result = read_csv_trajectory_file(&dir.join(out)).unwrap();
            assert_eq!(
                result
                    .variables
                    .iter()
                    .map(|v| v.name.as_str())
                    .collect::<Vec<_>>(),
                names
            );
            for (name, values) in names.iter().zip(expected) {
                assert_eq!(result.series(name).unwrap(), values);
            }
            assert_eq!(result.time, [0.0, 1.0]);
        }
    }
    success(
        &dir,
        &[
            "results",
            "plot",
            "input.csv",
            "--variables",
            "x, 測定\"値",
            "--output",
            "legacy.svg",
        ],
    );
    success(
        &dir,
        &[
            "results",
            "query",
            "input.csv",
            "--variables",
            "x, 測定\"値",
            "--output",
            "legacy.csv",
            "--range",
            "0,1",
        ],
    );
    for (args, diagnostic) in [
        (
            vec![
                "results",
                "plot",
                "input.csv",
                "--variables",
                "x",
                "--variable",
                "x",
                "--output",
                "mixed.svg",
            ],
            "not both",
        ),
        (
            vec![
                "results",
                "query",
                "input.csv",
                "--variable",
                "x",
                "--variable",
                "x",
                "--output",
                "duplicate.csv",
                "--range",
                "0,1",
            ],
            "repeated",
        ),
        (
            vec![
                "results",
                "export-csv",
                "input.csv",
                "--variable",
                "missing",
                "--output",
                "missing.csv",
            ],
            "missing",
        ),
    ] {
        reject(&dir, &args, diagnostic);
    }
    for name in ["mixed.svg", "duplicate.csv", "missing.csv"] {
        assert!(!dir.join(name).exists());
    }
    assert_eq!(fs::read_to_string(dir.join("input.csv")).unwrap(), source);
}

#[test]
fn native_mat_exact_names_do_not_relax_compiler_fallback_validation() {
    let dir = TestDir::new("exact-mat");
    let names = [
        "time",
        "x",
        "a,b",
        "q\"v",
        " x",
        "unsafe); system(\"echo BAD\");",
    ];
    let result = TrajectoryResult {
        variables: names
            .iter()
            .map(|n| ResultVariable {
                name: (*n).into(),
                description: String::new(),
                is_parameter: false,
            })
            .collect(),
        time: vec![0.0, 1.0],
        values: vec![
            vec![0.0, 1.0],
            vec![1.0, 2.0],
            vec![3.0, 4.0],
            vec![5.0, 6.0],
            vec![7.0, 8.0],
            vec![9.0, 10.0],
        ],
    };
    let bytes = write_trajectory(&result).unwrap();
    fs::write(dir.join("source.mat"), &bytes).unwrap();
    for command in ["query", "export-csv"] {
        let output = if command == "query" {
            "query.csv"
        } else {
            "export.csv"
        };
        let mut args = vec!["results", command, "source.mat"];
        for name in &names[1..] {
            args.extend(["--variable", name]);
        }
        args.extend(["--output", output]);
        if command == "query" {
            args.extend(["--range", "0,1"]);
        }
        success(&dir, &args);
        let read = read_csv_trajectory_file(&dir.join(output)).unwrap();
        for (i, name) in names[1..].iter().enumerate() {
            assert_eq!(read.series(name).unwrap(), result.values[i + 1]);
        }
    }
    success(
        &dir,
        &[
            "results",
            "plot",
            "source.mat",
            "--variable",
            "a,b",
            "--variable",
            "q\"v",
            "--output",
            "mat.svg",
        ],
    );
    fs::write(dir.join("unsupported.mat"), b"not a supported MAT layout").unwrap();
    reject(
        &dir,
        &[
            "results",
            "export-csv",
            "unsupported.mat",
            "--variable",
            names[5],
            "--output",
            "bad.csv",
        ],
        "fallback",
    );
    assert!(!dir.join("bad.csv").exists());
    assert_eq!(fs::read(dir.join("source.mat")).unwrap(), bytes);
}

#[test]
fn exact_and_legacy_modes_reject_ambiguous_column_identity_and_keep_outputs() {
    let dir = TestDir::new("exact-ambiguous");
    fs::write(
        dir.join("input.csv"),
        "time,a,b,\"a,b\",\"\tname\r\"\n0,1,2,3,4\n1,5,6,7,8\n",
    )
    .unwrap();
    for command in ["plot", "query", "export-csv"] {
        let output = if command == "plot" {
            "blocked.svg"
        } else {
            "blocked.csv"
        };
        let mut args = vec![
            "results",
            command,
            "input.csv",
            "--variables",
            "a,b",
            "--output",
            output,
        ];
        if command == "query" {
            args.extend(["--range", "0,1"]);
        }
        reject(&dir, &args, "ambiguous");
        assert!(!dir.join(output).exists());
    }
    success(
        &dir,
        &[
            "results",
            "plot",
            "input.csv",
            "--variable",
            "a",
            "--variable",
            "b",
            "--variable",
            "a,b",
            "--variable",
            "\tname\r",
            "--output",
            "literal.svg",
        ],
    );
    let svg = fs::read_to_string(dir.join("literal.svg")).unwrap();
    let xml = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(
        xml.descendants()
            .filter(|n| n.has_tag_name("polyline"))
            .map(|n| n.attribute("data-variable").unwrap())
            .collect::<Vec<_>>(),
        ["a", "b", "a,b", "\tname\r"]
    );
    let original = fs::read(dir.join("literal.svg")).unwrap();
    let out = cli(
        &dir,
        &[
            "results",
            "plot",
            "input.csv",
            "--variable",
            "a,b",
            "--output",
            "literal.svg",
        ],
    );
    assert!(!out.status.success());
    assert_eq!(fs::read(dir.join("literal.svg")).unwrap(), original);
    fs::write(dir.join("invalid-xml.csv"), "time,\"a\u{1}b\"\n0,1\n1,2\n").unwrap();
    reject(
        &dir,
        &[
            "results",
            "plot",
            "invalid-xml.csv",
            "--variable",
            "a\u{1}b",
            "--output",
            "invalid.svg",
        ],
        "SVG XML",
    );
    assert!(!dir.join("invalid.svg").exists());
}

#[test]
fn unsupported_mat_fallback_allows_only_unambiguous_simple_identifiers() {
    let dir = TestDir::new("exact-fallback");
    fs::write(dir.join("old.mat"), b"unsupported native MAT format").unwrap();
    let source = dir.join("fake.rs");
    let executable = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    fs::write(&source,r#"
use std::{env,fs,io::Write};
fn main() {
    let mut log=fs::OpenOptions::new().create(true).append(true).open(env::current_exe().unwrap().with_file_name("trace")).unwrap();
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {writeln!(log,"version").unwrap();println!("Fake OMC 1.27.1");return;}
    let script=fs::read_to_string(arg).unwrap();
    if script.contains("readSimulationResultVars") {
        writeln!(log,"vars").unwrap();
        println!("OMOLA_VAR:time\nOMOLA_VAR:x\nOMOLA_VAR: x \nOMOLA_VAR:y");
    } else {
        assert!(script.contains("{time,x,y}"),"{script}");
        writeln!(log,"rows").unwrap();
        println!("OMOLA_ROW:0,1,9\nOMOLA_ROW:1,2,8");
    }
}
"#).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap()
        .success());
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_omola"))
            .current_dir(&dir)
            .env("OMOLA_OMC", &executable)
            .args(["results", "export-csv", "old.mat"])
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&[
        "--variable",
        "x); system(\"BAD\");",
        "--output",
        "unsafe.csv",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("fallback requires simple"));
    assert!(!dir.join("trace").exists());
    assert!(!dir.join("unsafe.csv").exists());
    let out = run(&["--variables", " x ", "--output", "ambiguous.csv"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous"));
    assert_eq!(
        fs::read_to_string(dir.join("trace")).unwrap(),
        "version\nvars\n"
    );
    assert!(!dir.join("ambiguous.csv").exists());
    let out = run(&["--variable", "x", "--variable", "y", "--output", "good.csv"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = read_csv_trajectory_file(&dir.join("good.csv")).unwrap();
    assert_eq!(result.time, [0.0, 1.0]);
    assert_eq!(result.series("x").unwrap(), [1.0, 2.0]);
    assert_eq!(result.series("y").unwrap(), [9.0, 8.0]);
    assert_eq!(
        fs::read_to_string(dir.join("trace")).unwrap(),
        "version\nvars\nversion\nvars\nversion\nrows\n"
    );
}
