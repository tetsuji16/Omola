//! Verify requested scalar overrides against OMC's generated initial-value XML.
//! A simulation may succeed despite the runtime ignoring an unknown or immutable
//! quantity. Consult the generated inventory before publishing the result.
use crate::{BackendError, CommandResult};
use quick_xml::{events::Event, Reader};
use std::{collections::HashMap, path::Path};

// The pinned OMC runtime treats commas inside one array subscript as part
// of the scalar name. Only positive literal indices are supported; no slices,
// nested expressions, quoted identifiers or space-normalization.
pub(crate) fn validate_name(name: &str) -> Result<(), ()> {
    for part in name.split('.') {
        let (ident, index) = part.split_once('[').unwrap_or((part, ""));
        crate::validate_class(ident).map_err(|_| ())?;
        if part.contains('[') {
            let index = index.strip_suffix(']').ok_or(())?;
            if !index.split(',').all(|index| {
                !index.is_empty()
                    && index.bytes().all(|c| c.is_ascii_digit())
                    && index.parse::<usize>().is_ok_and(|value| value > 0)
            }) {
                return Err(());
            }
        }
    }
    Ok(())
}

// Numeric override inputs already use finite binary64 values. Give exact
// integral requests a plain decimal representation: OMC's Integer parser
// interprets exponent/decimal syntax as a prefix instead of a full number.
const MAX_EXACT_INTEGER: f64 = 9_007_199_254_740_991.0;

// Decimal syntax that denotes an integer, rather than a fractional number
// rounded to an integer by the binary64 parser (e.g. 1.00000000000000001).
fn decimal_integer(value: &str) -> bool {
    let unsigned = value.trim_start_matches(['+', '-']);
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if digits.bytes().all(|b| b == b'0') {
        return true;
    }
    let Ok(exponent) = exponent.parse::<i64>() else {
        return false;
    };
    let remainder = (fraction.len() as i64).saturating_sub(exponent);
    remainder <= 0
        || usize::try_from(remainder).ok().is_some_and(|n| {
            n <= digits.len()
                && digits.as_bytes()[digits.len() - n..]
                    .iter()
                    .all(|&b| b == b'0')
        })
}

pub(crate) fn runtime_value(value: &str) -> String {
    match value.parse::<f64>() {
        Ok(number)
            if number.fract() == 0.0
                && number.abs() <= MAX_EXACT_INTEGER
                && decimal_integer(value) =>
        {
            format!("{number:.0}")
        }
        _ => value.to_owned(),
    }
}

#[derive(Debug, PartialEq)]
enum Kind {
    Real,
    Integer,
    Other,
}

#[derive(Debug)]
struct Quantity {
    changeable: bool,
    parameter: bool,
    kind: Kind,
    minimum: Option<f64>,
    maximum: Option<f64>,
}

fn attribute(
    reader: &Reader<std::io::BufReader<std::fs::File>>,
    event: &quick_xml::events::BytesStart<'_>,
    key: &[u8],
) -> Result<Option<String>, String> {
    event
        .try_get_attribute(key)
        .map_err(|e| e.to_string())?
        .map(|a| {
            a.decode_and_unescape_value(reader.decoder())
                .map(|v| v.into_owned())
                .map_err(|e| e.to_string())
        })
        .transpose()
}

