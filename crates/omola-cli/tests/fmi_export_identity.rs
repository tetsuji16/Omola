mod support;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use support::TestDir;
use zip::{write::SimpleFileOptions, ZipWriter};

fn archive(path: &Path, version: &str, interfaces: &str) {
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    zip.start_file("modelDescription.xml", SimpleFileOptions::default())
        .unwrap();
    write!(zip, "<fmiModelDescription fmiVersion=\"{version}\" modelName=\"FmiLinear\" guid=\"fixture\">{interfaces}<ModelVariables/><ModelStructure/></fmiModelDescription>").unwrap();
    zip.start_file(
        "binaries/linux64/FmiLinear.so",
        SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"structural stand-in only; never execute")
        .unwrap();
    zip.finish().unwrap();
}

struct Fixture {
    dir: TestDir,
    backend: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TestDir::new("fmi-export-identity");
        fs::write(
            dir.join("FmiLinear.mo"),
            "model FmiLinear output Real x(start=2,fixed=true); equation der(x)=3; end FmiLinear;",
        )
        .unwrap();
        let me = r#"<ModelExchange modelIdentifier="FmiLinear"/>"#;
        let cs = r#"<CoSimulation modelIdentifier="FmiLinear"/>"#;
        archive(&dir.join("me.zip"), "2.0", me);
        archive(&dir.join("cs.zip"), "2.0", cs);
        archive(&dir.join("both.zip"), "2.0", &format!("{me}{cs}"));
        archive(&dir.join("v3.zip"), "3.0", cs);
        archive(
            &dir.join("nested.zip"),
            "2.0",
            &format!("<Annotations>{cs}</Annotations>"),
        );
        archive(&dir.join("duplicate.zip"), "2.0", &format!("{cs}{cs}"));
        // An unterminated description with superficially plausible FMI tags.
        let mut zip = ZipWriter::new(fs::File::create(dir.join("truncated.zip")).unwrap());
        zip.start_file("modelDescription.xml", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            b"<fmiModelDescription fmiVersion=\"2.0\" modelName=\"FmiLinear\"><CoSimulation/>",
        )
        .unwrap();
        zip.start_file(
            "binaries/linux64/FmiLinear.so",
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"stand-in").unwrap();
        zip.finish().unwrap();
        fs::write(dir.join("badzip"), b"not a readable ZIP").unwrap();
        let src = dir.join("fake.rs");
        let backend = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
        fs::write(&src,r#"
use std::{env,fs,thread,time::Duration,path::PathBuf};
fn main() {
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {println!("Fake OMC 1.27.1");return;}
    let script=fs::read_to_string(arg).unwrap();
    let expected=env::var("FAKE_TYPE").unwrap();
    let version=env::var("FAKE_VERSION").unwrap();
    assert!(script.contains(&format!("buildModelFMU(FmiLinear, version=\"{version}\", fmuType=\"{expected}\"")));
    let prefix=script.split("fileNamePrefix=\"").nth(1).unwrap().split('\"').next().unwrap();
    let cwd=env::current_dir().unwrap();
    let marker=PathBuf::from(env::var_os("FAKE_MARKER").unwrap());
    fs::write(&marker,cwd.to_string_lossy().as_bytes()).unwrap();
    let artifact=env::var_os("FAKE_ARTIFACT").unwrap();
    fs::copy(artifact,format!("{prefix}.fmu")).unwrap();
    if let Some(path)=env::var_os("FAKE_COLLIDE") { fs::write(path,b"competing archive").unwrap(); }
    if let Some(other)=env::var_os("FAKE_OTHER_MARKER") {
        let other=PathBuf::from(other);
        for _ in 0..500 {
            if other.is_file() {break;}
            thread::sleep(Duration::from_millis(10));
        }
        assert!(other.is_file(),"both writers must enter compiler before publication");
    }
    if env::var_os("FAKE_FAIL").is_some() {eprintln!("synthetic compiler failure");std::process::exit(7);}
    println!("OMOLA_FMI_FILE:{prefix}.fmu");
}
"#).unwrap();
        assert!(Command::new("rustc")
            .arg(&src)
            .arg("-o")
            .arg(&backend)
            .status()
            .unwrap()
            .success());
        Self { dir, backend }
    }
    fn command(&self, name: &str, requested: &str, artifact: &str, marker: &str) -> Command {
        self.command_version(name, "2.0", requested, artifact, marker)
    }
    fn command_version(
        &self,
        name: &str,
        version: &str,
        requested: &str,
        artifact: &str,
        marker: &str,
    ) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_omola"));
        command
            .current_dir(&self.dir)
            .env("OMOLA_OMC", &self.backend)
            .env("FAKE_TYPE", requested)
            .env("FAKE_VERSION", version)
            .env("FAKE_ARTIFACT", self.dir.join(artifact))
            .env("FAKE_MARKER", self.dir.join(marker))
            .args([
                "fmi",
                "export",
                "--model",
                "FmiLinear.mo",
                "--class",
                "FmiLinear",
                "--version",
                version,
                "--type",
                requested,
                "--output",
                name,
            ]);
        command
    }

    fn assert_clean(&self, marker: &str) {
        let marker = self.dir.join(marker);
        if marker.exists() {
            let scratch = PathBuf::from(fs::read_to_string(marker).unwrap());
            assert!(!scratch.exists(), "compiler scratch leaked: {scratch:?}");
        }
        assert!(fs::read_dir(&self.dir).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("omola-fmi-export-")));
    }
    fn assert_unpublished(&self, name: &str, output: &Output) {
        assert!(!output.status.success(), "{output:?}");
        let fmu = self.dir.join(name);
        assert!(!fmu.exists(), "{fmu:?}");
        assert!(!fmu.with_extension("json").exists());
    }
}

