mod support;
use std::{fs, path::PathBuf, process::Command};
use support::TestDir;

fn fake_backend(dir: &TestDir) -> PathBuf {
    let source = dir.join("fake.rs");
    let executable = dir.join(if cfg!(windows) { "fake.exe" } else { "fake" });
    fs::write(&source,r#"
use std::{env,fs,io::Write};
fn main() {
    let arg=env::args().nth(1).unwrap();
    if arg=="--version" {println!("Fake OMC 1.0");return;}
    let script=fs::read_to_string(arg).unwrap();
    let trace=env::current_exe().unwrap().with_file_name("trace.txt");
    writeln!(fs::OpenOptions::new().create(true).append(true).open(trace).unwrap(),"BEGIN\n{script}\nEND").unwrap();
    println!("OMOLA_CHECK_OK");
}
"#).unwrap();
    assert!(Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap()
        .success());
    executable
}

#[test]
fn clear_between_checks_detaches_old_models_and_preserves_working_directory_and_files() {
    let dir = TestDir::new("script-clear");
    let fake = fake_backend(&dir);
    fs::create_dir(dir.join("models")).unwrap();
    let a = "model A // Modelica.Blocks\nend A;";
    let b = "model B end B;";
    fs::write(dir.join("models/A.mo"), a).unwrap();
    fs::write(dir.join("models/B.mo"), b).unwrap();
    let old_result = b"existing result bytes";
    fs::write(dir.join("models/old.mat"), old_result).unwrap();
    fs::write(
        dir.join("run.mos"),
        r#"
openModel("models/A.mo");
checkModel("A");
clear
openModel("B.mo", changeDirectory=false);
checkModel("B");
Dymola.clear();
cd();
checkModel("B");
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_omola"))
        .current_dir(&dir)
        .env("OMOLA_OMC", fake)
        .args(["run-script", "run.mos"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stdout, "true\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\nfalse\n",
        "{stderr}"
    );
    assert!(stderr.contains("openModel first"), "{stderr}");
    assert!(
        stderr.contains("working directory:") && stderr.contains("models"),
        "{stderr}"
    );
    let trace = fs::read_to_string(dir.join("trace.txt")).unwrap();
    let requests: Vec<_> = trace.split("BEGIN\n").skip(1).collect();
    assert_eq!(requests.len(), 2, "{trace}");
    assert!(
        requests[0].contains("A.mo") && requests[0].contains("loadModel(Modelica"),
        "{trace}"
    );
    assert!(
        requests[1].contains("B.mo")
            && !requests[1].contains("A.mo")
            && !requests[1].contains("loadModel(Modelica"),
        "{trace}"
    );
    assert_eq!(fs::read_to_string(dir.join("models/A.mo")).unwrap(), a);
    assert_eq!(fs::read_to_string(dir.join("models/B.mo")).unwrap(), b);
    assert_eq!(fs::read(dir.join("models/old.mat")).unwrap(), old_result);
}
