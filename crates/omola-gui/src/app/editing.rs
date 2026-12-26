//! Graphical edits through the OMC API and their undo/redo history.

use super::*;

impl OmolaApp {
    /// Apply graphical edits to a user-owned class through OMC.
    pub fn apply_edit(&mut self, class: &str, ops: Vec<EditOp>) -> bool {
        if !self.is_user_class(class) {
            self.error(LogTab::Syntax, "Library classes are read-only".into());
            return false;
        }
        if self.pending_edit.is_some() {
            self.error(LogTab::Syntax, "A model edit is already running".into());
            return false;
        }
        let Some(doc) = self.doc_of(class) else {
            return false;
        };
        let rename = match ops.as_slice() {
            [EditOp::RenameComponent { old, new }] => Some((old.clone(), new.clone())),
            _ => None,
        };
        let request_id = self.allocate_request_id();
        let pending = PendingModelEdit {
            request_id,
            document_id: self.documents[doc].id,
            revision: self.documents[doc].revision,
            class: class.to_owned(),
            source: self.documents[doc].text.clone(),
            rename_selection: rename,
        };
        let libs = self.loaded_specs();
        if !self.worker.try_submit(Job::EditModel {
            request_id,
            doc_text: pending.source.clone(),
            file_name: self.documents[doc]
                .path
                .as_ref()
                .map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
            class: class.to_owned(),
            ops,
            libraries: libs,
        }) {
            self.error(
                LogTab::Syntax,
                "Could not queue the model edit: worker stopped.".into(),
            );
            return false;
        }
        self.pending_edit = Some(pending);
        true
    }

    /// Submit the rename against the class captured by the dialog, not the current tab.
    pub fn submit_component_rename(&mut self, dialog: RenameDialog) {
        self.apply_edit(
            &dialog.class,
            vec![EditOp::RenameComponent {
                old: dialog.old,
                new: dialog.new_text,
            }],
        );
    }

    pub fn delete_selected_component(&mut self) {
        let Some(class) = self.active_class().map(str::to_owned) else {
            return;
        };
        if !self.is_user_class(&class) {
            return self.error(LogTab::Syntax, "Library classes are read-only".into());
        }
        let Some(name) = self.selected_component.clone() else {
            return;
        };
        let Some(Loadable::Ready(diagram)) = self.model_diagrams.get(&class) else {
            return;
        };
        if !diagram
            .components
            .iter()
            .any(|component| component.name == name)
        {
            return;
        }
        let ops = crate::diagram::delete_component_ops(diagram, &name);
        if self.apply_edit(&class, ops) {
            self.selected_component = None;
        }
    }

    /// A modeless dialog must not survive the end of its owner's source lifetime.
    pub(super) fn invalidate_model_dialogs(&mut self, classes: &[String]) {
        if self
            .rename_dialog
            .as_ref()
            .is_some_and(|dialog| classes.contains(&dialog.class))
        {
            self.rename_dialog = None;
        }
        if self
            .parameter_dialog
            .as_ref()
            .is_some_and(|dialog| classes.contains(&dialog.class))
        {
            self.parameter_dialog = None;
        }
    }

    pub(super) fn record_undo_snapshot(&mut self, doc: usize, text: String) {
        let Some(document) = self.documents.get_mut(doc) else {
            return;
        };
        if document.undo.last() != Some(&text) {
            document.undo.push(text);
            if document.undo.len() > 100 {
                document.undo.remove(0);
            }
        }
        document.redo.clear();
    }

    pub fn undo(&mut self) {
        self.restore_history(false);
    }

    pub fn redo(&mut self) {
        self.restore_history(true);
    }

    pub fn can_undo(&self) -> bool {
        self.active_doc()
            .is_some_and(|doc| !self.documents[doc].undo.is_empty())
    }

    pub fn can_redo(&self) -> bool {
        self.active_doc()
            .is_some_and(|doc| !self.documents[doc].redo.is_empty())
    }

