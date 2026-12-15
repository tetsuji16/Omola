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
        states: names(text, "x", n),
        inputs: names(text, "u", m),
        outputs: names(text, "y", p),
    })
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
