mod support;

use std::{fs, path::Path, process::Command};
use support::TestDir;

// Independently encode MATLAB v4 Atrajectory 1.1; do not use Omola's writer.
fn header(out: &mut Vec<u8>, kind: i32, rows: usize, cols: usize, name: &str) {
    for value in [kind, rows as i32, cols as i32, 0, name.len() as i32 + 1] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(name.as_bytes());
    out.push(0);
}
fn text_matrix(out: &mut Vec<u8>, name: &str, rows: &[&str], transposed: bool) {
    let width = rows.iter().map(|s| s.len()).max().unwrap().max(1);
    if transposed {
        header(out, 51, width, rows.len(), name);
        for row in rows {
            for j in 0..width {
                out.push(*row.as_bytes().get(j).unwrap_or(&b' '));
            }
        }
    } else {
        header(out, 51, rows.len(), width, name);
        for j in 0..width {
            for row in rows {
                out.push(*row.as_bytes().get(j).unwrap_or(&b' '));
            }
        }
    }
}
fn numeric(out: &mut Vec<u8>, name: &str, rows: &[Vec<f64>], transposed: bool) {
    let width = rows[0].len();
    if transposed {
        header(out, 0, width, rows.len(), name);
        for row in rows {
            for value in row {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    } else {
        header(out, 0, rows.len(), width, name);
        for j in 0..width {
            for row in rows {
                out.extend_from_slice(&row[j].to_le_bytes());
            }
        }
    }
}
fn fixture(transposed: bool, defect: &str) -> Vec<u8> {
    let mut out = Vec::new();
    text_matrix(
        &mut out,
        "Aclass",
        &[
            "Atrajectory",
            "1.1",
            "",
            if transposed { "binTrans" } else { "binNormal" },
        ],
        false,
    );
    text_matrix(&mut out, "name", &["time", "x", "alias", "k"], transposed);
    text_matrix(
        &mut out,
        "description",
        &["clock", "state", "negative", "gain"],
        transposed,
    );
    let mut info = vec![
        vec![0.0, 1.0, 0.0, -1.0],
        vec![2.0, 2.0, 0.0, -1.0],
        vec![2.0, -2.0, 0.0, -1.0],
        vec![1.0, 2.0, 0.0, 0.0],
    ];
    // Deliberately corrupt x, while the selected route requests only k.
    match defect {
        "fractional dataset" => info[1][0] = 2.9,
        "NaN dataset" => info[1][0] = f64::NAN,
        "fractional index" => info[1][1] = -2.9,
        "outside matrix" => info[1][1] = 3.0,
        "extra metadata" => info.push(vec![2.0, 2.0, 0.0, -1.0]),
        "valid" => {}
        _ => panic!("unknown fixture"),
    }
    numeric(&mut out, "dataInfo", &info, transposed);
    numeric(
        &mut out,
        "data_1",
        &[vec![0.0, 4.0], vec![1.0, 4.0]],
        transposed,
    );
    numeric(
        &mut out,
        "data_2",
        &[
            vec![0.0, 1.0],
            vec![0.5, 2.0],
            vec![0.5, -3.0],
            vec![1.0, 4.0],
        ],
        transposed,
    );
    out
}

fn cli(dir: &Path, args: &[&str]) -> std::process::Output {
    // Prove that a recognized corrupt file errors before OMC discovery, even
    // on CI where OMC is installed. Unrecognized .mat still reaches discovery.
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .env("OMOLA_OMC", dir.join("no-compiler"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn corrupt_data_info_is_rejected_on_all_result_routes() {
    let dir = TestDir::new("mat-data-info-routes");
    let mut discrepancies = Vec::new();
    for transposed in [true, false] {
        for (defect, expected) in [
            ("fractional dataset", "nonintegral or out-of-range dataInfo"),
            ("NaN dataset", "nonintegral or out-of-range dataInfo"),
            ("fractional index", "nonintegral or out-of-range dataInfo"),
            ("outside matrix", "outside its data matrix"),
            ("extra metadata", "invalid dataInfo shape"),
        ] {
            for source in ["source.mat", "source.dsres"] {
                let bytes = fixture(transposed, defect);
                fs::write(dir.join(source), &bytes).unwrap();
                for (route, output) in [
                    (vec!["results", "inspect", source], None),
                    (
                        vec![
                            "results",
                            "plot",
                            source,
                            "--variable",
                            "k",
                            "--output",
                            "bad.svg",
                        ],
                        Some("bad.svg"),
                    ),
                    (
                        vec![
                            "results",
                            "query",
                            source,
                            "--variable",
                            "k",
                            "--output",
                            "bad-query.csv",
                            "--range",
                            "0,1",
                        ],
                        Some("bad-query.csv"),
                    ),
                    (
                        vec![
                            "results",
                            "export-csv",
                            source,
                            "--variable",
                            "k",
                            "--output",
                            "bad-export.csv",
                        ],
                        Some("bad-export.csv"),
                    ),
                ] {
                    let result = cli(&dir, &route);
                    let stderr = String::from_utf8_lossy(&result.stderr);
                    let created = output.is_some_and(|name| dir.join(name).exists());
                    if result.status.success() || !stderr.contains(expected) || created {
                        discrepancies.push(format!(
                            "{transposed} {defect} {route:?}: {:?}, file={created}, stderr={stderr}",
                            result.status.code()
                        ));
                    }
                    if created {
                        fs::remove_file(dir.join(output.unwrap())).unwrap();
                    }
                    assert_eq!(fs::read(dir.join(source)).unwrap(), bytes, "{route:?}");
                }
            }
        }
    }
    assert!(discrepancies.is_empty(), "{discrepancies:#?}");
}

#[test]
fn valid_layouts_keep_signed_aliases_and_both_event_rows_and_unknown_mat_can_fallback() {
    let dir = TestDir::new("mat-data-info-controls");
    for transposed in [true, false] {
        let bytes = fixture(transposed, "valid");
        for source in ["source.mat", "source.dsres"] {
            fs::write(dir.join(source), &bytes).unwrap();
            let result = cli(
                &dir,
                &[
                    "results",
                    "export-csv",
                    source,
                    "--variable",
                    "alias",
                    "--variable",
                    "k",
                    "--output",
                    "valid.csv",
                ],
            );
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let csv = omola_core::mat::read_csv_trajectory_file(&dir.join("valid.csv")).unwrap();
            assert_eq!(csv.time, [0.0, 0.5, 0.5, 1.0]);
            assert_eq!(csv.series("alias").unwrap(), [-1.0, -2.0, 3.0, -4.0]);
            assert_eq!(csv.series("k").unwrap(), [4.0; 4]);
            fs::remove_file(dir.join("valid.csv")).unwrap();
            let inspect = cli(&dir, &["results", "inspect", source]);
            if source.ends_with(".dsres") {
                assert!(inspect.status.success());
                assert!(String::from_utf8_lossy(&inspect.stdout).contains("Rows: 4"));
            } else {
                // .mat inspection still delegates its actual output to OMC.
                assert!(!inspect.status.success());
                assert!(String::from_utf8_lossy(&inspect.stderr).contains("OMOLA_OMC"));
            }
        }
    }
    fs::write(dir.join("foreign.mat"), b"unrecognized layout").unwrap();
    for args in [
        vec!["results", "inspect", "foreign.mat"],
        vec![
            "results",
            "export-csv",
            "foreign.mat",
            "--variable",
            "x",
            "--output",
            "foreign.csv",
        ],
    ] {
        let result = cli(&dir, &args);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("OMOLA_OMC"));
    }
    assert!(!dir.join("foreign.csv").exists());
}
