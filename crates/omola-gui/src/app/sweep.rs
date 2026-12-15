//! Parameter sweep: the same model simulated once per combination of parameter values
//! (G49, issue #162).
//!
//! Each parameter has a list of values (`1, 2, 3` or `from:to:points`); the runs are
//! every combination, the last parameter changing fastest, as `omola sweep` runs them.
//! The runs are submitted one after another, so `Stop` ends the whole sweep and a failed
//! run does not start the remaining ones. Every finished run is kept and plotted next to
//! the earlier ones, which gives a family of curves.

use super::*;

/// A running sweep. `runs[i][j]` is the value of `parameters[j]` in run `i`; `next` is
/// the index of the run that is submitted next.
#[derive(Debug, Clone, PartialEq)]
pub struct SweepPlan {
    pub class: String,
    pub parameters: Vec<String>,
    pub runs: Vec<Vec<f64>>,
    pub next: usize,
}

/// One row of the "Sweep Parameters" dialog: a parameter and its values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepRow {
    pub parameter: String,
    /// `1, 2, 3` or `from:to:points`.
    pub values: String,
}

/// Text fields of the "Sweep Parameters" dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepDialog {
    pub rows: Vec<SweepRow>,
    pub error: Option<String>,
}

/// Short text of a sweep value for result labels (`0.7`, not `0.7000000000000001`).
pub fn sweep_value_text(value: f64) -> String {
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

impl OmolaApp {
    /// Open the "Sweep Parameters" dialog, pre-filled with the edited parameters if any.
    pub fn open_sweep_dialog(&mut self) {
        let mut rows: Vec<SweepRow> = self
            .pending_overrides
            .keys()
            .take(4)
            .map(|parameter| SweepRow {
                parameter: parameter.clone(),
                values: String::new(),
            })
            .collect();
        if rows.is_empty() {
            rows.push(SweepRow::default());
        }
        self.sweep_dialog = Some(SweepDialog { rows, error: None });
    }

    /// Start a sweep from the dialog rows; rows with no parameter name are ignored.
    pub fn start_sweep_rows(&mut self, rows: &[SweepRow]) -> Result<(), String> {
        let mut parameters = Vec::new();
        for row in rows {
            let name = row.parameter.trim();
            if name.is_empty() && row.values.trim().is_empty() {
                continue;
            }
            if name.is_empty() {
                return Err("Enter the name of each parameter.".to_owned());
            }
            let values = omola_core::sweep::parse_values(&row.values)
                .map_err(|error| format!("{name}: {error}"))?;
            parameters.push((name.to_owned(), values));
        }
        self.start_sweep_values(&parameters)
    }

    fn start_sweep_values(&mut self, parameters: &[(String, Vec<f64>)]) -> Result<(), String> {
        if self.busy || self.sweep.is_some() {
            return Err("Wait for the running job to finish.".to_owned());
        }
        let class = self.active.clone().ok_or("No model is open.")?;
        let parameters: Vec<(String, Vec<f64>)> = parameters
            .iter()
            .map(|(name, values)| (name.trim().to_owned(), values.clone()))
            .collect();
        if parameters.is_empty() || parameters.iter().any(|(name, _)| name.is_empty()) {
            return Err("Enter the name of a parameter.".to_owned());
        }
        let probe: Vec<(String, String)> = parameters
            .iter()
            .map(|(name, _)| (name.clone(), "0".to_owned()))
            .collect();
        omola_core::validate_parameter_overrides(&probe).map_err(|e| e.to_string())?;
        let combinations =
            omola_core::sweep::combinations(&parameters, omola_core::sweep::DEFAULT_RUN_LIMIT)
                .map_err(|e| e.to_string())?;
        if combinations.len() < 2 {
            return Err("A sweep needs at least two runs.".to_owned());
        }
        self.sweep = Some(SweepPlan {
            class,
            parameters: parameters.iter().map(|(name, _)| name.clone()).collect(),
            runs: combinations
                .into_iter()
                .map(|run| run.into_iter().map(|(_, value)| value).collect())
                .collect(),
            next: 0,
        });
        self.submit_next_sweep_run();
        if self.sweep.is_none() {
            return Err("The sweep could not be started; see the log.".to_owned());
        }
        Ok(())
    }

    fn run_text(plan: &SweepPlan, index: usize) -> Option<String> {
        let values = plan.runs.get(index)?;
        Some(
            plan.parameters
                .iter()
                .zip(values)
                .map(|(name, value)| format!("{name}={}", sweep_value_text(*value)))
                .collect::<Vec<_>>()
                .join(", "),
        )
    }

    fn submit_next_sweep_run(&mut self) {
        let Some(plan) = self.sweep.as_mut() else {
            return;
        };
        let Some(values) = plan.runs.get(plan.next).cloned() else {
            self.sweep = None;
            return;
        };
        plan.next += 1;
        let plan = plan.clone();
        let (number, total) = (plan.next, plan.runs.len());
        let text = Self::run_text(&plan, number - 1).unwrap_or_default();
        self.info(
            LogTab::Simulation,
            format!("Sweep run {number} of {total}: {text}"),
        );
        let overrides = plan
            .parameters
            .iter()
            .zip(values)
            .map(|(name, value)| (name.clone(), format!("{value}")))
            .collect();
        if !self.submit_simulation(plan.class.clone(), overrides) {
            self.sweep = None;
        }
    }

    /// Label suffix of the sweep run that just finished, and whether the curves of the
    /// previous run stay in the diagrams (every run after the first one).
    pub(super) fn sweep_run_tag(&self) -> Option<(String, bool)> {
        let plan = self.sweep.as_ref()?;
        let index = plan.next.checked_sub(1)?;
        Some((format!(" [{}]", Self::run_text(plan, index)?), index > 0))
    }

    /// A sweep run finished: start the next one or report the end of the sweep.
    pub(super) fn sweep_run_finished(&mut self) {
        let Some(plan) = self.sweep.as_ref() else {
            return;
        };
        if plan.next < plan.runs.len() {
            self.submit_next_sweep_run();
        } else {
            let total = plan.runs.len();
            self.sweep = None;
            self.info(LogTab::Simulation, format!("Sweep finished: {total} runs."));
        }
    }

    /// A sweep run failed or was stopped: the remaining runs are not simulated.
    pub(super) fn sweep_run_failed(&mut self, class: &str) {
        let Some(plan) = self.sweep.take() else {
            return;
        };
        let done = plan.next.saturating_sub(1);
        self.warn(
            LogTab::Simulation,
            format!(
                "Sweep of {class} stopped after {done} of {} runs.",
                plan.runs.len()
            ),
        );
    }
}