#[test]
fn export_validates_requested_fmi_identity_before_any_publication() {
    let f = Fixture::new();
    for (kind, artifact) in [("me", "me.zip"), ("cs", "cs.zip"), ("me_cs", "both.zip")] {
        let name = format!("{kind}.fmu");
        let marker = format!("{kind}.marker");
        let output = f.command(&name, kind, artifact, &marker).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read(f.dir.join(&name)).unwrap(),
            fs::read(f.dir.join(artifact)).unwrap()
        );
        let meta: serde_json::Value =
            serde_json::from_slice(&fs::read(f.dir.join(&name).with_extension("json")).unwrap())
                .unwrap();
        assert_eq!(meta["fmi_version"], "2.0");
        assert_eq!(meta["fmu_type"], kind);
        assert_eq!(meta["class"], "FmiLinear");
        assert_eq!(
            meta["build_options"],
            serde_json::json!(["version=2.0", format!("fmuType={kind}")])
        );
        f.assert_clean(&marker);
    }
    for (i, (requested, artifact)) in [
        ("cs", "me.zip"),
        ("me", "cs.zip"),
        ("cs", "v3.zip"),
        ("cs", "both.zip"),
        ("me_cs", "me.zip"),
        ("cs", "badzip"),
        ("cs", "truncated.zip"),
        ("cs", "nested.zip"),
        ("cs", "duplicate.zip"),
    ]
    .iter()
    .enumerate()
    {
        let name = format!("bad-{i}.fmu");
        let marker = format!("bad-{i}.marker");
        let output = f
            .command(&name, requested, artifact, &marker)
            .output()
            .unwrap();
        f.assert_unpublished(&name, &output);
        if i < 5 {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("identity mismatch"),
                "{output:?}"
            );
        }
        assert!(f.dir.join(&marker).exists(), "did not reach actual backend");
        f.assert_clean(&marker);
    }
    let output = f
        .command("failed.fmu", "cs", "cs.zip", "failed.marker")
        .env("FAKE_FAIL", "1")
        .output()
        .unwrap();
    f.assert_unpublished("failed.fmu", &output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("synthetic compiler failure"));
    f.assert_clean("failed.marker");
}

#[test]
fn export_preserves_prior_archive_metadata_and_competing_output() {
    let f = Fixture::new();
    fs::write(f.dir.join("prior.fmu"), b"prior archive").unwrap();
    fs::write(f.dir.join("prior.json"), b"prior metadata").unwrap();
    let output = f
        .command("prior.fmu", "cs", "cs.zip", "prior.marker")
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        !f.dir.join("prior.marker").exists(),
        "existing output must reject before compile"
    );
    assert_eq!(fs::read(f.dir.join("prior.fmu")).unwrap(), b"prior archive");
    assert_eq!(
        fs::read(f.dir.join("prior.json")).unwrap(),
        b"prior metadata"
    );
    fs::write(f.dir.join("sidecar.json"), b"unrelated metadata").unwrap();
    let output = f
        .command("sidecar.fmu", "cs", "cs.zip", "sidecar.marker")
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(!f.dir.join("sidecar.marker").exists());
    assert!(!f.dir.join("sidecar.fmu").exists());
    assert_eq!(
        fs::read(f.dir.join("sidecar.json")).unwrap(),
        b"unrelated metadata"
    );
    let output = f
        .command("competing.fmu", "cs", "cs.zip", "competing.marker")
        .env("FAKE_COLLIDE", f.dir.join("competing.fmu"))
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fs::read(f.dir.join("competing.fmu")).unwrap(),
        b"competing archive"
    );
    assert!(!f.dir.join("competing.json").exists());
    f.assert_clean("competing.marker");
}

