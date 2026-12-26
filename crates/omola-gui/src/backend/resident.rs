//! A resident OMC for `getModelInstance` queries (follow-up of G54 / #145).
//!
//! Starting `omc` for every component tree costs `loadModel(Modelica)` each time (about
//! 6.5 of 10 seconds on the reference machine). The worker keeps one
//! `omc --interactive=zmq` process with the class's libraries loaded and only reloads the
//! user's files per query. Anything unexpected drops the session and the caller falls
//! back to the one-shot script, so a broken ZeroMQ setup never costs more than before.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use omola_core::{session::OmcSession, validate_class_name};

use crate::library::{self, LibrarySpec};

/// The worker's resident OMC, if any, and whether it is worth starting one.
#[derive(Default)]
pub struct ResidentSlot {
    omc: Option<ResidentOmc>,
    /// Sessions that broke or could not start. After [`MAX_FAILURES`] the worker stops
    /// trying for this context, so a setup without ZeroMQ support does not pay
    /// for a failed start on every query.
    failures: u32,
    context: Option<SessionContext>,
}

/// OMC resolves relative paths in its process directory and retains loaded libraries.
#[derive(Debug, PartialEq, Eq)]
struct SessionContext {
    executable: PathBuf,
    work: PathBuf,
    libraries: Vec<LibrarySpec>,
}

impl SessionContext {
    fn matches(&self, executable: &Path, work: &Path, libraries: &[LibrarySpec]) -> bool {
        self.executable == executable && self.work == work && self.libraries == libraries
    }
}

const MAX_FAILURES: u32 = 3;

impl ResidentSlot {
    /// Ask the resident OMC for the instance JSON of `class`, starting it if needed.
    ///
    /// `None` means the resident OMC could not serve this query: the session is dropped
    /// and the caller runs the one-shot script instead.
    pub fn instance_json(
        &mut self,
        executable: &Path,
        work: &Path,
        class: &str,
        libraries: &[LibrarySpec],
        files: &[PathBuf],
    ) -> Option<Result<String, String>> {
        if std::env::var_os("OMOLA_NO_RESIDENT_OMC").is_some() {
            return None;
        }
        self.query(executable, work, class, libraries, files)
    }

    fn query(
        &mut self,
        executable: &Path,
        work: &Path,
        class: &str,
        libraries: &[LibrarySpec],
        files: &[PathBuf],
    ) -> Option<Result<String, String>> {
        self.select_context(executable, work, libraries);
        if self.failures >= MAX_FAILURES {
            return None;
        }
        if !self.omc.as_mut().is_some_and(|r| r.session.is_alive()) {
            // Stop the old process before starting another one.
            self.omc = None;
            match ResidentOmc::start(executable, work, libraries) {
                Ok(omc) => self.omc = Some(omc),
                Err(_) => {
                    // A start that fails (no ZeroMQ, library not installed) will fail the
                    // same way next time: do not try again in this context.
                    self.failures = MAX_FAILURES;
                    return None;
                }
            }
        }
        match self.omc.as_mut()?.instance_json(class, files) {
            Ok(answer) => Some(answer),
            Err(_) => {
                self.omc = None;
                self.failures += 1;
                None
            }
        }
    }

    /// Keep at most one context. A missing library or unavailable compiler in A must not
    /// disable B. Changing any input discards both the process and its retry budget.
    fn select_context(&mut self, executable: &Path, work: &Path, libraries: &[LibrarySpec]) {
        if !self
            .context
            .as_ref()
            .is_some_and(|c| c.matches(executable, work, libraries))
        {
            self.omc = None;
            self.failures = 0;
            self.context = Some(SessionContext {
                executable: executable.to_owned(),
                work: work.to_owned(),
                libraries: libraries.to_vec(),
            });
        }
    }
}

pub struct ResidentOmc {
    /// Top-level classes right after the libraries were loaded. Anything else was loaded
    /// from user files by an earlier query and is deleted before the next one, so a class
    /// the user renamed or removed cannot linger.
    baseline: BTreeSet<String>,
    session: OmcSession,
}

impl ResidentOmc {
    /// Start OMC in `cwd` and load `libraries` into it.
    pub fn start(executable: &Path, cwd: &Path, libraries: &[LibrarySpec]) -> Result<Self, String> {
        std::fs::create_dir_all(cwd).map_err(|e| e.to_string())?;
        let mut session = OmcSession::start(executable, cwd).map_err(|e| e.to_string())?;
        for spec in libraries {
            let expression = library::load_expression(spec).map_err(|e| e.to_string())?;
            if !session.eval_bool(&expression).map_err(|e| e.to_string())? {
                let detail = session.eval_string("getErrorString()").unwrap_or_default();
                return Err(format!("could not load {}: {detail}", spec.name));
            }
        }
        let baseline = class_names(&mut session)?;
        Ok(Self { baseline, session })
    }

