//! A successful SVG must visibly mark plotted runs of zero rendered length.
mod support;
use omola_core::mat::{write_trajectory, ResultVariable, TrajectoryResult};
use roxmltree::{Document, Node};
use std::{fs, process::Command};
use support::TestDir;

fn plot(dir: &TestDir, source: &str, output: &str, names: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_omola"));
    command.current_dir(dir).args(["results", "plot", source]);
    for name in names {
        command.args(["--variable", name]);
    }
    let result = command
        .args(["--output", output, "--width", "640", "--height", "400"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::read_to_string(dir.join(output)).unwrap()
}
fn number(node: Node<'_, '_>, name: &str) -> f64 {
    node.attribute(name).unwrap().parse().unwrap()
}
fn frame(doc: &Document<'_>) -> (f64, f64, f64, f64) {
    let r = doc
        .descendants()
        .find(|n| n.attribute("class") == Some("axes"))
        .unwrap()
        .children()
        .find(|n| n.has_tag_name("rect"))
        .unwrap();
    (
        number(r, "x"),
        number(r, "y"),
        number(r, "width"),
        number(r, "height"),
    )
}
fn curves<'a, 'input>(doc: &'a Document<'input>, name: &str) -> Vec<Node<'a, 'input>> {
    doc.descendants()
        .filter(|n| {
            n.attribute("class") == Some("curve") && n.attribute("data-variable") == Some(name)
        })
        .collect()
}
fn marker(node: Node<'_, '_>, color: &str) -> (f64, f64) {
    assert!(node.has_tag_name("circle"), "{node:?}");
    assert_eq!(node.attribute("fill"), Some(color));
    assert_eq!(node.attribute("stroke"), Some("none"));
    assert!(number(node, "r") >= 2.0);
    assert_eq!(node.attribute("clip-path"), Some("url(#curve-point-clip)"));
    (number(node, "cx"), number(node, "cy"))
}
fn assert_clip_matches_frame(doc: &Document<'_>) {
    let (x, y, w, h) = frame(doc);
    let clip = doc
        .descendants()
        .find(|n| n.has_tag_name("clipPath") && n.attribute("id") == Some("curve-point-clip"))
        .unwrap()
        .children()
        .find(|n| n.has_tag_name("rect"))
        .unwrap();
    assert_eq!(
        (
            number(clip, "x"),
            number(clip, "y"),
            number(clip, "width"),
            number(clip, "height")
        ),
        (x, y, w, h)
    );
}
fn mat(dir: &TestDir, time: &[f64], x: &[f64], y: &[f64]) {
    let variables = ["time", "x", "y"]
        .into_iter()
        .map(|name| ResultVariable {
            name: name.into(),
            description: String::new(),
            is_parameter: false,
        })
        .collect();
    let result = TrajectoryResult {
        variables,
        time: time.to_vec(),
        values: vec![time.to_vec(), x.to_vec(), y.to_vec()],
    };
    fs::write(dir.join("result.mat"), write_trajectory(&result).unwrap()).unwrap();
}
#[test]
fn csv_single_sample_and_repeated_exact_point_render_visible_marker() {
    for (label, data) in [("one", "time,x\n1,7\n"), ("repeat", "time,x\n1,7\n1,7\n")] {
        let dir = TestDir::new(label);
        fs::write(dir.join("result.csv"), data).unwrap();
        let text = plot(&dir, "result.csv", "plot.svg", &["x"]);
        let doc = Document::parse(&text).unwrap();
        let shapes = curves(&doc, "x");
        assert_eq!(shapes.len(), 1);
        let (x, y, w, h) = frame(&doc);
        assert_eq!(marker(shapes[0], "#1f5fd6"), (x + w / 2.0, y + h / 2.0));
        assert_clip_matches_frame(&doc);
    }
}
#[test]
fn finite_islands_and_projected_collision_are_points_not_bridges() {
    let dir = TestDir::new("plot-islands");
    mat(
        &dir,
        &[0., 1., 1. + 1e-9, 2., 3., 4.],
        &[f64::NAN, 5., 5. + 1e-9, f64::NAN, -2., f64::NAN],
        &[1., 2., 2. + 1e-9, 3., 4., 5.],
    );
    let text = plot(&dir, "result.mat", "plot.svg", &["x", "y"]);
    let doc = Document::parse(&text).unwrap();
    let x = curves(&doc, "x");
    assert_eq!(x.len(), 2);
    let (left, top, w, h) = frame(&doc);
    // Time range is [0,4]. At the 640x400 layout, the y grid brackets
    // the values in [-4,6]; the two projected samples at t=1 round together.
    let first = marker(x[0], "#1f5fd6");
    let second = marker(x[1], "#1f5fd6");
    assert!((first.0 - (left + w / 4.0)).abs() < 0.011);
    assert!((first.1 - (top + h / 10.0)).abs() < 0.011);
    assert!((second.0 - (left + 3.0 * w / 4.0)).abs() < 0.011);
    assert!((second.1 - (top + 8.0 * h / 10.0)).abs() < 0.011);
    let control = curves(&doc, "y");
    assert_eq!(control.len(), 1);
    assert!(control[0].has_tag_name("polyline"));
    assert_eq!(
        control[0]
            .attribute("points")
            .unwrap()
            .split_whitespace()
            .count(),
        6
    );
    assert_clip_matches_frame(&doc);
}
#[test]
fn point_markers_on_time_boundaries_are_clipped_to_frame() {
    let dir = TestDir::new("plot-boundary-points");
    mat(&dir, &[0., 1., 2.], &[0., f64::NAN, 2.], &[1., 1., 1.]);
    let text = plot(&dir, "result.mat", "plot.svg", &["x", "y"]);
    let doc = Document::parse(&text).unwrap();
    let (left, top, width, height) = frame(&doc);
    let shapes = curves(&doc, "x");
    assert_eq!(shapes.len(), 2);
    let first = marker(shapes[0], "#1f5fd6");
    let last = marker(shapes[1], "#1f5fd6");
    assert_eq!(first.0, left);
    assert_eq!(last.0, left + width);
    assert!(first.1 > last.1 && first.1 <= top + height && last.1 >= top);
    assert_clip_matches_frame(&doc);
}
#[test]
fn ordinary_polyline_and_mixed_runs_preserve_gaps_and_order() {
    let dir = TestDir::new("plot-mixed-runs");
    mat(
        &dir,
        &[0., 1., 2., 3., 4., 5., 6.],
        &[0., 1., f64::NAN, 2., f64::NAN, 3., 4.],
        &[0., 1., 2., 3., 4., 5., 6.],
    );
    let text = plot(&dir, "result.mat", "plot.svg", &["x", "y"]);
    let doc = Document::parse(&text).unwrap();
    let x = curves(&doc, "x");
    assert_eq!(
        x.iter().map(|n| n.tag_name().name()).collect::<Vec<_>>(),
        ["polyline", "circle", "polyline"]
    );
    assert_eq!(
        x[0].attribute("points").unwrap().split_whitespace().count(),
        2
    );
    assert_eq!(
        x[2].attribute("points").unwrap().split_whitespace().count(),
        2
    );
    let (left, _, width, _) = frame(&doc);
    assert_eq!(marker(x[1], "#1f5fd6").0, left + width / 2.0);
    let y = curves(&doc, "y");
    assert_eq!(y.len(), 1);
    assert!(y[0].has_tag_name("polyline"));
    assert_eq!(
        y[0].attribute("points").unwrap().split_whitespace().count(),
        7
    );
}
