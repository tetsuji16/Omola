//! A geometric edit owns only the authored Line.points expression, not the
//! connect equation or its description and other annotation fields.

use super::{validate, xy, EditOp};
use std::ops::Range;

type Token = (String, usize, usize);

fn value(tokens: &[Token], index: usize) -> Option<&str> {
    tokens.get(index).map(|token| token.0.as_str())
}

// Find the matching closing delimiter; the lexer already keeps quoted
// identifiers/strings opaque and excludes comments.
fn closing(tokens: &[Token], start: usize) -> Option<usize> {
    let mut stack = Vec::new();
    for (i, (token, _, _)) in tokens.iter().enumerate().skip(start) {
        match token.as_str() {
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop()? != token {
                    return None;
                }
                if stack.is_empty() {
                    return Some(i);
                }
            }
            _ if i == start => return None,
            _ => {}
        }
    }
    None
}

fn arguments(tokens: &[Token], open: usize, close: usize) -> Option<Vec<Range<usize>>> {
    let mut result = Vec::new();
    let mut start = open + 1;
    let mut i = start;
    while i < close {
        match value(tokens, i)? {
            "(" | "[" | "{" => i = closing(tokens, i)?,
            ")" | "]" | "}" => return None,
            "," => {
                if i == start {
                    return None;
                }
                result.push(start..i);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if i != close {
        return None;
    }
    if start < close {
        result.push(start..close);
    } else if start != open + 1 {
        return None;
    }
    Some(result)
}

fn name_text(tokens: &[Token], range: Range<usize>) -> String {
    tokens[range].iter().map(|t| t.0.as_str()).collect()
}

// Accept only a literal array of finite 2D points (not expressions, macros,
// or comments inside the replaced geometry). The rest of Line is untouched.
fn literal_points(text: &str) -> Option<Vec<[f64; 2]>> {
    let mut rest = text.trim().strip_prefix('{')?;
    let mut points = Vec::new();
    loop {
        let pair = rest.trim_start().strip_prefix('{')?;
        let (pair, tail) = pair.split_once('}')?;
        let (x, y) = pair.split_once(',')?;
        let point = [x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?];
        if !point.iter().all(|v| v.is_finite()) {
            return None;
        }
        points.push(point);
        rest = tail.trim_start();
        if let Some(tail) = rest.strip_prefix(',') {
            rest = tail;
        } else {
            return (points.len() >= 2
                && rest
                    .strip_prefix('}')
                    .is_some_and(|tail| tail.trim().is_empty()))
            .then_some(points);
        }
    }
}

fn points_range(
    tokens: &[Token],
    close_connect: usize,
    source: &str,
) -> Option<(Range<usize>, Vec<[f64; 2]>)> {
    let mut i = close_connect + 1;
    // An optional Modelica description can consist of concatenated strings.
    if value(tokens, i).is_some_and(|s| s.starts_with('"')) {
        i += 1;
        while value(tokens, i) == Some("+") {
            i += 1;
            if !value(tokens, i).is_some_and(|s| s.starts_with('"')) {
                return None;
            }
            i += 1;
        }
    }
    if value(tokens, i) != Some("annotation") || value(tokens, i + 1) != Some("(") {
        return None;
    }
    let open = i + 1;
    let close = closing(tokens, open)?;
    if value(tokens, close + 1) != Some(";") {
        return None;
    }
    let lines: Vec<_> = arguments(tokens, open, close)?
        .into_iter()
        .filter(|r| value(tokens, r.start) == Some("Line"))
        .collect();
    if lines.len() != 1 {
        return None;
    }
    let line = &lines[0];
    let line_open = line.start + 1;
    if value(tokens, line_open) != Some("(") {
        return None;
    }
    let line_close = closing(tokens, line_open)?;
    if line_close + 1 != line.end {
        return None;
    }
    let points: Vec<_> = arguments(tokens, line_open, line_close)?
        .into_iter()
        .filter(|r| value(tokens, r.start) == Some("points"))
        .collect();
    if points.len() != 1 {
        return None;
    }
    let field = &points[0];
    if value(tokens, field.start + 1) != Some("=") || field.start + 2 >= field.end {
        return None;
    }
    let range = tokens[field.start + 2].1..tokens[field.end - 1].2;
    let points = literal_points(&source[range.clone()])?;
    Some((range, points))
}

#[derive(Debug)]
struct Clause {
    from: String,
    to: String,
    close: usize,
    direct: bool,
}

// Scan only the target class's own equations. Descendant class ranges are
// omitted before this pass. Structured equations are deliberately not edited:
// a flattened instance can represent multiple dynamic connect equations.
fn clauses(tokens: &[Token]) -> Result<Vec<Clause>, String> {
    let mut found = Vec::new();
    let mut equation = false;
    let mut at_statement = false;
    let mut controls: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let t = value(tokens, i).unwrap();
        if matches!(t, "(" | "[" | "{") {
            i = closing(tokens, i).ok_or("unbalanced class source")? + 1;
            at_statement = false;
            continue;
        }
        if controls.is_empty() && matches!(t, "equation" | "algorithm" | "public" | "protected") {
            equation = t == "equation"
                && i.checked_sub(1).and_then(|p| value(tokens, p)) != Some("initial");
            at_statement = equation;
        } else if equation
            && t == "end"
            && value(tokens, i + 1).is_some_and(|v| matches!(v, "if" | "for" | "when" | "while"))
        {
            let end = value(tokens, i + 1).unwrap();
            if controls.pop() != Some(end) {
                return Err("unbalanced structured equation".into());
            }
            i += 1;
            at_statement = false;
        } else if equation && at_statement && matches!(t, "if" | "for" | "when" | "while") {
            controls.push(t);
            at_statement = false;
        } else if equation && t == "connect" && value(tokens, i + 1) == Some("(") {
            let close = closing(tokens, i + 1).ok_or("unbalanced connect equation")?;
            let args = arguments(tokens, i + 1, close).ok_or("invalid connect equation")?;
            if args.len() != 2 {
                return Err("invalid connect endpoint count".into());
            }
            found.push(Clause {
                from: name_text(tokens, args[0].clone()),
                to: name_text(tokens, args[1].clone()),
                close,
                direct: at_statement && controls.is_empty(),
            });
            i = close;
            at_statement = false;
        } else if t == ";" || (!controls.is_empty() && matches!(t, "then" | "else" | "loop")) {
            at_statement = equation;
        } else {
            at_statement = false;
        }
        i += 1;
    }
    if !controls.is_empty() {
        return Err("unbalanced structured equation".into());
    }
    Ok(found)
}

/// Patch all geometric intents before submitting the source to OMC. Failure
/// returns the original unchanged (caller owns no model mutation yet).
pub(super) fn prepare_source(source: &str, class: &str, ops: &[EditOp]) -> Result<String, String> {
    let reroutes: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            EditOp::RerouteConnection {
                from,
                to,
                expected_points,
                points,
            } => Some((from, to, expected_points, points)),
            _ => None,
        })
        .collect();
    if reroutes.is_empty() {
        return Ok(source.to_owned());
    }
    let target = crate::model::class_range(source, class)
        .ok_or("target class not found for wire reroute")?;
    let prefix = format!("{class}.");
    let classes = crate::model::scan_classes(source);
    if classes
        .iter()
        .filter(|entry| entry.qualified_name == class)
        .count()
        != 1
    {
        return Err("target class is ambiguous for wire reroute".into());
    }
    let nested = classes
        .into_iter()
        .filter(|entry| entry.qualified_name.starts_with(&prefix))
        .map(|entry| {
            crate::model::class_range(source, &entry.qualified_name)
                .ok_or("nested class range not found")
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Token positions remain relative to the original source, including
    // comments/whitespace skipped by the shared lexical scanner.
    let tokens: Vec<_> = crate::model::tokenize_spanned(source)
        .into_iter()
        .filter(|(_, start, end)| {
            *start >= target.start
                && *end <= target.end
                && !nested.iter().any(|r| *start >= r.start && *end <= r.end)
        })
        .collect();
    // No unrecognized nested declarations or class structure: in particular
    // quoted class names remain outside the source editor's supported subset.
    let header = tokens
        .iter()
        .position(|(t, _, _)| crate::model::CLASS_KEYWORDS.contains(&t.as_str()))
        .ok_or("target class declaration not found")?;
    let after_header = tokens
        .iter()
        .skip(header)
        .position(|(t, _, _)| !crate::model::CLASS_KEYWORDS.contains(&t.as_str()))
        .ok_or("target class name not found")?
        + header;
    if tokens
        .iter()
        .skip(after_header + 1)
        .any(|(t, _, _)| crate::model::CLASS_KEYWORDS.contains(&t.as_str()))
    {
        return Err("unsupported nested class structure for wire reroute".into());
    }
    // getModelInstance flattens inherited and structured connections and may
    // omit index expressions from their names. Even a matching direct clause
    // is not proof of ownership in these cases. Refuse the whole reroute,
    // rather than modifying a possibly different authored equation.
    if tokens.iter().any(|(token, _, _)| token == "extends") {
        return Err("wire reroute cannot prove ownership in a class with extends".into());
    }
    let clauses = clauses(&tokens)?;
    if clauses.iter().any(|clause| {
        !clause.direct
            || clause.from.contains('[')
            || clause.to.contains('[')
            || validate(&clause.from).is_err()
            || validate(&clause.to).is_err()
    }) {
        return Err(
            "wire reroute cannot prove ownership of structured or indexed connections".into(),
        );
    }
    let mut edits = Vec::new();
    for (from, to, expected_points, points) in reroutes {
        validate(from)?;
        validate(to)?;
        if points.len() < 2 {
            return Err("wire reroute needs at least two points".into());
        }
        let matches: Vec<_> = clauses
            .iter()
            .filter(|c| (&c.from == from && &c.to == to) || (&c.from == to && &c.to == from))
            .collect();
        if matches.len() != 1 || !matches[0].direct {
            return Err(format!(
                "cannot identify a single direct connect({from}, {to}) to reroute"
            ));
        }
        let clause = matches[0];
        let (range, mut source_points) =
            points_range(&tokens, clause.close, source).ok_or_else(|| {
                format!("connect({from}, {to}) lacks one literal Line.points annotation")
            })?;
        let reverse = &clause.from != from;
        if reverse {
            source_points.reverse();
        }
        if &source_points != expected_points {
            return Err(format!(
                "connect({from}, {to}) geometry changed since the diagram was loaded"
            ));
        }
        let points: Vec<_> = if reverse {
            points.iter().rev().copied().collect()
        } else {
            points.clone()
        };
        let formatted = points
            .into_iter()
            .map(xy)
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        edits.push((range, format!("{{{formatted}}}")));
    }
    edits.sort_by_key(|(r, _)| r.start);
    if edits.windows(2).any(|w| w[0].0.end > w[1].0.start) {
        return Err("overlapping wire reroute intents".into());
    }
    let mut updated = source.to_owned();
    for (range, replacement) in edits.into_iter().rev() {
        updated.replace_range(range, &replacement);
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reroute(from: &str, to: &str, points: Vec<[f64; 2]>) -> EditOp {
        let mut expected_points = if from == "a.q" {
            vec![[0., 5.], [30., 5.]]
        } else {
            vec![[0., 0.], [0., 10.], [30., 10.], [30., 0.]]
        };
        if from == "b.p" {
            expected_points.reverse();
        }
        reroute_with_old(from, to, expected_points, points)
    }
    fn reroute_with_old(
        from: &str,
        to: &str,
        expected_points: Vec<[f64; 2]>,
        points: Vec<[f64; 2]>,
    ) -> EditOp {
        EditOp::RerouteConnection {
            from: from.into(),
            to: to.into(),
            expected_points,
            points,
        }
    }
    const SOURCE: &str = r#"package P
  model M
    Part a;
    Part b;
  equation
    // connect(a.p,b.p) annotation(Line(points={{99,99},{99,99}}));
    connect(a.p, b.p) "authored wire" annotation(
      Line(points={{0,0},{0,10},{30,10},{30,0}}, color={22,88,170},
           pattern=LinePattern.Dash, thickness=0.5, arrow={Arrow.None,Arrow.Open}),
      __OmolaNote="local note");
    connect(a.q, b.q) "another" annotation(Line(points={{0,5},{30,5}}, color={8,9,10}));
  end M;
  model N
  equation
    connect(a.p, b.p) annotation(Line(points={{0,0},{0,10},{30,10},{30,0}}));
  end N;
end P;
"#;

    #[test]
    fn source_reroute_replaces_only_target_wire_geometry_and_keeps_author_metadata() {
        let ops = vec![
            EditOp::SetPlacement {
                component: "a".into(),
                type_name: "Part".into(),
                extent: [[-10., -10.], [10., 10.]],
                origin: [4., 0.],
                rotation: 0.,
            },
            reroute("a.p", "b.p", vec![[4., 0.], [30., 0.]]),
        ];
        let expected = SOURCE.replacen("{{0,0},{0,10},{30,10},{30,0}}", "{{4, 0}, {30, 0}}", 1);
        let (edited, script) = super::super::prepare_edit(SOURCE, "P.M", &ops).unwrap();
        assert_eq!(edited, expected);
        assert!(script.contains("updateComponent(a, Part, P.M,"));
        assert!(!script.contains("deleteConnection"));
        assert!(!script.contains("addConnection"));
        assert!(!script.contains("updateConnection"));
        assert!(super::super::edit_script("P.M", &ops).is_err());
    }

    #[test]
    fn ordinary_new_connection_preparation_keeps_existing_edit_script() {
        let ops = [EditOp::AddConnection {
            from: "a.p".into(),
            to: "b.p".into(),
            points: vec![[4., 0.], [30., 0.]],
        }];
        let (source, script) = super::super::prepare_edit(SOURCE, "P.M", &ops).unwrap();
        assert_eq!(source, SOURCE);
        assert_eq!(script, super::super::edit_script("P.M", &ops).unwrap());
        assert!(script.contains("addConnection(a.p, b.p, P.M"));
    }

    #[test]
    fn source_reversed_connection_keeps_authored_direction_and_multiple_edits_local() {
        let ops = vec![
            reroute("b.p", "a.p", vec![[30., 0.], [4., 0.]]),
            reroute("a.q", "b.q", vec![[4., 5.], [30., 5.]]),
        ];
        let expected = SOURCE
            .replacen("{{0,0},{0,10},{30,10},{30,0}}", "{{4, 0}, {30, 0}}", 1)
            .replacen("{{0,5},{30,5}}", "{{4, 5}, {30, 5}}", 1);
        assert_eq!(prepare_source(SOURCE, "P.M", &ops).unwrap(), expected);
    }

    #[test]
    fn source_unproven_wire_reroute_fails_without_any_partial_edit() {
        let valid = reroute("a.p", "b.p", vec![[4., 0.], [30., 0.]]);
        let missing = reroute("a.missing", "b.p", vec![[4., 0.], [30., 0.]]);
        assert!(prepare_source(SOURCE, "P.M", &[valid.clone(), missing]).is_err());
        assert!(prepare_source(SOURCE, "P.M", &[valid.clone(), valid.clone()]).is_err());
        let stale = SOURCE.replacen(
            "{{0,0},{0,10},{30,10},{30,0}}",
            "{{0,0},{1,10},{30,10},{30,0}}",
            1,
        );
        let error = prepare_source(&stale, "P.M", std::slice::from_ref(&valid)).unwrap_err();
        assert!(error.contains("geometry changed"), "{error}");
        assert!(super::super::prepare_edit(
            SOURCE,
            "P.M",
            &[valid.clone(), EditOp::DeleteComponent { name: "b".into() }]
        )
        .is_err());
        assert!(prepare_source(
            SOURCE,
            "P.M",
            &[reroute("a.p", "b.p", vec![[f64::NAN, 0.], [30., 0.]])]
        )
        .is_err());
        // A matching direct connect is insufficient if imported/flattened
        // dynamic connections may alias it.
        for suffix in [
            "for i in 1:2 loop connect(a[i].p,b[i].p) annotation(Line(points={{0,0},{1,1}})); end for;",
            "connect(a[1].p,b[1].p) annotation(Line(points={{0,0},{1,1}}));",
            "if flag then connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}})); end if;",
        ] {
            let source=format!("model M equation connect(a.p,b.p) annotation(Line(points={{{{0,0}},{{0,10}},{{30,10}},{{30,0}}}})); {suffix} end M;");
            let error=prepare_source(&source,"M",std::slice::from_ref(&valid)).unwrap_err();
            assert!(error.contains("ownership"),"{error}: {source}");
        }
        let inherited="model M extends Base; equation connect(a.p,b.p) annotation(Line(points={{0,0},{0,10},{30,10},{30,0}})); end M;";
        assert!(prepare_source(inherited, "M", std::slice::from_ref(&valid))
            .unwrap_err()
            .contains("ownership"));
        for source in [
            "model M equation connect(a.p,b.p); end M;",
            "model M equation connect(a.p,b.p) annotation(Line(color={1,2,3})); end M;",
            "model M equation connect(a.p,b.p) annotation(Line(points=route)); end M;",
            "model M equation connect(a.p,b.p) annotation(Line(points={{0,0},{x,0}})); end M;",
            "model M equation connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}},points={{2,2},{3,3}})); end M;",
            "model M equation connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}}),Line(points={{0,0},{1,1}})); end M;",
            "model M equation connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}})); connect(b.p,a.p) annotation(Line(points={{0,0},{1,1}})); end M;",
            "model M equation if flag then connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}})); end if; end M;",
            "model M equation for i in 1:2 loop connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}})); end for; end M;",
            "model M model Inner equation connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}})); end Inner; end M;",
            "model M extends Base; end M;",
        ] {
            assert!(
                prepare_source(source, "M", std::slice::from_ref(&valid)).is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn source_reroute_ignores_nested_class_and_ordinary_control_equations() {
        let source = r#"model M
 model Inner
 equation
  connect(a.p,b.p) annotation(Line(points={{0,0},{1,1}}));
 end Inner;
equation
 if flag then x=1; else x=2; end if;
 connect(a.p,b.p) "first" + "second" annotation(Line(color={9,8,7}, points={{-1e-2,0},{2,3}}));
algorithm
 if flag then x := 2; end if;
end M;"#;
        let expected = source.replace("{{-1e-2,0},{2,3}}", "{{4, 0}, {30, 0}}");
        assert_eq!(
            prepare_source(
                source,
                "M",
                &[reroute_with_old(
                    "a.p",
                    "b.p",
                    vec![[-0.01, 0.], [2., 3.]],
                    vec![[4., 0.], [30., 0.]]
                )]
            )
            .unwrap(),
            expected
        );
    }
}