fn inventory(path: &Path) -> Result<HashMap<String, Quantity>, String> {
    let mut reader = Reader::from_file(path).map_err(|e| e.to_string())?;
    let mut buffer = Vec::new();
    let mut quantities = HashMap::new();
    let mut depth: usize = 0;
    let mut root_closed = false;
    let mut in_variables = false;
    let mut inventory_complete = false;
    let mut scalar: Option<(String, bool, bool)> = None;
    let mut scalar_type: Option<Quantity> = None;
    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|e| e.to_string())?;
        match event {
            Event::Start(ref tag) => {
                depth += 1;
                if depth == 1 && (root_closed || tag.name().as_ref() != b"fmiModelDescription") {
                    return Err("invalid model inventory root".into());
                }
                if depth == 2 && tag.name().as_ref() == b"ModelVariables" {
                    if inventory_complete {
                        return Err("duplicate ModelVariables".into());
                    }
                    in_variables = true;
                } else if depth == 3 && in_variables && tag.name().as_ref() == b"ScalarVariable" {
                    let name = attribute(&reader, tag, b"name")?
                        .ok_or("ScalarVariable is missing name")?;
                    let changeable = match attribute(&reader, tag, b"isValueChangeable")?.as_deref()
                    {
                        Some("true") => true,
                        Some("false") => false,
                        _ => return Err("ScalarVariable is missing valid isValueChangeable".into()),
                    };
                    let parameter =
                        attribute(&reader, tag, b"variability")?.as_deref() == Some("parameter");
                    scalar = Some((name, changeable, parameter));
                }
            }
            Event::Empty(ref tag) if depth == 3 && scalar.is_some() => {
                if scalar_type.is_some() {
                    return Err("multiple ScalarVariable types".into());
                }
                let kind = match tag.name().as_ref() {
                    b"Real" => Kind::Real,
                    b"Integer" => Kind::Integer,
                    _ => Kind::Other,
                };
                let bound = |key: &[u8]| -> Result<Option<f64>, String> {
                    attribute(&reader, tag, key)?
                        .map(|v| v.parse::<f64>().map_err(|e| e.to_string()))
                        .transpose()
                };
                scalar_type = Some(Quantity {
                    changeable: scalar.as_ref().is_some_and(|(_, v, _)| *v),
                    parameter: scalar.as_ref().is_some_and(|(_, _, v)| *v),
                    kind,
                    minimum: bound(b"min")?,
                    maximum: bound(b"max")?,
                });
            }
            Event::End(ref tag) => {
                if depth == 3 && tag.name().as_ref() == b"ScalarVariable" && scalar.is_some() {
                    let (name, _, _) = scalar.take().unwrap();
                    let quantity = scalar_type
                        .take()
                        .ok_or("ScalarVariable is missing its type")?;
                    if quantity.minimum.is_some_and(f64::is_nan)
                        || quantity.maximum.is_some_and(f64::is_nan)
                        || quantity
                            .minimum
                            .zip(quantity.maximum)
                            .is_some_and(|(min, max)| min > max)
                    {
                        return Err("malformed ScalarVariable bounds".into());
                    }
                    if quantities.insert(name, quantity).is_some() {
                        return Err("duplicate ScalarVariable name".into());
                    }
                }
                if depth == 2 && in_variables && tag.name().as_ref() == b"ModelVariables" {
                    in_variables = false;
                    inventory_complete = true;
                }
                if depth == 1 {
                    root_closed = true;
                }
                depth = depth.checked_sub(1).ok_or("unexpected closing tag")?;
            }
            Event::Eof if root_closed && depth == 0 && inventory_complete => return Ok(quantities),
            Event::Eof => return Err("missing or incomplete ModelVariables inventory".into()),
            _ => {}
        }
        buffer.clear();
    }
}

