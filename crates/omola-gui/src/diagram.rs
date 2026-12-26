//! Read-only rendering of Modelica `annotation(Diagram(graphics={...}))` and component placement (G12).
//!
//! The diagram data comes from one `getModelInstance` (instance JSON) query. That JSON
//! already carries the `Icon` annotation of every component type (inherited ones
//! included), so the Diagram layer does not need the separate
//! `getModelInstanceAnnotation(..., {"Icon"})` query the Icon layer uses.
//!
//! Placement coordinate transform follows Modelica 3.6 section 18.6.1:
//! `p' = origin + center(placement.extent) + R(rotation) * scale *
//! (p - center(icon.extent))`, mapping the icon extent onto its diagram placement.

use crate::graphics::{Extent, Graphic, Icon, Shape, Style};
use serde_json::Value;

/// Parsed placement of a component in the diagram.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub extent: Extent,
    pub origin: [f64; 2],
    pub rotation_deg: f64,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            extent: Extent::DEFAULT,
            origin: [0.0, 0.0],
            rotation_deg: 0.0,
        }
    }
}

/// A component placed on the diagram with its icon.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedComponent {
    pub name: String,
    pub type_name: String,
    pub placement: Placement,
    pub icon: Option<Icon>,
    pub connectors: Vec<ConnectorPin>,
    /// Resolved parameter values for text macros in this particular instance.
    pub parameters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorPin {
    pub name: String,
    pub type_name: String,
    pub extent: Extent,
    pub placement: Placement,
    pub icon: Option<Icon>,
}

/// A connection between two components' connectors.
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    pub from: String,
    pub to: String,
    pub points: Vec<[f64; 2]>,
    pub color: [u8; 3],
}

/// The complete diagram data for one class.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    pub coordinate_extent: Extent,
    pub own_graphics: Vec<Graphic>,
    pub components: Vec<PlacedComponent>,
    pub connections: Vec<Connection>,
}

/// Connections whose endpoints belong to `component`, avoiding prefix collisions (c1 vs c10).
pub fn connections_of(diagram: &Diagram, component: &str) -> Vec<(String, String)> {
    let owns = |name: &str| name == component || name.starts_with(&format!("{component}."));
    diagram
        .connections
        .iter()
        .filter(|c| owns(&c.from) || owns(&c.to))
        .map(|c| (c.from.clone(), c.to.clone()))
        .collect()
}

pub fn delete_component_ops(diagram: &Diagram, component: &str) -> Vec<crate::edit::EditOp> {
    let mut ops = connections_of(diagram, component)
        .into_iter()
        .map(|(from, to)| crate::edit::EditOp::DeleteConnection { from, to })
        .collect::<Vec<_>>();
    ops.push(crate::edit::EditOp::DeleteComponent {
        name: component.into(),
    });
    ops
}

pub fn move_component_ops(
    diagram: &Diagram,
    component: &str,
    placement: &Placement,
) -> Vec<crate::edit::EditOp> {
    let mut ops = Vec::new();
    if let Some(c) = diagram.components.iter().find(|c| c.name == component) {
        ops.push(crate::edit::EditOp::SetPlacement {
            component: c.name.clone(),
            type_name: c.type_name.clone(),
            extent: [
                [placement.extent.x1, placement.extent.y1],
                [placement.extent.x2, placement.extent.y2],
            ],
            origin: placement.origin,
            rotation: placement.rotation_deg,
        });
        for connection in &diagram.connections {
            let from = connection.from == component
                || connection.from.starts_with(&format!("{component}."));
            let to =
                connection.to == component || connection.to.starts_with(&format!("{component}."));
            // A connection without visible authored geometry should remain
            // unannotated; do not invent a new Line while moving a component.
            if (!from && !to) || connection.points.len() < 2 {
                continue;
            }
            let mut moved = c.clone();
            moved.placement = placement.clone();
            let a = endpoint_position(diagram, &connection.from, Some((&moved, component)))
                .or_else(|| connection.points.first().copied());
            let b = endpoint_position(diagram, &connection.to, Some((&moved, component)))
                .or_else(|| connection.points.last().copied());
            let (Some(a), Some(b)) = (a, b) else {
                continue;
            };
            let points = crate::diagram_view::orthogonal_route(a, b);
            if points == connection.points {
                continue;
            }
            ops.push(crate::edit::EditOp::RerouteConnection {
                from: connection.from.clone(),
                to: connection.to.clone(),
                expected_points: connection.points.clone(),
                points,
            });
        }
    }
    ops
}

fn endpoint_position(
    diagram: &Diagram,
    endpoint: &str,
    moved: Option<(&PlacedComponent, &str)>,
) -> Option<[f64; 2]> {
    let (component_name, pin_name) = endpoint.split_once('.')?;
    let comp = if let Some((c, _name)) = moved.filter(|(_, name)| *name == component_name) {
        c
    } else {
        diagram
            .components
            .iter()
            .find(|c| c.name == component_name)?
    };
    let pin = comp.connectors.iter().find(|p| p.name == pin_name)?;
    Some(crate::diagram_view::pin_position(comp, pin))
}

pub fn new_connection_op(
    diagram: &Diagram,
    from: String,
    to: String,
    points: Vec<[f64; 2]>,
) -> Option<crate::edit::EditOp> {
    let (from_component, from_pin) = from.split_once('.')?;
    let (to_component, to_pin) = to.split_once('.')?;
    if from == to || from_component == to_component {
        return None;
    }
    if diagram
        .connections
        .iter()
        .any(|c| (c.from == from && c.to == to) || (c.from == to && c.to == from))
    {
        return None;
    }
    if endpoint_position(diagram, &from, None).is_none()
        || endpoint_position(diagram, &to, None).is_none()
        || from_pin.is_empty()
        || to_pin.is_empty()
    {
        return None;
    }
    Some(crate::edit::EditOp::AddConnection { from, to, points })
}

impl Default for Diagram {
    fn default() -> Self {
        Self {
            coordinate_extent: Extent::DEFAULT,
            own_graphics: Vec::new(),
            components: Vec::new(),
            connections: Vec::new(),
        }
    }
}

