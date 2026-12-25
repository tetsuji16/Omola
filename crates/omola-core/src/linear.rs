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
    let masked = operating_point_declarations(text)?;
    let declarations = declaration_statements(&masked)?;
    let n = integer_parameter(&declarations, "n")?;
    let m = integer_parameter(&declarations, "m")?;
    let p = integer_parameter(&declarations, "p")?;
    // Account for both dense cells and row vectors (including zero-column
    // matrices), as well as names/operating vectors. Reject before allocation.
    const MAX_VALUES: usize = 1_000_000;
    let dimensions = n.checked_add(m).and_then(|x| x.checked_add(p));
    let cells = [(n, n), (n, m), (p, n), (p, m)]
        .into_iter()
        .try_fold(0usize, |sum, (rows, cols)| {
            sum.checked_add(rows.checked_mul(cols)?)
        });
    let row_vectors = n.checked_add(p).and_then(|sum| sum.checked_mul(2));
    if dimensions.is_none_or(|size| size > MAX_VALUES)
        || cells.is_none_or(|size| size > MAX_VALUES)
        || row_vectors.is_none_or(|size| size > MAX_VALUES)
    {
        return Err("linear model dimensions exceed the supported allocation limit".into());
    }
    let x0 = operating_point_vector(&declarations, "x0", "n", n)?;
    let u0 = operating_point_vector(&declarations, "u0", "m", m)?;
    let a = matrix_parameter(&declarations, "A", ("n", n), ("n", n))?;
    let b = matrix_parameter(&declarations, "B", ("n", n), ("m", m))?;
    let c = matrix_parameter(&declarations, "C", ("p", p), ("n", n))?;
    let d = matrix_parameter(&declarations, "D", ("p", p), ("m", m))?;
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
        states: names(&declarations, "x", n)?,
        inputs: names(&declarations, "u", m)?,
        outputs: names(&declarations, "y", p)?,
    })
}

/// Mask string contents and remove comments for declaration matching. Preserve
/// quoted identifier spelling for real generated aliases, while statement
/// splitting treats each quoted token as opaque.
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
                out.push(quote);
                loop {
                    match chars.next() {
                        Some('\\') => {
                            let escaped = chars
                                .next()
                                .ok_or("unterminated quoted token in linear model")?;
                            if quote == '\'' {
                                out.push('\\');
                                out.push(escaped);
                            }
                        }
                        Some(next) if next == quote => break,
                        Some(next) if quote == '\'' => out.push(next),
                        Some(_) => {}
                        None => return Err("unterminated quoted token in linear model".into()),
                    }
                }
                // Keep boundaries, including strings masked to two quotes:
                // neither kind can become whitespace in a numeric expression.
                out.push(quote);
            }
            _ => out.push(ch),
        }
    }
    Ok(out)
}

/// Split declarations only at top-level semicolons: matrix literals contain
/// row separators, and quote tokens may contain arbitrary delimiter characters.
fn declaration_statements(text: &str) -> Result<Vec<&str>, String> {
    let mut delimiters = Vec::new();
    let mut start = 0;
    let mut statements = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            quote @ ('"' | '\'') => {
                let end = quoted_token_end(&text[index..], quote)
                    .ok_or("unterminated quoted token in linear model")?
                    + index;
                while chars.peek().is_some_and(|(i, _)| *i < end) {
                    chars.next();
                }
            }
            '(' => delimiters.push(')'),
            '[' => delimiters.push(']'),
            '{' => delimiters.push('}'),
            ')' | ']' | '}' if delimiters.pop() != Some(ch) => {
                return Err("unbalanced delimiter in linear model".into());
            }
            ';' if delimiters.is_empty() => {
                let statement = text[start..index].trim();
                let statement = if statements.is_empty() && statement.starts_with("model ") {
                    statement
                        .split_once('\n')
                        .map_or(statement, |(_, body)| body.trim_start())
                } else {
                    statement
                };
                statements.push(statement);
                start = index + 1;
            }
            _ => {}
        }
    }
    if !delimiters.is_empty() || !text[start..].trim().is_empty() {
        return Err("unterminated declaration in linear model".into());
    }
    Ok(statements)
}

