mod support;
use roxmltree::Document;
use std::{fs, process::Command};
use support::TestDir;

fn fixture(dir: &TestDir, names: &[String]) -> String {
    let header = names
        .iter()
        .map(|name| format!("\"{}\"", name.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(",");
    let row = |offset: usize| {
        (offset..offset + names.len())
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    let csv = format!("time,{header}\n0,{}\n1,{}\n", row(0), row(1));
    fs::write(dir.join("result.csv"), &csv).unwrap();
    csv
}

fn plot(
    dir: &TestDir,
    names: &[String],
    width: u32,
    height: u32,
    output: &str,
) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_omola"));
    cmd.current_dir(dir)
        .env("OMOLA_OMC", dir.join("no-compiler"))
        .args(["results", "plot", "result.csv"]);
    for name in names {
        cmd.args(["--variable", name]);
    }
    cmd.args([
        "--width",
        &width.to_string(),
        "--height",
        &height.to_string(),
        "--output",
        output,
    ])
    .output()
    .unwrap()
}

fn number(node: roxmltree::Node<'_, '_>, attribute: &str) -> f64 {
    node.attribute(attribute).unwrap().parse().unwrap()
}

fn verify_geometry(svg: &str, names: &[String], width: u32, height: u32) {
    let doc = Document::parse(svg).unwrap();
    let root = doc.root_element();
    assert_eq!(
        root.attribute("viewBox").unwrap(),
        format!("0 0 {width} {height}")
    );
    let axes = doc
        .descendants()
        .find(|node| node.attribute("class") == Some("axes"))
        .unwrap();
    let rect = axes
        .children()
        .find(|node| node.has_tag_name("rect"))
        .unwrap();
    let (left, top) = (number(rect, "x"), number(rect, "y"));
    let (right, bottom) = (left + number(rect, "width"), top + number(rect, "height"));
    assert!(left >= 0.0 && right <= f64::from(width));
    assert!(top >= 0.0 && bottom <= f64::from(height) - 40.0);
    assert!(bottom - top >= 40.0);
    for label in axes.children().filter(|node| node.has_tag_name("text")) {
        if label.text() == Some("time") {
            assert_eq!(number(label, "y"), f64::from(height) - 6.0);
        } else {
            assert!(number(label, "y") <= f64::from(height) - 24.0);
        }
    }
    let legend = doc
        .descendants()
        .find(|node| node.attribute("class") == Some("legend"))
        .unwrap();
    let labels = legend
        .children()
        .filter(|node| node.has_tag_name("text"))
        .collect::<Vec<_>>();
    assert_eq!(
        labels
            .iter()
            .map(|node| node.text().unwrap())
            .collect::<Vec<_>>(),
        names
    );
    assert!(labels.iter().all(|node| number(*node, "x") >= left
        && number(*node, "x") < right
        && number(*node, "y") < top));
    let curves = doc
        .descendants()
        .filter(|node| node.has_tag_name("polyline"))
        .collect::<Vec<_>>();
    assert_eq!(
        curves
            .iter()
            .map(|node| node.attribute("data-variable").unwrap())
            .collect::<Vec<_>>(),
        names
    );
    for line in curves {
        let points = line
            .attribute("points")
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>();
        assert_eq!(points.len(), 2);
        for point in points {
            let (x, y) = point.split_once(',').unwrap();
            let (x, y) = (x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap());
            assert!(x.is_finite() && left <= x && x <= right);
            assert!(y.is_finite() && top <= y && y <= bottom);
        }
    }
}

#[test]
fn crowded_legend_never_pushes_chart_outside_requested_svg() {
    let dir = TestDir::new("plot-crowded-legend");
    let all: Vec<_> = (0..60).map(|i| format!("x{i}")).collect();
    let original = fixture(&dir, &all);
    for (count, width, height) in [
        (15, 640, 150),
        (20, 640, 150),
        (60, 640, 400),
        (4, 200, 150),
    ] {
        let out = plot(&dir, &all[..count], width, height, "bad.svg");
        assert!(!out.status.success(), "{count} at {width}x{height}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("legend and chart"),
            "{out:?}"
        );
        assert!(!dir.join("bad.svg").exists());
    }
    for (count, width, height) in [(1, 640, 150), (9, 640, 150), (20, 640, 250), (60, 640, 500)] {
        let out = plot(&dir, &all[..count], width, height, "good.svg");
        assert!(out.status.success(), "{out:?}");
        verify_geometry(
            &fs::read_to_string(dir.join("good.svg")).unwrap(),
            &all[..count],
            width,
            height,
        );
        fs::remove_file(dir.join("good.svg")).unwrap();
    }
    assert_eq!(
        fs::read_to_string(dir.join("result.csv")).unwrap(),
        original
    );
}

#[test]
fn full_long_and_unicode_labels_wrap_without_truncation() {
    let dir = TestDir::new("plot-long-legend");
    let names = [
        "pump.branch.flow",
        "model.system.longLoop.subsystem.controller.measurement.outletPressure",
        "valve.port.temperature",
        "測定\"値",
        "é e\u{0301}",
        "line\nname",
    ]
    .map(str::to_owned);
    fixture(&dir, &names);
    let out = plot(&dir, &names, 640, 400, "wrapped.svg");
    assert!(out.status.success(), "{out:?}");
    let svg = fs::read_to_string(dir.join("wrapped.svg")).unwrap();
    verify_geometry(&svg, &names, 640, 400);
    let doc = Document::parse(&svg).unwrap();
    let legend = doc
        .descendants()
        .find(|node| node.attribute("class") == Some("legend"))
        .unwrap();
    let labels = legend
        .children()
        .filter(|node| node.has_tag_name("text"))
        .collect::<Vec<_>>();
    // With this long qualified name each full label gets its own row.
    assert!(labels
        .windows(2)
        .all(|pair| number(pair[0], "y") < number(pair[1], "y")));
    let wide = ["W".repeat(60)];
    fixture(&dir, &wide);
    let out = plot(&dir, &wide, 640, 400, "too-wide.svg");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("legend and chart"),
        "{out:?}"
    );
    assert!(!dir.join("too-wide.svg").exists());
    let out = plot(&dir, &wide, 900, 400, "wide.svg");
    assert!(out.status.success(), "{out:?}");
    verify_geometry(
        &fs::read_to_string(dir.join("wide.svg")).unwrap(),
        &wide,
        900,
        400,
    );
}

#[test]
fn wide_symbols_and_emoji_reserve_space_even_with_fallback_fonts() {
    let dir = TestDir::new("plot-wide-glyphs");
    for (glyph, count) in [("=", 65), ("#", 65), ("😀", 47)] {
        let names = [glyph.repeat(count)];
        fixture(&dir, &names);
        let out = plot(&dir, &names, 640, 400, "too-wide.svg");
        assert!(!out.status.success(), "{glyph}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("legend and chart"),
            "{out:?}"
        );
        assert!(!dir.join("too-wide.svg").exists());
        let out = plot(&dir, &names, 900, 400, "wide.svg");
        assert!(out.status.success(), "{glyph}: {out:?}");
        verify_geometry(
            &fs::read_to_string(dir.join("wide.svg")).unwrap(),
            &names,
            900,
            400,
        );
        fs::remove_file(dir.join("wide.svg")).unwrap();
    }
}