/// Parse the diagram from instance JSON + icon annotations.
pub fn parse_diagram(
    instance_json: &Value,
    icons: &BTreeMap<String, Icon>,
) -> Result<Diagram, String> {
    let mut diagram = Diagram::default();

    // Parse the class's own Diagram annotation graphics
    if let Some(annotation) = instance_json.get("annotation") {
        if let Some(diagram_ann) = annotation.get("Diagram") {
            if let Some(graphics) = diagram_ann.get("graphics").and_then(|g| g.as_array()) {
                for entry in graphics {
                    if let Ok(Some(graphic)) = parse_graphic(entry) {
                        diagram.own_graphics.push(graphic);
                    }
                }
            }
            if let Some(extent) = diagram_ann
                .get("coordinateSystem")
                .and_then(|c| c.get("extent"))
                .and_then(extent_from_value)
            {
                diagram.coordinate_extent = extent;
            }
        }
    }

    // Parse components and their placements, including the ones inherited through `extends`
    for element in placed_elements(instance_json) {
        let name = element
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_owned();
        let type_name = element
            .get("typeName")
            .and_then(|n| n.as_str())
            .or_else(|| {
                element
                    .get("type")
                    .and_then(|t| t.get("name"))
                    .and_then(|n| n.as_str())
            })
            .unwrap_or("")
            .to_owned();

        // Parse placement annotation
        let placement = if let Some(ann) = element.get("annotation") {
            parse_placement(ann)
        } else {
            Placement::default()
        };

        // The instance JSON already carries the Icon annotation of every component type
        // (inherited ones included), so no second OMC query is needed. `icons` holds the
        // icons the app has cached from earlier loads and wins over the parsed copy.
        let icon = icons.get(&type_name).cloned().or_else(|| {
            element
                .get("type")
                .and_then(|t| crate::graphics::parse_icon(t).ok())
        });
        let mut connectors = Vec::new();
        collect_connector_pins(element.get("type").unwrap_or(&Value::Null), &mut connectors);
        for pin in &mut connectors {
            if pin.icon.is_none() {
                pin.icon = icons.get(&pin.type_name).cloned();
            }
        }

        diagram.components.push(PlacedComponent {
            name,
            type_name,
            placement,
            icon,
            connectors,
            parameters: parameter_values(element.get("type").unwrap_or(&Value::Null)),
        });
    }

    // Parse connections, inherited ones included: OpenModelica keeps the `connect(...)`
    // statements of a base class in that class's node, so a model that only extends its
    // parent has no top-level `connections` array at all.
    for conn in connections_of_class(instance_json) {
        let (from_owned, to_owned) = connection_endpoints(conn);
        if let (Some(from), Some(to)) = (from_owned, to_owned) {
            {
                let line = conn.get("annotation").and_then(|a| a.get("Line"));
                let points = line
                    .and_then(|l| l.get("points"))
                    .or_else(|| conn.get("points"))
                    .and_then(|p| p.as_array())
                    .and_then(|arr| {
                        let pts: Vec<[f64; 2]> = arr.iter().filter_map(point_from_value).collect();
                        if pts.len() == arr.len() && !pts.is_empty() {
                            Some(pts)
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();

                let color = line
                    .and_then(|l| l.get("color"))
                    .or_else(|| conn.get("color"))
                    .and_then(|c| c.as_array())
                    .and_then(|arr| {
                        if arr.len() >= 3 {
                            Some([
                                arr[0].as_f64().unwrap_or(0.0) as u8,
                                arr[1].as_f64().unwrap_or(0.0) as u8,
                                arr[2].as_f64().unwrap_or(0.0) as u8,
                            ])
                        } else {
                            None
                        }
                    })
                    .unwrap_or([0, 0, 0]);

                diagram.connections.push(Connection {
                    from: from.to_owned(),
                    to: to.to_owned(),
                    points,
                    color,
                });
            }
        }
    }

    Ok(diagram)
}

/// Both endpoints of a connection as dotted names.
///
/// Real OMC format: `{lhs: {parts: [...]}, rhs: {...}, annotation: {Line: {points, color}}}`;
/// the simpler `{from: "a.p", to: "b.n"}` is accepted as well.
fn connection_endpoints(conn: &Value) -> (Option<String>, Option<String>) {
    let cref = |v: &Value| -> Option<String> {
        v.get("parts")?.as_array().map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("name").and_then(|n| n.as_str()))
                .collect::<Vec<_>>()
                .join(".")
        })
    };
    let endpoint = |plain: &str, omc: &str| {
        conn.get(plain)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| conn.get(omc).and_then(cref))
    };
    (endpoint("from", "lhs"), endpoint("to", "rhs"))
}

/// `connect(...)` statements of a class and of the base classes it extends.
///
/// A connection declared twice (derived and base) is returned once.
fn connections_of_class(instance: &Value) -> Vec<&Value> {
    fn collect<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
        if let Some(connections) = node.get("connections").and_then(Value::as_array) {
            out.extend(connections);
        }
        for element in node
            .get("elements")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|e| e.get("$kind").and_then(Value::as_str) == Some("extends"))
        {
            collect(element.get("baseClass").unwrap_or(&Value::Null), out);
        }
    }
    let mut all = Vec::new();
    collect(instance, &mut all);
    let mut seen = std::collections::BTreeSet::new();
    all.into_iter()
        // Key on the parsed endpoints, so `lhs`/`rhs` and `from`/`to` spellings of one
        // connection count as the same connection.
        .filter(|connection| seen.insert(connection_endpoints(connection)))
        .collect()
}

