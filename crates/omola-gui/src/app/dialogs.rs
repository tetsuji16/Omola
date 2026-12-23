//! File dialogs: native ones on a helper thread, or the text-input fallback, and the
//! handling of their answers.

use super::*;

impl OmolaApp {
    /// Ask where to store a copy of the result file of run `run_id` (G14).
    pub fn request_save_result_dialog(&mut self, run_id: u64) {
        if self.dialog_in_flight() {
            return;
        }
        let Some(run) = self.run(run_id) else {
            return;
        };
        if Self::use_text_dialogs() {
            self.path_dialog = Some(PathDialog::SaveResult(run_id, String::new()));
            return;
        }
        let file_name = run.outcome.result_file.file_name().map_or_else(
            || "result_res.mat".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let (tx, rx) = std::sync::mpsc::channel::<DialogResult>();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("OpenModelica result", &["mat"])
                .set_file_name(file_name)
                .save_file();
            let _ = tx.send(DialogResult::SaveResult(run_id, result));
        });
    }

    /// True when text-input path dialogs should be used instead of native OS dialogs.
    pub fn use_text_dialogs() -> bool {
        std::env::var("OMOLA_GUI_TEXT_DIALOGS").as_deref() == Ok("1")
    }

    /// True while a file dialog (native or text fallback) is already open.
    pub(super) fn dialog_in_flight(&self) -> bool {
        // The "Replace file?" question is part of the dialog that asked for the path.
        self.dialog_rx.is_some()
            || self.path_dialog.is_some()
            || self.overwrite_confirm.is_some()
            || self.query_dialog.is_some()
    }

    /// Open a native "Open file" dialog on a background thread.
    pub fn request_open_dialog(&mut self) {
        if self.dialog_in_flight() {
            return;
        }
        if Self::use_text_dialogs() {
            self.path_dialog = Some(PathDialog::Open(String::new()));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<DialogResult>();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("Modelica", &["mo"])
                .pick_file();
            let _ = tx.send(DialogResult::Open(result));
        });
    }

    /// Open a native "Save as" dialog on a background thread.
    pub fn request_save_as_dialog(&mut self) {
        if let Some(i) = self.active_doc() {
            self.request_save_as_dialog_for(i);
        }
    }

    /// "Save as" for document `doc`, which need not be the active one (closing a tab,
    /// G42). The dialog result is applied to that document.
    pub fn request_save_as_dialog_for(&mut self, doc: usize) {
        if self.dialog_in_flight() || doc >= self.documents.len() {
            self.close_after_save = None;
            return;
        }
        self.save_as_doc = Some(doc);
        if Self::use_text_dialogs() {
            self.path_dialog = Some(PathDialog::SaveAs(String::new()));
            return;
        }
        let file_name = self.documents[doc]
            .path
            .as_ref()
            .and_then(|p| p.file_name().map(|n| n.to_owned()))
            .or_else(|| {
                self.first_class_of(doc)
                    .map(|class| std::ffi::OsString::from(format!("{class}.mo")))
            })
            .unwrap_or_else(|| std::ffi::OsString::from("Unnamed.mo"));
        let (tx, rx) = std::sync::mpsc::channel::<DialogResult>();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("Modelica", &["mo"])
                .set_file_name(file_name.to_string_lossy())
                .save_file();
            let _ = tx.send(DialogResult::SaveAs(result));
        });
    }

    /// Open a query configuration for curves from one explicitly identified run.
    pub fn request_query_csv(&mut self) {
        if self.dialog_in_flight() {
            return;
        }
        let signals = self.active_signals();
        let Some(first) = signals.first() else {
            return;
        };
        if signals.iter().any(|s| s.run_id != first.run_id) {
            self.warn(LogTab::Simulation,"Query CSV requires curves from a single result; use a separate diagram for each run.".into());
            return;
        }
        let Some(run) = self.run(first.run_id) else {
            return;
        };
        let Some((start, end)) = crate::series::time_range(&run.outcome.result.time) else {
            return;
        };
        self.query_dialog = Some(QueryDialog {
            run_id: first.run_id,
            names: signals
                .iter()
                .map(|s| s.variable.clone())
                .filter(|name| name != "time")
                .collect(),
            label: run.label.clone(),
            start: start.to_string(),
            end: end.to_string(),
            times: start.to_string(),
            interpolate: false,
            hold: false,
            before: false,
            error: None,
        });
    }

    pub fn query_csv(&self, settings: &QueryDialog) -> Result<String, String> {
        use omola_core::mat::{EventSide, Interpolation};
        let run = self
            .run(settings.run_id)
            .ok_or("The selected result was closed.")?;
        let data = &run.outcome.result;
        let parse = |s: &str| {
            s.trim()
                .parse::<f64>()
                .map_err(|_| format!("Invalid time: {s}"))
        };
        let result = if settings.interpolate {
            let times = settings
                .times
                .split(',')
                .map(parse)
                .collect::<Result<Vec<_>, _>>()?;
            data.sample_at(
                &settings.names,
                &times,
                if settings.before {
                    EventSide::Before
                } else {
                    EventSide::After
                },
                if settings.hold {
                    Interpolation::Hold
                } else {
                    Interpolation::Linear
                },
            )
        } else {
            data.window(
                &settings.names,
                parse(&settings.start)?,
                parse(&settings.end)?,
            )
        }
        .map_err(|e| e.to_string())?;
        let columns = settings
            .names
            .iter()
            .map(|name| {
                (
                    name.as_str(),
                    result
                        .series(name)
                        .expect("query validates every requested series"),
                )
            })
            .collect::<Vec<_>>();
        Ok(crate::plot::plotted_csv(&result.time, &columns))
    }

    /// Freeze exact CSV bytes before opening the async file chooser.
    pub fn submit_query_csv(&mut self, settings: QueryDialog) {
        self.submit_query_csv_with_dialog(settings, Self::use_text_dialogs());
    }

    pub(super) fn submit_query_csv_with_dialog(
        &mut self,
        mut settings: QueryDialog,
        text_dialogs: bool,
    ) {
        match self.query_csv(&settings) {
            Err(error) => {
                settings.error = Some(error);
                self.query_dialog = Some(settings);
            }
            Ok(csv) => {
                self.query_dialog = None;
                let csv: std::sync::Arc<str> = csv.into();
                if text_dialogs {
                    self.path_dialog = Some(PathDialog::ExportQuery(String::new(), csv));
                } else {
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.dialog_rx = Some(rx);
                    std::thread::spawn(move || {
                        let path = rfd::FileDialog::new()
                            .add_filter("CSV", &["csv"])
                            .set_file_name("trajectory.csv")
                            .save_file();
                        let _ = tx.send(DialogResult::ExportQuery(path, csv));
                    });
                }
            }
        }
    }

    /// Open a native "Save as" dialog for the plot CSV on a background thread.
    pub fn request_export_csv(&mut self) {
        if self.dialog_in_flight() {
            return;
        }
        if self.active_signals().is_empty() {
            self.info(
                LogTab::Simulation,
                "Nothing to export: the active diagram has no curves.".into(),
            );
            return;
        }
        if Self::use_text_dialogs() {
            self.path_dialog = Some(PathDialog::ExportCsv(String::new()));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<DialogResult>();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name("plot.csv")
                .save_file();
            let _ = tx.send(DialogResult::ExportCsv(result));
        });
    }

    /// Open a native "Run script" dialog on a background thread.
    pub fn request_run_script_dialog(&mut self) {
        if self.dialog_in_flight() {
            return;
        }
        if Self::use_text_dialogs() {
            self.path_dialog = Some(PathDialog::RunScript(String::new()));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<DialogResult>();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("OpenModelica script", &["mos"])
                .pick_file();
            let _ = tx.send(DialogResult::RunScript(result));
        });
    }

    /// Poll the native dialog channel and apply results.
    pub fn poll_dialog(&mut self) {
        let result = self.dialog_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(result) = result {
            self.dialog_rx = None;
            if std::mem::take(&mut self.stale_save_as) && matches!(result, DialogResult::SaveAs(_))
            {
                return self.warn(
                    LogTab::Syntax,
                    "Save As was cancelled because a document was closed.".into(),
                );
            }
            // The native dialog already asked before replacing an existing file.
            self.apply_dialog_result(result, false);
        }
    }

    /// Act on the answer of a file dialog (native, or the text fallback with
    /// `confirm_overwrite = true` because it cannot ask "Replace file?" itself).
    pub fn apply_dialog_result(&mut self, result: DialogResult, confirm_overwrite: bool) {
        match result {
            DialogResult::Open(Some(path)) => self.open_file(path),
            DialogResult::RunScript(Some(path)) => self.run_script(&path),
            DialogResult::LoadResult(Some(path)) => self.load_result(path),
            DialogResult::SaveAs(Some(path)) => {
                self.request_write(PendingWrite::SaveAs(path), confirm_overwrite)
            }
            DialogResult::ExportQuery(Some(path), csv) => {
                self.request_write(PendingWrite::ExportQuery(path, csv), confirm_overwrite)
            }
            DialogResult::ExportCsv(Some(path)) => {
                self.request_write(PendingWrite::ExportCsv(path), confirm_overwrite)
            }
            DialogResult::SaveResult(run_id, Some(path)) => {
                self.request_write(PendingWrite::SaveResult(run_id, path), confirm_overwrite)
            }
            DialogResult::SaveAs(None) => {
                self.save_as_doc = None;
                self.close_after_save = None;
            }
            DialogResult::Open(None)
            | DialogResult::RunScript(None)
            | DialogResult::LoadResult(None)
            | DialogResult::ExportCsv(None)
            | DialogResult::ExportQuery(None, _)
            | DialogResult::SaveResult(_, None) => {}
        }
    }
}
