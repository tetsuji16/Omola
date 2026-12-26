//! Test-only external master evidence for the pinned Linux OMC CI.
//! It can only execute the FMU generated in this test from the original
//! scalar fixture, not a user-provided file. No FMI product runtime.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod support;
use std::{
    fs,
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
    process::{Command, Output},
};
use support::TestDir;

const GRID: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
const EXPECTED: [f64; 5] = [2.0, 2.75, 3.5, 4.25, 5.0];
const LIMIT: u64 = 128 * 1024 * 1024;

fn timed(dir: &Path, seconds: u64, program: &Path) -> Command {
    let mut cmd = Command::new("timeout");
    cmd.current_dir(dir)
        .args(["--kill-after=5s", &format!("{seconds}s")])
        .arg(program);
    cmd
}

fn checked(output: Output, phase: &str) -> String {
    assert!(
        output.status.success(),
        "{phase} failed or timed out: {output:?}"
    );
    String::from_utf8(output.stdout).expect("UTF-8 test output")
}

fn uri(path: &Path) -> String {
    let path = path.canonicalize().expect("owned resource directory");
    assert!(path.is_absolute());
    let mut result = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            result.push(char::from(byte));
        } else {
            result.push_str(&format!("%{byte:02X}"));
        }
    }
    result
}

fn compiler_headers(dir: &Path, compiler: &Path) -> PathBuf {
    // Query the selected, pinned compiler, not an arbitrary installation
    // or a downloaded header. Search only a documented installation's
    // include/omc subtree with explicit bounds and without following links.
    let script = dir.join("installation.mos");
    fs::write(
        &script,
        "print(\"OMOLA_FMI_INCLUDE_PREFIX:\" + getInstallationDirectoryPath() + \"\\n\");\n",
    )
    .unwrap();
    let output = checked(
        timed(dir, 30, compiler).arg(&script).output().unwrap(),
        "OMC installation-path query",
    );
    let values: Vec<_> = output
        .lines()
        .filter_map(|line| line.strip_prefix("OMOLA_FMI_INCLUDE_PREFIX:"))
        .collect();
    assert_eq!(
        values.len(),
        1,
        "expected one compiler installation prefix: {output:?}"
    );
    let include = PathBuf::from(values[0])
        .join("include/omc")
        .canonicalize()
        .expect("installed OMC include directory (no download fallback)");
    let mut pending = vec![(include.clone(), 0usize)];
    let mut visited = 0usize;
    let mut candidates = Vec::new();
    while let Some((path, depth)) = pending.pop() {
        if path.join("fmi2FunctionTypes.h").is_file() && path.join("fmi2TypesPlatform.h").is_file()
        {
            let types = path.join("fmi2FunctionTypes.h").canonicalize().unwrap();
            let platform = path.join("fmi2TypesPlatform.h").canonicalize().unwrap();
            assert!(
                types.starts_with(&include) && platform.starts_with(&include),
                "FMI headers must belong to installed compiler"
            );
            candidates.push(path.clone());
        }
        if depth < 6 {
            for entry in fs::read_dir(&path).unwrap() {
                let entry = entry.unwrap();
                visited += 1;
                assert!(visited <= 100_000, "installed include search exceeds bound");
                if entry.file_type().unwrap().is_dir() {
                    pending.push((entry.path(), depth + 1));
                }
            }
        }
    }
    // Prefer the conventional C runtime FMI header directory. If another
    // installation layout has one unambiguous pair, use that pair.
    let conventional = include.join("c/fmi");
    if candidates.contains(&conventional) {
        return conventional;
    }
    assert_eq!(
        candidates.len(),
        1,
        "missing or ambiguous installed FMI2 headers under {include:?}: {candidates:?}"
    );
    candidates.pop().unwrap()
}

fn extract_own_archive(fmu: &Path, output: &Path) {
    // This path is solely the archive just exported by this test. Avoid a
    // generic extraction/execution interface and enforce file ownership.
    assert!(
        fs::metadata(fmu).unwrap().len() <= LIMIT,
        "fixture archive exceeds bound"
    );
    fs::create_dir(output).unwrap();
    let mut archive = zip::ZipArchive::new(fs::File::open(fmu).unwrap()).unwrap();
    assert!(archive.len() <= 10_000, "fixture entry count exceeds bound");
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).unwrap();
        let relative = entry
            .enclosed_name()
            .expect("non-traversing fixture archive entry");
        assert!(
            relative
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
            "unexpected fixture path: {relative:?}"
        );
        assert!(
            !entry.is_symlink(),
            "generated scalar fixture may not contain a symbolic link"
        );
        total = total
            .checked_add(entry.size())
            .filter(|n| *n <= LIMIT)
            .expect("fixture expanded size exceeds bound");
        let destination = output.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&destination).unwrap();
        } else {
            assert!(
                entry.is_file(),
                "fixture may contain only directories and regular files"
            );
            fs::create_dir_all(destination.parent().unwrap()).unwrap();
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)
                .unwrap();
            let expected = entry.size();
            let actual = io::copy(&mut entry.take(expected + 1), &mut file).unwrap();
            assert_eq!(actual, expected, "fixture entry length mismatch");
        }
    }
}

