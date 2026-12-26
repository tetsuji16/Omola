//! Central views: model tabs + edit window (per layer) and the plot window.

use super::widgets::{
    flat_tab, model_tab_close_rect, model_tab_label_rect, model_tab_width, paint_icon,
};
use crate::app::{Layer, Loadable, ModelTarget, OmolaApp, PlotSignal};
use crate::text_editor::{
    draw_owned_text_editor, draw_readonly_text_editor, lines_for_file, EditAdmission,
    NamespaceValidator,
};
use crate::theme;
use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Vec2};
use egui_material_icons::icons::*;
use omola_core::plot::{axis_fraction, axis_value, nondegenerate_range, range_step, visible_axis};
pub use omola_core::plot::{format_tick, minor_step, ticks};

/// Curve colours in plot order.
pub const CURVE_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x1F, 0x5F, 0xD6),
    Color32::from_rgb(0xE0, 0x1B, 0x1B),
    Color32::from_rgb(0x00, 0x8C, 0x00),
    Color32::from_rgb(0xC0, 0x00, 0xC0),
    Color32::from_rgb(0x00, 0x00, 0x00),
    Color32::from_rgb(0xD0, 0x7A, 0x00),
];

fn curve_pattern(index: usize) -> u8 {
    (index / CURVE_COLORS.len()).min(2) as u8
}

fn legend_rows(widths: &[f32], available: f32) -> Vec<std::ops::Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut used = 0.0;
    for (index, width) in widths.iter().enumerate() {
        let item = 31.0 + width + 18.0;
        if index > start && used + item > available {
            rows.push(start..index);
            start = index;
            used = 0.0;
        }
        used += item;
    }
    if start < widths.len() {
        rows.push(start..widths.len());
    }
    rows
}

fn collect_component_names(nodes: &[crate::instance::ComponentNode], out: &mut Vec<String>) {
    for node in nodes {
        out.push(node.name.clone());
        collect_component_names(&node.children, out);
    }
}

impl OmolaApp {
    /// Tabs of open models: `Name x` ... `+`.
    pub fn model_tabs_strip(&mut self, ui: &mut egui::Ui) {
        let mut activate = None;
        let mut close = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for target in self.model_tabs.clone() {
                let selected = self.active.as_ref() == Some(&target);
                let label = self.target_label(&target);
                let font = FontId::proportional(12.5);
                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(model_tab_width(ui, &label, font.clone()), 22.0),
                    Sense::click(),
                );
                let painter = ui.painter();
                painter.rect(
                    rect,
                    0.0,
                    if selected { Color32::WHITE } else { theme::BG },
                    Stroke::new(
                        1.0,
                        if selected {
                            theme::BORDER
                        } else {
                            Color32::TRANSPARENT
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                let label_rect = model_tab_label_rect(rect);
                ui.painter_at(label_rect).text(
                    egui::pos2(label_rect.left(), rect.center().y),
                    Align2::LEFT_CENTER,
                    &label,
                    font,
                    theme::TEXT,
                );
                let x_rect = model_tab_close_rect(rect);
                paint_icon(
                    ui,
                    x_rect.center(),
                    ICON_CLOSE,
                    13.0,
                    if selected {
                        theme::TEXT
                    } else {
                        theme::TEXT_WEAK
                    },
                );
                if resp.clicked() {
                    if resp
                        .interact_pointer_pos()
                        .is_some_and(|p| x_rect.expand(2.0).contains(p))
                    {
                        close = Some(target.clone());
                    } else {
                        activate = Some(target.clone());
                    }
                }
                resp.on_hover_text(format!(
                    "{}\n{}",
                    target.class().unwrap_or(&label),
                    if matches!(target, ModelTarget::Draft(_)) {
                        "The x closes the draft document."
                    } else {
                        "The x closes the tab; File > Close closes the document."
                    }
                ));
            }
            if flat_tab(ui, "+", false)
                .on_hover_text("New model")
                .clicked()
            {
                self.new_model();
            }
        });
        if let Some(c) = close {
            self.close_target(&c);
        }
        if let Some(c) = activate {
            self.open_target(c);
        }
    }

