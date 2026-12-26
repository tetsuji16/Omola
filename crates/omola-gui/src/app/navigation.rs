//! Model tabs, back/forward history, layers and the lazy per-class requests.

use super::*;

impl OmolaApp {
    /// Show a class in the edit window and record history.
    pub fn open_class(&mut self, class: &str) {
        self.open_target(ModelTarget::Class(class.to_owned()));
    }

    fn edit_target_for_class(&self, class: &str) -> ModelTarget {
        match self.doc_of(class) {
            Some(doc) if !self.class_has_boundary(doc, class) => {
                ModelTarget::Draft(self.documents[doc].id)
            }
            _ => ModelTarget::Class(class.to_owned()),
        }
    }

    pub fn open_target(&mut self, target: ModelTarget) {
        let target = match target {
            ModelTarget::Class(class) => self.edit_target_for_class(&class),
            target => target,
        };
        if !self.navigate(&target) {
            return;
        }
        if self.history.get(self.history_pos.wrapping_sub(1)) != Some(&target) {
            self.history.truncate(self.history_pos);
            self.history.push(target);
            self.history_pos = self.history.len();
        }
    }

    pub(super) fn navigate(&mut self, target: &ModelTarget) -> bool {
        if matches!(target, ModelTarget::Draft(_)) && self.document_for_target(target).is_none() {
            return false;
        }
        if !self.model_tabs.contains(target) {
            // Replace a library tab only; a user document, including a draft, owns its tab.
            match self
                .active
                .as_ref()
                .and_then(|a| self.model_tabs.iter().position(|t| t == a))
            {
                Some(i) if self.document_for_target(&self.model_tabs[i]).is_none() => {
                    self.model_tabs[i] = target.clone()
                }
                _ => self.model_tabs.push(target.clone()),
            }
        }
        let changed = self.active.as_ref() != Some(target);
        self.active = Some(target.clone());
        if changed {
            self.reset_diagram_view();
            self.clear_diagram_interaction();
            self.pending_editor_event = None;
        }
        let Some(class) = target.class() else {
            self.tab = RibbonTab::Text;
            return true;
        };
        if let Some(Loadable::Ready(page)) = self.docs.get(class) {
            let restriction = page.doc.restriction.clone();
            let experiment = page.doc.experiment;
            self.apply_experiment(class, &restriction, experiment);
        }
        let mut prefix = String::new();
        for part in class.split('.') {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(part);
            self.expanded.insert(prefix.clone());
        }
        self.request_doc(class);
        self.request_components(class);
        if self.tab == RibbonTab::Text {
            self.request_text(class);
        }
        true
    }

    pub fn open_in_new_tab(&mut self, class: &str) {
        self.open_target_in_new_tab(self.edit_target_for_class(class));
    }

    pub(super) fn open_target_in_new_tab(&mut self, target: ModelTarget) {
        if !self.model_tabs.contains(&target) {
            self.model_tabs.push(target.clone());
        }
        self.open_target(target);
    }

    #[cfg(test)]
    pub fn close_tab(&mut self, class: &str) {
        self.close_target(&ModelTarget::Class(class.to_owned()));
    }

    pub fn close_target(&mut self, target: &ModelTarget) {
        if matches!(target, ModelTarget::Draft(_)) {
            if let Some(doc) = self.document_for_target(target) {
                self.request_close_document(doc);
                return;
            }
        }
        self.model_tabs.retain(|t| t != target);
        if self.active.as_ref() == Some(target) {
            if let Some(next) = self.model_tabs.last().cloned() {
                self.navigate(&next);
            } else {
                self.active = None;
                self.clear_diagram_interaction();
            }
        }
    }

    // These names and indices belong to the previous model, not the next tab.
    pub(super) fn clear_diagram_interaction(&mut self) {
        self.selected_component = None;
        self.selected_connection = None;
        self.diagram_drag = None;
        self.connection_drag = None;
        self.pending_placement = None;
    }

