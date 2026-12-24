//! Parameter sweeps: value lists, their Cartesian product and run labels.
//!
//! The GUI's Sweep Parameters dialog and `omola sweep` share these rules, so a sweep
//! asks for the same runs, in the same order, wherever it is started.

use num_bigint::{BigInt, BigUint, Sign};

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
        // Interpolate the exact binary64 endpoints as rational numbers,
        // rather than overflowing `to-from` or double-rounding subnormals.
        // The denominator is at most 99 and each integer numerator is
        // bounded by binary64's exponent range plus seven weight bits.
        let first = binary64_units(from);
        let last = binary64_units(to);
        let denominator = (points - 1) as u32;
        let mut values = Vec::with_capacity(points);
        values.push(from);
        for index in 1..denominator {
            values.push(interpolate(&first, &last, index, denominator));
        }
        values.push(to);
        if !values.iter().all(|v| v.is_finite())
            || values.windows(2).any(|pair| {
                if from < to {
                    pair[0] >= pair[1]
                } else {
                    pair[0] <= pair[1]
                }
            })
        {
            return Err(format!("the range `{text}` cannot represent {points} distinct ordered binary64 points; use fewer points or wider endpoints"));
        }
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
    finite_unique(&values).map_err(|reason| format!("`{text}` {reason}"))?;
    Ok(values)
}

/// Represent a finite binary64 exactly as a signed integer in units of
/// 2^-1074 (the least positive subnormal). Exponent shifts are <=2045.
fn binary64_units(value: f64) -> BigInt {
    debug_assert!(value.is_finite());
    let bits = value.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as usize;
    let fraction = bits & ((1u64 << 52) - 1);
    let (significand, shift) = if exponent == 0 {
        (fraction, 0)
    } else {
        ((1u64 << 52) | fraction, exponent - 1)
    };
    let sign = if value.is_sign_negative() {
        Sign::Minus
    } else {
        Sign::Plus
    };
    BigInt::from_biguint(sign, BigUint::from(significand) << shift)
}

/// Correctly round the exact weighted rational to nearest binary64, ties
/// to even. Divide by the unit spacing at the result's magnitude, and
/// compare the exact remainder with half that spacing before packing bits.
/// This also handles subnormal results and cancellation without a float
/// intermediate or a second rounding.
fn interpolate(from: &BigInt, to: &BigInt, index: u32, denominator: u32) -> f64 {
    let numerator = from * (denominator - index) + to * index;
    let negative = numerator.sign() == Sign::Minus;
    let magnitude = numerator.magnitude();
    let divisor = BigUint::from(denominator);
    let integer_units = magnitude / &divisor;
    let mut shift = integer_units.bits().saturating_sub(53) as usize;
    let quantum = divisor << shift;
    let digits = (magnitude / &quantum).to_u64_digits();
    debug_assert!(digits.len() <= 1);
    let mut significand = digits.first().copied().unwrap_or(0);
    let doubled_remainder = (magnitude % &quantum) << 1usize;
    if doubled_remainder > quantum || (doubled_remainder == quantum && significand & 1 != 0) {
        significand += 1;
    }
    if significand == 1u64 << 53 {
        significand >>= 1;
        shift += 1;
    }
    let bits = if significand < 1u64 << 52 {
        debug_assert_eq!(shift, 0);
        significand
    } else {
        // Convex interpolation of finite endpoints cannot round above MAX.
        debug_assert!(shift < 2046);
        (((shift + 1) as u64) << 52) | (significand - (1u64 << 52))
    };
    f64::from_bits(bits | if negative { 1u64 << 63 } else { 0 })
}

fn finite_unique(values: &[f64]) -> Result<(), &'static str> {
    if values.iter().any(|value| !value.is_finite()) {
        return Err("contains a non-finite value");
    }
    let mut seen = values.to_vec();
    seen.sort_by(f64::total_cmp);
    seen.dedup();
    if seen.len() != values.len() {
        return Err("repeats a value");
    }
    Ok(())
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
    for (name, values) in parameters {
        finite_unique(values).map_err(|reason| format!("parameter `{name}` {reason}"))?;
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

/// Short, round-trip binary64 text for labels. Ordinary values remain
/// readable; tiny/huge values use scientific notation rather than being
/// rounded to a different value or an impractically long fixed decimal.
pub fn value_text(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let magnitude = value.abs();
    if !(1e-6..1e12).contains(&magnitude) {
        format!("{value:e}")
    } else {
        value.to_string()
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
    fn exact_binary64_ranges_preserve_extremes_subnormals_and_direction() {
        let max = f64::MAX;
        let min = f64::from_bits(1);
        for (from, to, expected) in [
            (-max, max, vec![-max, -max / 2.0, 0.0, max / 2.0, max]),
            (max, -max, vec![max, max / 2.0, 0.0, -max / 2.0, -max]),
            (
                min,
                min * 5.0,
                vec![min, min * 2.0, min * 3.0, min * 4.0, min * 5.0],
            ),
            (
                min * 5.0,
                min,
                vec![min * 5.0, min * 4.0, min * 3.0, min * 2.0, min],
            ),
            (0.0, min * 5.0, vec![0.0, min * 2.0, min * 5.0]), // halfway ties-to-even
            (-min * 5.0, 0.0, vec![-min * 5.0, -min * 2.0, 0.0]),
            (
                -min * 2.0,
                min * 2.0,
                vec![-min * 2.0, -min, 0.0, min, min * 2.0],
            ),
            (-min * 2.0, min, vec![-min * 2.0, -0.0, min]),
            (0.5, 0.9, vec![0.5, 0.7, 0.9]),
        ] {
            let specification = format!("{from:e}:{to:e}:{}", expected.len());
            let actual = parse_values(&specification).unwrap();
            assert_eq!(
                actual.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                "{specification}"
            );
            for value in actual {
                assert_eq!(
                    value_text(value).parse::<f64>().unwrap().to_bits(),
                    value.to_bits()
                );
            }
        }
        let next = 1.0f64.next_up();
        for specification in [
            format!("1:{next}:3"),
            format!("{next}:1:3"),
            format!("0:{min:e}:3"),
            format!("{min:e}:0:3"),
        ] {
            assert!(
                parse_values(&specification)
                    .unwrap_err()
                    .contains("distinct ordered binary64 points"),
                "{specification}"
            );
        }
        let negative_zero = parse_values("-0:1:2").unwrap();
        assert_eq!(negative_zero[0].to_bits(), (-0.0f64).to_bits());
        assert_eq!(value_text(negative_zero[0]), "-0");
        assert_eq!(value_text(0.0), "0");
        let distinct = [1.0, next, 1.0f64.next_down(), min, -min, max, -max];
        let labels = distinct
            .iter()
            .map(|&value| value_text(value))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(labels.len(), distinct.len());
        for value in distinct {
            assert_eq!(
                value_text(value).parse::<f64>().unwrap().to_bits(),
                value.to_bits()
            );
        }
    }

    #[test]
    fn combinations_reject_nonfinite_or_repeated_values_from_any_caller() {
        for values in [
            vec![0.0, -0.0],
            vec![1.0, 1.0],
            vec![1.0, f64::INFINITY],
            vec![f64::NAN],
        ] {
            assert!(combinations(&[("p".into(), values)], 100).is_err());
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
        assert_eq!(value_text(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(value_text(-2.0), "-2");
        assert_eq!(value_text(-0.0000001), "-1e-7");
        assert_eq!(value_text(10.0), "10");
    }
}
