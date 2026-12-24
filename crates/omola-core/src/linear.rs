//! Linearisation through OpenModelica's `linearize`.
//!
//! OMC simulates the model to the requested time, linearises it there and writes a
//! Modelica model holding the state-space matrices `A`, `B`, `C` and `D`
//! (`--linearizationDumpLanguage=modelica`, the default). This module builds the
//! script and reads that file back; it never guesses matrices that OMC did not write.

use std::path::{Path, PathBuf};

/// State-space matrices read from OMC's linear model file.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearModel {
    /// Number of states, inputs and outputs.
    pub n: usize,
    pub m: usize,
    pub p: usize,
    /// Row-major matrices: `a` is n x n, `b` n x m, `c` p x n, `d` p x m.
    pub a: Vec<Vec<f64>>,
    pub b: Vec<Vec<f64>>,
    pub c: Vec<Vec<f64>>,
    pub d: Vec<Vec<f64>>,
    /// Operating state and input vectors written by OMC, in matrix order.
    /// None means the artifact does not declare that vector; an empty vector
    /// is a distinct, explicitly declared zero-length operating point.
    pub x0: Option<Vec<f64>>,
    pub u0: Option<Vec<f64>>,
    /// Names of the states, inputs and outputs in matrix order, where OMC lists them.
    pub states: Vec<String>,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// File names OMC may use for the linear model of `class`: `linear_<Class>.mo`, with
/// dots in a qualified name replaced by underscores, and `linearized_model.mo`, which
/// OMC 1.27.1 writes.
pub fn candidate_files(directory: &Path, class: &str) -> Vec<PathBuf> {
    vec![
        directory.join(format!("linear_{}.mo", class.replace('.', "_"))),
        directory.join("linearized_model.mo"),
    ]
}

/// Read the dimensions, matrices and variable names from OMC's linear model text.
pub fn parse_linear_model(text: &str) -> Result<LinearModel, String> {
    let n = integer_parameter(text, "n")?;
    let m = integer_parameter(text, "m")?;
    let p = integer_parameter(text, "p")?;
    let declarations = operating_point_declarations(text)?;
    let x0 = operating_point_vector(&declarations, "x0", "n", n)?;
    let u0 = operating_point_vector(&declarations, "u0", "m", m)?;
    let a = matrix_parameter(text, "A", n, n)?;
    let b = matrix_parameter(text, "B", n, m)?;
    let c = matrix_parameter(text, "C", p, n)?;
    let d = matrix_parameter(text, "D", p, m)?;
    Ok(LinearModel {
        n,
        m,
        p,
        a,
        b,
        c,
        d,
        x0,
        u0,
        states: names(text, "x", n),
        inputs: names(text, "u", m),
        outputs: names(text, "y", p),
    })
}

/// Mask quoted contents and remove comments for declaration matching.
/// The generated format uses unquoted x0/u0 names. Do not accidentally report
/// values from a comment or a quoted description containing declaration text.
fn operating_point_declarations(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for next in chars.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
                out.push('\n');
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut depth = 1usize;
                while depth > 0 {
                    match chars.next() {
                        Some('/') if chars.peek() == Some(&'*') => {
                            chars.next();
                            depth += 1;
                        }
                        Some('*') if chars.peek() == Some(&'/') => {
                            chars.next();
                            depth -= 1;
                        }
                        Some(_) => {}
                        None => return Err("unterminated comment in linear model".into()),
                    }
                }
                out.push(' ');
            }
            quote @ ('"' | '\'') => {
                loop {
                    match chars.next() {
                        Some('\\') => {
                            chars.next();
                        }
                        Some(next) if next == quote => break,
                        Some(_) => {}
                        None => return Err("unterminated quoted token in linear model".into()),
                    }
                }
                // Keep the token boundaries: a string or quoted identifier is
                // not whitespace and cannot be part of a numeric expression.
                out.push(quote);
                out.push(quote);
            }
            _ => out.push(ch),
        }
    }
    Ok(out)
}