    /// A source edit can merge several class history targets into a single
    /// draft; keep one entry per adjacent run, with its current cursor.
    pub(super) fn compact_history(&mut self) {
        let mut compact = Vec::with_capacity(self.history.len());
        let mut position = 0;
        for (i, target) in std::mem::take(&mut self.history).into_iter().enumerate() {
            if compact.last() != Some(&target) {
                compact.push(target);
            }
            if i < self.history_pos {
                position = compact.len();
            }
        }
        self.history = compact;
        self.history_pos = position;
    }

    pub fn can_go_back(&self) -> bool {
        self.history_pos > 1
    }

    pub fn can_go_forward(&self) -> bool {
        self.history_pos < self.history.len()
    }

    pub fn go_back(&mut self) {
        if self.can_go_back() {
            self.history_pos -= 1;
            let class = self.history[self.history_pos - 1].clone();
            self.navigate(&class);
        }
    }

    pub fn go_forward(&mut self) {
        if self.can_go_forward() {
            self.history_pos += 1;
            let class = self.history[self.history_pos - 1].clone();
            self.navigate(&class);
        }
    }

    pub fn request_doc(&mut self, class: &str) {
        let stale = matches!(self.docs.get(class), Some(Loadable::Failed(_)))
            || self.doc_of(class).is_some_and(|i| self.documents[i].dirty);
        if self.docs.contains_key(class) && !stale {
            return;
        }
        if self
            .libraries
            .iter()
            .any(|l| matches!(l, LibraryState::Loading(_)))
            && !self.is_user_class(class)
            && self.restriction_of(class).is_none()
        {
            // Wait for the library index; re-requested when it arrives.
            return;
        }
        self.docs.insert(class.to_owned(), Loadable::Loading);
        self.worker.submit(Job::LoadClassDoc {
            class: class.to_owned(),
            context: self.context_for(class),
        });
    }

    /// Ask the worker for the component tree of `class` (once per class).
    ///
    /// This starts an OMC process, so it is only sent when the active class changes or
    /// after a successful Check - never per keystroke. The Diagram layer is built from the
    /// same answer, which is why [`Self::request_diagram`] only asks for this.
    pub fn request_components(&mut self, class: &str) {
        let cached = self.instances.contains_key(class) && !self.stale_instances.contains(class);
        if cached || self.components_pending.as_deref() == Some(class) {
            return;
        }
        // The request is built from the current text, so the class is no longer stale.
        self.stale_instances.remove(class);
        self.components_pending = Some(class.to_owned());
        self.worker.submit(Job::LoadInstance {
            class: class.to_owned(),
            context: self.context_for(class),
            generation: self.instance_generation_of(class),
        });
    }

    /// Current request generation of `class` (see [`Self::instance_generation`]).
    pub fn instance_generation_of(&self, class: &str) -> u64 {
        self.instance_generation.get(class).copied().unwrap_or(0)
    }

    /// Drop the cached instance of `class` and make answers to earlier requests stale.
    pub fn forget_instance(&mut self, class: &str) {
        self.instances.remove(class);
        self.stale_instances.remove(class);
        *self
            .instance_generation
            .entry(class.to_owned())
            .or_default() += 1;
        if self.components_pending.as_deref() == Some(class) {
            self.components_pending = None;
        }
    }

    fn parameter_owner(&self, class: &str) -> Option<ParameterOwner> {
        self.doc_of(class).map(|doc| ParameterOwner {
            document_id: self.documents[doc].id,
            revision: self.documents[doc].revision,
        })
    }