/// Return exactly one parameter declaration, ignoring unrelated identifiers.
fn parameter<'a>(
    declarations: &[&'a str],
    kind: &str,
    name: &str,
) -> Result<Option<&'a str>, String> {
    let mut found = None;
    for statement in declarations {
        let Some(rest) = statement
            .strip_prefix("parameter")
            .filter(|s| s.starts_with(char::is_whitespace))
            .and_then(|s| s.trim_start().strip_prefix(kind))
            .filter(|s| s.starts_with(char::is_whitespace))
            .and_then(|s| s.trim_start().strip_prefix(name))
        else {
            continue;
        };
        if rest.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_') {
            continue;
        }
        if found.replace(rest.trim_start()).is_some() {
            return Err(format!("duplicate declaration for `{name}`"));
        }
    }
    Ok(found)
}

fn without_description(value: &str) -> &str {
    value
        .strip_suffix("\"\"")
        .map(str::trim_end)
        .unwrap_or(value)
}

fn dimension_matches(value: &str, symbol: &str, count: usize) -> bool {
    let value = value.trim();
    value == symbol || value.parse::<usize>() == Ok(count)
}

// Scope: numeric literal vectors and explicitly sized zeros/fill emitted by
// generated linear models, not a general Modelica expression evaluator.
fn operating_point_vector(
    declarations: &[&str],
    name: &str,
    dimension: &str,
    count: usize,
) -> Result<Option<Vec<f64>>, String> {
    let fail = |message: &str| format!("operating point `{name}`: {message}");
    let number = |value: &str| {
        value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| fail("expected a finite numeric literal"))
    };
    let Some(rest) = parameter(declarations, "Real", name)? else {
        return Ok(None);
    };
    let (declared, rhs) = rest
        .trim_start()
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .ok_or_else(|| fail("missing vector dimension"))?;
    if !dimension_matches(declared, dimension, count) {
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
    let rhs = without_description(rhs);
    let values = if let Some(body) = rhs.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        if body.trim().is_empty() {
            Vec::new()
        } else {
            let mut values = Vec::new();
            for entry in body.split(',') {
                if values.len() >= count {
                    return Err(fail("vector length does not match the model"));
                }
                values.push(number(entry)?);
            }
            values
        }
    } else if let Some(args) = rhs
        .strip_prefix("fill")
        .and_then(|s| s.trim_start().strip_prefix('('))
        .and_then(|s| s.strip_suffix(')'))
    {
        let (value, size) = args
            .split_once(',')
            .ok_or_else(|| fail("fill requires a value and one dimension"))?;
        if !dimension_matches(size, dimension, count) {
            return Err(fail("fill dimension does not match the model"));
        }
        vec![number(value)?; count]
    } else if let Some(size) = rhs
        .strip_prefix("zeros")
        .and_then(|s| s.trim_start().strip_prefix('('))
        .and_then(|s| s.strip_suffix(')'))
    {
        if !dimension_matches(size, dimension, count) {
            return Err(fail("zeros dimension does not match the model"));
        }
        vec![0.0; count]
    } else {
        return Err(fail("unsupported vector expression"));
    };
    if values.len() != count {
        return Err(fail("vector length does not match the model"));
    }
    Ok(Some(values))
}

/// `parameter Integer NAME = VALUE`.
fn integer_parameter(declarations: &[&str], name: &str) -> Result<usize, String> {
    let rest = parameter(declarations, "Integer", name)?
        .ok_or_else(|| format!("the linear model does not declare `parameter Integer {name}`"))?;
    let value = rest
        .strip_prefix('=')
        .map(str::trim)
        .map(without_description)
        .ok_or_else(|| format!("missing value for `{name}`"))?;
    value
        .parse()
        .map_err(|_| format!("`{name}` is not a whole number: `{value}`"))
}