// Scope: numeric literal vectors and explicitly sized zeros/fill emitted by
// generated linear models, not a general Modelica expression evaluator.
fn operating_point_vector(
    declarations: &str,
    name: &str,
    dimension: &str,
    count: usize,
) -> Result<Option<Vec<f64>>, String> {
    const MAX_VALUES: usize = 1_000_000;
    let fail = |message: &str| format!("operating point `{name}`: {message}");
    let dimension_matches = |value: &str| {
        let value = value.trim();
        value == dimension || value.parse::<usize>() == Ok(count)
    };
    let number = |value: &str| {
        value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| fail("expected a finite numeric literal"))
    };
    let mut found = None;
    for (index, statement) in declarations.split(';').enumerate() {
        // The generated OMC artifact normally declares dimensions first. Also
        // accept a first vector declaration directly after the model header.
        let statement = statement.trim();
        let statement = if index == 0 && statement.starts_with("model ") {
            statement
                .split_once('\n')
                .map_or(statement, |(_, body)| body.trim_start())
        } else {
            statement
        };
        let Some(rest) = statement
            .trim()
            .strip_prefix("parameter")
            .filter(|s| s.starts_with(char::is_whitespace))
        else {
            continue;
        };
        let Some(rest) = rest
            .trim_start()
            .strip_prefix("Real")
            .filter(|s| s.starts_with(char::is_whitespace))
        else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix(name) else {
            continue;
        };
        if rest.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_') {
            continue; // a different variable, e.g. x0_extra
        }
        if found.is_some() {
            return Err(fail("duplicate declaration"));
        }
        if count > MAX_VALUES {
            return Err(fail("vector dimension exceeds the supported value limit"));
        }
        let (declared, rhs) = rest
            .trim_start()
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .ok_or_else(|| fail("missing vector dimension"))?;
        if !dimension_matches(declared) {
            return Err(fail("declaration dimension does not match the model"));
        }
        let rhs = rhs
            .trim_start()
            .strip_prefix('=')
            .ok_or_else(|| fail("missing vector value"))?
            .trim();
        // Modelica allows a description string after the binding. Only one
        // trailing double-quoted token is permitted; quoted identifiers and
        // strings inside the expression still fail numeric/shape checks.
        let rhs = rhs.strip_suffix("\"\"").map(str::trim_end).unwrap_or(rhs);
        let values = if let Some(body) = rhs.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            if body.trim().is_empty() {
                Vec::new()
            } else {
                body.split(',').map(number).collect::<Result<Vec<_>, _>>()?
            }
        } else if let Some(args) = rhs
            .strip_prefix("fill")
            .and_then(|s| s.trim_start().strip_prefix('('))
            .and_then(|s| s.strip_suffix(')'))
        {
            let (value, size) = args
                .split_once(',')
                .ok_or_else(|| fail("fill requires a value and one dimension"))?;
            if !dimension_matches(size) {
                return Err(fail("fill dimension does not match the model"));
            }
            vec![number(value)?; count]
        } else if let Some(size) = rhs
            .strip_prefix("zeros")
            .and_then(|s| s.trim_start().strip_prefix('('))
            .and_then(|s| s.strip_suffix(')'))
        {
            if !dimension_matches(size) {
                return Err(fail("zeros dimension does not match the model"));
            }
            vec![0.0; count]
        } else {
            return Err(fail("unsupported vector expression"));
        };
        if values.len() != count {
            return Err(fail("vector length does not match the model"));
        }
        found = Some(values);
    }
    Ok(found)
}

