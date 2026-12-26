mod support;
use omola_core::mat::{read_csv_trajectory, read_csv_trajectory_file};
use std::{
    fs,
    process::{Command, Output},
};
use support::TestDir;

fn cli(dir: &TestDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn malformed_csv_is_rejected_by_all_read_routes_without_output() {
    let dir = TestDir::new("csv-routes-invalid");
    for (name, text) in [
        ("duplicate", "time,x,x\n0,1,9\n1,2,8\n"),
        ("other_duplicate", "time,x,y,y\n0,1,9,8\n"),
        ("empty", "time,x,\n0,1,9\n"),
        ("duplicate_time", "time,x,time\n0,1,9\n"),
        ("backward", "time,x\n0,1\n2,3\n1,4\n"),
        ("blank", "time,x\n0,1\n\n1,2\n"),
        ("quote_mid", "time,x,y\"z\"\n0,1,2\n"),
        ("after_quote", "time,x,\"y\"z\n0,1,2\n"),
        ("unterminated", "time,x,\"y\n0,1,2\n"),
        ("missing", "time,x\n0,\n"),
        ("nonfinite", "time,x\n0,NaN\n"),
        ("nonfinite_time", "time,x\ninf,1\n"),
        ("ragged", "time,x\n0,1,2\n"),
        ("no_data", "time,x\n"),
        ("bare_cr_header", "time,x,y\rz\n0,1,2\n"),
        ("bare_cr_number", "time,x\n0,1\r"),
        ("bare_cr_after_quote", "time,x,\"y\"\r, z\n0,1,2,3\n"),
    ] {
        fs::write(dir.join("source.csv"), text).unwrap();
        for args in [
            vec!["results", "inspect", "source.csv"],
            vec![
                "results",
                "plot",
                "source.csv",
                "--variables",
                "x",
                "--output",
                "plot.svg",
            ],
            vec![
                "results",
                "query",
                "source.csv",
                "--variables",
                "x",
                "--output",
                "query.csv",
                "--range",
                "0,2",
            ],
        ] {
            let out = cli(&dir, &args);
            assert!(
                !out.status.success(),
                "{name} {args:?}: {}",
                String::from_utf8_lossy(&out.stdout)
            );
            assert!(!dir.join("plot.svg").exists());
            assert!(!dir.join("query.csv").exists());
        }
        assert!(read_csv_trajectory(text).is_err(), "{name}: core reader");
        assert_eq!(fs::read_to_string(dir.join("source.csv")).unwrap(), text);
    }
}

#[test]
fn multiline_utf8_event_rows_survive_inspect_plot_and_query() {
    let dir = TestDir::new("csv-routes-valid");
    let name = "測定\n出力\"A";
    let text = "time,\"測定\n出力\"\"A\",\"plant, output\"\r\n0,1.2345678901234567,9\r\n1,-2,8\r\n1,3,7\r\n2,4,6\r\n";
    fs::write(dir.join("source.csv"), text).unwrap();
    let inspect = cli(&dir, &["results", "inspect", "source.csv"]);
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let stdout = String::from_utf8(inspect.stdout).unwrap();
    assert!(stdout.contains("Rows: 4"));
    assert!(stdout.contains(name));
    let plot = cli(
        &dir,
        &[
            "results",
            "plot",
            "source.csv",
            "--variables",
            name,
            "--output",
            "plot.svg",
        ],
    );
    assert!(
        plot.status.success(),
        "{}",
        String::from_utf8_lossy(&plot.stderr)
    );
    assert!(fs::read_to_string(dir.join("plot.svg"))
        .unwrap()
        .contains("<svg"));
    for (args, output, expected) in [
        (
            vec!["--range", "0,2"],
            "range.csv",
            vec![1.2345678901234567, -2.0, 3.0, 4.0],
        ),
        (
            vec!["--at", "1", "--event-side", "before"],
            "before.csv",
            vec![-2.0],
        ),
        (
            vec!["--at", "1", "--event-side", "after"],
            "after.csv",
            vec![3.0],
        ),
    ] {
        let mut command = vec![
            "results",
            "query",
            "source.csv",
            "--variables",
            name,
            "--output",
            output,
        ];
        command.extend(args);
        let out = cli(&dir, &command);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result = read_csv_trajectory_file(&dir.join(output)).unwrap();
        assert_eq!(result.series(name).unwrap(), expected);
        if output == "range.csv" {
            assert_eq!(result.time, [0.0, 1.0, 1.0, 2.0]);
        }
    }
    let result = read_csv_trajectory(text).unwrap();
    assert_eq!(result.time, [0.0, 1.0, 1.0, 2.0]);
    assert_eq!(
        result.series("plant, output").unwrap(),
        [9.0, 8.0, 7.0, 6.0]
    );
    assert_eq!(fs::read_to_string(dir.join("source.csv")).unwrap(), text);
}

#[test]
fn csv_accepted_numeric_spacing_and_quoted_crlf_keep_exact_names() {
    let dir = TestDir::new("csv-routes-whitespace");
    let name = "測定\r\n 出力";
    let text = "time,\"測定\r\n 出力\"  , x \r\n 0 , 1.25 , 3 \r\n1,\" -2.5 \" ,4";
    fs::write(dir.join("source.csv"), text).unwrap();
    let inspect = cli(&dir, &["results", "inspect", "source.csv"]);
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let parsed = read_csv_trajectory(text).unwrap();
    assert_eq!(parsed.time, [0.0, 1.0]);
    assert_eq!(parsed.series(name).unwrap(), [1.25, -2.5]);
    assert_eq!(parsed.series(" x ").unwrap(), [3.0, 4.0]);
    let out = cli(
        &dir,
        &[
            "results",
            "query",
            "source.csv",
            "--variables",
            name,
            "--output",
            "range.csv",
            "--range",
            "0,1",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exported = read_csv_trajectory_file(&dir.join("range.csv")).unwrap();
    assert_eq!(exported.time, parsed.time);
    assert_eq!(exported.series(name), parsed.series(name));
}

#[test]
fn literal_nonempty_header_names_are_not_trimmed_by_the_reader() {
    let dir = TestDir::new("csv-literal-names");
    // Whitespace-only is not an empty field. A quoted bare CR also remains
    // part of a literal name rather than splitting the record.
    let text = "time,\" \",\"a\rb\"\n0,3,9\n1,4,8\n";
    fs::write(dir.join("source.csv"), text).unwrap();
    let inspect = cli(&dir, &["results", "inspect", "source.csv"]);
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let parsed = read_csv_trajectory(text).unwrap();
    assert_eq!(parsed.series(" ").unwrap(), [3.0, 4.0]);
    assert_eq!(parsed.series("a\rb").unwrap(), [9.0, 8.0]);
    // Query's existing exact comma-delimited names support these two names;
    // plot's legacy trimming behavior is separately tracked as #303.
    let out = cli(
        &dir,
        &[
            "results",
            "query",
            "source.csv",
            "--variables",
            " ,a\rb",
            "--output",
            "query.csv",
            "--range",
            "0,1",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let restored = read_csv_trajectory_file(&dir.join("query.csv")).unwrap();
    assert_eq!(restored, parsed);
}