    pub fn open_parameter_dialog(&mut self, class: &str, component: &str, component_type: &str) {
        let request_id = self.allocate_request_id();
        let owner = self.parameter_owner(class);
        let mut dialog = ParameterDialog {
            request_id,
            owner,
            class: class.to_owned(),
            component: component.to_owned(),
            component_type: component_type.to_owned(),
            rows: None,
            values: Vec::new(),
            readonly: owner.is_none(),
            error: None,
        };
        if !self.worker.try_submit(Job::LoadParameters {
            request_id,
            component_type: component_type.to_owned(),
            class: class.to_owned(),
            component: component.to_owned(),
            context: self.context_for(class),
        }) {
            dialog.error = Some("Could not queue parameter request: worker stopped.".into());
        }
        self.parameter_dialog = Some(dialog);
    }

    pub(super) fn accept_parameter_response(
        &mut self,
        request_id: RequestId,
        class: &str,
        component: &str,
        result: Result<Vec<crate::instance::ParamRow>, String>,
    ) {
        let owner = self.parameter_owner(class);
        let Some(dialog) = self.parameter_dialog.as_mut().filter(|d| {
            d.request_id == request_id
                && d.class == class
                && d.component == component
                && d.owner == owner
                && d.rows.is_none()
                && d.error.is_none()
        }) else {
            return;
        };
        match result {
            Ok(rows) => {
                dialog.values = rows
                    .iter()
                    .map(|r| r.current_value.clone().unwrap_or_default())
                    .collect();
                dialog.rows = Some(rows);
            }
            Err(message) => dialog.error = Some(message),
        }
    }

    /// Parameter values are valid only for the still-live dialog and its original source.
    pub fn submit_parameter_dialog(&mut self, dialog: ParameterDialog) {
        let Some(current) = self.parameter_dialog.as_ref() else {
            return;
        };
        if current.request_id != dialog.request_id
            || current.class != dialog.class
            || current.component != dialog.component
            || current.owner != dialog.owner
            || current.rows != dialog.rows
            || current.readonly
            || current.error.is_some()
            || current.owner.is_none()
            || self.parameter_owner(&dialog.class) != current.owner
        {
            return;
        }
        let Some(rows) = current.rows.as_ref() else {
            return;
        };
        let ops = crate::instance::parameter_edits(&current.component, rows, &dialog.values);
        if ops.is_empty() || self.apply_edit(&dialog.class, ops) {
            self.parameter_dialog = None;
        } else {
            // Keep the editable values when the worker is busy or the queue rejected the edit.
            self.parameter_dialog = Some(dialog);
        }
    }

    /// Ask the worker for the Icon graphics of `class` (once per class).
    ///
    /// The Icon layer calls this on every frame it is visible, so an entry is added to
    /// [`Self::icons`] before the job is sent; a failed load is remembered as well and is
    /// only retried after the next Check.
    pub fn request_icon(&mut self, class: &str) {
        if self.icons.contains_key(class) {
            return;
        }
        self.icons.insert(class.to_owned(), Loadable::Loading);
        self.worker.submit(Job::LoadIcon {
            class: class.to_owned(),
            context: self.context_for(class),
        });
    }

    /// Make the Diagram graphics of `class` available (once per class).
    ///
    /// The Diagram layer calls this on every frame it is visible. Placements, connections
    /// and component icons all come from the same `getModelInstance` answer the Component
    /// Browser uses, so this only requests that answer: a second OMC query would pay the
    /// several seconds `loadModel(Modelica)` costs all over again. The diagram is filled in
    /// by [`Self::instance_loaded`] when the answer arrives.
    pub fn request_diagram(&mut self, class: &str) {
        if self.model_diagrams.contains_key(class) {
            return;
        }
        self.model_diagrams
            .insert(class.to_owned(), Loadable::Loading);
        if let Some(data) = self
            .instances
            .get(class)
            .filter(|_| !self.stale_instances.contains(class))
        {
            let data = data.clone();
            self.instance_loaded(class.to_owned(), data);
            return;
        }
        self.request_components(class);
    }