pub(crate) fn verify<'a>(
    path: &Path,
    overrides: impl Iterator<Item = &'a (String, String)>,
    result: &CommandResult,
) -> Result<(), BackendError> {
    let diagnostic = |message: String| BackendError::CompilerDiagnostic {
        version: result.omc_version.clone(),
        output: message,
    };
    let quantities = inventory(path).map_err(|error| diagnostic(format!(
        "Could not verify requested overrides in the generated model-variable inventory: {error}; no simulation result published."
    )))?;
    for (name, value) in overrides {
        let invalid = |reason: &str| {
            diagnostic(format!(
                "Cannot override '{name}': {reason}; no simulation result published."
            ))
        };
        let quantity = quantities
            .get(name)
            .ok_or_else(|| invalid("not found in the generated model-variable inventory"))?;
        if !quantity.changeable {
            return Err(invalid("the compiler marked it as not changeable"));
        }
        let number = value
            .parse::<f64>()
            .map_err(|_| invalid("invalid numeric value"))?;
        match quantity.kind {
            Kind::Real => {}
            Kind::Integer if number.fract()==0.0 && number.abs()<=MAX_EXACT_INTEGER && decimal_integer(value) => {}
            Kind::Integer => return Err(invalid("integer/enum overrides require an exactly representable integral numeric value within ±(2^53−1)")),
            Kind::Other => return Err(invalid("this variable type is not supported by numeric overrides")),
        }
        if quantity.minimum.is_some_and(|min| number < min)
            || quantity.maximum.is_some_and(|max| number > max)
        {
            return Err(invalid(
                "value is outside the compiler's declared min/max bounds",
            ));
        }
        // Enum bounds can be represented as runtime assertions rather than XML
        // attributes. When OMC refuses the exact variable or reports that its
        // min/max constraint was violated, do not publish a success.
        for message in result.output.lines() {
            let refused = message.contains("| warning |")
                && [
                    "override variable name not found in model:",
                    "It is not possible to override the following quantity:",
                ]
                .iter()
                .any(|marker| {
                    message
                        .split_once(marker)
                        .is_some_and(|(_, value)| value.trim() == name)
                });
            let constraint = message
                .split_once("Variable violating min/max constraint: ")
                .and_then(|(_, description)| description.split_once(", has value:"))
                .is_some_and(|(bounds, _)| bounds.split(" <= ").any(|part| part.trim() == name));
            if refused || (constraint && quantity.parameter && quantity.kind == Kind::Integer) {
                return Err(invalid(&format!("OpenModelica reported {message}")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multidimensional_names_keep_exact_literal_components() {
        for name in [
            "weights[1,2]",
            "parts[1,2].weights[3,4,5]",
            "part.k",
            "weights[1]",
        ] {
            assert!(validate_name(name).is_ok(), "{name}");
        }
        for name in [
            "weights[1,,2]",
            "weights[0,2]",
            "weights[1, 2]",
            "weights[1,:]",
            "weights[1,2][3]",
            "weights[1,a]",
            "weights[1,18446744073709551616]",
            "weights[1,2].",
            "weights[1,2]junk",
        ] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        let entries =
            crate::split_override_list("parts[1,2].weights[3,4,5]=7.5e0,k=2", "test").unwrap();
        assert_eq!(entries, ["parts[1,2].weights[3,4,5]=7.5e0", "k=2"]);
    }

    #[test]
    fn decimal_transport_is_exact_and_preserves_signed_zero() {
        for (input, expected) in [
            ("2e0", "2"),
            ("1e1", "10"),
            ("20.0", "20"),
            ("-0", "-0"),
            ("-0e0", "-0"),
            ("1.00000000000000001", "1.00000000000000001"),
            ("1e-2", "1e-2"),
            ("9007199254740993", "9007199254740993"),
        ] {
            assert_eq!(runtime_value(input), expected, "{input}");
        }
        assert!(!decimal_integer("1.00000000000000001"));
        assert!(!decimal_integer("9007199254740990.5"));
        assert!(decimal_integer("2.0e1"));
    }

    #[test]
    fn generated_inventory_requires_complete_structure_and_valid_bounds() {
        let path = std::env::temp_dir().join(crate::unique_name("override-xml"));
        let variable="<ScalarVariable name=\"x\" isValueChangeable=\"true\" variability=\"parameter\"><Integer min=\"0\" max=\"2\" /></ScalarVariable>";
        let document = |body: &str| {
            format!("<fmiModelDescription><ModelVariables>{body}</ModelVariables></fmiModelDescription>")
        };
        std::fs::write(&path, document(variable)).unwrap();
        let value = inventory(&path).unwrap().remove("x").unwrap();
        assert_eq!(value.kind, Kind::Integer);
        assert_eq!(value.maximum, Some(2.0));
        for invalid in [
            format!("<fmiModelDescription><ModelVariables>{variable}</ModelVariables>"),
            document(&variable.replace("min=\"0\"", "min=\"NaN\"")),
            document(&variable.replace("max=\"2\"", "max=\"-1\"")),
            document(&format!("{variable}{variable}")),
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert!(inventory(&path).is_err());
        }
        std::fs::remove_file(path).unwrap();
    }
}