    pub fn edit_window(&mut self, ui: &mut egui::Ui) {
        self.model_tabs_strip(ui);
        let Some(target) = self.active.clone() else {
            empty_canvas(ui, "No model open. Select a class in the Package Browser.");
            return;
        };
        egui::Frame::new()
            .fill(Color32::WHITE)
            .stroke(Stroke::new(1.0, theme::BORDER))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                match target {
                    ModelTarget::Class(ref class) => match self.layer() {
                        Layer::Icon => self.icon_layer(ui, class),
                        Layer::Diagram => self.diagram_layer(ui, class),
                        Layer::Documentation => self.documentation_layer(ui, class),
                        Layer::Text => self.text_layer(ui, class),
                    },
                    ModelTarget::Draft(_) => {
                        if self.layer() == Layer::Text {
                            if let Some(doc) = self.document_for_target(&target) {
                                self.document_text_layer(ui, doc, None);
                            }
                        } else {
                            empty_canvas(ui, "No class is declared in this draft. Edit the source on the Text tab.");
                        }
                    }
                }

            });
    }

    fn document_text_layer(&mut self, ui: &mut egui::Ui, i: usize, class: Option<&str>) {
        // Check reports to Syntax, translation errors to Translation and simulation
        // errors to Simulation; `error_locations` already covers all three (G25).
        let error_lines = lines_for_file(
            &self.error_locations,
            self.documents[i].path.as_deref(),
            class,
        );
        let owner = self.documents[i].id;
        let pending = self.pending_editor_event.take();
        // Borrow the exact text owner separately from other documents.
        // Validation compares current author buffers without mutating them.
        let (before, tail) = self.documents.split_at_mut(i);
        let (doc, after) = tail.split_first_mut().expect("text owner exists");
        let validate = |source: &str| {
            crate::model::validate_user_namespace(source, before.iter().chain(after.iter()))
        };
        let validator: Option<&NamespaceValidator<'_>> = if before.is_empty() && after.is_empty() {
            None
        } else {
            Some(&validate)
        };
        let changed = draw_owned_text_editor(
            ui,
            &mut doc.editor,
            &mut doc.text,
            doc.path.as_ref(),
            &error_lines,
            pending,
            EditAdmission {
                owner,
                validate: validator,
            },
        );
        match changed {
            Ok(true) => {
                if let Some(doc) = self.documents.iter().position(|d| d.id == owner) {
                    self.user_text_changed(doc);
                }
            }
            Ok(false) => {}
            Err(conflict) => {
                self.reject_source_transition(format!("Text edit rejected: {conflict}"))
            }
        }
    }

    fn text_layer(&mut self, ui: &mut egui::Ui, class: &str) {
        if let Some(i) = self.doc_of(class) {
            self.document_text_layer(ui, i, Some(class));
            return;
        }
        match self.texts.get(class) {
            None | Some(Loadable::Loading) => {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading Modelica text from OMC...");
                });
                if !self.texts.contains_key(class) {
                    self.request_text(class);
                }
            }
            Some(Loadable::Failed(e)) => {
                ui.add_space(8.0);
                ui.label(RichText::new(e).color(theme::TEXT_WEAK));
            }
            Some(Loadable::Ready(text)) => {
                let editor = self
                    .library_text_layouts
                    .entry(class.to_owned())
                    .or_default();
                editor.show_line_numbers = true;
                draw_readonly_text_editor(
                    ui,
                    editor,
                    text,
                    None,
                    &[],
                    self.pending_editor_event.take(),
                );
            }
        }
    }

    /// Graphics tab > Icon: the read-only `annotation(Icon(graphics={...}))` of `class`.
    fn icon_layer(&mut self, ui: &mut egui::Ui, class: &str) {
        self.request_icon(class);
        let (rect, sheet) = canvas_sheet(ui);
        let painter = ui.painter_at(rect);
        let note = |text: &str| {
            painter.text(
                egui::pos2(sheet.center().x, sheet.bottom() + 12.0),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(11.0),
                theme::TEXT_WEAK,
            );
        };
        match self.icons.get(class) {
            Some(Loadable::Ready(icon)) if !icon.is_empty() => crate::graphics::paint_icon(
                &painter,
                sheet,
                icon,
                crate::library::short_name(class),
            ),
            Some(Loadable::Ready(_)) => note("This class has no Icon graphics."),
            Some(Loadable::Loading) => note("Loading the Icon annotation ..."),
            Some(Loadable::Failed(message)) => note(message),
            None => note("Loading the Icon annotation ..."),
        }
    }

    /// Graphics tab > Diagram: selectable and movable model components (G29).
    fn diagram_layer(&mut self, ui: &mut egui::Ui, class: &str) {
        self.request_diagram(class);
        // Toolbar
        ui.horizontal(|ui| {
            if ui.button("Fit").clicked() {
                self.diagram_zoom = 1.0;
                self.diagram_pan = egui::Vec2::ZERO;
            }
            if ui.button("+").clicked() {
                self.zoom_diagram(1.2);
            }
            if ui.button("−").clicked() {
                self.zoom_diagram(1.0 / 1.2);
            }
            ui.label(format!("Zoom: {:.0}%", self.diagram_zoom * 100.0));
        });
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::WHITE);
        if let Some(payload) = response.dnd_release_payload::<super::browsers::ClassPayload>() {
            if !self.is_user_class(class) {
                self.error(
                    crate::backend::LogTab::Syntax,
                    "Library classes are read-only".into(),
                );
            } else if let (Some(pos), Some(Loadable::Ready(diagram))) = (
                response
                    .hover_pos()
                    .or_else(|| ui.ctx().pointer_interact_pos())
                    .filter(|pos| rect.contains(*pos)),
                self.model_diagrams.get(class),
            ) {
                let point = crate::diagram_view::to_diagram(
                    pos,
                    &diagram.coordinate_extent,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                );
                let origin = [
                    crate::diagram_view::snap(point[0], 2.0),
                    crate::diagram_view::snap(point[1], 2.0),
                ];
                let mut existing = Vec::new();
                if let Some(Loadable::Ready(d)) = self.model_diagrams.get(class) {
                    existing.extend(d.components.iter().map(|c| c.name.clone()));
                }
                if let Some(data) = self.instances.get(class) {
                    collect_component_names(&data.components, &mut existing);
                }
                let short = payload
                    .qualified
                    .rsplit('.')
                    .next()
                    .unwrap_or(&payload.qualified);
                let name = super::browsers::unique_component_name(short, &existing);
                if !name.is_empty() {
                    self.selected_component = Some(name.clone());
                    self.apply_edit(
                        class,
                        vec![crate::edit::EditOp::AddComponent {
                            name,
                            type_name: payload.qualified.clone(),
                            extent: [[-10.0, -10.0], [10.0, 10.0]],
                            origin,
                        }],
                    );
                }
            }
        }
        // wheel zoom around cursor
        let scroll = ui.input(|i| i.zoom_delta());
        if scroll != 1.0 && scroll > 0.0 {
            self.zoom_diagram(scroll);
        }
        // Pan with middle/right drag. Primary drag is reserved for component movement.
        if response.dragged() {
            let secondary = ui.input(|i| i.pointer.secondary_down() || i.pointer.middle_down());
            if secondary {
                self.diagram_pan += response.drag_delta();
            }
        }
        let diagram = match self.model_diagrams.get(class) {
            Some(Loadable::Ready(d)) => d.clone(),
            Some(Loadable::Loading) => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    // OpenModelica reloads the Modelica library for every query, and that
                    // takes several seconds; say so instead of looking hung.
                    "Loading Diagram ...\nOpenModelica loads the Modelica library first, this can take a few seconds.",
                    FontId::proportional(13.0),
                    theme::TEXT_WEAK,
                );
                return;
            }
            Some(Loadable::Failed(e)) => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    e.clone(),
                    FontId::proportional(13.0),
                    theme::TEXT_WEAK,
                );
                return;
            }
            None => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Loading Diagram ...\nOpenModelica loads the Modelica library first, this can take a few seconds.",
                    FontId::proportional(13.0),
                    theme::TEXT_WEAK,
                );
                return;
            }
        };
        let user_class = self.is_user_class(class);
        let mut draw_diagram = diagram.clone();
        if let Some((component, placement)) = &self.pending_placement {
            if let Some(comp) = draw_diagram
                .components
                .iter_mut()
                .find(|c| &c.name == component)
            {
                comp.placement = placement.clone();
            }
        }
        if let Some(drag) = &self.diagram_drag {
            if let Some(comp) = draw_diagram
                .components
                .iter_mut()
                .find(|c| c.name == drag.component)
            {
                comp.placement.origin[0] += drag.offset[0];
                comp.placement.origin[1] += drag.offset[1];
            }
        }
        let primary_drag_started =
            response.contains_pointer() && ui.input(|i| i.pointer.primary_pressed());
        if primary_drag_started {
            let press_origin = ui.input(|i| i.pointer.press_origin());
            if let Some(pos) = press_origin.or_else(|| ui.ctx().pointer_interact_pos()) {
                let point = crate::diagram_view::to_diagram(
                    pos,
                    &diagram.coordinate_extent,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                );
                let pin_hit = crate::diagram_view::hit_pin(
                    &diagram,
                    point,
                    6.0 / diagram_scale(&diagram, rect, self.diagram_zoom),
                );
                if let Some((ci, pi)) = pin_hit.filter(|_| user_class) {
                    let comp = &diagram.components[ci];
                    let pin = &comp.connectors[pi];
                    let at = crate::diagram_view::pin_position(comp, pin);
                    self.connection_drag = Some(crate::app::ConnectionDrag {
                        from: format!("{}.{}", comp.name, pin.name),
                        start: at,
                        current: point,
                    });
                } else if let Some(i) = crate::diagram_view::hit_component(&diagram, point) {
                    let name = diagram.components[i].name.clone();
                    self.selected_component = Some(name.clone());
                    self.component_expanded.insert(name.clone());
                    if user_class {
                        self.diagram_drag = Some(crate::app::DiagramDrag {
                            component: name,
                            start: point,
                            offset: [0.0, 0.0],
                        });
                    }
                } else {
                    self.selected_component = None;
                }
            }
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            if let (Some(drag), Some(pos)) =
                (&mut self.connection_drag, response.interact_pointer_pos())
            {
                drag.current = crate::diagram_view::to_diagram(
                    pos,
                    &diagram.coordinate_extent,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                );
            }
            if let (Some(drag), Some(pos)) =
                (&mut self.diagram_drag, response.interact_pointer_pos())
            {
                let current = crate::diagram_view::to_diagram(
                    pos,
                    &diagram.coordinate_extent,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                );
                drag.offset = [current[0] - drag.start[0], current[1] - drag.start[1]];
            }
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            || (ui.input(|i| i.pointer.primary_released())
                && (self.connection_drag.is_some() || self.diagram_drag.is_some()))
        {
            if let Some(drag) = self.connection_drag.take() {
                if user_class && self.pending_edit.is_none() {
                    if let Some(pos) = response
                        .hover_pos()
                        .or_else(|| ui.ctx().pointer_interact_pos())
                    {
                        let p = crate::diagram_view::to_diagram(
                            pos,
                            &diagram.coordinate_extent,
                            rect,
                            self.diagram_zoom,
                            self.diagram_pan,
                        );
                        if let Some((ci, pi)) = crate::diagram_view::hit_pin(
                            &diagram,
                            p,
                            6.0 / diagram_scale(&diagram, rect, self.diagram_zoom),
                        ) {
                            let comp = &diagram.components[ci];
                            let pin = &comp.connectors[pi];
                            let to = format!("{}.{}", comp.name, pin.name);
                            let end = crate::diagram_view::pin_position(comp, pin);
                            let route = crate::diagram_view::orthogonal_route(drag.start, end);
                            if let Some(op) =
                                crate::diagram::new_connection_op(&diagram, drag.from, to, route)
                            {
                                self.selected_connection = None;
                                self.apply_edit(class, vec![op]);
                            }
                        }
                    }
                }
            }
            if let Some(drag) = self.diagram_drag.take() {
                let final_offset = response
                    .hover_pos()
                    .or_else(|| ui.ctx().pointer_interact_pos())
                    .map(|pos| {
                        let current = crate::diagram_view::to_diagram(
                            pos,
                            &diagram.coordinate_extent,
                            rect,
                            self.diagram_zoom,
                            self.diagram_pan,
                        );
                        [current[0] - drag.start[0], current[1] - drag.start[1]]
                    })
                    .unwrap_or(drag.offset);
                if final_offset != [0.0, 0.0] {
                    if let Some(comp) = diagram.components.iter().find(|c| c.name == drag.component)
                    {
                        let shift = ui.input(|i| i.modifiers.shift);
                        let delta = if shift {
                            final_offset
                        } else {
                            [
                                crate::diagram_view::snap(final_offset[0], 2.0),
                                crate::diagram_view::snap(final_offset[1], 2.0),
                            ]
                        };
                        if delta != [0.0, 0.0] && self.pending_edit.is_none() {
                            let (placement, _) =
                                crate::diagram_view::placement_edit(comp, delta, 0.0);
                            self.pending_placement = Some((comp.name.clone(), placement.clone()));
                            self.apply_edit(
                                class,
                                crate::diagram::move_component_ops(
                                    &diagram, &comp.name, &placement,
                                ),
                            );
                        }
                    }
                }
            }
        }
        // Single-step keyboard transforms on a hovered canvas.
        if response.hovered() {
            let selected = self.selected_component.clone();
            let movement = ui.input(|i| {
                if i.key_pressed(egui::Key::ArrowUp) {
                    Some([0.0, 2.0])
                } else if i.key_pressed(egui::Key::ArrowDown) {
                    Some([0.0, -2.0])
                } else if i.key_pressed(egui::Key::ArrowLeft) {
                    Some([-2.0, 0.0])
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    Some([2.0, 0.0])
                } else {
                    None
                }
            });
            let rotate = ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::R));
            let delete = ui.input(|i| i.key_pressed(egui::Key::Delete));
            if delete
                && user_class
                && self.pending_edit.is_none()
                && self.selected_connection.is_some()
            {
                if let Some(index) = self.selected_connection.take() {
                    if let Some(c) = diagram.connections.get(index) {
                        self.apply_edit(
                            class,
                            vec![crate::edit::EditOp::DeleteConnection {
                                from: c.from.clone(),
                                to: c.to.clone(),
                            }],
                        );
                    }
                }
            } else if delete && user_class && self.selected_component.is_some() {
                self.delete_selected_component();
            }
            if let Some(name) = selected {
                if user_class && self.pending_edit.is_none() {
                    if let Some(comp) = diagram.components.iter().find(|c| c.name == name) {
                        if movement.is_some() || rotate {
                            let (p, _) = crate::diagram_view::placement_edit(
                                comp,
                                movement.unwrap_or([0.0, 0.0]),
                                if rotate { 90.0 } else { 0.0 },
                            );
                            let ops = crate::diagram::move_component_ops(&diagram, &name, &p);
                            self.pending_placement = Some((name, p));
                            self.apply_edit(class, ops);
                        }
                    }
                }
            }
        }
        crate::diagram_view::paint_diagram(
            &painter,
            rect,
            &draw_diagram,
            self.diagram_zoom,
            self.diagram_pan,
        );
        // A class whose parts carry no Placement annotation (or that declares none at all,
        // like `examples/BouncingBall.mo`) has nothing to draw. Say so instead of leaving a
        // blank white canvas that looks like a rendering bug.
        if diagram.components.is_empty() && diagram.own_graphics.is_empty() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Nothing to draw in the Diagram layer.\nNo component of this class has a Placement annotation, and the class has no Diagram graphics.",
                FontId::proportional(13.0),
                theme::TEXT_WEAK,
            );
        }
        let scale = diagram_scale(&diagram, rect, self.diagram_zoom);
        let hovered_diagram = response.hover_pos().map(|pos| {
            crate::diagram_view::to_diagram(
                pos,
                &diagram.coordinate_extent,
                rect,
                self.diagram_zoom,
                self.diagram_pan,
            )
        });
        if let Some(p) = hovered_diagram {
            if let Some((ci, pi)) = crate::diagram_view::hit_pin(&diagram, p, 6.0 / scale) {
                let c = &diagram.components[ci];
                let at = crate::diagram_view::pin_position(c, &c.connectors[pi]);
                painter.circle_filled(
                    crate::diagram_view::to_screen(
                        at,
                        &diagram.coordinate_extent,
                        rect,
                        self.diagram_zoom,
                        self.diagram_pan,
                    ),
                    5.0,
                    theme::ACCENT,
                );
            }
        }
        for comp in &diagram.components {
            for pin in &comp.connectors {
                let at = crate::diagram_view::pin_position(comp, pin);
                let screen = crate::diagram_view::to_screen(
                    at,
                    &diagram.coordinate_extent,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                );
                painter.circle_filled(screen, 2.5, Color32::from_rgb(40, 90, 150));
            }
        }
        if let Some(index) = self
            .selected_connection
            .filter(|i| *i < diagram.connections.len())
        {
            let conn = &diagram.connections[index];
            let pts: Vec<_> = conn
                .points
                .iter()
                .map(|p| {
                    crate::diagram_view::to_screen(
                        *p,
                        &diagram.coordinate_extent,
                        rect,
                        self.diagram_zoom,
                        self.diagram_pan,
                    )
                })
                .collect();
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(pts, Stroke::new(3.0, theme::ACCENT)));
            }
        }
        if let Some(drag) = &self.connection_drag {
            let route = crate::diagram_view::orthogonal_route(drag.start, drag.current);
            let pts: Vec<_> = route
                .iter()
                .map(|p| {
                    crate::diagram_view::to_screen(
                        *p,
                        &diagram.coordinate_extent,
                        rect,
                        self.diagram_zoom,
                        self.diagram_pan,
                    )
                })
                .collect();
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(pts, Stroke::new(2.0, theme::ACCENT)));
            }
        }
        // Selection outline and four grab handles.
        if let Some(name) = self.selected_component.as_deref() {
            if let Some(comp) = draw_diagram.components.iter().find(|c| c.name == name) {
                let r = crate::diagram_view::component_screen_rect(
                    &draw_diagram,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                    comp,
                );
                let color = theme::ACCENT;
                let points = [
                    r.left_top(),
                    r.right_top(),
                    r.right_bottom(),
                    r.left_bottom(),
                ];
                for i in 0..4 {
                    painter.add(egui::Shape::Vec(egui::Shape::dashed_line(
                        &[points[i], points[(i + 1) % 4]],
                        Stroke::new(1.0, color),
                        4.0,
                        3.0,
                    )));
                }
                for p in points {
                    painter.rect_filled(Rect::from_center_size(p, Vec2::splat(6.0)), 0.0, color);
                }
            }
        }
        // Hover / click on components. Component Browser selection stays synchronized.
        if let Some(pos) = response.hover_pos() {
            let point = crate::diagram_view::to_diagram(
                pos,
                &diagram.coordinate_extent,
                rect,
                self.diagram_zoom,
                self.diagram_pan,
            );
            if let Some(i) = crate::diagram_view::hit_component(&diagram, point) {
                let comp = &diagram.components[i];
                response.clone().on_hover_text(if user_class {
                    format!("{} : {}", comp.name, comp.type_name)
                } else {
                    format!("{} : {} (read-only)", comp.name, comp.type_name)
                });
                if response.clicked_by(egui::PointerButton::Primary) {
                    if let Some(ci) =
                        crate::diagram_view::hit_connection(&diagram, point, 4.0 / scale)
                    {
                        self.selected_connection = Some(ci);
                        self.selected_component = None;
                    } else {
                        self.selected_connection = None;
                        self.selected_component = Some(comp.name.clone());
                        self.component_expanded.insert(comp.name.clone());
                    }
                    if response.double_clicked() {
                        self.open_parameter_dialog(class, &comp.name, &comp.type_name);
                    }
                }
            } else if response.clicked_by(egui::PointerButton::Primary) {
                self.selected_connection =
                    crate::diagram_view::hit_connection(&diagram, point, 4.0 / scale);
                self.selected_component = None;
            }
            if !user_class
                && response.drag_started_by(egui::PointerButton::Primary)
                && crate::diagram_view::hit_component(&diagram, point).is_some()
            {
                self.info(crate::backend::LogTab::Syntax, "read-only".into());
            }
        }
        if response.secondary_clicked() {
            // Context commands belong to the clicked target, never a previous selection.
            self.selected_component = None;
            self.selected_connection = None;
            if let Some(pos) = response.interact_pointer_pos() {
                let p = crate::diagram_view::to_diagram(
                    pos,
                    &diagram.coordinate_extent,
                    rect,
                    self.diagram_zoom,
                    self.diagram_pan,
                );
                // Match primary click precedence for overlapping wires and components.
                if let Some(i) = crate::diagram_view::hit_connection(&diagram, p, 4.0 / scale) {
                    self.selected_connection = Some(i);
                } else if let Some(i) = crate::diagram_view::hit_component(&diagram, p) {
                    let name = diagram.components[i].name.clone();
                    self.component_expanded.insert(name.clone());
                    self.selected_component = Some(name);
                }
            }
        }
        let mut action = None;
        response.context_menu(|ui| {
            let selected = self.selected_component.clone();
            let enabled = user_class
                && selected
                    .as_ref()
                    .is_some_and(|n| diagram.components.iter().any(|c| &c.name == n));
            if ui
                .add_enabled(enabled, egui::Button::new("Rename..."))
                .clicked()
            {
                action = Some("rename");
                ui.close();
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Delete"))
                .clicked()
            {
                action = Some("delete");
                ui.close();
            }
            ui.separator();
            if ui
                .add_enabled(enabled, egui::Button::new("Rotate 90"))
                .clicked()
            {
                action = Some("rotate");
                ui.close();
            }
        });
        if let Some(name) = self.selected_component.clone() {
            match action {
                Some("rename") => {
                    self.rename_dialog = Some(crate::app::RenameDialog {
                        class: class.to_owned(),
                        old: name.clone(),
                        new_text: name,
                    })
                }
                Some("delete") => self.delete_selected_component(),
                Some("rotate") => {
                    if let Some(comp) = diagram.components.iter().find(|c| c.name == name) {
                        let (p, op) = crate::diagram_view::placement_edit(comp, [0.0, 0.0], 90.0);
                        self.pending_placement = Some((name, p));
                        self.apply_edit(class, vec![op]);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn plot_window(&mut self, ui: &mut egui::Ui) {
        let (panel, _) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(panel);
        painter.rect_filled(panel, 0.0, Color32::WHITE);
        // Collect the curves first so the borrow of `runs` ends before drawing.
        let diagrams: Vec<Vec<Curve<'_>>> = self
            .diagrams
            .iter()
            .map(|diagram| Self::curves(&self.runs, &diagram.signals))
            .collect();
        if diagrams.is_empty() {
            return;
        }
        if diagrams.iter().all(Vec::is_empty) {
            painter.text(
                panel.center(),
                Align2::CENTER_CENTER,
                "No curves. Tick a variable in the Variable Browser.",
                FontId::proportional(12.5),
                theme::TEXT_WEAK,
            );
        }
        // Every diagram shares one time axis.
        let count = diagrams.len();
        let slot_height = panel.height() / count as f32;
        let cursor_enabled = self.cursor_enabled;
        for (index, curves) in diagrams.iter().enumerate() {
            let slot = egui::Rect::from_min_size(
                egui::pos2(panel.left(), panel.top() + index as f32 * slot_height),
                egui::vec2(panel.width(), slot_height),
            );
            let style = self.diagrams[index].style.clone();
            let bounds = data_bounds(curves.iter());
            let x_range = style
                .x_view
                .or_else(|| bounds.map(|(x0, x1, _, _)| (x0, x1)));
            let widths: Vec<f32> = curves
                .iter()
                .map(|curve| {
                    painter
                        .layout_no_wrap(curve.name.clone(), FontId::proportional(12.0), theme::TEXT)
                        .size()
                        .x
                })
                .collect();
            let mut left_margin = 53.0_f32;
            let (rows, frame, y_axis, fit) = loop {
                let rows = if style.legend == crate::plot::LegendPos::Hidden {
                    Vec::new()
                } else {
                    legend_rows(&widths, (slot.width() - left_margin - 27.0).max(1.0))
                };
                let legend_extra = rows.len().saturating_sub(1) as f32 * 16.0;
                let bottom_legend =
                    style.legend == crate::plot::LegendPos::Bottom && !rows.is_empty();
                let frame = egui::Rect::from_min_max(
                    egui::pos2(
                        slot.left() + left_margin,
                        slot.top() + 31.0 + if bottom_legend { 0.0 } else { legend_extra },
                    ),
                    egui::pos2(
                        slot.right() - 24.0,
                        slot.bottom()
                            - 29.0
                            - if bottom_legend {
                                16.0 + legend_extra
                            } else {
                                0.0
                            },
                    ),
                );
                if frame.width() < 40.0 || frame.height() < 40.0 {
                    break (rows, frame, None, false);
                }
                let y_axis = visible_axis(
                    self.diagrams[index].y_view,
                    bounds.map(|(_, _, y0, y1)| (y0, y1)),
                    frame.height() / 50.0,
                );
                let required = y_axis.map_or(53.0, |(y0, y1, step)| {
                    let label_width = ticks(y0, y1, step)
                        .iter()
                        .map(|v| {
                            painter
                                .layout_no_wrap(
                                    format_tick(*v, step),
                                    FontId::proportional(11.5),
                                    theme::TEXT,
                                )
                                .size()
                                .x
                        })
                        .fold(0.0_f32, f32::max);
                    required_y_margin(label_width)
                });
                if required <= left_margin {
                    break (rows, frame, y_axis, true);
                }
                left_margin = required;
            };
            if !fit {
                painter.text(
                    slot.center(),
                    Align2::CENTER_CENTER,
                    "Plot too small for axis labels",
                    FontId::proportional(12.0),
                    theme::TEXT,
                );
                continue;
            }
            // Legend above the frame.
            for (row_index, row) in rows.iter().enumerate() {
                let mut lx = frame.left() - 2.0;
                let y = if style.legend == crate::plot::LegendPos::Bottom {
                    frame.bottom() + 32.0 + row_index as f32 * 16.0
                } else {
                    slot.top() + 16.5 + row_index as f32 * 16.0
                };
                for curve_index in row.clone() {
                    let curve = &curves[curve_index];
                    let line = vec![egui::pos2(lx, y), egui::pos2(lx + 26.0, y)];
                    painter.add(curve_shape(
                        line,
                        curve.pattern,
                        Stroke::new(2.0, curve.color),
                    ));
                    let galley = painter.layout_no_wrap(
                        curve.name.clone(),
                        FontId::proportional(12.0),
                        theme::TEXT,
                    );
                    let width = galley.size().x;
                    painter.galley(
                        egui::pos2(lx + 31.0, y - galley.size().y / 2.0),
                        galley,
                        theme::TEXT,
                    );
                    lx += 31.0 + width + 18.0;
                }
            }
            let active = index == self.active_diagram;
            let border = if active {
                theme::ACCENT
            } else {
                Color32::from_rgb(0x3A, 0x3A, 0x3A)
            };
            let Some((x0, x1)) = x_range else {
                painter.rect_stroke(
                    frame,
                    0.0,
                    Stroke::new(1.0, border),
                    egui::StrokeKind::Inside,
                );
                continue;
            };
            let Some((y0, y1, y_step)) = y_axis else {
                painter.rect_stroke(
                    frame,
                    0.0,
                    Stroke::new(1.0, border),
                    egui::StrokeKind::Inside,
                );
                continue;
            };
            let map = Mapping {
                frame,
                x: sane(x0, x1),
                y: (y0, y1),
            };
            draw_diagram(
                &painter,
                slot,
                &map,
                curves,
                y_step,
                style.grid,
                style.line_width,
            );

            // Interaction: click selects, drag a rectangle zooms, double-click resets.
            let response = ui.interact(
                frame,
                ui.scope_id().with(("plot_diagram", index)),
                Sense::click_and_drag(),
            );
            if response.clicked() {
                self.active_diagram = index;
            }
            if response.double_clicked() {
                self.diagrams[index].y_view = None;
                self.diagrams[index].style.x_view = None;
            }
            let drag_id = ui.scope_id().with(("plot_drag", index));
            if response.drag_started() {
                if let Some(p) = response.interact_pointer_pos() {
                    ui.ctx().data_mut(|d| d.insert_temp(drag_id, p));
                }
            }
            if let (Some(start), Some(now)) = (
                ui.ctx().data(|d| d.get_temp::<egui::Pos2>(drag_id)),
                response.interact_pointer_pos(),
            ) {
                let r = egui::Rect::from_two_pos(start, now).intersect(frame);
                if response.dragged() {
                    painter.rect(
                        r,
                        0.0,
                        Color32::from_rgba_unmultiplied(0x1F, 0x6F, 0xC8, 30),
                        Stroke::new(1.0, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                if response.drag_stopped() {
                    ui.ctx().data_mut(|d| d.remove::<egui::Pos2>(drag_id));
                    if r.width() > 4.0 && r.height() > 4.0 {
                        let (ax, ay) = map.to_data(r.left_bottom());
                        let (bx, by) = map.to_data(r.right_top());
                        // x is shared by every diagram; y belongs to this one.
                        self.diagrams[index].style.x_view = Some((ax, bx));
                        self.diagrams[index].y_view = Some((ay, by));
                        self.active_diagram = index;
                    }
                }
            }
            if let Some(p) = response.hover_pos().filter(|p| frame.contains(*p)) {
                let (t, v) = map.to_data(p);
                if cursor_enabled {
                    draw_cursor(&painter, &map, curves, t);
                }
                response.on_hover_text_at_pointer(format!(
                    "t = {}\ny = {}",
                    crate::ui::browsers_format(t),
                    crate::ui::browsers_format(v)
                ));
            }
        }
    }

    /// Curves of `signals`; the name carries the run label when several results exist.
    fn curves<'a>(runs: &'a [crate::app::ResultRun], signals: &[PlotSignal]) -> Vec<Curve<'a>> {
        signals
            .iter()
            .enumerate()
            .filter_map(|(index, signal)| {
                let run = runs.iter().find(|run| run.id == signal.run_id)?;
                let values = run.outcome.result.series(&signal.variable)?;
                let name = if runs.len() > 1 {
                    format!("{}.{}", run.label, signal.variable)
                } else {
                    signal.variable.clone()
                };
                Some(Curve {
                    name,
                    color: CURVE_COLORS[index % CURVE_COLORS.len()],
                    pattern: curve_pattern(index),
                    time: &run.outcome.result.time,
                    values,
                })
            })
            .collect()
    }
}

/// Where a diagram puts its data: the frame on screen and the ranges inside it.
struct Mapping {
    frame: egui::Rect,
    x: (f64, f64),
    y: (f64, f64),
}

impl Mapping {
    fn to_screen(&self, x: f64, y: f64) -> egui::Pos2 {
        egui::pos2(
            self.frame.left() + axis_fraction(x, self.x.0, self.x.1) as f32 * self.frame.width(),
            self.frame.bottom() - axis_fraction(y, self.y.0, self.y.1) as f32 * self.frame.height(),
        )
    }

    fn to_data(&self, p: egui::Pos2) -> (f64, f64) {
        (
            axis_value(
                ((p.x - self.frame.left()) / self.frame.width()) as f64,
                self.x.0,
                self.x.1,
            ),
            axis_value(
                ((self.frame.bottom() - p.y) / self.frame.height()) as f64,
                self.y.0,
                self.y.1,
            ),
        )
    }
}

/// Guard against a zero-width range so the mapping never divides by zero.
fn diagram_scale(diagram: &crate::diagram::Diagram, rect: egui::Rect, zoom: f32) -> f64 {
    let e = diagram.coordinate_extent;
    let width = (e.x2 - e.x1).abs().max(1e-9);
    let height = (e.y2 - e.y1).abs().max(1e-9);
    ((rect.width() / width as f32).min(rect.height() / height as f32) * zoom).max(1e-6) as f64
}

fn sane(a: f64, b: f64) -> (f64, f64) {
    nondegenerate_range(a, b)
}

fn required_y_margin(label_width: f32) -> f32 {
    (label_width + 12.0).max(53.0)
}

/// Centre an axis label within its actual slot and reject overlap with the
/// previously drawn label. A label wider than the slot cannot be shown faithfully.
fn horizontal_label_center(
    position: f32,
    width: f32,
    left: f32,
    right: f32,
    previous_right: f32,
) -> Option<(f32, f32)> {
    if width > right - left {
        return None;
    }
    let half = width / 2.0;
    let center = position.clamp(left + half, right - half);
    (center - half >= previous_right + 2.0).then_some((center, center + half))
}

type UnitPoint = (f64, f64);

/// Clip a segment to the unit viewport in f64 before creating screen-space
/// strokes. The caller bounds normalized input magnitude to avoid losing the
/// viewport intersection to floating-point cancellation in extreme zoom.
fn clip_unit_segment(a: UnitPoint, b: UnitPoint) -> Option<(UnitPoint, UnitPoint)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    for (p, q) in [(-dx, a.0), (dx, 1.0 - a.0), (-dy, a.1), (dy, 1.0 - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            enter = enter.max(q / p);
        } else {
            leave = leave.min(q / p);
        }
        if enter > leave {
            return None;
        }
    }
    let point = |t: f64| {
        let (x, y) = if t == 0.0 {
            a
        } else if t == 1.0 {
            b
        } else {
            (a.0 + t * dx, a.1 + t * dy)
        };
        (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
    };
    Some((point(enter), point(leave)))
}

/// Convert only visible segments to bounded screen coordinates. A vastly
/// off-axis normalized point can lose the actual intersection to rounding;
/// refuse that curve explicitly instead of approximating it by clamping the
/// original data or passing huge segments to dash generation.
fn visible_curve_runs(
    map: &Mapping,
    points: impl IntoIterator<Item = (f64, f64)>,
) -> Option<Vec<Vec<egui::Pos2>>> {
    const MAX_NORMALIZED_MAGNITUDE: f64 = 1e6;
    let unit: Vec<_> = points
        .into_iter()
        .map(|(x, y)| {
            (
                axis_fraction(x, map.x.0, map.x.1),
                axis_fraction(y, map.y.0, map.y.1),
            )
        })
        .collect();
    if unit.iter().any(|(x, y)| {
        !x.is_finite()
            || !y.is_finite()
            || x.abs() > MAX_NORMALIZED_MAGNITUDE
            || y.abs() > MAX_NORMALIZED_MAGNITUDE
    }) {
        return None;
    }
    let screen = |(x, y): UnitPoint| {
        egui::pos2(
            map.frame.left() + x as f32 * map.frame.width(),
            map.frame.bottom() - y as f32 * map.frame.height(),
        )
    };
    if unit.len() == 1 {
        let p = unit[0];
        return Some(
            if (0.0..=1.0).contains(&p.0) && (0.0..=1.0).contains(&p.1) {
                vec![vec![screen(p)]]
            } else {
                Vec::new()
            },
        );
    }
    let mut runs = Vec::new();
    let mut current = Vec::new();
    for pair in unit.windows(2) {
        if let Some((a, b)) = clip_unit_segment(pair[0], pair[1]) {
            let (a, b) = (screen(a), screen(b));
            if current.last() != Some(&a) {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
                current.push(a);
            }
            current.push(b);
        } else if !current.is_empty() {
            runs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    Some(runs)
}

/// Grid, tick labels and curves of one diagram.
fn draw_diagram(
    painter: &egui::Painter,
    slot: egui::Rect,
    map: &Mapping,
    curves: &[Curve<'_>],
    y_major: f64,
    grid_visible: bool,
    line_width: f32,
) {
    let frame = map.frame;
    let (x0, x1) = map.x;
    let (y0, y1) = map.y;
    let x_major = range_step(x0, x1, (frame.width() / 130.0).max(1.0) as f64);
    let grid = Stroke::new(1.0, Color32::from_rgb(0xEA, 0xEA, 0xEA));
    let axis = Color32::from_rgb(0x3A, 0x3A, 0x3A);
    if grid_visible {
        for x in ticks(x0, x1, minor_step(x_major)) {
            let p = map.to_screen(x, y0);
            painter.vline(p.x.round() + 0.5, frame.y_range(), grid);
        }
    }
    if grid_visible {
        for y in ticks(y0, y1, minor_step(y_major)) {
            let p = map.to_screen(x0, y);
            let stroke = if y.abs() < y_major * 1e-6 {
                Stroke::new(1.0, Color32::from_rgb(0xCA, 0xCA, 0xCA))
            } else {
                grid
            };
            painter.hline(frame.x_range(), p.y.round() + 0.5, stroke);
            painter.hline(
                (frame.left() - 4.0)..=frame.left(),
                p.y.round() + 0.5,
                Stroke::new(1.0, axis),
            );
        }
    }
    let label_font = FontId::proportional(11.5);
    let x_labels: Vec<_> = ticks(x0, x1, x_major)
        .iter()
        .map(|x| {
            (
                *x,
                painter.layout_no_wrap(format_tick(*x, x_major), label_font.clone(), theme::TEXT),
            )
        })
        .collect();
    if x_labels
        .iter()
        .any(|(_, label)| label.size().x > slot.width() - 4.0)
    {
        painter.text(
            frame.center(),
            Align2::CENTER_CENTER,
            "Plot too small for axis labels",
            FontId::proportional(12.0),
            theme::TEXT,
        );
        return;
    }
    let mut previous_right = f32::NEG_INFINITY;
    let mut drawn_x_labels = 0;
    let x_count = x_labels.len();
    for (x, label) in x_labels {
        let p = map.to_screen(x, y0);
        painter.vline(
            p.x.round() + 0.5,
            frame.bottom()..=(frame.bottom() + 4.0),
            Stroke::new(1.0, axis),
        );
        if let Some((center, right)) = horizontal_label_center(
            p.x,
            label.size().x,
            slot.left() + 2.0,
            slot.right() - 2.0,
            previous_right,
        ) {
            let pos = egui::pos2(
                center - label.size().x / 2.0,
                frame.bottom() + 12.0 - label.size().y / 2.0,
            );
            painter.galley(pos, label, theme::TEXT);
            previous_right = right;
            drawn_x_labels += 1;
        }
    }
    let mut previous_top = f32::INFINITY;
    let y_ticks = ticks(y0, y1, y_major);
    let mut drawn_y_labels = 0;
    for y in &y_ticks {
        let p = map.to_screen(x0, *y);
        painter.hline(
            (frame.left() - 6.0)..=frame.left(),
            p.y.round() + 0.5,
            Stroke::new(1.0, axis),
        );
        let label =
            painter.layout_no_wrap(format_tick(*y, y_major), label_font.clone(), theme::TEXT);
        let half = label.size().y / 2.0;
        if p.y + half <= previous_top - 2.0 {
            let pos = egui::pos2(frame.left() - 8.0 - label.size().x, p.y - half);
            painter.galley(pos, label, theme::TEXT);
            previous_top = p.y - half;
            drawn_y_labels += 1;
        }
    }
    if (x_count >= 2 && drawn_x_labels < 2) || (y_ticks.len() >= 2 && drawn_y_labels < 2) {
        painter.text(
            frame.center(),
            Align2::CENTER_CENTER,
            "Plot too small for axis labels",
            FontId::proportional(12.0),
            theme::TEXT,
        );
        return;
    }
    let clip = painter.with_clip_rect(frame);
    let mut undrawable = false;
    for curve in curves {
        let indices = crate::decimate::min_max_indices(
            curve.time,
            curve.values,
            map.x.0,
            map.x.1,
            frame.width().ceil() as usize,
        );
        let Some(runs) = visible_curve_runs(
            map,
            indices
                .into_iter()
                .map(|i| (curve.time[i], curve.values[i])),
        ) else {
            undrawable = true;
            continue;
        };
        for points in runs {
            clip.add(curve_shape(
                points,
                curve.pattern,
                Stroke::new(line_width, curve.color),
            ));
        }
    }
    if undrawable {
        painter.text(
            frame.center(),
            Align2::CENTER_CENTER,
            "Curve outside representable zoom; reset zoom",
            FontId::proportional(12.0),
            theme::TEXT,
        );
    }
    painter.rect_stroke(frame, 0.0, Stroke::new(1.0, axis), egui::StrokeKind::Inside);
}

/// Measurement cursor: a vertical line at `t` and `name = value` for every curve.
fn draw_cursor(painter: &egui::Painter, map: &Mapping, curves: &[Curve<'_>], t: f64) {
    let x = map.to_screen(t, map.y.0).x.round() + 0.5;
    painter.vline(
        x,
        map.frame.y_range(),
        Stroke::new(1.0, Color32::from_rgb(0x80, 0x80, 0x80)),
    );
    let font = FontId::proportional(11.5);
    let mut y = map.frame.top() + 4.0;
    for curve in curves {
        let Some(value) = crate::series::value_at(curve.time, curve.values, t) else {
            continue;
        };
        painter.text(
            egui::pos2(map.frame.right() - 4.0, y),
            Align2::RIGHT_TOP,
            format!("{} = {}", curve.name, crate::ui::browsers_format(value)),
            font.clone(),
            curve.color,
        );
        y += 14.0;
    }
}

struct Curve<'a> {
    name: String,
    color: Color32,
    pattern: u8,
    time: &'a [f64],
    values: &'a [f64],
}

fn curve_shape(points: Vec<egui::Pos2>, pattern: u8, stroke: Stroke) -> egui::Shape {
    match pattern {
        1 => egui::Shape::Vec(egui::Shape::dashed_line(&points, stroke, 5.0, 3.0)),
        2 => egui::Shape::Vec(egui::Shape::dotted_line(
            &points,
            stroke.color,
            7.0,
            stroke.width / 2.0,
        )),
        _ => egui::Shape::line(points, stroke),
    }
}

fn data_bounds<'a>(curves: impl Iterator<Item = &'a Curve<'a>>) -> Option<(f64, f64, f64, f64)> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for curve in curves {
        for (x, y) in curve.time.iter().zip(curve.values.iter()) {
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            bounds = Some(match bounds {
                None => (*x, *x, *y, *y),
                Some((a, b, c, d)) => (a.min(*x), b.max(*x), c.min(*y), d.max(*y)),
            });
        }
    }
    bounds
}

fn empty_canvas(ui: &mut egui::Ui, message: &str) {
    let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        message,
        FontId::proportional(13.0),
        theme::TEXT_WEAK,
    );
}

/// Paint the white canvas and its grid, and return the full area plus the square sheet
/// the Modelica coordinates map onto.
fn canvas_sheet(ui: &mut egui::Ui) -> (egui::Rect, egui::Rect) {
    let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::WHITE);
    let sheet = crate::graphics::sheet(rect);
    let grid = Stroke::new(1.0, Color32::from_rgb(0xEA, 0xEA, 0xEA));
    let steps = 20;
    for i in 1..steps {
        let t = i as f32 / steps as f32;
        let x = sheet.left() + t * sheet.width();
        let y = sheet.top() + t * sheet.height();
        let s = if i == steps / 2 {
            Stroke::new(1.0, Color32::from_rgb(0xD8, 0xD8, 0xD8))
        } else {
            grid
        };
        painter.vline(x, sheet.y_range(), s);
        painter.hline(sheet.x_range(), y, s);
    }
    painter.rect_stroke(
        sheet,
        0.0,
        Stroke::new(1.0, Color32::from_rgb(0xC8, 0xC8, 0xC8)),
        egui::StrokeKind::Inside,
    );
    (rect, sheet)
}

#[cfg(test)]
mod tests {
    use super::{
        curve_pattern, format_tick, horizontal_label_center, legend_rows, required_y_margin,
        visible_curve_runs, Mapping,
    };

    #[test]
    fn secondary_click_selects_only_the_clicked_diagram_target() {
        use crate::app::{Loadable, OmolaApp};
        use crate::backend::Worker;
        use crate::diagram::{Connection, Diagram, PlacedComponent, Placement};
        use crate::model::Document;
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

        // Every case starts with independent context/menu state and a stale selection.
        for (
            target,
            initial_component,
            initial_connection,
            expected_component,
            expected_connection,
        ) in [
            ([85.0, -65.0], Some("x"), None, None, None),
            ([0.0, 0.0], None, Some(0), Some("x"), None),
            ([55.0, 0.0], Some("x"), None, None, Some(0)),
        ] {
            let mut app = OmolaApp::with_worker(Worker::spawn(
                std::env::temp_dir().join("omola-context-selection-unused"),
                || {},
            ));
            app.documents
                .push(Document::new_untitled("model A\n Real x;\nend A;"));
            app.refresh_outline();
            app.active = Some("A".into());
            app.model_diagrams.insert(
                "A".into(),
                Loadable::Ready(Diagram {
                    components: vec![PlacedComponent {
                        name: "x".into(),
                        type_name: "Real".into(),
                        placement: Placement {
                            extent: crate::graphics::Extent {
                                x1: -20.0,
                                y1: -20.0,
                                x2: 20.0,
                                y2: 20.0,
                            },
                            ..Placement::default()
                        },
                        icon: None,
                        connectors: vec![],
                        parameters: Default::default(),
                    }],
                    connections: vec![Connection {
                        from: "x.y".into(),
                        to: "z.u".into(),
                        points: vec![[40.0, 0.0], [80.0, 0.0]],
                        color: [0, 0, 0],
                    }],
                    ..Diagram::default()
                }),
            );
            app.selected_component = initial_component.map(str::to_owned);
            app.selected_connection = initial_connection;
            let ctx = egui::Context::default();
            let frame = |app: &mut OmolaApp, events| {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_max(Pos2::ZERO, Pos2::new(500.0, 400.0))),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| app.diagram_layer(ui, "A"));
                output.textures_delta.clear();
                output.shapes
            };
            let shapes = frame(&mut app, vec![]);
            let canvas = shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::epaint::Shape::Rect(rect) = &shape.shape {
                        (rect.fill == egui::Color32::WHITE).then_some(rect.rect)
                    } else {
                        None
                    }
                })
                .max_by(|a, b| a.area().total_cmp(&b.area()))
                .expect("diagram canvas");
            let point = crate::diagram_view::to_screen(
                target,
                &Diagram::default().coordinate_extent,
                canvas,
                1.0,
                egui::Vec2::ZERO,
            );
            frame(&mut app, vec![Event::PointerMoved(point)]);
            frame(
                &mut app,
                vec![Event::PointerButton {
                    pos: point,
                    button: PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            );
            frame(
                &mut app,
                vec![Event::PointerButton {
                    pos: point,
                    button: PointerButton::Secondary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            let selection = (app.selected_component.clone(), app.selected_connection);
            let shapes = frame(&mut app, vec![]);
            let delete = shapes
                .iter()
                .find_map(|shape| {
                    if let egui::epaint::Shape::Text(text) = &shape.shape {
                        (text.galley.text() == "Delete")
                            .then_some(text.pos + text.galley.size() / 2.0)
                    } else {
                        None
                    }
                })
                .expect("context menu Delete command");
            frame(&mut app, vec![Event::PointerMoved(delete)]);
            frame(
                &mut app,
                vec![Event::PointerButton {
                    pos: delete,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            );
            frame(
                &mut app,
                vec![Event::PointerButton {
                    pos: delete,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            assert_eq!(
                app.pending_edit
                    .as_ref()
                    .map(|pending| pending.class.as_str()),
                expected_component.map(|_| "A"),
                "context-menu Delete must only edit the hit component at {point:?}"
            );
            assert_eq!(
                selection.0.as_deref(),
                expected_component,
                "component at {point:?}"
            );
            assert_eq!(selection.1, expected_connection, "connection at {point:?}");
        }
    }

    #[test]
    fn tab_label_marks_unsaved_documents() {
        assert_eq!(
            crate::model::tab_label("BouncingBall", false),
            "BouncingBall"
        );
        assert_eq!(
            crate::model::tab_label("BouncingBall", true),
            "BouncingBall*"
        );
        // Nested classes show the short name only.
        assert_eq!(
            crate::model::tab_label("Modelica.Blocks.Gain", true),
            "Gain*"
        );
    }

    #[test]
    fn plot_window_manual_y_bounds_paint_visible_major_labels_and_grid() {
        use crate::app::OmolaApp;
        use crate::backend::{SimulationOutcome, Worker};
        use omola_core::mat::{ResultVariable, TrajectoryResult};

        fn text_in_shape(shape: &egui::Shape, needle: &str, clip: egui::Rect) -> bool {
            match shape {
                egui::Shape::Text(t) => {
                    t.galley.text() == needle
                        && clip.contains_rect(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|s| text_in_shape(s, needle, clip)),
                _ => false,
            }
        }
        fn horizontal_grid(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::LineSegment { points, stroke } => {
                    points[0].y == points[1].y
                        && points[0].x != points[1].x
                        && stroke.color == egui::Color32::from_rgb(0xEA, 0xEA, 0xEA)
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(horizontal_grid),
                _ => false,
            }
        }

        let (worker, _events, _jobs) = Worker::replay_events();
        let mut app = OmolaApp::with_worker(worker);
        app.add_run(SimulationOutcome {
            class: "ZoomFixture".into(),
            result_file: "unused.mat".into(),
            result: TrajectoryResult {
                variables: vec![
                    ResultVariable {
                        name: "time".into(),
                        description: String::new(),
                        is_parameter: false,
                    },
                    ResultVariable {
                        name: "x".into(),
                        description: String::new(),
                        is_parameter: false,
                    },
                ],
                time: vec![0.0, 1.0, 2.0, 3.0],
                values: vec![vec![0.0, 1.0, 2.0, 3.0], vec![0.0, 41.01, 41.09, 100.0]],
            },
            elapsed_seconds: 0.0,
        });
        assert_eq!(app.diagrams[0].signals.len(), 1);
        app.diagrams[0].style.legend = crate::plot::LegendPos::Hidden;
        let ctx = egui::Context::default();
        let draw = |app: &mut OmolaApp| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 400.0),
                    )),
                    ..Default::default()
                },
                |ui| app.plot_window(ui),
            );
            output.textures_delta.clear();
            output.shapes
        };
        for (view, labels) in [
            ((41.01, 41.09), ["41.02", "41.08"]),
            ((-1_000_000.0, 1_000_000.0), ["-400000", "400000"]),
        ] {
            app.diagrams[0].y_view = Some(view);
            let shapes = draw(&mut app);
            for label in labels {
                assert!(
                    shapes
                        .iter()
                        .any(|s| text_in_shape(&s.shape, label, s.clip_rect)),
                    "missing Y label {label} for {view:?}"
                );
            }
            assert!(
                shapes.iter().any(|s| horizontal_grid(&s.shape)),
                "missing Y grid for {view:?}"
            );
        }
        app.diagrams[0].rescale();
        let shapes = draw(&mut app);
        assert!(app.diagrams[0].y_view.is_none());
        assert!(shapes
            .iter()
            .any(|s| text_in_shape(&s.shape, "20", s.clip_rect)));
        assert!(shapes
            .iter()
            .any(|s| text_in_shape(&s.shape, "100", s.clip_rect)));
    }

    #[test]
    fn mapping_round_trips_finite_extreme_axes() {
        let frame = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));
        let map = Mapping {
            frame,
            x: (-f64::MAX, f64::MAX),
            y: (-1e308, 1e308),
        };
        assert_eq!(map.to_screen(-f64::MAX, -1e308), frame.left_bottom());
        assert_eq!(map.to_screen(f64::MAX, 1e308), frame.right_top());
        assert_eq!(map.to_screen(0.0, 0.0), frame.center());
        assert_eq!(map.to_data(frame.center()), (0.0, 0.0));
        assert_eq!(map.to_data(frame.right_top()), (f64::MAX, 1e308));
    }

    #[test]
    fn viewport_clipping_bounds_dashed_geometry_and_refuses_unrepresentable_zoom() {
        let frame = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));
        let map = Mapping {
            frame,
            x: (0.0, 1.0),
            y: (0.0, 1.0),
        };
        let runs = visible_curve_runs(&map, [(-1.0, -1.0), (2.0, 2.0)]).unwrap();
        assert_eq!(runs, vec![vec![frame.left_bottom(), frame.right_top()]]);
        let runs = visible_curve_runs(&map, [(0.0, 0.5), (0.5, 2.0), (1.0, 0.5)]).unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().flatten().all(|p| frame.contains(*p)));
        assert!(visible_curve_runs(&map, [(0.0, 0.0), (1.0, 1e20)]).is_none());
        let huge = Mapping {
            frame,
            x: (-f64::MAX, f64::MAX),
            y: (-f64::MAX, f64::MAX),
        };
        let runs =
            visible_curve_runs(&huge, [(-f64::MAX, -f64::MAX), (f64::MAX, f64::MAX)]).unwrap();
        assert_eq!(runs, vec![vec![frame.left_bottom(), frame.right_top()]]);
    }

    #[test]
    fn measured_long_axis_labels_fit_or_are_refused_without_overlap() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::FontId::proportional(11.5);
            let label = format_tick(1.0000000000000002e20, 4096.0);
            let width = ui
                .painter()
                .layout_no_wrap(label, font, egui::Color32::BLACK)
                .size()
                .x;
            assert!(width > 45.0, "{width}");
            assert!(required_y_margin(width) >= width + 12.0);
            let (first, end) =
                horizontal_label_center(0.0, width, 0.0, 400.0, f32::NEG_INFINITY).unwrap();
            assert!(first - width / 2.0 >= 0.0);
            assert!(horizontal_label_center(first + 1.0, width, 0.0, 400.0, end).is_none());
            let (last, end2) = horizontal_label_center(400.0, width, 0.0, 400.0, end).unwrap();
            assert!(last + width / 2.0 <= 400.0 && end2 <= 400.0);
            assert!(
                horizontal_label_center(0.0, width, 0.0, width - 1.0, f32::NEG_INFINITY).is_none()
            );
        });
        output.textures_delta.clear();
    }

    #[test]
    fn tick_labels_follow_the_step() {
        assert_eq!(format_tick(0.12, 0.04), "0.12");
        assert_eq!(format_tick(-0.04, 0.04), "-0.04");
        assert_eq!(format_tick(0.0, 0.04), "0.00");
        assert_eq!(format_tick(2.5, 2.5), "2.5");
        assert_eq!(format_tick(5.0, 2.5), "5.0");
        assert_eq!(format_tick(0.0, 2.5), "0.0");
        assert_eq!(format_tick(1e-17, 0.4), "0.0");
        assert_eq!(format_tick(4.0, 2.0), "4.0");
    }

    #[test]
    fn nice_ranges_match_reference_axes() {
        use super::minor_step;
        use omola_core::plot::{nice_range, nice_step};
        // Pendulum: phi in [-0.1, 0.1] over 330 px -> [-0.12, 0.12] with 0.04 labels.
        let (a, b, step) = nice_range(-0.1, 0.1, 330.0 / 50.0);
        assert!(
            (a + 0.12).abs() < 1e-12 && (b - 0.12).abs() < 1e-12 && (step - 0.04).abs() < 1e-12
        );
        assert!((minor_step(0.04) - 0.02).abs() < 1e-12);
        // Time 0..10 over 556 px -> labels every 2.5, grid every 0.5.
        let x = nice_step(10.0 / (556.0f64 / 130.0).floor());
        assert!((x - 2.5).abs() < 1e-12, "{x}");
        assert!((minor_step(2.5) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn legend_wraps_when_it_exceeds_available_width() {
        assert_eq!(legend_rows(&[50.0, 50.0, 50.0], 200.0), vec![0..2, 2..3]);
        assert_eq!(
            legend_rows(&[], 200.0),
            Vec::<std::ops::Range<usize>>::new()
        );
    }

    #[test]
    fn curves_use_alternating_line_patterns_after_six_colors() {
        assert_eq!(curve_pattern(0), 0);
        assert_eq!(curve_pattern(5), 0);
        assert_eq!(curve_pattern(6), 1);
        assert_eq!(curve_pattern(11), 1);
        assert_eq!(curve_pattern(12), 2);
    }
}

#[cfg(test)]
mod incomplete_draft_route_tests {
    use crate::{
        app::{Layer, ModelTarget, OmolaApp},
        backend::Worker,
    };
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};

    #[test]
    fn actual_text_editor_empty_then_paste_save_stays_on_document() {
        let dir = std::env::temp_dir().join(format!("omola-draft-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mo");
        let original = "model A\nend A;";
        std::fs::write(&path, original).unwrap();
        let mut app = OmolaApp::with_worker(Worker::spawn(dir.join("unused"), || {}));
        app.open_file(path.clone());
        app.set_layer(Layer::Text);
        let owner = app.documents[0].id;
        let ctx = egui::Context::default();
        let frame = |app: &mut OmolaApp, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_max(Pos2::ZERO, Pos2::new(500., 400.))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.edit_window(ui))
                .textures_delta
                .clear();
        };
        frame(&mut app, vec![]);
        let pos = Pos2::new(120., 50.);
        frame(
            &mut app,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let editor = ctx.memory(|m| m.focused()).expect("text editor focus");
        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let key = |key, mods| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: mods,
        };
        // A partially erased declaration must not treat the reserved
        // next token "end" as a class. Retain the cursor and owner, then
        // recover a real header with a normal text input event.
        let mut state = egui::text_edit::TextEditState::load(&ctx, editor).unwrap();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(6),
                egui::text::CCursor::new(7),
            )));
        state.store(&ctx, editor);
        frame(&mut app, vec![key(Key::Delete, Modifiers::NONE)]);
        assert_eq!(app.documents[0].text, "model \nend A;");
        assert_eq!(app.active, Some(ModelTarget::Draft(owner)));
        assert!(!app
            .user_classes
            .iter()
            .any(|class| class.qualified_name == "end"));
        assert!(!app.docs.contains_key("end"));
        frame(&mut app, vec![Event::Text("A".into())]);
        assert_eq!(app.active_class(), Some("A"));
        assert_eq!(app.documents[0].text, original);
        frame(
            &mut app,
            vec![key(Key::A, ctrl), key(Key::Delete, Modifiers::NONE)],
        );
        assert_eq!(app.documents[0].text, "");
        assert!(app.documents[0].dirty);
        assert_eq!(app.active, Some(ModelTarget::Draft(owner)));
        assert_eq!(app.active_doc(), Some(0));
        frame(&mut app, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), Some(editor));
        frame(&mut app, vec![key(Key::Z, ctrl)]);
        assert_eq!(app.documents[0].text, original);
        assert_eq!(app.active_class(), Some("A"));
        frame(
            &mut app,
            vec![key(Key::A, ctrl), key(Key::Delete, Modifiers::NONE)],
        );
        assert_eq!(app.active, Some(ModelTarget::Draft(owner)));
        let replacement = "model B\nend B;";
        frame(&mut app, vec![Event::Paste(replacement.into())]);
        assert_eq!(app.active_class(), Some("B"));
        assert_eq!(app.documents[app.active_doc().unwrap()].id, owner);
        assert_eq!(app.documents[0].text, replacement);
        app.save();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
        assert!(!app.documents[0].dirty);
        let _ = std::fs::remove_dir_all(dir);
    }
}