    /// Handle a `getModelInstance` answer from the worker.
    ///
    /// An answer whose `generation` is older than the class's current one was requested
    /// before the cache was cleared (close, edit or Check) and is dropped without touching
    /// the cache, the pending marker or the Diagram layer.
    pub fn accept_instance(
        &mut self,
        class: String,
        generation: u64,
        result: Result<crate::instance::InstanceData, String>,
    ) {
        if generation != self.instance_generation_of(&class) {
            return;
        }
        if self.components_pending.as_deref() == Some(class.as_str()) {
            self.components_pending = None;
        }
        match result {
            Ok(data) => self.instance_loaded(class, data),
            Err(message) => {
                // The Diagram layer waits for this answer too; do not leave it spinning
                // forever when the query failed.
                if matches!(self.model_diagrams.get(&class), Some(Loadable::Loading)) {
                    self.model_diagrams
                        .insert(class.clone(), Loadable::Failed(message.clone()));
                }
                self.info(
                    LogTab::Translation,
                    format!("Component tree of {class} is not available: {message}"),
                )
            }
        }
    }

    /// Store the `getModelInstance` answer of `class` for the browser and the Diagram layer.
    pub fn instance_loaded(&mut self, class: String, data: crate::instance::InstanceData) {
        let diagram = data.diagram.clone();
        for component in &diagram.components {
            if let Some(icon) = &component.icon {
                self.icons
                    .insert(component.type_name.clone(), Loadable::Ready(icon.clone()));
            }
            for pin in &component.connectors {
                if let Some(icon) = &pin.icon {
                    self.icons
                        .insert(pin.type_name.clone(), Loadable::Ready(icon.clone()));
                }
            }
        }
        self.model_diagrams
            .insert(class.clone(), Loadable::Ready(diagram));
        self.instances.insert(class, data);
    }

    pub fn request_text(&mut self, class: &str) {
        if self.is_user_class(class) || self.texts.contains_key(class) {
            return;
        }
        if self.restriction_of(class).as_deref() == Some("package") {
            self.texts.insert(
                class.to_owned(),
                Loadable::Failed(
                    "The Modelica text of a whole package is not shown; open one of its classes."
                        .into(),
                ),
            );
            return;
        }
        self.texts.insert(class.to_owned(), Loadable::Loading);
        self.worker.submit(Job::LoadClassText {
            class: class.to_owned(),
            context: self.context_for(class),
        });
    }

    /// The edit-window layer for the current ribbon tab.
    pub fn layer(&self) -> Layer {
        match self.tab {
            RibbonTab::Graphics | RibbonTab::Tools | RibbonTab::Simulation => self.graphics_layer,
            RibbonTab::Documentation => Layer::Documentation,
            RibbonTab::Text => Layer::Text,
        }
    }

    pub fn set_layer(&mut self, layer: Layer) {
        match layer {
            Layer::Icon | Layer::Diagram => {
                self.graphics_layer = layer;
                self.tab = RibbonTab::Graphics;
            }
            Layer::Documentation => self.tab = RibbonTab::Documentation,
            Layer::Text => {
                self.tab = RibbonTab::Text;
                if let Some(active) = self.active_class().map(str::to_owned) {
                    self.request_text(&active);
                }
            }
        }
    }

    /// Window title, e.g. `Modelica - Modelica (Read-Only) - [Documentation]`.
    pub fn window_title(&self) -> String {
        let layer = if self.tab == RibbonTab::Simulation {
            "Plot [1*]".to_owned()
        } else {
            self.layer().label().to_owned()
        };
        match &self.active {
            None => format!("Omola - Modelica Workbench - [{layer}]"),
            Some(ModelTarget::Draft(owner)) => {
                let label = self.target_label(&ModelTarget::Draft(*owner));
                format!("{label} - Draft - [{layer}]")
            }
            Some(ModelTarget::Class(class)) => {
                let read_only = if self.is_user_class(class) {
                    ""
                } else {
                    " (Read-Only)"
                };
                format!(
                    "{} - {class}{read_only} - [{layer}]",
                    library::short_name(class)
                )
            }
        }
    }
}