#[test]
fn concurrent_exporters_cannot_overwrite_the_winning_pair() {
    let f = Fixture::new();
    let start = |marker: &str, other: &str| {
        f.command("race.fmu", "cs", "cs.zip", marker)
            .env("FAKE_OTHER_MARKER", f.dir.join(other))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let one = start("one.marker", "two.marker");
    let two = start("two.marker", "one.marker");
    let a = one.wait_with_output().unwrap();
    let b = two.wait_with_output().unwrap();
    assert_ne!(a.status.success(), b.status.success(), "{a:?}; {b:?}");
    assert_eq!(
        fs::read(f.dir.join("race.fmu")).unwrap(),
        fs::read(f.dir.join("cs.zip")).unwrap()
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(f.dir.join("race.json")).unwrap()).unwrap();
    assert_eq!(meta["fmi_version"], "2.0");
    assert_eq!(meta["fmu_type"], "cs");
    f.assert_clean("one.marker");
    f.assert_clean("two.marker");
}

// Test only structural archive contents. No synthetic binary is executed.
fn description_archive(path: &Path, xml: &str, names: &[&str], large: bool) {
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    zip.set_comment("archive comment");
    for name in names {
        let mut options = zip::write::FullFileOptions::default().large_file(large);
        options
            .add_extra_data(0xCAFE, Box::from([1, 2, 3]), true)
            .unwrap();
        zip.start_file(*name, options).unwrap();
        if name.starts_with("modelDescriptio") {
            zip.write_all(xml.as_bytes()).unwrap();
        } else {
            zip.write_all(b"structural placeholder; never execute")
                .unwrap();
        }
    }
    zip.finish().unwrap();
}

fn validate_command(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omola"))
        .arg("fmi")
        .arg("validate")
        .arg(path)
        .output()
        .unwrap()
}

#[test]
fn strict_xml_and_duplicate_central_records_reject_before_publish() {
    let f = Fixture::new();
    let root = r#"<fmiModelDescription fmiVersion="2.0" modelName="FmiLinear">"#;
    let cs = r#"<CoSimulation modelIdentifier="FmiLinear"/>"#;
    let end = "</fmiModelDescription>";
    let valid = format!(
        r#"{root}{cs}<ModelVariables/><Annotations xmlns:tool="urn:vendor"><tool:Data note="a &amp; b"/></Annotations>{end}"#
    );
    let malformed = [
        format!(r#"{root}<CoSimulation modelIdentifier/>{end}"#),
        format!(r#"{root}<CoSimulation modelIdentifier="A" modelIdentifier="B"/>{end}"#),
        format!(r#"{root}<foreign:CoSimulation modelIdentifier="A"/>{end}"#),
        format!(
            r#"<foreign:fmiModelDescription fmiVersion="2.0" modelName="FmiLinear">{cs}</foreign:fmiModelDescription>"#
        ),
        format!(
            r#"<fmiModelDescription xmlns="urn:foreign" fmiVersion="2.0" modelName="FmiLinear">{cs}{end}"#
        ),
        format!(
            r#"{root}<foreign:CoSimulation xmlns:foreign="urn:foreign" modelIdentifier="A"/>{end}"#
        ),
        format!(r#"{root}<CoSimulation xmlns="urn:foreign" modelIdentifier="A"/>{end}"#),
        format!("&bogus;{valid}"),
        format!("{valid}&bogus;"),
        format!(r#"{root}{cs}<ModelVariables><ScalarVariable name= /></ModelVariables>{end}"#),
        format!(r#"<!DOCTYPE fmiModelDescription [<!ENTITY hijack "bad">]>{valid}"#),
    ];
    let binary = "binaries/linux64/FmiLinear.so";
    let desc = "modelDescription.xml";
    for (i, xml) in malformed.iter().enumerate() {
        let input = format!("malformed-{i}.zip");
        let output = format!("malformed-{i}.fmu");
        let marker = format!("malformed-{i}.marker");
        description_archive(&f.dir.join(&input), xml, &[desc, binary], false);
        let static_result = validate_command(&f.dir.join(&input));
        assert!(
            !static_result.status.success(),
            "static accepted {xml}: {static_result:?}"
        );
        let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
        f.assert_unpublished(&output, &exported);
        assert!(f.dir.join(&marker).is_file());
        f.assert_clean(&marker);
    }
    // ZipWriter refuses duplicate names. Rename two equal-length names in
    // both local and central records after constructing a valid package.
    // ZIP's filename bytes are outside the compressed data CRC.
    let alt = "modelDescriptioN.xml";
    for (i, entries) in [
        [desc, alt, binary],
        [binary, desc, alt],
        [alt, binary, desc],
    ]
    .iter()
    .enumerate()
    {
        let input = format!("duplicate-{i}.zip");
        let output = format!("duplicate-{i}.fmu");
        let marker = format!("duplicate-{i}.marker");
        let file = f.dir.join(&input);
        description_archive(&file, &valid, entries, i == 2);
        let mut bytes = fs::read(&file).unwrap();
        let positions = bytes
            .windows(alt.len())
            .enumerate()
            .filter_map(|(at, name)| (name == alt.as_bytes()).then_some(at))
            .collect::<Vec<_>>();
        assert_eq!(positions.len(), 2, "expected local and central entry names");
        for at in positions {
            bytes[at..at + desc.len()].copy_from_slice(desc.as_bytes());
        }
        fs::write(&file, bytes).unwrap();
        let static_result = validate_command(&file);
        assert!(
            !static_result.status.success(),
            "duplicate entry accepted: {static_result:?}"
        );
        assert!(String::from_utf8_lossy(&static_result.stderr).contains("central-directory"));
        let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
        f.assert_unpublished(&output, &exported);
        f.assert_clean(&marker);
    }
    for (i, entries) in [[desc, binary], [binary, desc]].iter().enumerate() {
        let input = format!("valid-{i}.zip");
        let output = format!("valid-{i}.fmu");
        let marker = format!("valid-{i}.marker");
        let file = f.dir.join(&input);
        description_archive(&file, &valid, entries, i == 1);
        if i == 1 {
            // Reorder central records independently of the local entry order.
            // Offsets inside each record are unchanged, and total directory
            // size and offset stay unchanged. This is a valid ZIP layout.
            let mut archive = zip::ZipArchive::new(fs::File::open(&file).unwrap()).unwrap();
            let start = archive.central_directory_start() as usize;
            let next = archive.by_index_raw(1).unwrap().central_header_start() as usize;
            let mut bytes = fs::read(&file).unwrap();
            let variable_len = [28, 30, 32]
                .into_iter()
                .map(|offset| {
                    u16::from_le_bytes([bytes[next + offset], bytes[next + offset + 1]]) as usize
                })
                .sum::<usize>();
            let end = next + 46 + variable_len;
            bytes[start..end].rotate_left(next - start);
            fs::write(&file, bytes).unwrap();
        }
        let static_result = validate_command(&file);
        assert!(
            static_result.status.success(),
            "valid archive rejected: {static_result:?}"
        );
        let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
        assert!(exported.status.success(), "{exported:?}");
        assert_eq!(
            fs::read(f.dir.join(&output)).unwrap(),
            fs::read(&file).unwrap()
        );
        f.assert_clean(&marker);
    }
    let v3 = valid.replace("2.0", "3.0");
    let file = f.dir.join("valid-fmi3.zip");
    description_archive(&file, &v3, &[desc, binary], false);
    assert!(
        validate_command(&file).status.success(),
        "existing FMI3 static validation must remain"
    );
}

fn end_of_directory(bytes: &[u8]) -> usize {
    bytes
        .windows(4)
        .rposition(|window| window == [0x50, 0x4b, 0x05, 0x06])
        .unwrap()
}

fn add_zip64_footer(bytes: &[u8], count: u64) -> Vec<u8> {
    // Convert a small ordinary single-volume test ZIP to a full ZIP64
    // footer. Keep the real central offsets/size, entry records and comment.
    let end = end_of_directory(bytes);
    let size = u32::from_le_bytes(bytes[end + 12..end + 16].try_into().unwrap());
    let start = u32::from_le_bytes(bytes[end + 16..end + 20].try_into().unwrap());
    let mut result = bytes[..end].to_vec();
    result.extend(0x06064b50u32.to_le_bytes());
    result.extend(44u64.to_le_bytes());
    result.extend(45u16.to_le_bytes());
    result.extend(45u16.to_le_bytes());
    result.extend(0u32.to_le_bytes());
    result.extend(0u32.to_le_bytes());
    result.extend(count.to_le_bytes());
    result.extend(count.to_le_bytes());
    result.extend(u64::from(size).to_le_bytes());
    result.extend(u64::from(start).to_le_bytes());
    result.extend(0x07064b50u32.to_le_bytes());
    result.extend(0u32.to_le_bytes());
    result.extend((end as u64).to_le_bytes());
    result.extend(1u32.to_le_bytes());
    let mut legacy = bytes[end..].to_vec();
    legacy[8..20].fill(0xff);
    result.extend(legacy);
    result
}

#[test]
fn directory_footer_count_cannot_hide_trailing_central_record() {
    let f = Fixture::new();
    let desc = "modelDescription.xml";
    let alt = "modelDescriptioN.xml";
    let binary = "binaries/linux64/FmiLinear.so";
    let root = r#"<fmiModelDescription fmiVersion="2.0" modelName="FmiLinear">"#;
    let cs = format!(r#"{root}<CoSimulation modelIdentifier="FmiLinear"/></fmiModelDescription>"#);
    let me = format!(r#"{root}<ModelExchange modelIdentifier="FmiLinear"/></fmiModelDescription>"#);
    let path = f.dir.join("footer-original.zip");
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    zip.set_comment("retained footer comment");
    for (name, data) in [
        (desc, cs.as_bytes()),
        (binary, b"not executable"),
        (alt, me.as_bytes()),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    let ordinary = fs::read(&path).unwrap();
    let end = end_of_directory(&ordinary);
    assert_eq!(&ordinary[end + 8..end + 12], &[3, 0, 3, 0]);
    // Hide the final entry from a reader trusting the footer count. Rename
    // it to the same modelDescription name, preserving a conflicting ME
    // declaration as the ignored third central record. Also test a distinct
    // hidden entry and ZIP64 count forgery.
    let mut duplicate = ordinary.clone();
    let positions = duplicate
        .windows(alt.len())
        .enumerate()
        .filter_map(|(at, name)| (name == alt.as_bytes()).then_some(at))
        .collect::<Vec<_>>();
    assert_eq!(positions.len(), 2);
    for at in positions {
        duplicate[at..at + alt.len()].copy_from_slice(desc.as_bytes());
    }
    let mut forged = duplicate.clone();
    forged[end + 8..end + 12].copy_from_slice(&[2, 0, 2, 0]);
    let mut forged_unique = ordinary.clone();
    forged_unique[end + 8..end + 12].copy_from_slice(&[2, 0, 2, 0]);
    for (i, bytes) in [forged, forged_unique, add_zip64_footer(&duplicate, 2)]
        .iter()
        .enumerate()
    {
        let input = format!("footer-forged-{i}.zip");
        let output = format!("footer-forged-{i}.fmu");
        let marker = format!("footer-forged-{i}.marker");
        let file = f.dir.join(&input);
        fs::write(&file, bytes).unwrap();
        let validated = validate_command(&file);
        assert!(
            !validated.status.success(),
            "hidden central record accepted: {validated:?}"
        );
        let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
        f.assert_unpublished(&output, &exported);
        assert!(f.dir.join(&marker).is_file());
        f.assert_clean(&marker);
    }
    // Both ordinary and genuinely complete ZIP64 footer/counts remain
    // accepted, independently of test data size and archive comments.
    for (i, bytes) in [ordinary.clone(), add_zip64_footer(&ordinary, 3)]
        .iter()
        .enumerate()
    {
        let input = format!("footer-valid-{i}.zip");
        let output = format!("footer-valid-{i}.fmu");
        let marker = format!("footer-valid-{i}.marker");
        let file = f.dir.join(&input);
        fs::write(&file, bytes).unwrap();
        let validated = validate_command(&file);
        assert!(
            validated.status.success(),
            "valid footer rejected: {validated:?}"
        );
        let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
        assert!(exported.status.success(), "{exported:?}");
        assert_eq!(fs::read(f.dir.join(&output)).unwrap(), *bytes);
        f.assert_clean(&marker);
    }
}

#[test]
fn central_and_local_entry_ownership_must_agree() {
    let f = Fixture::new();
    let desc = "modelDescription.xml";
    let binary = "binaries/linux64/FmiLinear.so";
    let xml=br#"<fmiModelDescription fmiVersion="2.0" modelName="FmiLinear"><CoSimulation modelIdentifier="FmiLinear"/></fmiModelDescription>"#;
    let path = f.dir.join("entry-valid.zip");
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    for (name, data) in [
        (desc, xml.as_slice()),
        (binary, b"not executable"),
        ("extra.txt", xml.as_slice()),
    ] {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    let original = fs::read(&path).unwrap();
    let mut reader = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    let first = reader.by_index_raw(0).unwrap();
    let central = first.central_header_start() as usize;
    let local = first.header_start() as usize;
    drop(first);
    let last = reader.by_index_raw(2).unwrap().central_header_start() as usize;
    drop(reader);
    let mut variants = Vec::new();
    for disk in [1u16, u16::MAX] {
        let mut changed = original.clone();
        changed[central + 34..central + 36].copy_from_slice(&disk.to_le_bytes());
        variants.push(changed);
    }
    let mut changed = original.clone();
    changed[local + 30..local + 30 + desc.len()].copy_from_slice(b"modelDescriptioN.xml");
    variants.push(changed);
    for (offset, value) in [(6, 8u16), (8, 8u16)] {
        // flags and method
        let mut changed = original.clone();
        changed[local + offset..local + offset + 2].copy_from_slice(&value.to_le_bytes());
        variants.push(changed);
    }
    let mut changed = original.clone(); // differently named central record aliases first local record
    changed[last + 42..last + 46].copy_from_slice(&(local as u32).to_le_bytes());
    variants.push(changed);
    for offset in [14, 18, 22] {
        // local CRC, compressed size, uncompressed size
        let mut changed = original.clone();
        changed[local + offset] ^= 1;
        variants.push(changed);
    }
    for (i, bytes) in variants.iter().enumerate() {
        let input = format!("entry-invalid-{i}.zip");
        let output = format!("entry-invalid-{i}.fmu");
        let marker = format!("entry-invalid-{i}.marker");
        let file = f.dir.join(&input);
        fs::write(&file, bytes).unwrap();
        let rejected = validate_command(&file);
        assert!(
            !rejected.status.success(),
            "entry contradiction accepted {i}: {rejected:?}"
        );
        let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
        f.assert_unpublished(&output, &exported);
        assert!(f.dir.join(&marker).is_file());
        f.assert_clean(&marker);
    }
    let validated = validate_command(&path);
    assert!(validated.status.success(), "{validated:?}");
    let exported = f
        .command(
            "entry-valid.fmu",
            "cs",
            "entry-valid.zip",
            "entry-valid.marker",
        )
        .output()
        .unwrap();
    assert!(exported.status.success(), "{exported:?}");
    assert_eq!(fs::read(f.dir.join("entry-valid.fmu")).unwrap(), original);
    f.assert_clean("entry-valid.marker");
}

// Construct a streaming-entry ZIP from a normal writer-produced archive.
// The local and central header offsets are adjusted to reflect the actual
// descriptor length; corruptions change descriptor fields alone.
fn streamed_archive(path: &Path, wide: bool, signed: bool, mutation: &str) -> Vec<u8> {
    let mut reader = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let first = reader.by_index_raw(0).unwrap();
    let local = first.header_start() as usize;
    let central = first.central_header_start() as usize;
    let data_end = (first.data_start() + first.compressed_size()) as usize;
    let crc = first.crc32();
    let compressed = first.compressed_size();
    let size = first.size();
    let mut descriptor = Vec::new();
    if signed {
        descriptor.extend(0x08074b50u32.to_le_bytes());
    }
    descriptor.extend(crc.to_le_bytes());
    if wide {
        descriptor.extend(compressed.to_le_bytes());
        descriptor.extend(size.to_le_bytes());
    } else {
        descriptor.extend((compressed as u32).to_le_bytes());
        descriptor.extend((size as u32).to_le_bytes());
    }
    let prefix = if signed { 4 } else { 0 };
    match mutation {
        "valid" => {}
        "missing" => descriptor.clear(),
        "bad-crc" => descriptor[prefix] ^= 1,
        "bad-compressed" => descriptor[prefix + 4] ^= 1,
        "bad-size" => descriptor[prefix + 4 + if wide { 8 } else { 4 }] ^= 1,
        "truncated" => {
            descriptor.pop();
        }
        _ => panic!("unexpected fixture mutation"),
    }
    let length = descriptor.len() as u32;
    drop(first);
    let other_headers = (1..reader.len())
        .map(|i| {
            let entry = reader.by_index_raw(i).unwrap();
            (
                entry.central_header_start() as usize,
                entry.header_start() as u32,
            )
        })
        .collect::<Vec<_>>();
    drop(reader);
    let mut streamed = fs::read(path).unwrap();
    streamed[local + 6..local + 8].copy_from_slice(&8u16.to_le_bytes());
    streamed[local + 14..local + 18].fill(0); // CRC may be a placeholder
    if !wide {
        streamed[local + 18..local + 26].fill(0);
    } else {
        // ZipWriter large_file creates ZIP64 local size fields. Keep their
        // sentinel values; actual final sizes are carried by the descriptor.
        assert_eq!(&streamed[local + 18..local + 26], &[0xff; 8]);
    }
    streamed[central + 8..central + 10].copy_from_slice(&8u16.to_le_bytes());
    for (directory, next_local) in other_headers {
        streamed[directory + 42..directory + 46]
            .copy_from_slice(&(next_local + length).to_le_bytes());
    }
    let eocd = end_of_directory(&streamed);
    streamed[eocd + 16..eocd + 20].copy_from_slice(&(central as u32 + length).to_le_bytes());
    streamed.splice(data_end..data_end, descriptor);
    streamed
}

#[test]
fn streaming_descriptor_matches_central_crc_sizes_and_bounds() {
    let f = Fixture::new();
    let xml = r#"<fmiModelDescription fmiVersion="2.0" modelName="FmiLinear"><CoSimulation modelIdentifier="FmiLinear"/></fmiModelDescription>"#;
    let desc = "modelDescription.xml";
    let binary = "binaries/linux64/FmiLinear.so";
    for wide in [false, true] {
        let base = f.dir.join(format!("stream-base-{wide}.zip"));
        description_archive(&base, xml, &[desc, binary], wide);
        for signed in [false, true] {
            for mutation in [
                "valid",
                "missing",
                "bad-crc",
                "bad-compressed",
                "bad-size",
                "truncated",
            ] {
                let prefix = format!("stream-{wide}-{signed}-{mutation}");
                let input = format!("{prefix}.zip");
                let output = format!("{prefix}.fmu");
                let marker = format!("{prefix}.marker");
                let file = f.dir.join(&input);
                let bytes = streamed_archive(&base, wide, signed, mutation);
                fs::write(&file, &bytes).unwrap();
                let validated = validate_command(&file);
                let exported = f.command(&output, "cs", &input, &marker).output().unwrap();
                if mutation == "valid" {
                    assert!(validated.status.success(), "{prefix}: {validated:?}");
                    assert!(exported.status.success(), "{prefix}: {exported:?}");
                    assert_eq!(fs::read(f.dir.join(&output)).unwrap(), bytes);
                } else {
                    assert!(!validated.status.success(), "{prefix}: {validated:?}");
                    assert!(
                        String::from_utf8_lossy(&validated.stderr).contains("data descriptor"),
                        "{prefix}: {validated:?}"
                    );
                    f.assert_unpublished(&output, &exported);
                }
                assert!(f.dir.join(&marker).is_file());
                f.assert_clean(&marker);
            }
        }
    }
}

#[test]
fn fmi1_model_exchange_uses_legacy_root_identity_and_not_fmi2_interface_tags() {
    let f = Fixture::new();
    // FMI for Model Exchange 1.0 §3.1 (root modelIdentifier, not a
    // ModelExchange child): https://fmi-standard.org/assets/releases/FMI_for_ModelExchange_v1.0.pdf#page=28
    // The stand-in binary is not executed or represented as an actual FMU run.
    let root = r#"<fmiModelDescription fmiVersion="1.0" modelName="FmiLinear" modelIdentifier="FmiLinear" guid="{00000000-0000-0000-0000-000000000000}" numberOfContinuousStates="1" numberOfEventIndicators="0">"#;
    let variables = r#"<ModelVariables><ScalarVariable name="x" valueReference="0" causality="output" variability="continuous"><Real start="2" fixed="true"/></ScalarVariable></ModelVariables>"#;
    let end = "</fmiModelDescription>";
    let me = format!("{root}{variables}{end}");
    let desc = "modelDescription.xml";
    let binary = "binaries/linux64/FmiLinear.so";
    let path = f.dir.join("legacy-me.zip");
    description_archive(&path, &me, &[desc, binary], false);
    let validation = validate_command(&path);
    assert!(validation.status.success(), "{validation:?}");
    let out = String::from_utf8_lossy(&validation.stdout);
    assert!(out.contains("FMI version: 1.0"));
    assert!(out.contains("Interfaces: Model Exchange"));
    let export = f
        .command_version(
            "legacy-me.fmu",
            "1.0",
            "me",
            "legacy-me.zip",
            "legacy-me.marker",
        )
        .output()
        .unwrap();
    assert!(export.status.success(), "{export:?}");
    assert_eq!(
        fs::read(f.dir.join("legacy-me.fmu")).unwrap(),
        fs::read(&path).unwrap()
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(f.dir.join("legacy-me.json")).unwrap()).unwrap();
    assert_eq!(meta["fmi_version"], "1.0");
    assert_eq!(meta["fmu_type"], "me");
    assert_eq!(
        meta["build_options"],
        serde_json::json!(["version=1.0", "fmuType=me"])
    );
    f.assert_clean("legacy-me.marker");

    let unsupported = [
        (
            me.replace(" modelIdentifier=\"FmiLinear\"", ""),
            "root modelIdentifier",
        ),
        (
            me.replace("modelIdentifier=\"FmiLinear\"", "modelIdentifier=\"\""),
            "C identifier",
        ),
        (
            me.replace(
                "modelIdentifier=\"FmiLinear\"",
                "modelIdentifier=\"1-invalid\"",
            ),
            "C identifier",
        ),
        (
            format!(
                r#"{root}{variables}<Implementation><CoSimulation_StandAlone/></Implementation>{end}"#
            ),
            "Co-Simulation Implementation is unsupported",
        ),
        (
            format!(
                r#"{root}{variables}<Implementation><CoSimulation_Tool/></Implementation>{end}"#
            ),
            "Co-Simulation Implementation is unsupported",
        ),
        (
            format!(r#"{root}{variables}<ModelExchange modelIdentifier="FmiLinear"/>{end}"#),
            "later-version interface",
        ),
        (
            format!(r#"{root}{variables}<CoSimulation modelIdentifier="FmiLinear"/>{end}"#),
            "later-version interface",
        ),
    ];
    for (i, (xml, expected)) in unsupported.iter().enumerate() {
        let input = format!("legacy-invalid-{i}.zip");
        let output = format!("legacy-invalid-{i}.fmu");
        let marker = format!("legacy-invalid-{i}.marker");
        let file = f.dir.join(&input);
        description_archive(&file, xml, &[desc, binary], false);
        let static_result = validate_command(&file);
        assert!(!static_result.status.success(), "{static_result:?}");
        assert!(
            String::from_utf8_lossy(&static_result.stderr).contains(expected),
            "{static_result:?}"
        );
        let exported = f
            .command_version(&output, "1.0", "me", &input, &marker)
            .output()
            .unwrap();
        f.assert_unpublished(&output, &exported);
        assert!(
            String::from_utf8_lossy(&exported.stderr).contains(expected),
            "{exported:?}"
        );
        assert!(f.dir.join(&marker).is_file());
        f.assert_clean(&marker);
    }
    // Preserve existing supported selectors and version mismatch behavior.
    for kind in ["cs", "me_cs"] {
        let output = format!("legacy-{kind}.fmu");
        let marker = format!("legacy-{kind}.marker");
        let rejected = f
            .command_version(&output, "1.0", kind, "legacy-me.zip", &marker)
            .output()
            .unwrap();
        f.assert_unpublished(&output, &rejected);
        assert!(!f.dir.join(&marker).exists());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("supports Model Exchange only"));
    }
    let rejected = f
        .command_version(
            "wrong-version.fmu",
            "1.0",
            "me",
            "me.zip",
            "wrong-version.marker",
        )
        .output()
        .unwrap();
    f.assert_unpublished("wrong-version.fmu", &rejected);
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("identity mismatch"));
    let imported = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&f.dir)
        .env("OMOLA_OMC", &f.backend)
        .args([
            "fmi",
            "import",
            "--file",
            "legacy-me.fmu",
            "--output-dir",
            "legacy-import",
        ])
        .output()
        .unwrap();
    assert!(!imported.status.success(), "{imported:?}");
    assert!(String::from_utf8_lossy(&imported.stderr).contains("only for FMI 2.0 Model Exchange"));
    assert!(!f.dir.join("legacy-import").exists());
}