/// Use OMC's evaluated values when available; never mistake an expression for its value.
fn parameter_values(class: &Value) -> BTreeMap<String, String> {
    fn units(node: &Value, unit: &mut Option<String>, display: &mut Option<String>) {
        for base in node
            .get("elements")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|e| e.get("$kind").and_then(Value::as_str) == Some("extends"))
        {
            units(&base["baseClass"], unit, display);
            units(base, unit, display);
        }
        for (key, target) in [("unit", unit), ("displayUnit", display)] {
            let modifier = &node["modifiers"][key];
            let raw = modifier
                .as_str()
                .or_else(|| modifier.get("$value").and_then(Value::as_str));
            if let Some(raw) = raw {
                *target = Some(raw.trim_matches('"').to_owned());
            }
        }
    }
    fn format_value(v: &Value) -> Option<String> {
        match v {
            Value::Bool(_) | Value::Number(_) => Some(v.to_string()),
            Value::String(s) => Some(s.clone()),
            Value::Array(items) => Some(format!(
                "{{{}}}",
                items
                    .iter()
                    .map(format_value)
                    .collect::<Option<Vec<_>>>()?
                    .join(", ")
            )),
            Value::Object(_) if v.get("$kind").and_then(Value::as_str) == Some("enum") => {
                Some(v.get("name")?.as_str()?.rsplit('.').next()?.to_owned())
            }
            _ => None,
        }
    }
    fn collect(class: &Value, out: &mut BTreeMap<String, String>) {
        for element in class
            .get("elements")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if element.get("$kind").and_then(Value::as_str) == Some("extends") {
                collect(&element["baseClass"], out);
                continue;
            }
            if !matches!(
                element
                    .pointer("/prefixes/variability")
                    .and_then(Value::as_str),
                Some("parameter" | "constant")
            ) {
                continue;
            }
            let Some(name) = element.get("name").and_then(Value::as_str) else {
                continue;
            };
            let value = &element["value"];
            if let Some(mut text) = value
                .get("value")
                .and_then(format_value)
                .or_else(|| value.get("binding").and_then(format_value))
            {
                let (mut unit, mut display) = (None, None);
                units(&element["type"], &mut unit, &mut display);
                units(element, &mut unit, &mut display);
                if display
                    .as_ref()
                    .is_some_and(|d| !d.is_empty() && Some(d) != unit.as_ref())
                {
                    out.remove(name);
                    continue;
                }
                if let Some(unit) = unit.filter(|u| !u.is_empty() && u != "1") {
                    text.push(' ');
                    text.push_str(&unit);
                }
                out.insert(name.to_owned(), text);
            } else {
                // A derived parameter can override an inherited one with an unresolved binding.
                out.remove(name);
            }
        }
    }
    let mut values = BTreeMap::new();
    collect(class, &mut values);
    values
}

pub fn has_placement_annotation(element: &Value) -> bool {
    element
        .get("annotation")
        .and_then(|annotation| annotation.get("Placement"))
        .is_some()
}

/// Components that belong on the diagram, inherited ones included.
///
/// OpenModelica nests a base class under `elements[].baseClass`, so a model that only
/// inherits its parts (`model M extends Base; end M;`) has no top-level `component`
/// element at all. Walking `extends` is what the Component Browser already does
/// (`instance::parse_components`); without it the Diagram layer stayed empty for such a
/// model while the browser listed every part.
///
/// Derived components come first and the first occurrence of a name wins, so a redeclared
/// part is taken from the class that declares it last in the inheritance chain.
pub fn placed_elements(instance: &Value) -> Vec<&Value> {
    let mut elements = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    collect_placed_elements(instance, &mut elements, &mut names);
    elements
}

fn collect_placed_elements<'a>(
    node: &'a Value,
    elements: &mut Vec<&'a Value>,
    names: &mut std::collections::BTreeSet<String>,
) {
    let Some(children) = node.get("elements").and_then(Value::as_array) else {
        return;
    };
    for element in children {
        match element.get("$kind").and_then(Value::as_str) {
            Some("component") if has_placement_annotation(element) => {
                let name = element
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if names.insert(name.to_owned()) {
                    elements.push(element);
                }
            }
            Some("extends") => collect_placed_elements(
                element.get("baseClass").unwrap_or(&Value::Null),
                elements,
                names,
            ),
            _ => {}
        }
    }
}