    /// The `getModelInstance` JSON of `class` with `user_files` loaded.
    ///
    /// `Err` is a failure of the session itself (the caller restarts it or falls back);
    /// `Ok(Err(_))` is OMC's answer that the model is wrong, reported as is.
    pub fn instance_json(
        &mut self,
        class: &str,
        user_files: &[PathBuf],
    ) -> Result<Result<String, String>, String> {
        validate_class_name(class).map_err(|e| e.to_string())?;
        let s = |e: omola_core::BackendError| e.to_string();
        for name in class_names(&mut self.session)? {
            if !self.baseline.contains(&name) {
                self.session
                    .eval(&format!("deleteClass({name})"))
                    .map_err(s)?;
            }
        }
        self.session.eval("clearMessages()").map_err(s)?;
        // Same retry order as the one-shot script: files may depend on each other in any
        // order, so keep passing over the failed ones while a pass loads something.
        let mut loaded = vec![false; user_files.len()];
        let mut progress = true;
        while progress {
            progress = false;
            for (index, file) in user_files.iter().enumerate() {
                if loaded[index] {
                    continue;
                }
                let expression = format!(
                    "loadFile(\"{}\")",
                    omola_core::escape_modelica_string(&file.to_string_lossy())
                );
                if self.session.eval_bool(&expression).map_err(s)? {
                    loaded[index] = true;
                    progress = true;
                }
            }
        }
        if loaded.last() == Some(&false) {
            let file = user_files.last().expect("non-empty");
            self.session.eval("clearMessages()").map_err(s)?;
            let expression = format!(
                "loadFile(\"{}\")",
                omola_core::escape_modelica_string(&file.to_string_lossy())
            );
            if !self.session.eval_bool(&expression).map_err(s)? {
                let detail = self.session.eval_string("getErrorString()").map_err(s)?;
                return Ok(Err(detail.trim().to_owned()));
            }
        }
        let json = self
            .session
            .eval_string(&format!("getModelInstance({class}, prettyPrint=false)"))
            .map_err(s)?;
        if crate::instance::extract_json(&json).is_none() {
            let detail = self.session.eval_string("getErrorString()").map_err(s)?;
            let detail = detail.trim();
            return Ok(Err(if detail.is_empty() {
                format!("OMC returned no instance JSON for {class}")
            } else {
                detail.to_owned()
            }));
        }
        Ok(Ok(json))
    }
}

fn class_names(session: &mut OmcSession) -> Result<BTreeSet<String>, String> {
    let reply = session.eval("getClassNames()").map_err(|e| e.to_string())?;
    parse_class_names(&reply)
        .ok_or_else(|| format!("unexpected getClassNames() answer: {}", reply.trim()))
}