/// `parameter Integer NAME = VALUE`.
fn integer_parameter(text: &str, name: &str) -> Result<usize, String> {
    for statement in text.split(';') {
        let statement = statement.trim();
        let Some((_, rest)) = statement.split_once("parameter Integer ") else {
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        if lhs.trim() == name {
            let value = rhs.split('"').next().unwrap_or_default().trim();
            return value
                .parse()
                .map_err(|_| format!("`{name}` is not a whole number: `{value}`"));
        }
    }
    Err(format!(
        "the linear model does not declare `parameter Integer {name}`"
    ))
}

/// `parameter Real NAME[r, c] = [a, b; c, d]` or `= zeros(r, c)`.
fn matrix_parameter(
    text: &str,
    name: &str,
    rows: usize,
    columns: usize,
) -> Result<Vec<Vec<f64>>, String> {
    // Matrix literals contain `;` row separators, so the declaration is found by its
    // start and read up to the closing bracket instead of being split on `;`.
    let Some(start) = text
        .find(&format!("parameter Real {name}["))
        .or_else(|| text.find(&format!("parameter Real {name} [")))
    else {
        return Err(format!("the linear model does not declare matrix `{name}`"));
    };
    let declaration = &text[start..];
    let equals = declaration
        .find('=')
        .ok_or_else(|| format!("matrix `{name}` has no value"))?;
    let value = declaration[equals + 1..].trim_start();
    let zero = || vec![vec![0.0; columns]; rows];
    if value.starts_with("zeros(") || value.starts_with("fill(0") {
        return Ok(zero());
    }
    if !value.starts_with('[') {
        return Err(format!("matrix `{name}` has an unexpected value"));
    }
    let close = value
        .find(']')
        .ok_or_else(|| format!("matrix `{name}` is not closed"))?;
    let body = value[1..close].trim();
    if body.is_empty() {
        return Ok(zero());
    }
    let matrix = body
        .split(';')
        .map(|row| {
            row.split(',')
                .map(|entry| {
                    let entry = entry.trim();
                    entry
                        .parse::<f64>()
                        .map_err(|_| format!("matrix `{name}` has a non-numeric entry `{entry}`"))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()?;
    if rows == 0 || columns == 0 {
        return Ok(zero());
    }
    if matrix.len() != rows || matrix.iter().any(|row| row.len() != columns) {
        return Err(format!(
            "matrix `{name}` is not {rows} x {columns} as the linear model declares"
        ));
    }
    Ok(matrix)
}

/// Names OMC gives the entries of `x`, `u` or `y`, from declarations such as
/// `Real 'x_height' = x[1];`. Missing names are left out.
fn names(text: &str, vector: &str, count: usize) -> Vec<String> {
    let mut found = vec![None; count];
    for statement in text.split(';') {
        let statement = statement.trim();
        let Some(rest) = statement.strip_prefix("Real ") else {
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let rhs = rhs.trim();
        let Some(index) = rhs
            .strip_prefix(vector)
            .and_then(|rest| rest.strip_prefix('['))
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|index| index.trim().parse::<usize>().ok())
        else {
            continue;
        };
        let name = lhs.trim().trim_matches('\'');
        let name = name
            .strip_prefix(&format!("{vector}_"))
            .unwrap_or(name)
            .to_owned();
        if (1..=count).contains(&index) {
            found[index - 1] = Some(name);
        }
    }
    if found.iter().all(Option::is_some) {
        found.into_iter().flatten().collect()
    } else {
        Vec::new()
    }
}

/// `[a, b; c, d]`, as Modelica and Dymola print matrices.
pub fn format_matrix(matrix: &[Vec<f64>]) -> String {
    let rows: Vec<String> = matrix
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| format!("{value}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect();
    format!("[{}]", rows.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_ORDER: &str = "model linear_FirstOrder
  parameter Integer n = 1 \"number of states\";
  parameter Integer m = 0 \"number of inputs\";
  parameter Integer p = 0 \"number of outputs\";
  parameter Real x0[n] = {1};
  parameter Real u0[m] = fill(0.0, 0);

  parameter Real A[n, n] =
\t[-1];

  parameter Real B[n, m] = zeros(n, m);
  parameter Real C[p, n] = zeros(p, n);
  parameter Real D[p, m] = zeros(p, m);

  Real x[n](start=x0);
  input Real u[m];
  output Real y[p];

  Real 'x_x' = x[1];
equation
  der(x) = A * x + B * u;
  y = C * x + D * u;
end linear_FirstOrder;
";

    #[test]
    fn reads_a_first_order_model() {
        let model = parse_linear_model(FIRST_ORDER).unwrap();
        assert_eq!((model.n, model.m, model.p), (1, 0, 0));
        assert_eq!(model.a, [[-1.0]]);
        assert!(model.b.iter().all(Vec::is_empty) && model.b.len() == 1);
        assert!(model.c.is_empty() && model.d.is_empty());
        assert_eq!(model.states, ["x"]);
        assert_eq!(model.x0, Some(vec![1.0]));
        assert_eq!(model.u0, Some(vec![]));
        assert_eq!(format_matrix(&model.a), "[-1]");
    }

    #[test]
    fn reads_inputs_outputs_and_multi_row_matrices() {
        let text = "model linear_M
  parameter Integer n = 2;
  parameter Integer m = 1;
  parameter Integer p = 1;
  parameter Real A[n, n] =
\t[0, 1;
\t-2, -0.5];
  parameter Real B[n, m] =
\t[0;
\t1];
  parameter Real C[p, n] =
\t[1, 0];
  parameter Real D[p, m] =
\t[0];
  Real 'x_s' = x[1];
  Real 'x_v' = x[2];
  Real 'u_f' = u[1];
  Real 'y_pos' = y[1];
end linear_M;";
        let model = parse_linear_model(text).unwrap();
        assert_eq!(model.a, [[0.0, 1.0], [-2.0, -0.5]]);
        assert_eq!(model.b, [[0.0], [1.0]]);
        assert_eq!(model.c, [[1.0, 0.0]]);
        assert_eq!(model.d, [[0.0]]);
        assert_eq!(model.states, ["s", "v"]);
        assert_eq!(model.inputs, ["f"]);
        assert_eq!(model.outputs, ["pos"]);
        assert_eq!(format_matrix(&model.a), "[0, 1; -2, -0.5]");
    }

    #[test]
    fn operating_points_distinguish_missing_empty_and_explicit_values() {
        let absent = FIRST_ORDER
            .replace(
                "parameter Real x0[n] = {1};",
                "/* parameter Real x0[n] = {99}; */",
            )
            .replace(
                "parameter Real u0[m] = fill(0.0, 0);",
                "// parameter Real u0[m] = {99};",
            );
        let model = parse_linear_model(&absent).unwrap();
        assert_eq!(model.x0, None);
        assert_eq!(model.u0, None);
        let explicit = FIRST_ORDER
            .replace("{1}", "zeros(n)")
            .replace("fill(0.0, 0)", "{}");
        let model = parse_linear_model(&explicit).unwrap();
        assert_eq!(model.x0, Some(vec![0.0]));
        assert_eq!(model.u0, Some(vec![]));
    }

    #[test]
    fn operating_point_rejects_malformed_declarations_and_nonfinite_values() {
        for (old, replacement) in [
            ("x0[n]", "x0[m]"),
            ("{1}", "{1, 2}"),
            ("{1}", "{NaN}"),
            ("{1}", "{1e400}"),
            ("{1}", "fill(0, 2)"),
            ("{1}", "zeros(2)"),
            ("{1}", "unknown()"),
            ("{1};", "{1}; parameter Real x0[n] = {2};"),
        ] {
            let bad = FIRST_ORDER.replace(old, replacement);
            assert!(
                parse_linear_model(&bad).unwrap_err().contains("x0"),
                "{bad}"
            );
        }
    }

    #[test]
    fn wrong_shapes_and_missing_parts_are_errors() {
        let bad = FIRST_ORDER.replace("[-1]", "[-1, 2]");
        assert!(parse_linear_model(&bad).unwrap_err().contains("not 1 x 1"));
        let bad = FIRST_ORDER.replace("parameter Integer p = 0 \"number of outputs\";", "");
        assert!(parse_linear_model(&bad).unwrap_err().contains("Integer p"));
        assert_eq!(
            candidate_files(Path::new("/w"), "Pkg.M")[0],
            Path::new("/w/linear_Pkg_M.mo")
        );
    }
}
