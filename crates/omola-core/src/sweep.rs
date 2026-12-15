//! Parameter sweeps: value lists, their Cartesian product and run labels.
//!
//! The GUI's Sweep Parameters dialog and `omola sweep` share these rules, so a sweep
//! asks for the same runs, in the same order, wherever it is started.

/// Default upper bound on the number of runs in one sweep.
pub const DEFAULT_RUN_LIMIT: usize = 100;

/// Parse a value list: `1, 2, 3` (comma-separated numbers) or `from:to:points`
/// (`points` evenly spaced values from `from` to `to`, both included).
pub fn parse_values(text: &str) -> Result<Vec<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("enter values such as 1, 2, 3 or a range from:to:points such as 0:1:5".into());
    }
    if text.contains(':') {
        let parts: Vec<&str> = text.split(':').map(str::trim).collect();
        let [from, to, points] = parts[..] else {
            return Err(format!("`{text}` is not a range from:to:points"));
        };
        let number = |part: &str| {
            part.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("`{part}` in `{text}` is not a finite number"))
        };
        let (from, to) = (number(from)?, number(to)?);
        let points: usize = points
            .parse()
            .map_err(|_| format!("the number of points in `{text}` must be a whole number"))?;
        if points > DEFAULT_RUN_LIMIT {
            return Err(format!(
                "the range `{text}` has more than {DEFAULT_RUN_LIMIT} points"
            ));
        }
        if points < 2 || from == to {
            return Err(format!(
                "the range `{text}` needs two different ends and at least 2 points"
            ));
        }
        let step = (to - from) / (points - 1) as f64;
        let mut values: Vec<f64> = (0..points).map(|i| from + step * i as f64).collect();
        values[points - 1] = to;
        return Ok(values);
    }
    let values = text
        .split(',')
        .map(str::trim)
        .map(|part| {
            part.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("`{part}` is not a finite number"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = values.clone();
    seen.sort_by(f64::total_cmp);
    seen.dedup();
    if seen.len() != values.len() {
        return Err(format!("`{text}` repeats a value"));
    }
    Ok(values)
}

/// Every combination of the parameters' values, the last parameter changing fastest.
///
/// Fails before any run starts when a name repeats, a list is empty, or the number of
/// runs exceeds `limit`.
pub fn combinations(
    parameters: &[(String, Vec<f64>)],
    limit: usize,
) -> Result<Vec<Vec<(String, f64)>>, String> {
    if parameters.is_empty() {
        return Err("give at least one parameter to sweep".into());
    }
    let mut names: Vec<&str> = parameters.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("each parameter can be swept only once".into());
    }
    if let Some((name, _)) = parameters.iter().find(|(_, values)| values.is_empty()) {
        return Err(format!("parameter `{name}` has no values"));
    }
    let total = parameters
        .iter()
        .try_fold(1usize, |total, (_, values)| total.checked_mul(values.len()))
        .unwrap_or(usize::MAX);
    if total > limit {
        return Err(format!(
            "the sweep would start {} runs, more than the limit of {limit}; use fewer values",
            if total == usize::MAX {
                "too many".to_owned()
            } else {
                total.to_string()
            }
        ));
    }
    let mut runs: Vec<Vec<(String, f64)>> = vec![Vec::new()];
    for (name, values) in parameters {
        runs = runs
            .into_iter()
            .flat_map(|run| {
                values.iter().map(move |value| {
                    let mut run = run.clone();
                    run.push((name.clone(), *value));
                    run
                })
            })
            .collect();
    }
    Ok(runs)
}

/// Short text of a sweep value (`0.7`, not `0.7000000000000001`).
pub fn value_text(value: f64) -> String {
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" || text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// `a=1, b=0.5`: the parameter values of one run, for labels.
pub fn run_label(run: &[(String, f64)]) -> String {
    run.iter()
        .map(|(name, value)| format!("{name}={}", value_text(*value)))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_lists_and_ranges_are_parsed() {
        assert_eq!(parse_values("1, 2,3").unwrap(), [1.0, 2.0, 3.0]);
        assert_eq!(parse_values("0:1:5").unwrap(), [0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(parse_values(" -1 : 1 : 2 ").unwrap(), [-1.0, 1.0]);
        for (text, message) in [
            ("", "enter values"),
            ("1, x", "`x` is not a finite number"),
            ("1, 1", "repeats a value"),
            ("0:1", "not a range"),
            ("0:1:1", "at least 2 points"),
            ("1:1:3", "two different ends"),
            ("0:1:2.5", "whole number"),
            ("inf, 1", "not a finite number"),
        ] {
            let error = parse_values(text).unwrap_err();
            assert!(error.contains(message), "{text}: {error}");
        }
    }

    #[test]
    fn combinations_are_the_product_with_the_last_parameter_fastest() {
        let runs = combinations(
            &[
                ("a".into(), vec![1.0, 2.0]),
                ("b".into(), vec![0.1, 0.2, 0.3]),
            ],
            DEFAULT_RUN_LIMIT,
        )
        .unwrap();
        assert_eq!(runs.len(), 6);
        assert_eq!(run_label(&runs[0]), "a=1, b=0.1");
        assert_eq!(run_label(&runs[1]), "a=1, b=0.2");
        assert_eq!(run_label(&runs[5]), "a=2, b=0.3");
    }

    #[test]
    fn limits_and_bad_parameter_sets_fail_before_running() {
        let many: Vec<f64> = (0..11).map(f64::from).collect();
        let error = combinations(
            &[("a".into(), many.clone()), ("b".into(), many)],
            DEFAULT_RUN_LIMIT,
        )
        .unwrap_err();
        assert!(
            error.contains("121 runs, more than the limit of 100"),
            "{error}"
        );
        assert!(combinations(&[], 10).unwrap_err().contains("at least one"));
        let twice = [("a".into(), vec![1.0]), ("a".into(), vec![2.0])];
        assert!(combinations(&twice, 10).unwrap_err().contains("only once"));
        assert!(combinations(&[("a".into(), vec![])], 10)
            .unwrap_err()
            .contains("no values"));
    }

    #[test]
    fn value_text_is_short() {
        assert_eq!(value_text(0.1 + 0.2), "0.3");
        assert_eq!(value_text(-2.0), "-2");
        assert_eq!(value_text(-0.0000001), "0");
        assert_eq!(value_text(10.0), "10");
    }
}