/// `{Modelica,ModelicaServices,Complex}` -> the names; `{}` -> none.
fn parse_class_names(reply: &str) -> Option<BTreeSet<String>> {
    let inner = reply.trim().strip_prefix('{')?.strip_suffix('}')?;
    Some(
        inner
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs OpenModelica with MSL 4.1.0; run with --ignored and OMOLA_OMC set"]
    fn resident_omc_reuses_the_loaded_library_and_reloads_user_files_with_real_omc() {
        let Some(omc) = std::env::var_os("OMOLA_OMC") else {
            eprintln!("OMOLA_OMC is not set; skipping");
            return;
        };
        let root = std::env::temp_dir().join(format!("omola-resident-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let libraries = [LibrarySpec::new("Modelica", Some("4.1.0"))];
        let started = std::time::Instant::now();
        let mut resident =
            ResidentOmc::start(Path::new(&omc), &root.join("work"), &libraries).expect("start");
        eprintln!("start + loadModel(Modelica): {:?}", started.elapsed());
        assert!(resident.session.is_alive());

        let file = root.join("User.mo");
        let write = |text: &str| std::fs::write(&file, text).unwrap();
        write(
            "model First\n  Modelica.Blocks.Math.Gain gain(k=2) \
             annotation(Placement(transformation(extent={{-10,-10},{10,10}})));\nend First;\n",
        );
        let first = std::time::Instant::now();
        let json = resident
            .instance_json("First", std::slice::from_ref(&file))
            .expect("session")
            .expect("instance");
        eprintln!("first query: {:?}", first.elapsed());
        let data = crate::instance::InstanceData::parse(&json, 2).unwrap();
        assert_eq!(data.diagram.components.len(), 1);
        assert!(
            data.diagram.components[0].icon.is_some(),
            "icon from the same answer"
        );

        // The user renames the class and adds a part: the old class must be gone and
        // the new one must see the new declarations, without reloading Modelica.
        write(
            "model Second\n  Modelica.Blocks.Math.Gain gain(k=2) \
             annotation(Placement(transformation(extent={{-10,-10},{10,10}})));\n  \
             Modelica.Blocks.Sources.Constant c \
             annotation(Placement(transformation(extent={{-40,-10},{-20,10}})));\nend Second;\n",
        );
        let second = std::time::Instant::now();
        let json = resident
            .instance_json("Second", std::slice::from_ref(&file))
            .expect("session")
            .expect("instance");
        let elapsed = second.elapsed();
        eprintln!("second query: {elapsed:?}");
        let data = crate::instance::InstanceData::parse(&json, 2).unwrap();
        assert_eq!(data.diagram.components.len(), 2);
        let names = class_names(&mut resident.session).unwrap();
        assert!(
            names.contains("Second") && !names.contains("First"),
            "{names:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "a query on a resident OMC must not reload the library: {elapsed:?}"
        );

        // A broken model is OMC's answer, not a session failure.
        write("model Broken\n  Real x\nend Broken;\n");
        let answer = resident
            .instance_json("Broken", std::slice::from_ref(&file))
            .expect("session");
        assert!(answer.is_err(), "{answer:?}");
        // ... and the session still answers afterwards.
        write("model Again\nend Again;\n");
        assert!(resident
            .instance_json("Again", std::slice::from_ref(&file))
            .expect("session")
            .is_ok());
        drop(resident);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "needs OpenModelica; run with --ignored and OMOLA_OMC set"]
    fn resident_failure_and_relative_model_files_are_context_local_with_real_omc() {
        let omc = std::env::var_os("OMOLA_OMC").expect("OMOLA_OMC required for real-OMC test");
        let root =
            std::env::temp_dir().join(format!("omola-resident-context-{}", std::process::id()));
        // Exercise the worker's actual reuse/fallback path, not direct starts: a missing
        // library must not poison the next document, and relative user files must resolve
        // against the selected working directory, never the preceding one.
        let mut slot = ResidentSlot::default();
        let backend = Path::new(&omc);
        let cwd_a = root.join("a");
        let cwd_b = root.join("b");
        let files = [PathBuf::from("Local.mo")];
        for (dir, class) in [(&cwd_a, "OnlyInA"), (&cwd_b, "OnlyInB")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(&files[0]), format!("model {class} end {class};")).unwrap();
        }
        let missing = [LibrarySpec::new("OmolaMissingD14Library", None)];
        assert!(slot
            .instance_json(backend, &cwd_a, "OnlyInA", &missing, &files)
            .is_none());
        for (dir, class) in [(&cwd_a, "OnlyInA"), (&cwd_b, "OnlyInB")] {
            let json = slot
                .instance_json(backend, dir, class, &[], &files)
                .expect("resident available")
                .expect("local model loads");
            let instance: serde_json::Value = serde_json::from_str(&json).expect("instance JSON");
            assert_eq!(instance["name"].as_str(), Some(class));
            assert_eq!(instance["restriction"].as_str(), Some("model"));
        }
        drop(slot);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_work_directory_does_not_disable_the_next_start() {
        let root = std::env::temp_dir().join(format!("omola-invalid-work-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let invalid_work = root.join("regular-file");
        let next_work = root.join("next");
        assert!(!next_work.exists(), "the test requires a fresh destination");
        std::fs::write(&invalid_work, b"not a directory").unwrap();
        let absent_compiler = root.join("no-such-omc");
        let mut slot = ResidentSlot::default();
        // An invalid work directory prevents launch. Both requests fall back, but the
        // second must actually attempt startup by creating the new work directory.
        assert!(slot
            .query(&absent_compiler, &invalid_work, "A", &[], &[])
            .is_none());
        assert!(slot
            .query(&absent_compiler, &next_work, "B", &[], &[])
            .is_none());
        assert!(next_work.is_dir(), "new context never attempted startup");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failures_do_not_cross_compiler_directory_or_library_boundaries() {
        let mut slot = ResidentSlot::default();
        let omc = Path::new("omc");
        let a = Path::new("work-a");
        let b = Path::new("work-b");
        let libs = [LibrarySpec::new("Modelica", Some("4.1.0"))];
        slot.select_context(omc, a, &libs);
        slot.failures = MAX_FAILURES;
        slot.select_context(omc, a, &libs);
        assert_eq!(slot.failures, MAX_FAILURES);
        slot.select_context(omc, b, &libs);
        assert_eq!(slot.failures, 0);
        slot.failures = MAX_FAILURES;
        slot.select_context(omc, b, &[]);
        assert_eq!(slot.failures, 0);
        slot.failures = MAX_FAILURES;
        slot.select_context(Path::new("another-omc"), b, &[]);
        assert_eq!(slot.failures, 0);
    }

    #[test]
    fn class_name_lists_are_parsed() {
        let names = parse_class_names("{Modelica, ModelicaServices,Complex}\n").unwrap();
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            ["Complex", "Modelica", "ModelicaServices"]
        );
        assert!(parse_class_names("{}").unwrap().is_empty());
        assert!(parse_class_names("Error").is_none());
    }
}
