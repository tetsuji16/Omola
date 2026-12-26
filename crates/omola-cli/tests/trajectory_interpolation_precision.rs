mod support;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use support::TestDir;

// Independent MAT v4 binTrans fixture from literal analytic sample rows,
// without using Omola's trajectory writer.
fn mat(rows: &[[f64; 2]]) -> Vec<u8> {
    fn header(out: &mut Vec<u8>, kind: i32, rows: i32, cols: i32, name: &str) {
        for number in [kind, rows, cols, 0, name.len() as i32 + 1] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }
    let mut out = Vec::new();
    header(&mut out, 51, 4, 11, "Aclass");
    for i in 0..11 {
        for row in ["Atrajectory", "1.1", "", "binTrans"] {
            out.push(*row.as_bytes().get(i).unwrap_or(&b' '));
        }
    }
    header(&mut out, 51, 4, 2, "name");
    out.extend_from_slice(b"timex   ");
    header(&mut out, 51, 1, 2, "description");
    out.extend_from_slice(b"  ");
    header(&mut out, 20, 4, 2, "dataInfo");
    for number in [0_i32, 1, 0, -1, 2, 2, 0, 0] {
        out.extend_from_slice(&number.to_le_bytes());
    }
    header(&mut out, 0, 1, 2, "data_1");
    for time in [rows[0][0], rows[rows.len() - 1][0]] {
        out.extend_from_slice(&time.to_le_bytes());
    }
    header(&mut out, 0, 2, rows.len() as i32, "data_2");
    for row in rows {
        for value in row {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    out
}

fn query(
    dir: &TestDir,
    source: &Path,
    times: &[f64],
    side: &str,
    method: &str,
    output: &Path,
) -> Output {
    let times = times
        .iter()
        .map(|t| t.to_string())
        .collect::<Vec<_>>()
        .join(",");
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(dir)
        .args(["results", "query"])
        .arg(source)
        .args(["--variables", "x", "--output"])
        .arg(output)
        .args([
            "--at",
            &times,
            "--event-side",
            side,
            "--interpolation",
            method,
        ])
        .output()
        .unwrap()
}

fn verify_query(
    dir: &TestDir,
    stem: &str,
    rows: &[[f64; 2]],
    times: &[f64],
    side: &str,
    method: &str,
    expected: &[f64],
) {
    let mut csv = String::from("time,x\n");
    for [t, x] in rows {
        csv.push_str(&format!("{t},{x}\n"));
    }
    for (ext, bytes) in [("csv", csv.into_bytes()), ("mat", mat(rows))] {
        let source = dir.join(format!("{stem}.{ext}"));
        fs::write(&source, &bytes).unwrap();
        let out = dir.join(format!("{stem}-{ext}-{side}-{method}.csv"));
        let result = query(dir, &source, times, side, method, &out);
        assert!(result.status.success(), "{stem} {ext}: {result:?}");
        let output = fs::read_to_string(out).unwrap();
        let mut lines = output.lines();
        assert_eq!(lines.next(), Some("time,x"));
        // The fixture uses only numeric fields. Decode the CLI CSV directly,
        // not through the same product trajectory reader under test.
        let actual = lines
            .map(|line| {
                let (t, x) = line.split_once(',').unwrap();
                [t.parse::<f64>().unwrap(), x.parse::<f64>().unwrap()]
            })
            .collect::<Vec<_>>();
        assert_eq!(actual.len(), times.len());
        assert_eq!(
            actual
                .iter()
                .map(|row| row[0].to_bits())
                .collect::<Vec<_>>(),
            times.iter().map(|t| t.to_bits()).collect::<Vec<_>>()
        );
        assert_eq!(
            actual
                .iter()
                .map(|row| row[1].to_bits())
                .collect::<Vec<_>>(),
            expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "{stem} {ext}: {output}"
        );
        assert_eq!(fs::read(source).unwrap(), bytes);
    }
}

#[test]
fn finite_linear_queries_keep_endpoint_precision_and_tiny_nonzero_values() {
    let dir = TestDir::new("interpolation-precision");
    let t = 10.0_f64.next_down();
    // Analytic ramp x(t)=10^14(10-t); near-endpoint distance is exact
    // for these representable t and endpoint values.
    verify_query(
        &dir,
        "ramp",
        &[[0., 1e15], [10., 0.]],
        &[t],
        "after",
        "linear",
        &[1e14 * (10. - t)],
    );
    verify_query(
        &dir,
        "negative-ramp",
        &[[0., -1e15], [10., 0.]],
        &[t],
        "after",
        "linear",
        &[-1e14 * (10. - t)],
    );
    verify_query(
        &dir,
        "identity",
        &[[0., 0.], [1e308, 1e308]],
        &[1e-100],
        "after",
        "linear",
        &[1e-100],
    );
    verify_query(
        &dir,
        "negative-identity",
        &[[0., 0.], [1e308, -1e308]],
        &[1e-100],
        "after",
        "linear",
        &[-1e-100],
    );
    let tiny = f64::from_bits(1);
    verify_query(
        &dir,
        "least-subnormal-identity",
        &[[0., 0.], [1e308, 1e308]],
        &[tiny],
        "after",
        "linear",
        &[tiny],
    );
    // Exact midpoint lies halfway between subnormals; ties-to-even gives 2.
    verify_query(
        &dir,
        "subnormal-midpoint",
        &[[0., tiny], [1., 2. * tiny]],
        &[0.5],
        "after",
        "linear",
        &[2. * tiny],
    );
    verify_query(
        &dir,
        "negative-subnormal-midpoint",
        &[[0., -tiny], [1., -2. * tiny]],
        &[0.5],
        "after",
        "linear",
        &[-2. * tiny],
    );
    verify_query(
        &dir,
        "negative-zero",
        &[[0.0, -0.0], [1.0, -0.0]],
        &[0.5],
        "after",
        "linear",
        &[-0.0],
    );
    // Mathematical interpolation remains finite when the raw differences overflow.
    verify_query(
        &dir,
        "opposite-max",
        &[[-f64::MAX, -f64::MAX], [f64::MAX, f64::MAX]],
        &[0.],
        "after",
        "linear",
        &[0.],
    );
    verify_query(
        &dir,
        "close-max",
        &[[0., f64::MAX.next_down()], [1., f64::MAX]],
        &[0.5],
        "after",
        "linear",
        &[f64::MAX.next_down()],
    );
}

#[test]
fn opposite_sign_interpolation_does_not_invent_or_lose_zero_crossings() {
    let dir = TestDir::new("interpolation-cancellation");
    let lower = 1.0_f64.next_down();
    let upper = 1.0_f64.next_up();
    // x(t)=10^15(1-t). At t=1 exactly zero; the adjacent stored
    // query times have different binary64 distances. The expected
    // differences follow directly from the analytic function, with one
    // multiplication and no rounded interpolation fraction.
    verify_query(
        &dir,
        "non-dyadic-zero",
        &[[0., 1e15], [3., -2e15]],
        &[lower, 1., upper],
        "after",
        "linear",
        &[1e15 * (1. - lower), 0., 1e15 * (1. - upper)],
    );
    verify_query(
        &dir,
        "reversed-zero",
        &[[0., -1e15], [3., 2e15]],
        &[lower, 1., upper],
        "after",
        "linear",
        &[-1e15 * (1. - lower), 0., -1e15 * (1. - upper)],
    );
    // Scaling 5e307 by two is exact. The non-dyadic rounding error
    // in a time fraction must not cause a residual of order 10^291.
    verify_query(
        &dir,
        "huge-zero",
        &[[0., 5e307], [3., -1e308]],
        &[lower, 1., upper],
        "after",
        "linear",
        &[5e307 * (1. - lower), 0., 5e307 * (1. - upper)],
    );
    // Both time distance subtractions round away t in ordinary f64,
    // but x(t)=t remains nonzero for all these representable queries.
    let tiny = f64::from_bits(1);
    verify_query(
        &dir,
        "full-range-identity",
        &[[-f64::MAX, -f64::MAX], [f64::MAX, f64::MAX]],
        &[-1e-100, -tiny, 0., tiny, 1e-100],
        "after",
        "linear",
        &[-1e-100, -tiny, 0., tiny, 1e-100],
    );
    // Half a least-subnormal rounds to signed zero, ties to even.
    verify_query(
        &dir,
        "positive-underflow-tie",
        &[[0., -tiny], [2., 2. * tiny]],
        &[1.],
        "after",
        "linear",
        &[0.],
    );
    verify_query(
        &dir,
        "negative-underflow-tie",
        &[[0., tiny], [2., -2. * tiny]],
        &[1.],
        "after",
        "linear",
        &[-0.],
    );
}

#[test]
fn ordinary_event_interpolation_and_invalid_requests_keep_existing_contract() {
    let dir = TestDir::new("interpolation-controls");
    let rows = [[0., 0.], [1., 2.], [1., 4.], [2., 6.]];
    let times = [0.5, 1., 1.5];
    for (side, method, expected) in [
        ("before", "linear", [1., 2., 5.]),
        ("after", "linear", [1., 4., 5.]),
        ("before", "hold", [0., 2., 4.]),
        ("after", "hold", [0., 4., 4.]),
    ] {
        verify_query(&dir, "events", &rows, &times, side, method, &expected);
    }
    for (name, bytes) in [
        ("invalid.csv", b"time,x\n0,0\n1,inf\n".to_vec()),
        ("invalid.mat", mat(&[[0., 0.], [1., f64::INFINITY]])),
    ] {
        let source = dir.join(name);
        fs::write(&source, &bytes).unwrap();
        let out = dir.join(format!("{name}-query.csv"));
        let result = query(&dir, &source, &[0.5], "after", "linear", &out);
        assert!(!result.status.success(), "{result:?}");
        assert!(!out.exists());
        assert_eq!(fs::read(source).unwrap(), bytes);
    }
    let source = dir.join("events.csv");
    let out = dir.join("outside.csv");
    assert!(!query(&dir, &source, &[3.], "after", "linear", &out)
        .status
        .success());
    assert!(!out.exists());
}