#[test]
fn owned_fixture_extraction_and_resource_uri_have_bounded_path_behavior() {
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};
    let dir = TestDir::new("fmi2-master-paths");
    let fixture = dir.join("plain.zip");
    let mut zip = ZipWriter::new(fs::File::create(&fixture).unwrap());
    zip.start_file("resources/a.txt", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"own test bytes").unwrap();
    zip.finish().unwrap();
    let output = dir.join("owned % resources");
    extract_own_archive(&fixture, &output);
    assert_eq!(
        fs::read(output.join("resources/a.txt")).unwrap(),
        b"own test bytes"
    );
    assert!(uri(&output).ends_with("/owned%20%25%20resources"));
    // The negative fixtures contain only inert test text. Neither can
    // create or redirect a path outside the owned extraction directory.
    let sentinel = dir.join("sentinel.txt");
    fs::write(&sentinel, b"untouched").unwrap();
    for (index, symlink) in [false, true].into_iter().enumerate() {
        let fixture = dir.join(format!("bad-{index}.zip"));
        let mut zip = ZipWriter::new(fs::File::create(&fixture).unwrap());
        if symlink {
            zip.add_symlink("escape", "../sentinel.txt", SimpleFileOptions::default())
                .unwrap();
        } else {
            zip.start_file("../sentinel.txt", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"not allowed").unwrap();
        }
        zip.finish().unwrap();
        let output = dir.join(format!("bad-{index}"));
        assert!(std::panic::catch_unwind(|| extract_own_archive(&fixture, &output)).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
        assert!(!output.join("escape").exists());
    }
}