fn collect_connector_pins(class: &Value, pins: &mut Vec<ConnectorPin>) {
    let Some(elements) = class.get("elements").and_then(Value::as_array) else {
        return;
    };
    for element in elements {
        // Conditional ports disabled by the instance must not be painted or hit-tested.
        if element.get("condition").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        match element.get("$kind").and_then(Value::as_str) {
            Some("component")
                if element
                    .get("type")
                    .and_then(|t| t.get("restriction"))
                    .and_then(Value::as_str)
                    .is_some_and(|r| r == "connector" || r == "expandable connector") =>
            {
                if let (Some(name), Some(annotation)) = (
                    element.get("name").and_then(Value::as_str),
                    element.get("annotation"),
                ) {
                    if annotation.get("Placement").is_some() {
                        let placement = parse_placement(annotation);
                        let icon = element
                            .get("type")
                            .and_then(|ty| crate::graphics::parse_icon(ty).ok());
                        pins.push(ConnectorPin {
                            name: name.to_owned(),
                            type_name: element
                                .get("type")
                                .and_then(|ty| ty.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            extent: placement.extent,
                            placement,
                            icon,
                        });
                    }
                }
            }
            Some("extends") => {
                collect_connector_pins(element.get("baseClass").unwrap_or(&Value::Null), pins)
            }
            _ => {}
        }
    }
}

/// Parse a placement annotation into a `Placement` struct.
fn parse_placement(annotation: &Value) -> Placement {
    let mut placement = Placement::default();

    // Look for Placement in the annotation
    if let Some(placement_ann) = annotation.get("Placement") {
        if let Some(trans) = placement_ann.get("transformation") {
            if let Some(extent) = trans.get("extent").and_then(extent_from_value) {
                placement.extent = extent;
            }
            if let Some(origin) = trans.get("origin").and_then(point_from_value) {
                placement.origin = origin;
            }
            if let Some(rot) = trans.get("rotation").and_then(|v| v.as_f64()) {
                placement.rotation_deg = rot;
            }
        }
    }

    placement
}

/// Transform a point from icon coordinate system to parent diagram coordinate system.
///
/// Modelica 3.6 section 18.6.1 formula:
/// ```
/// p_diagram = origin + center(placement.extent) + R(rotation) * S * (p_icon - center(icon.extent))
/// ```
/// where `S` is the scaling matrix that maps the icon's extent to the placement's extent:
/// ```
/// S = [ (extent_x2 - extent_x1) / (icon_x2 - icon_x1),  0                                ]
///     [ 0,                                              (extent_y2 - extent_y1) / (icon_y2 - icon_y1) ]
/// ```
/// Note: If `extent.x1 > extent.x2`, the shape is mirrored horizontally.
/// If `extent.y1 > extent.y2`, the shape is mirrored vertically.
pub fn placement_transform(
    p_icon: [f64; 2],
    icon_extent: &Extent,
    placement: &Placement,
) -> [f64; 2] {
    let icon_w = icon_extent.x2 - icon_extent.x1;
    let icon_h = icon_extent.y2 - icon_extent.y1;
    let placement_center = [
        (placement.extent.x1 + placement.extent.x2) / 2.0,
        (placement.extent.y1 + placement.extent.y2) / 2.0,
    ];
    if icon_w.abs() < 1e-9 || icon_h.abs() < 1e-9 {
        return [
            placement.origin[0] + placement_center[0],
            placement.origin[1] + placement_center[1],
        ];
    }
    let sx = (placement.extent.x2 - placement.extent.x1) / icon_w;
    let sy = (placement.extent.y2 - placement.extent.y1) / icon_h;
    let icon_center = [
        (icon_extent.x1 + icon_extent.x2) / 2.0,
        (icon_extent.y1 + icon_extent.y2) / 2.0,
    ];
    let scaled = [
        (p_icon[0] - icon_center[0]) * sx,
        (p_icon[1] - icon_center[1]) * sy,
    ];
    let (sin, cos) = placement.rotation_deg.to_radians().sin_cos();
    let rx = cos * scaled[0] - sin * scaled[1] + placement.origin[0] + placement_center[0];
    let ry = sin * scaled[0] + cos * scaled[1] + placement.origin[1] + placement_center[1];
    [rx, ry]
}

/// Bounding box of a placed component in diagram coordinates.
///
/// Modelica 3.6 §18.6.1.1 maps the centered icon extent onto the placement extent and adds
/// `origin`. The four corners therefore land on `origin + R * corner`; their axis-aligned
/// box is the area the view has to draw, hit-test and put the label under.
///
/// This is also what makes an omitted `origin` behave: the specification says it defaults
/// to `{0, 0}` and the `extent` is then already in the parent's coordinates, so the box is
/// the extent itself (`tests/fixtures/instance_cauer.json` has such a component, `G`).
pub fn component_bounds(placement: &Placement) -> Extent {
    let corners = [
        [placement.extent.x1, placement.extent.y1],
        [placement.extent.x2, placement.extent.y1],
        [placement.extent.x2, placement.extent.y2],
        [placement.extent.x1, placement.extent.y2],
    ];
    let mut x1 = f64::INFINITY;
    let mut y1 = f64::INFINITY;
    let mut x2 = f64::NEG_INFINITY;
    let mut y2 = f64::NEG_INFINITY;
    let (sin, cos) = placement.rotation_deg.to_radians().sin_cos();
    let center = [
        (placement.extent.x1 + placement.extent.x2) / 2.0,
        (placement.extent.y1 + placement.extent.y2) / 2.0,
    ];
    for corner in corners {
        let dx = corner[0] - center[0];
        let dy = corner[1] - center[1];
        let q = [
            placement.origin[0] + center[0] + cos * dx - sin * dy,
            placement.origin[1] + center[1] + sin * dx + cos * dy,
        ];
        x1 = x1.min(q[0]);
        y1 = y1.min(q[1]);
        x2 = x2.max(q[0]);
        y2 = y2.max(q[1]);
    }
    Extent { x1, y1, x2, y2 }
}

/// Parse a graphic entry (Rectangle, Line, Polygon, Ellipse, Text, Bitmap).
fn parse_graphic(entry: &Value) -> Result<Option<Graphic>, String> {
    let name = entry
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or("graphic without a name")?;
    let elements = entry
        .get("elements")
        .and_then(|e| e.as_array())
        .ok_or_else(|| format!("{name} without elements"))?;
    let visible = elements
        .first()
        .ok_or_else(|| format!("{name} without visible"))?;
    if !is_visible(visible) || is_conditional(visible) {
        return Ok(None);
    }
    let origin = elements
        .get(1)
        .and_then(point_from_value)
        .unwrap_or([0.0, 0.0]);
    let rotation_deg = elements.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0);

    let shape = match name {
        "Rectangle" => {
            let extent = elements
                .get(9)
                .and_then(extent_from_value)
                .ok_or("Rectangle without extent")?;
            let radius = elements.get(10).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let style = style(elements, 3, 4, 5, 6, 7);
            Shape::Rectangle {
                extent,
                radius,
                style,
            }
        }
        "Line" => {
            let points = elements
                .get(3)
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    let pts: Vec<[f64; 2]> = arr.iter().filter_map(point_from_value).collect();
                    if pts.len() == arr.len() && !pts.is_empty() {
                        Some(pts)
                    } else {
                        None
                    }
                })
                .ok_or("Line without points")?;
            let style = style(elements, 4, 4, 5, 5, 6);
            Shape::Line { points, style }
        }
        "Polygon" => {
            let points = elements
                .get(8)
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    let pts: Vec<[f64; 2]> = arr.iter().filter_map(point_from_value).collect();
                    if pts.len() == arr.len() && !pts.is_empty() {
                        Some(pts)
                    } else {
                        None
                    }
                })
                .ok_or("Polygon without points")?;
            let style = style(elements, 3, 4, 5, 6, 7);
            Shape::Polygon { points, style }
        }
        "Ellipse" => {
            let extent = elements
                .get(8)
                .and_then(extent_from_value)
                .ok_or("Ellipse without extent")?;
            let start_angle = elements.get(9).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let end_angle = elements.get(10).and_then(|v| v.as_f64()).unwrap_or(360.0);
            let style = style(elements, 3, 4, 5, 6, 7);
            Shape::Ellipse {
                extent,
                start_angle,
                end_angle,
                style,
            }
        }
        "Text" => {
            let extent = elements
                .get(8)
                .and_then(extent_from_value)
                .ok_or("Text without extent")?;
            let text = elements
                .get(9)
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_owned();
            let color = elements
                .get(11)
                .and_then(rgb_from_value)
                .or_else(|| elements.get(3).and_then(rgb_from_value))
                .unwrap_or([0, 0, 0]);
            Shape::Text {
                extent,
                text,
                color,
            }
        }
        "Bitmap" => return Ok(None),
        other => return Err(format!("unsupported graphic {other}")),
    };

    Ok(Some(Graphic {
        shape,
        origin,
        rotation_deg,
    }))
}

/// `lineColor`, `fillColor`, `linePattern`, `fillPattern`, `lineThickness`.
fn style(
    elements: &[Value],
    line_idx: usize,
    fill_idx: usize,
    pattern_idx: usize,
    fill_pattern_idx: usize,
    thickness_idx: usize,
) -> Style {
    let filled = match elements
        .get(fill_pattern_idx)
        .and_then(enum_name_from_value)
    {
        Some("None") | None => None,
        Some(_) => elements.get(fill_idx).and_then(rgb_from_value),
    };
    Style {
        line: elements
            .get(line_idx)
            .and_then(rgb_from_value)
            .unwrap_or([0, 0, 0]),
        fill: filled,
        fill_pattern: crate::graphics::FillPattern::from_name(
            elements
                .get(fill_pattern_idx)
                .and_then(enum_name_from_value),
        ),
        thickness: elements
            .get(thickness_idx)
            .and_then(|v| v.as_f64())
            .unwrap_or(0.25),
        pattern: line_pattern(elements.get(pattern_idx).and_then(enum_name_from_value)),
    }
}