/// Read precisely the declared matrix shape and finite literal entries, or a
/// generated zeros/fill expression with matching dimensions.
fn matrix_parameter(
    declarations: &[&str],
    name: &str,
    (row_symbol, rows): (&str, usize),
    (column_symbol, columns): (&str, usize),
) -> Result<Vec<Vec<f64>>, String> {
    let fail = |message: &str| format!("matrix `{name}`: {message}");
    let rest = parameter(declarations, "Real", name)?.ok_or_else(|| fail("missing declaration"))?;
    let (declared, rhs) = rest
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .ok_or_else(|| fail("missing declared dimensions"))?;
    let check_dimensions = |dimensions: &str| {
        let (r, c) = dimensions
            .split_once(',')
            .ok_or_else(|| fail("expected two dimensions"))?;
        if !dimension_matches(r, row_symbol, rows) || !dimension_matches(c, column_symbol, columns)
        {
            return Err(fail("dimensions do not match the model"));
        }
        Ok(())
    };
    check_dimensions(declared)?;
    let rhs = rhs
        .trim_start()
        .strip_prefix('=')
        .map(str::trim)
        .map(without_description)
        .ok_or_else(|| fail("missing value"))?;
    let number = |value: &str| {
        value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| fail("expected a finite numeric literal"))
    };
    let call = |function: &str| {
        rhs.strip_prefix(function)
            .and_then(|s| s.trim_start().strip_prefix('('))
            .and_then(|s| s.strip_suffix(')'))
    };
    if let Some(args) = call("zeros") {
        check_dimensions(args)?;
        return Ok(vec![vec![0.0; columns]; rows]);
    }
    if let Some(args) = call("fill") {
        let (value, dims) = args
            .split_once(',')
            .ok_or_else(|| fail("fill requires a value and two dimensions"))?;
        let value = number(value)?;
        check_dimensions(dims)?;
        return Ok(vec![vec![value; columns]; rows]);
    }
    let body = rhs
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| fail("unsupported matrix expression"))?
        .trim();
    if body.is_empty() && (rows == 0 || columns == 0) {
        return Ok(vec![vec![]; rows]);
    }
    let shape_error =
        || format!("matrix `{name}` is not {rows} x {columns} as the linear model declares");
    let mut matrix = Vec::new();
    for row in body.split(';') {
        if matrix.len() >= rows {
            return Err(shape_error());
        }
        let mut values = Vec::new();
        for entry in row.split(',') {
            if values.len() >= columns {
                return Err(shape_error());
            }
            values.push(number(entry)?);
        }
        if values.len() != columns {
            return Err(shape_error());
        }
        matrix.push(values);
    }
    if matrix.len() != rows {
        return Err(shape_error());
    }
    Ok(matrix)
}

/// Byte offset immediately following an entire quoted token.
fn quoted_token_end(text: &str, quote: char) -> Option<usize> {
    let mut chars = text.char_indices();
    if chars.next()?.1 != quote {
        return None;
    }
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            chars.next()?;
        } else if ch == quote {
            return Some(index + ch.len_utf8());
        }
    }
    None
}