#[test]
#[ignore = "requires pinned OpenModelica 1.27.1 Linux x86_64 and its installed FMI2 headers"]
fn own_fmi2_cs_export_matches_analytic_grid_and_direct_simulation_in_independent_master() {
    let dir = TestDir::new("fmi2-own-cs-master");
    let cli = Path::new(env!("CARGO_BIN_EXE_omola"));
    let compiler = omola_core::Omc::discover()
        .expect("pinned OMC")
        .executable()
        .canonicalize()
        .unwrap();
    let version = checked(
        timed(&dir, 30, &compiler)
            .arg("--version")
            .output()
            .unwrap(),
        "OMC version",
    );
    assert!(
        version
            .split_whitespace()
            .any(|part| part.trim_start_matches('v') == "1.27.1"),
        "expected pinned compiler; got {version:?}"
    );
    let include = compiler_headers(&dir, &compiler);
    let source = dir.join("Fmi2CsProbe.mo");
    fs::write(&source,"model Fmi2CsProbe\n output Real x(start=2, fixed=true);\n equation der(x)=3;\nend Fmi2CsProbe;\n").unwrap();
    let fmu = dir.join("own-probe.fmu");
    checked(
        timed(&dir, 180, cli)
            .env("OMOLA_OMC", &compiler)
            .args(["fmi", "export", "--model"])
            .arg(&source)
            .args([
                "--class",
                "Fmi2CsProbe",
                "--version",
                "2.0",
                "--type",
                "cs",
                "--output",
            ])
            .arg(&fmu)
            .output()
            .unwrap(),
        "real FMI2 CS export",
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(fmu.with_extension("json")).unwrap()).unwrap();
    assert_eq!(metadata["fmi_version"], "2.0");
    assert_eq!(metadata["fmu_type"], "cs");
    checked(
        timed(&dir, 30, cli)
            .args(["fmi", "validate"])
            .arg(&fmu)
            .output()
            .unwrap(),
        "static FMI validation",
    );
    let extracted = dir.join("owned-fmu");
    extract_own_archive(&fmu, &extracted);
    let xml = fs::read_to_string(extracted.join("modelDescription.xml")).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let root = doc.root_element();
    assert_eq!(root.tag_name().name(), "fmiModelDescription");
    assert_eq!(root.tag_name().namespace(), None);
    assert_eq!(root.attribute("fmiVersion"), Some("2.0"));
    let guid = root
        .attribute("guid")
        .filter(|guid| !guid.is_empty())
        .expect("generated GUID");
    let cs: Vec<_> = root
        .children()
        .filter(|n| n.has_tag_name("CoSimulation"))
        .collect();
    assert_eq!(cs.len(), 1);
    assert!(!root.children().any(|n| n.has_tag_name("ModelExchange")));
    let identifier = cs[0]
        .attribute("modelIdentifier")
        .expect("CS modelIdentifier");
    let mut bytes = identifier.bytes();
    assert!(
        bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "invalid generated C identifier"
    );
    let variables: Vec<_> = root
        .children()
        .filter(|n| n.has_tag_name("ModelVariables"))
        .collect();
    assert_eq!(variables.len(), 1);
    let x: Vec<_> = variables[0]
        .children()
        .filter(|n| n.has_tag_name("ScalarVariable") && n.attribute("name") == Some("x"))
        .collect();
    assert_eq!(x.len(), 1, "unique x output");
    assert_eq!(x[0].attribute("causality"), Some("output"));
    assert_eq!(
        x[0].children().filter(|n| n.has_tag_name("Real")).count(),
        1
    );
    let vr = x[0]
        .attribute("valueReference")
        .unwrap()
        .parse::<u32>()
        .expect("x real value reference");
    let library = extracted
        .join("binaries/linux64")
        .join(format!("{identifier}.so"))
        .canonicalize()
        .expect("own generated platform library");
    assert!(
        library.starts_with(extracted.canonicalize().unwrap())
            && fs::metadata(&library).unwrap().len() > 0
    );
    let resources = extracted.join("resources");
    fs::create_dir_all(&resources).unwrap();
    let resource_uri = uri(&resources);
    let c_source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/compat/fmi/fmi2_cs_master.c");
    let master = dir.join("own-master");
    checked(
        timed(&dir, 30, Path::new("cc"))
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(&include)
            .arg(&c_source)
            .arg("-o")
            .arg(&master)
            .args(["-ldl", "-lm"])
            .output()
            .unwrap(),
        "compile independent C master with installed FMI2 ABI header",
    );
    // Run only the just-created fixture library in the separate bounded
    // test process. No provided external FMU, no runtime feature, no
    // dependency search outside this artifact except the system loader.
    let observed = checked(
        timed(&dir, 30, &master)
            .env("LD_LIBRARY_PATH", library.parent().unwrap())
            .arg(&library)
            .arg(guid)
            .arg(resource_uri)
            .arg(vr.to_string())
            .output()
            .unwrap(),
        "independent master",
    );
    let mut lines = observed.lines();
    assert_eq!(lines.next(), Some("time,x"));
    let mut master_values = Vec::new();
    for (i, line) in lines.enumerate() {
        assert!(i < GRID.len(), "extra master row: {line}");
        let (time, value) = line.split_once(',').expect("master time,x row");
        let (time, value) = (time.parse::<f64>().unwrap(), value.parse::<f64>().unwrap());
        assert_eq!(time, GRID[i]);
        assert!(
            value.is_finite() && (value - EXPECTED[i]).abs() <= 1e-9,
            "master x={value}, t={time}"
        );
        master_values.push(value);
    }
    assert_eq!(master_values.len(), GRID.len());
    let direct = dir.join("direct");
    checked(
        timed(&dir, 180, cli)
            .env("OMOLA_OMC", &compiler)
            .args(["simulate", "--model"])
            .arg(&source)
            .args([
                "--class",
                "Fmi2CsProbe",
                "--start-time",
                "0",
                "--stop-time",
                "1",
                "--number-of-intervals",
                "4",
                "--output",
            ])
            .arg(&direct)
            .output()
            .unwrap(),
        "independent direct simulation",
    );
    let result = dir.join("direct_res.mat");
    let trajectory = omola_core::mat::read_trajectory_file(&result).expect("real direct result");
    let values = trajectory.series("x").expect("direct x series");
    assert_eq!(trajectory.time.len(), values.len());
    assert!(
        trajectory.time.iter().all(|t| t.is_finite())
            && trajectory.time.windows(2).all(|t| t[0] <= t[1])
    );
    assert_eq!(trajectory.time.first(), Some(&0.0));
    assert_eq!(trajectory.time.last(), Some(&1.0));
    for (i, time) in GRID.iter().enumerate() {
        let matching: Vec<_> = trajectory
            .time
            .iter()
            .zip(values)
            .filter(|(t, _)| (**t - *time).abs() <= 1e-12)
            .collect();
        assert!(!matching.is_empty(), "direct grid sample missing at {time}");
        for (_, value) in matching {
            assert!(
                value.is_finite()
                    && (*value - EXPECTED[i]).abs() <= 1e-8
                    && (*value - master_values[i]).abs() <= 1e-8,
                "direct {value}, master {}, time {time}",
                master_values[i]
            );
        }
    }
    println!("FMI2 CS independent C master: 5 exact grid rows compared to analytic 2+3t and direct simulation, pinned {}",version.trim());
}