fn enum_name_from_value(v: &Value) -> Option<&str> {
    v.get("name")
        .and_then(|n| n.as_str())
        .map(|name| name.rsplit('.').next().unwrap_or(name))
}

fn line_pattern(name: Option<&str>) -> crate::graphics::LinePattern {
    match name {
        Some("Dash") => crate::graphics::LinePattern::Dash,
        Some("Dot") => crate::graphics::LinePattern::Dot,
        Some("DashDot") => crate::graphics::LinePattern::DashDot,
        Some("DashDotDot") => crate::graphics::LinePattern::DashDotDot,
        _ => crate::graphics::LinePattern::Solid,
    }
}

fn is_visible(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

fn is_conditional(v: &Value) -> bool {
    v.get("$kind").and_then(|k| k.as_str()) == Some("cref")
}

fn point_from_value(v: &Value) -> Option<[f64; 2]> {
    let arr = v.as_array()?;
    Some([arr.first()?.as_f64()?, arr.get(1)?.as_f64()?])
}

fn extent_from_value(v: &Value) -> Option<Extent> {
    let arr = v.as_array()?;
    let p = point_from_value(arr.first()?)?;
    let q = point_from_value(arr.get(1)?)?;
    Some(Extent {
        x1: p[0],
        y1: p[1],
        x2: q[0],
        y2: q[1],
    })
}

fn rgb_from_value(v: &Value) -> Option<[u8; 3]> {
    let arr = v.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    let mut out = [0u8; 3];
    for (slot, raw) in out.iter_mut().zip(arr.iter()) {
        let n = raw.as_f64()?;
        if n < 0.0 {
            return None;
        }
        *slot = n.clamp(0.0, 255.0) as u8;
    }
    Some(out)
}

use std::collections::BTreeMap;

#[cfg(test)]
mod tests {
    #[test]
    fn parameter_values_do_not_guess_expressions_or_display_unit_conversion() {
        let class = serde_json::json!({"elements":[
            {"$kind":"component", "name":"t", "prefixes":{"variability":"parameter"}, "modifiers":{"unit":"\"s\"", "displayUnit":"\"ms\""}, "value":{"binding":0.1}},
            {"$kind":"component", "name":"x", "prefixes":{"variability":"parameter"}, "value":{"binding":{"$kind":"cref", "parts":[{"name":"other"}]}}},
            {"$kind":"component", "name":"y", "prefixes":{"variability":"parameter"}, "value":{"binding":{"$kind":"cref"},"value":42}}
        ]});
        let values = parameter_values(&class);
        assert!(!values.contains_key("t"));
        assert!(!values.contains_key("x"));
        assert_eq!(values.get("y").map(String::as_str), Some("42"));
    }
    #[test]
    fn instance_parameter_values_come_from_actual_omc_fixture() {
        let json: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_pid.json")).unwrap();
        let diagram = parse_diagram(&json, &Default::default()).unwrap();
        let values = |name: &str| {
            &diagram
                .components
                .iter()
                .find(|c| c.name == name)
                .unwrap()
                .parameters
        };
        assert_eq!(
            values("inertia1").get("J").map(String::as_str),
            Some("1 kg.m2")
        );
        assert_eq!(
            values("spring").get("c").map(String::as_str),
            Some("10000 N.m/rad")
        );
        assert_eq!(
            values("kinematicPTP").get("deltaq").map(String::as_str),
            Some("{1.5708}")
        );
        let cauer: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_cauer.json")).unwrap();
        let diagram = parse_diagram(&cauer, &Default::default()).unwrap();
        assert_eq!(
            diagram
                .components
                .iter()
                .find(|c| c.name == "R1")
                .unwrap()
                .parameters
                .get("R")
                .map(String::as_str),
            Some("1 Ohm")
        );
    }
    use super::*;

    #[test]
    fn placed_elements_flatten_extends_and_skip_unplaced_parameters() {
        let value = serde_json::json!({
            "elements": [
                {"$kind":"component", "name":"own", "type":{"name":"Modelica.Blocks.Sources.Sine"}, "annotation":{"Placement":{}}},
                {"$kind":"extends", "baseClass":{"elements":[
                    {"$kind":"component", "name":"inherited", "typeName":"Modelica.Blocks.Math.Gain", "annotation":{"Placement":{}}},
                    {"$kind":"component", "name":"own", "type":{"name":"Modelica.Blocks.Math.Gain"}, "annotation":{"Placement":{}}},
                    {"$kind":"extends", "baseClass":{"elements":[
                        {"$kind":"component", "name":"deep", "type":{"name":"Modelica.Blocks.Math.Add"}, "annotation":{"Placement":{}}}
                    ]}},
                    {"$kind":"component", "name":"parameter", "type":{"name":"Modelica.Units.SI.Time"}}
                ]}}
            ]
        });

        let names: Vec<_> = placed_elements(&value)
            .iter()
            .map(|element| element.get("name").and_then(Value::as_str).unwrap())
            .collect();
        // Derived components first, then the base class depth first; a redeclared name is
        // taken once, from the derived class.
        assert_eq!(names, ["own", "inherited", "deep"]);
    }

    #[test]
    fn diagram_parses_inherited_components_with_icons_from_the_instance_json() {
        let value = serde_json::json!({
            "elements": [
                {"$kind":"extends", "baseClass":{"elements":[
                    {"$kind":"component", "name":"r1",
                     "type":{"name":"Modelica.Electrical.Analog.Basic.Resistor",
                             "annotation":{"Icon":{"graphics":[
                                 {"$kind":"record","name":"Rectangle","elements":[]}
                             ]}}},
                     "annotation":{"Placement":{"transformation":{"extent":[[-80,-10],[-60,10]]}}}}
                ]}}
            ]
        });

        let diagram = parse_diagram(&value, &BTreeMap::new()).expect("diagram");
        assert_eq!(diagram.components.len(), 1);
        let component = &diagram.components[0];
        assert_eq!(component.name, "r1");
        assert_eq!(component.placement.extent.x1, -80.0);
        assert!(
            component.icon.is_some(),
            "icon should come from the instance JSON: {:?}",
            component.icon
        );
    }

    #[test]
    fn delete_ops_remove_only_component_connections_before_component() {
        let d = Diagram {
            connections: vec![
                Connection {
                    from: "c1.y".into(),
                    to: "g.u".into(),
                    points: vec![],
                    color: [0; 3],
                },
                Connection {
                    from: "c10.y".into(),
                    to: "g2.u".into(),
                    points: vec![],
                    color: [0; 3],
                },
                Connection {
                    from: "c1.p[2]".into(),
                    to: "g.u".into(),
                    points: vec![],
                    color: [0; 3],
                },
            ],
            ..Diagram::default()
        };
        assert_eq!(
            connections_of(&d, "c1"),
            vec![
                ("c1.y".into(), "g.u".into()),
                ("c1.p[2]".into(), "g.u".into())
            ]
        );
        let ops = delete_component_ops(&d, "c1");
        assert_eq!(ops.len(), 3);
        assert!(
            matches!(ops.last(),Some(crate::edit::EditOp::DeleteComponent{name}) if name=="c1")
        );
        assert!(matches!(
            ops[0],
            crate::edit::EditOp::DeleteConnection { .. }
        ));
    }
    use crate::graphics::Extent;

    #[test]
    fn placement_transform_identity() {
        let icon_extent = Extent::DEFAULT;
        let placement = Placement::default();
        let p = placement_transform([100.0, 100.0], &icon_extent, &placement);
        assert!(
            (p[0] - 100.0).abs() < 1e-9 && (p[1] - 100.0).abs() < 1e-9,
            "{p:?}"
        );
    }

    #[test]
    fn placement_transform_with_origin() {
        let icon_extent = Extent::DEFAULT;
        let placement = Placement {
            origin: [50.0, -20.0],
            ..Default::default()
        };
        let p = placement_transform([0.0, 0.0], &icon_extent, &placement);
        assert!(
            (p[0] - 50.0).abs() < 1e-9 && (p[1] + 20.0).abs() < 1e-9,
            "{p:?}"
        );
    }

    #[test]
    fn placement_transform_maps_icon_center_to_offset_placement_center() {
        let placement = Placement {
            extent: Extent {
                x1: -56.0,
                y1: -20.0,
                x2: -36.0,
                y2: 0.0,
            },
            ..Default::default()
        };
        let center = placement_transform([0.0, 0.0], &Extent::DEFAULT, &placement);
        assert_eq!(center, [-46.0, -10.0]);
    }

    #[test]
    fn placement_transform_rotation_90() {
        let icon_extent = Extent::DEFAULT;
        let placement = Placement {
            rotation_deg: 90.0,
            ..Default::default()
        };
        // (100, 0) in icon coords -> (0, 100) in placement coords
        let p = placement_transform([100.0, 0.0], &icon_extent, &placement);
        assert!(p[0].abs() < 1e-9 && (p[1] - 100.0).abs() < 1e-9, "{p:?}");
    }

    #[test]
    fn placement_transform_x_flip() {
        let icon_extent = Extent::DEFAULT;
        let placement = Placement {
            extent: Extent {
                x1: 10.0,
                x2: -10.0,
                y1: -10.0,
                y2: 10.0,
            },
            ..Default::default()
        };
        // (100, 0) in icon coords -> x maps to left edge of flipped placement (-10) per issue G12
        let p = placement_transform([100.0, 0.0], &icon_extent, &placement);
        assert!((p[0] + 10.0).abs() < 1e-9, "{p:?}");
    }

    #[test]
    fn placement_transform_y_flip() {
        let icon_extent = Extent::DEFAULT;
        let placement = Placement {
            extent: Extent {
                x1: -10.0,
                x2: 10.0,
                y1: 10.0,
                y2: -10.0,
            },
            ..Default::default()
        };
        // (0, 100) in icon coords -> y maps to bottom edge of flipped placement (-10) per issue G12
        let p = placement_transform([0.0, 100.0], &icon_extent, &placement);
        assert!((p[1] + 10.0).abs() < 1e-9, "{p:?}");
    }

    fn cauer() -> Diagram {
        let json: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_cauer.json")).unwrap();
        parse_diagram(&json, &BTreeMap::new()).unwrap()
    }

    fn pid() -> Diagram {
        let json: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_pid.json")).unwrap();
        parse_diagram(&json, &BTreeMap::new()).unwrap()
    }

    fn assert_bounds(p: &Placement, expected: (f64, f64, f64, f64)) {
        let b = component_bounds(p);
        let got = (b.x1, b.y1, b.x2, b.y2);
        assert!(
            (got.0 - expected.0).abs() < 1e-9
                && (got.1 - expected.1).abs() < 1e-9
                && (got.2 - expected.2).abs() < 1e-9
                && (got.3 - expected.3).abs() < 1e-9,
            "bounds {got:?} != {expected:?}"
        );
    }

    #[test]
    fn component_bounds_without_origin_is_the_extent() {
        // `G` in the Cauer fixture has `extent=[[-10,-90],[10,-70]]` and no `origin`, so
        // the box is that extent in the diagram's coordinates (not the origin).
        let diagram = cauer();
        let g = diagram
            .components
            .iter()
            .find(|c| c.name == "G")
            .expect("G");
        assert_eq!(g.placement.origin, [0.0, 0.0]);
        assert_bounds(&g.placement, (-10.0, -90.0, 10.0, -70.0));
    }

    #[test]
    fn component_bounds_of_the_pid_controller() {
        // `PI` in the PID fixture: `extent=[[-56,-20],[-36,0]]`, no `origin`.
        let diagram = pid();
        let pi = diagram
            .components
            .iter()
            .find(|c| c.name == "PI")
            .expect("PI");
        assert_bounds(&pi.placement, (-56.0, -20.0, -36.0, 0.0));
    }

    #[test]
    fn component_bounds_applies_origin_and_rotation() {
        // Cauer `C1`: origin [-60,-20], extent [-10,-10]..[10,10], rotation 270.
        let diagram = cauer();
        let c1 = diagram
            .components
            .iter()
            .find(|c| c.name == "C1")
            .expect("C1");
        assert_bounds(&c1.placement, (-70.0, -30.0, -50.0, -10.0));
    }

    #[test]
    fn component_bounds_of_a_rotated_rectangle() {
        // A non-square box shows the rotation: 20 high becomes 20 wide at 90 degrees.
        let placement = Placement {
            extent: Extent {
                x1: 0.0,
                y1: 0.0,
                x2: 10.0,
                y2: 20.0,
            },
            origin: [100.0, 0.0],
            rotation_deg: 90.0,
        };
        assert_bounds(&placement, (95.0, 5.0, 115.0, 15.0));
    }

    #[test]
    fn parse_diagram_fixture_cauer_low_pass() {
        let json: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_cauer.json")).unwrap();
        let icons = BTreeMap::new();
        let d = parse_diagram(&json, &icons).unwrap();
        assert_eq!(d.components.len(), 11);
        assert!(d.components.iter().any(|c| c.name == "R1"));
        assert_eq!(d.connections.len(), 16);
        assert!(d
            .connections
            .iter()
            .all(|c| !c.from.is_empty() && !c.to.is_empty()));
        assert!(!d.own_graphics.is_empty());
        assert_eq!(d.coordinate_extent.x1, -120.0);
        assert_eq!(d.coordinate_extent.x2, 120.0);
    }

    #[test]
    fn parse_diagram_fixture_pid_controller() {
        let json: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_pid.json")).unwrap();
        let icons = BTreeMap::new();
        let d = parse_diagram(&json, &icons).unwrap();
        assert_eq!(d.components.len(), 9);
        assert_eq!(d.connections.len(), 9);
        assert!(!d.own_graphics.is_empty());
        assert_eq!(d.coordinate_extent.x1, -100.0);
        assert_eq!(d.coordinate_extent.x2, 100.0);
    }

    #[test]
    fn parse_connector_pins_from_instance_fixture() {
        let json: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/instance_MSLFirstOrder.json"
        ))
        .unwrap();
        let mut connectors = Vec::new();
        let first_order = json["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|element| element["name"] == "plant")
            .unwrap();
        collect_connector_pins(&first_order["type"], &mut connectors);
        assert!(connectors.iter().any(|p| p.name == "u"));
        assert!(connectors.iter().any(|p| p.name == "y"));
        let u = connectors.iter().find(|p| p.name == "u").unwrap();
        assert!(u
            .icon
            .as_ref()
            .is_some_and(|icon| !icon.graphics.is_empty()));
        assert_eq!(
            (u.extent.x1, u.extent.y1, u.extent.x2, u.extent.y2),
            (-140.0, -20.0, -100.0, 20.0)
        );
    }

    #[test]
    fn disabled_connector_conditions_are_not_drawn() {
        let json: Value =
            serde_json::from_str(include_str!("../tests/fixtures/instance_pid.json")).unwrap();
        let integrator = json["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "integrator")
            .unwrap();
        let mut pins = Vec::new();
        collect_connector_pins(&integrator["type"], &mut pins);
        assert!(pins.iter().any(|pin| pin.name == "u"));
        assert!(pins.iter().any(|pin| pin.name == "y"));
        assert!(!pins
            .iter()
            .any(|pin| pin.name == "reset" || pin.name == "set"));
    }

    #[test]
    fn moving_component_edits_placement_and_attached_connection_together() {
        let pin = || ConnectorPin {
            name: "p".into(),
            type_name: "C.Pin".into(),
            extent: Extent {
                x1: 0.0,
                y1: 0.0,
                x2: 0.0,
                y2: 0.0,
            },
            placement: Placement::default(),
            icon: None,
        };
        let component = |name: &str, origin| PlacedComponent {
            name: name.into(),
            type_name: "C".into(),
            placement: Placement {
                origin,
                ..Placement::default()
            },
            icon: None,
            connectors: vec![pin()],
            parameters: Default::default(),
        };
        let d = Diagram {
            components: vec![component("a", [0.0, 0.0]), component("b", [10.0, 0.0])],
            connections: vec![Connection {
                from: "a.p".into(),
                to: "b.p".into(),
                points: vec![[0.0, 0.0], [10.0, 0.0]],
                color: [0; 3],
            }],
            ..Diagram::default()
        };
        let placement = Placement {
            origin: [4.0, 0.0],
            ..Placement::default()
        };
        let ops = move_component_ops(&d, "a", &placement);
        assert!(matches!(ops.as_slice(), [
            crate::edit::EditOp::SetPlacement { component, .. },
            crate::edit::EditOp::RerouteConnection { from, to, expected_points, points },
        ] if component == "a" && from == "a.p" && to == "b.p" && expected_points.as_slice() == [[0.0, 0.0], [10.0, 0.0]] && points[0] == [4.0, 0.0] && points[1] == [10.0, 0.0]));
    }

    #[test]
    fn moving_authored_wire_from_instance_keeps_metadata_in_prepared_source() {
        // A local author-controlled model and corresponding simulated OMC
        // instance JSON. The actual parser, move intent and source preparation
        // are used; native OMC roundtrip is tested separately.
        let part = |name, origin: [f64; 2]| {
            serde_json::json!({
                "$kind":"component","name":name,
                "type":{"name":"Part","elements":[{
                    "$kind":"component","name":"p","type":{"name":"Pin","restriction":"connector"},
                    "annotation":{"Placement":{"transformation":{"extent":[[-10,-10],[10,10]]}}}
                }]},
                "annotation":{"Placement":{"transformation":{"origin":origin,"extent":[[-10,-10],[10,10]]}}}
            })
        };
        let instance = serde_json::json!({
            "elements":[part("a",[0.,0.]),part("b",[30.,0.])],
            "connections":[{"from":"a.p","to":"b.p","annotation":{"Line":{
                "points":[[0,0],[0,10],[30,10],[30,0]],"color":[22,88,170]
            }}}]
        });
        let diagram = parse_diagram(&instance, &BTreeMap::new()).unwrap();
        assert_eq!(diagram.connections[0].color, [22, 88, 170]);
        let mut placement = diagram.components[0].placement.clone();
        placement.origin = [4., 0.];
        let ops = move_component_ops(&diagram, "a", &placement);
        let source = r#"model M
  Part a;
  Part b;
equation
  connect(a.p,b.p) "author description" annotation(Line(points={{0,0},{0,10},{30,10},{30,0}},color={22,88,170},pattern=LinePattern.Dash),__LocalNote="unchanged");
end M;"#;
        let expected = source.replace("{{0,0},{0,10},{30,10},{30,0}}", "{{4, 0}, {30, 0}}");
        let (prepared, script) = crate::edit::prepare_edit(source, "M", &ops).unwrap();
        assert_eq!(prepared, expected);
        assert!(script.contains("updateComponent(a, Part, M,"));
        assert!(!script.contains("deleteConnection"));
        assert!(!script.contains("addConnection"));
    }

    #[test]
    fn duplicate_or_same_component_connections_are_rejected() {
        let pin = |name: &str| ConnectorPin {
            name: name.into(),
            type_name: "C.Pin".into(),
            extent: Extent {
                x1: 0.0,
                y1: 0.0,
                x2: 0.0,
                y2: 0.0,
            },
            placement: Placement::default(),
            icon: None,
        };
        let component = |name: &str| PlacedComponent {
            name: name.into(),
            type_name: "C".into(),
            placement: Placement::default(),
            icon: None,
            connectors: vec![pin("p"), pin("q")],
            parameters: Default::default(),
        };
        let d = Diagram {
            components: vec![component("a"), component("b")],
            connections: vec![Connection {
                from: "a.p".into(),
                to: "b.p".into(),
                points: vec![],
                color: [0; 3],
            }],
            ..Diagram::default()
        };
        assert!(new_connection_op(&d, "a.p".into(), "a.q".into(), vec![]).is_none());
        assert!(new_connection_op(&d, "b.p".into(), "a.p".into(), vec![]).is_none());
        assert!(new_connection_op(&d, "a.p".into(), "b.q".into(), vec![]).is_some());
    }

    #[test]
    fn distinct_from_to_connections_are_all_kept() {
        let instance = serde_json::json!({
            "connections": [
                {"from": "a.p", "to": "b.p"},
                {"from": "b.n", "to": "c.p"},
                {"from": "a.p", "to": "b.p"}
            ],
            "elements": [
                {"$kind": "extends", "baseClass": {"connections": [
                    {"from": "c.n", "to": "a.n"},
                    {"from": "b.n", "to": "c.p"}
                ]}}
            ]
        });
        let pairs: Vec<_> = connections_of_class(&instance)
            .into_iter()
            .map(|c| (c["from"].as_str().unwrap(), c["to"].as_str().unwrap()))
            .collect();
        assert_eq!(pairs, [("a.p", "b.p"), ("b.n", "c.p"), ("c.n", "a.n")]);
    }

    #[test]
    fn one_connection_in_both_spellings_is_kept_once() {
        let instance = serde_json::json!({
            "connections": [{"from": "a.p", "to": "b.n"}],
            "elements": [
                {"$kind": "extends", "baseClass": {"connections": [
                    {"lhs": {"parts": [{"name": "a"}, {"name": "p"}]},
                     "rhs": {"parts": [{"name": "b"}, {"name": "n"}]}},
                    {"lhs": {"parts": [{"name": "b"}, {"name": "p"}]},
                     "rhs": {"parts": [{"name": "c"}, {"name": "n"}]}}
                ]}}
            ]
        });
        let endpoints: Vec<_> = connections_of_class(&instance)
            .into_iter()
            .map(connection_endpoints)
            .collect();
        assert_eq!(
            endpoints,
            [
                (Some("a.p".into()), Some("b.n".into())),
                (Some("b.p".into()), Some("c.n".into()))
            ]
        );
    }

    #[test]
    fn parse_diagram_with_components_and_connections() {
        let instance_json = serde_json::json!({
            "name": "Test",
            "restriction": "model",
            "elements": [
                {
                    "$kind": "component",
                    "name": "resistor1",
                    "typeName": "Modelica.Electrical.Analog.Basic.Resistor",
                    "annotation": {
                        "Placement": {
                            "transformation": {
                                "extent": [[-50, -50], [50, 50]],
                                "origin": [0, 0],
                                "rotation": 0
                            }
                        }
                    }
                },
                {
                    "$kind": "component",
                    "name": "capacitor1",
                    "typeName": "Modelica.Electrical.Analog.Basic.Capacitor",
                    "annotation": {
                        "Placement": {
                            "transformation": {
                                "extent": [[-50, -50], [50, 50]],
                                "origin": [100, 0],
                                "rotation": 90
                            }
                        }
                    }
                },
                {
                    "$kind": "component",
                    "name": "gravity",
                    "typeName": "Modelica.Units.SI.Acceleration"
                }
            ],
            "connections": [
                {
                    "from": "resistor1.p",
                    "to": "capacitor1.p",
                    "points": [[0, 0], [50, 0], [100, 50]],
                    "color": [0, 0, 255]
                }
            ],
            "annotation": {
                "Diagram": {
                    "coordinateSystem": {
                        "extent": [[-100, -100], [200, 100]]
                    },
                    "graphics": [
                        {
                            "$kind": "record",
                            "name": "Rectangle",
                            "elements": [
                                true,
                                [0, 0],
                                0,
                                [0, 0, 0],
                                [255, 255, 255],
                                { "$kind": "enum", "name": "LinePattern.Solid", "index": 2 },
                                { "$kind": "enum", "name": "FillPattern.Solid", "index": 2 },
                                0.25,
                                [],
                                [[-100, -100], [100, 100]],
                                0
                            ]
                        }
                    ]
                }
            }
        });

        let icons = BTreeMap::new();
        let diagram = parse_diagram(&instance_json, &icons).expect("parse failed");

        assert_eq!(diagram.components.len(), 2);
        assert_eq!(diagram.connections.len(), 1);
        assert_eq!(diagram.own_graphics.len(), 1);
        assert_eq!(diagram.coordinate_extent.x1, -100.0);
        assert_eq!(diagram.coordinate_extent.x2, 200.0);

        // Check component 1 placement
        let r1 = &diagram.components[0];
        assert_eq!(r1.name, "resistor1");
        assert_eq!(r1.placement.origin, [0.0, 0.0]);
        assert_eq!(r1.placement.extent.x1, -50.0);
        assert_eq!(r1.placement.extent.x2, 50.0);

        // Check component 2 placement with rotation
        let c1 = &diagram.components[1];
        assert_eq!(c1.name, "capacitor1");
        assert_eq!(c1.placement.origin, [100.0, 0.0]);
        assert_eq!(c1.placement.rotation_deg, 90.0);

        // Check connection
        let conn = &diagram.connections[0];
        assert_eq!(conn.from, "resistor1.p");
        assert_eq!(conn.to, "capacitor1.p");
        assert_eq!(conn.points.len(), 3);
    }
}