/// Recognize exactly a single bracketed vector reference, not an arbitrary
/// expression such as x[1] + x[2]. The shared lexical pass has already
/// validated balanced brackets and quote tokens.
fn direct_alias_subscript<'a>(rhs: &'a str, vector: &str) -> Option<&'a str> {
    let subscript = rhs.strip_prefix(vector)?.trim_start();
    if !subscript.starts_with('[') {
        return None;
    }
    let mut nesting = 0;
    let mut chars = subscript.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            quote @ ('"' | '\'') => {
                let end = index + quoted_token_end(&subscript[index..], quote)?;
                while chars.peek().is_some_and(|(i, _)| *i < end) {
                    chars.next();
                }
            }
            '[' => nesting += 1,
            ']' => {
                nesting -= 1;
                if nesting == 0 {
                    return subscript[index + 1..]
                        .trim()
                        .is_empty()
                        .then_some(&subscript[1..index]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Names OMC supplies in direct Real alias declarations. Incomplete names
/// are unavailable; invalid, duplicate or out-of-range direct alias indices are
/// errors, not a last-wins mapping.
fn names(declarations: &[&str], vector: &str, count: usize) -> Result<Vec<String>, String> {
    let mut found = vec![None; count];
    let mut seen = std::collections::HashSet::new();
    let prefix = format!("{vector}_");
    for statement in declarations {
        let Some(rest) = statement
            .strip_prefix("Real")
            .filter(|s| s.starts_with(char::is_whitespace))
            .map(str::trim_start)
        else {
            continue;
        };
        // Parse the identifier before looking for '=', which can itself be a
        // character inside a genuine quoted identifier.
        let (name, rest) = if rest.starts_with('\'') {
            let end = quoted_token_end(rest, '\'').ok_or("unterminated alias identifier")?;
            (&rest[1..end - 1], &rest[end..])
        } else {
            let end = rest
                .find(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .unwrap_or(rest.len());
            if end == 0 {
                continue;
            }
            (&rest[..end], &rest[end..])
        };
        let Some(rhs) = rest
            .trim_start()
            .strip_prefix('=')
            .map(str::trim)
            .map(without_description)
        else {
            continue;
        };
        let Some(subscript) = direct_alias_subscript(rhs, vector) else {
            continue;
        };
        let subscript = subscript.trim();
        let index = subscript
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| subscript.parse::<usize>().ok())
            .flatten()
            .ok_or_else(|| format!("invalid literal alias index for {vector}[{subscript}]"))?;
        let name = name.strip_prefix(&prefix).unwrap_or(name);
        if !(1..=count).contains(&index)
            || name.is_empty()
            || found[index - 1].is_some()
            || !seen.insert(name)
        {
            return Err(format!(
                "ambiguous or out-of-range alias for {vector}[{index}]"
            ));
        }
        found[index - 1] = Some(name.to_owned());
    }
    if found.iter().all(Option::is_some) {
        Ok(found.into_iter().flatten().collect())
    } else {
        Ok(Vec::new())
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
        let bad = text.replace("Real 'x_v' = x[2];", "Real x_s = x[2];");
        assert!(parse_linear_model(&bad).unwrap_err().contains("ambiguous"));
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
    fn generated_matrix_forms_keep_exact_shapes_and_finite_values() {
        let text = FIRST_ORDER
            .replace("[-1]", "fill(-2.5, n, n) \"state matrix\"")
            .replace("zeros(n, m)", "[]")
            .replace("zeros(p, n)", "fill(0.0, p, n)");
        let model = parse_linear_model(&text).unwrap();
        assert_eq!(model.a, [[-2.5]]);
        assert_eq!(model.b, vec![Vec::<f64>::new()]);
        assert!(model.c.is_empty() && model.d.is_empty());
        let text = FIRST_ORDER.replace("[-1]", "[/* row */ -1]");
        assert_eq!(parse_linear_model(&text).unwrap().a, [[-1.0]]);
        let bad = FIRST_ORDER.replace("zeros(n, m)", "[1]");
        assert!(parse_linear_model(&bad).is_err());
        let bad = FIRST_ORDER.replace("[-1]", "[]");
        assert!(parse_linear_model(&bad).is_err());
    }

    #[test]
    fn allocation_budget_checks_fail_before_constructing_dense_matrices() {
        for (n, m, p) in [(1001, 0, 0), (0, 0, 500001), (usize::MAX, 1, 1)] {
            let bad = FIRST_ORDER
                .replace("n = 1", &format!("n = {n}"))
                .replace("m = 0", &format!("m = {m}"))
                .replace("p = 0", &format!("p = {p}"));
            assert!(parse_linear_model(&bad)
                .unwrap_err()
                .contains("allocation limit"));
        }
    }

    #[test]
    fn alias_names_preserve_quoted_identifier_boundaries_and_reject_duplicate_labels() {
        let text = FIRST_ORDER.replace(
            "Real 'x_x' = x[1];",
            r#"Real 'x_a\'b;[=]' = x[1] "description";"#,
        );
        assert_eq!(parse_linear_model(&text).unwrap().states, [r"a\'b;[=]"]);
        let text = FIRST_ORDER.replace("Real 'x_x' = x[1];", "/* Real 'x_WRONG' = x[1]; */");
        assert!(parse_linear_model(&text).unwrap().states.is_empty());
        let text = FIRST_ORDER.replace("Real 'x_x' = x[1];", "Real x_x = x[1];");
        assert_eq!(parse_linear_model(&text).unwrap().states, ["x"]);
    }

    #[test]
    fn direct_alias_indices_are_validated_before_name_collection() {
        for index in [
            "-1",
            "+1",
            "18446744073709551616",
            "",
            "n",
            "1+0",
            "x[1]",
            "'quoted]'",
            "1,2",
        ] {
            let text =
                FIRST_ORDER.replace("equation", &format!("Real 'x_bad' = x[{index}];\nequation"));
            assert!(
                parse_linear_model(&text)
                    .unwrap_err()
                    .contains("invalid literal alias index"),
                "{index}"
            );
        }
        let text = FIRST_ORDER.replace("equation", "Real derived = x[1] + x[1];\nequation");
        assert_eq!(parse_linear_model(&text).unwrap().states, ["x"]);
        let text = FIRST_ORDER.replace("x[1];", "x [ 1 ];");
        assert_eq!(parse_linear_model(&text).unwrap().states, ["x"]);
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