    pub(super) fn restore_history(&mut self, redo: bool) {
        if self.pending_edit.is_some() {
            return;
        }
        let Some(doc) = self.active_doc() else {
            return;
        };
        let owner = self.documents[doc].id;
        let replacement = if redo {
            self.documents[doc].redo.last()
        } else {
            self.documents[doc].undo.last()
        };
        let Some(replacement) = replacement else {
            return;
        };
        let doc = match self.validate_source_transition(owner, replacement) {
            Ok(doc) => doc,
            Err(conflict) => {
                self.reject_source_transition(format!("History change rejected: {conflict}"));
                return;
            }
        };
        let current = self.documents[doc].text.clone();
        let document = &mut self.documents[doc];
        let replacement = if redo {
            let text = document.redo.pop().expect("validated redo snapshot");
            document.undo.push(current);
            text
        } else {
            let text = document.undo.pop().expect("validated undo snapshot");
            document.redo.push(current);
            text
        };
        // Replacing source can change component identities and connection ordering.
        self.clear_diagram_interaction();
        self.documents[doc].text = replacement;
        self.user_text_changed(doc);
        if let Some(class) = self.active_class().map(str::to_owned) {
            self.model_diagrams.remove(&class);
            self.icons.remove(&class);
            self.forget_instance(&class);
            self.request_diagram(&class);
            self.request_icon(&class);
            self.request_components(&class);
        }
    }

    pub(super) fn handle_model_edited_event(&mut self, event: Event) {
        let Event::ModelEdited {
            request_id,
            class,
            result,
        } = event
        else {
            return;
        };
        if !self
            .pending_edit
            .as_ref()
            .is_some_and(|pending| pending.request_id == request_id && pending.class == class)
        {
            return;
        }
        let pending = self.pending_edit.take().expect("matching pending edit");
        self.edit_close_warned = false;
        let owner = self
            .documents
            .iter()
            .position(|doc| doc.id == pending.document_id);
        if self.active_class() == Some(&class) && self.active_doc() == owner && owner.is_some() {
            self.pending_placement = None;
        }
        match result {
            Ok(source) => {
                if let Some(doc) = owner {
                    if pending.revision != self.documents[doc].revision
                        || pending.source != self.documents[doc].text
                    {
                        // The result was computed from an older text: applying it would
                        // drop what was typed (or undone) in the meantime.
                        self.warn(
                            LogTab::Syntax,
                            format!(
                                "The text of {class} changed while the edit was running; \
                                 the edit was not applied."
                            ),
                        );
                    } else if let Some(updated) =
                        crate::model::replace_class_text(&self.documents[doc].text, &class, &source)
                    {
                        let doc =
                            match self.validate_source_transition(pending.document_id, &updated) {
                                Ok(doc) => doc,
                                Err(conflict) => {
                                    self.reject_source_transition(format!(
                                        "Model edit rejected: {conflict}"
                                    ));
                                    return;
                                }
                            };
                        let old_text = self.documents[doc].text.clone();
                        self.record_undo_snapshot(doc, old_text);
                        self.documents[doc].text = updated;
                        self.user_text_changed(doc);
                        if self.active_class() == Some(&class) && self.active_doc() == Some(doc) {
                            self.selected_connection = None;
                            if let Some((old, new)) = pending.rename_selection {
                                if self.selected_component.as_deref() == Some(&old) {
                                    self.selected_component = Some(new);
                                }
                            }
                        }
                        self.model_diagrams.remove(&class);
                        self.icons.remove(&class);
                        self.forget_instance(&class);
                        self.request_diagram(&class);
                        self.request_icon(&class);
                        self.request_components(&class);
                    } else {
                        self.error(
                            LogTab::Syntax,
                            format!("Could not locate class {class} in the editor buffer"),
                        );
                    }
                }
            }
            Err(message) => self.error(LogTab::Syntax, message),
        }
    }
}
