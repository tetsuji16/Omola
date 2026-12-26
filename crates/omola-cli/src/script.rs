//! `omola run-script` — run a Dymola `.mos` script through Omola's own operations.
//!
//! Dymola and OpenModelica both call their scripts `.mos`, but the languages differ, so
//! the script is never handed to OMC. This module parses the Dymola command syntax
//! itself (calls with positional and named arguments, string/number/boolean literals,
//! `{...}` arrays, `//` and `/* */` comments, `;` separators) and runs a declared subset
//! of commands, one at a time, with a small session state: the working directory, the
//! files opened with `openModel`, and the last result file.
//!
//! A command or argument outside the subset stops the script with
//! `FILE:LINE: unsupported Dymola command ...`; whatever ran before it stays on disk.
//! Each command prints its Boolean result (`true`/`false`) on its own line of standard
//! output; diagnostics and the files written go to standard error.

use crate::{DYMOLA_DEFAULT_START_TIME, DYMOLA_DEFAULT_TOLERANCE};
use omola_core::{BackendError, Omc, SimulationConfig};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// MSL version loaded for `Modelica.*` classes; the corpus and docs pin MSL 4.1.0.
const MSL_VERSION: &str = "4.1.0";

// ---------------------------------------------------------------------------------------
// Syntax
// ---------------------------------------------------------------------------------------

/// A literal argument value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Num(String),
    Bool(bool),
    Array(Vec<Value>),
}

impl Value {
    fn kind(&self) -> &'static str {
        match self {
            Value::Str(_) => "a string",
            Value::Num(_) => "a number",
            Value::Bool(_) => "a Boolean",
            Value::Array(_) => "an array",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Argument {
    pub name: Option<String>,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StatementKind {
    /// `name(arguments)`.
    Call {
        function: String,
        arguments: Vec<Argument>,
    },
    /// `name = ...` or `name := ...`; parsed so it can be reported, never executed.
    Assignment { target: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub line: usize,
    pub kind: StatementKind,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(String),
    Punct(char),
    /// `:=`
    Assign,
}

#[derive(Debug, Clone)]
struct Lexeme {
    token: Token,
    line: usize,
}

fn syntax_error(file: &str, line: usize, message: impl std::fmt::Display) -> BackendError {
    BackendError::InvalidInput(format!("{file}:{line}: syntax error: {message}"))
}

fn tokenize(file: &str, source: &str) -> Result<Vec<Lexeme>, BackendError> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut line = 1;
    while index < chars.len() {
        let c = chars[index];
        match c {
            '\n' => {
                line += 1;
                index += 1;
            }
            c if c.is_whitespace() => index += 1,
            '/' if chars.get(index + 1) == Some(&'/') => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '/' if chars.get(index + 1) == Some(&'*') => {
                let start = line;
                index += 2;
                loop {
                    match chars.get(index) {
                        None => return Err(syntax_error(file, start, "unterminated `/*` comment")),
                        Some('*') if chars.get(index + 1) == Some(&'/') => {
                            index += 2;
                            break;
                        }
                        Some('\n') => {
                            line += 1;
                            index += 1;
                        }
                        Some(_) => index += 1,
                    }
                }
            }
            '"' => {
                let start = line;
                index += 1;
                let mut text = String::new();
                loop {
                    match chars.get(index) {
                        None => return Err(syntax_error(file, start, "unterminated string")),
                        Some('"') => {
                            index += 1;
                            break;
                        }
                        Some('\\') => {
                            let escaped = chars
                                .get(index + 1)
                                .copied()
                                .ok_or_else(|| syntax_error(file, line, "unterminated string"))?;
                            text.push(match escaped {
                                'n' => '\n',
                                't' => '\t',
                                '"' => '"',
                                '\\' => '\\',
                                '\'' => '\'',
                                other => {
                                    return Err(syntax_error(
                                        file,
                                        line,
                                        format!("unknown escape `\\{other}` in string"),
                                    ))
                                }
                            });
                            index += 2;
                        }
                        Some('\n') => {
                            line += 1;
                            text.push('\n');
                            index += 1;
                        }
                        Some(other) => {
                            text.push(*other);
                            index += 1;
                        }
                    }
                }
                tokens.push(Lexeme {
                    token: Token::Str(text),
                    line: start,
                });
            }
            c if c.is_ascii_digit()
                || (c == '.' && chars.get(index + 1).is_some_and(char::is_ascii_digit)) =>
            {
                let start = index;
                while index < chars.len() && (chars[index].is_ascii_digit() || chars[index] == '.')
                {
                    index += 1;
                }
                if index < chars.len() && matches!(chars[index], 'e' | 'E') {
                    let mut look = index + 1;
                    if look < chars.len() && matches!(chars[look], '+' | '-') {
                        look += 1;
                    }
                    if look < chars.len() && chars[look].is_ascii_digit() {
                        index = look;
                        while index < chars.len() && chars[index].is_ascii_digit() {
                            index += 1;
                        }
                    }
                }
                let text: String = chars[start..index].iter().collect();
                // Validate numeric syntax now, but retain the decimal spelling.
                // Typed initial overrides must reach the generated inventory
                // without an intervening binary64 round trip.
                text.parse::<f64>()
                    .map_err(|_| syntax_error(file, line, format!("invalid number `{text}`")))?;
                tokens.push(Lexeme {
                    token: Token::Num(text),
                    line,
                });
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = index;
                while index < chars.len()
                    && (chars[index].is_ascii_alphanumeric()
                        || chars[index] == '_'
                        || (chars[index] == '.'
                            && chars
                                .get(index + 1)
                                .is_some_and(|next| next.is_ascii_alphabetic() || *next == '_')))
                {
                    index += 1;
                }
                tokens.push(Lexeme {
                    token: Token::Ident(chars[start..index].iter().collect()),
                    line,
                });
            }
            ':' if chars.get(index + 1) == Some(&'=') => {
                tokens.push(Lexeme {
                    token: Token::Assign,
                    line,
                });
                index += 2;
            }
            '(' | ')' | '{' | '}' | ',' | '=' | ';' | '-' | '+' => {
                tokens.push(Lexeme {
                    token: Token::Punct(c),
                    line,
                });
                index += 1;
            }
            other => {
                return Err(syntax_error(
                    file,
                    line,
                    format!("unexpected character `{other}`"),
                ))
            }
        }
    }
    Ok(tokens)
}

struct Parser<'a> {
    file: &'a str,
    tokens: Vec<Lexeme>,
    position: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position).map(|lexeme| &lexeme.token)
    }

    fn line(&self) -> usize {
        self.tokens
            .get(self.position)
            .or_else(|| self.tokens.last())
            .map_or(1, |lexeme| lexeme.line)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self
            .tokens
            .get(self.position)
            .map(|lexeme| lexeme.token.clone());
        self.position += 1;
        token
    }

    fn statements(&mut self) -> Result<Vec<Statement>, BackendError> {
        let mut statements = Vec::new();
        while let Some(token) = self.peek().cloned() {
            let line = self.line();
            match token {
                Token::Punct(';') => {
                    self.position += 1;
                }
                Token::Ident(name) => {
                    self.position += 1;
                    let kind = match self.peek() {
                        Some(Token::Punct('(')) => {
                            self.position += 1;
                            let arguments = self.arguments()?;
                            StatementKind::Call {
                                function: name,
                                arguments,
                            }
                        }
                        Some(Token::Punct('=')) | Some(Token::Assign) => {
                            self.position += 1;
                            self.skip_expression()?;
                            StatementKind::Assignment { target: name }
                        }
                        // A bare name is a command without arguments, as in `exit;`.
                        Some(Token::Punct(';')) | None => StatementKind::Call {
                            function: name,
                            arguments: Vec::new(),
                        },
                        // Dymola's documented conversion scripts use bare clear
                        // on its own line, without a semicolon. Do not accept
                        // arbitrary bare commands or same-line arguments.
                        Some(Token::Ident(_))
                            if matches!(name.as_str(), "clear" | "Dymola.clear")
                                && self.line() > line =>
                        {
                            StatementKind::Call {
                                function: name,
                                arguments: Vec::new(),
                            }
                        }
                        Some(other) => {
                            return Err(syntax_error(
                                self.file,
                                self.line(),
                                format!("expected `(` after `{name}`, found {}", describe(other)),
                            ))
                        }
                    };
                    statements.push(Statement { line, kind });
                    match self.peek() {
                        None | Some(Token::Punct(';')) | Some(Token::Ident(_)) => {}
                        Some(other) => {
                            return Err(syntax_error(
                                self.file,
                                self.line(),
                                format!("expected `;` after a command, found {}", describe(other)),
                            ))
                        }
                    }
                }
                other => {
                    return Err(syntax_error(
                        self.file,
                        line,
                        format!("expected a command, found {}", describe(&other)),
                    ))
                }
            }
        }
        Ok(statements)
    }

    /// Arguments after the opening `(`, up to and including the closing `)`.
    fn arguments(&mut self) -> Result<Vec<Argument>, BackendError> {
        let mut arguments = Vec::new();
        if self.peek() == Some(&Token::Punct(')')) {
            self.position += 1;
            return Ok(arguments);
        }
        loop {
            let name = match (
                self.peek(),
                self.tokens
                    .get(self.position + 1)
                    .map(|lexeme| &lexeme.token),
            ) {
                (Some(Token::Ident(name)), Some(Token::Punct('='))) => {
                    let name = name.clone();
                    self.position += 2;
                    Some(name)
                }
                _ => None,
            };
            let value = self.value()?;
            arguments.push(Argument { name, value });
            let line = self.line();
            match self.next() {
                Some(Token::Punct(',')) => continue,
                Some(Token::Punct(')')) => return Ok(arguments),
                Some(other) => {
                    return Err(syntax_error(
                        self.file,
                        line,
                        format!("expected `,` or `)`, found {}", describe(&other)),
                    ))
                }
                None => {
                    return Err(syntax_error(
                        self.file,
                        line,
                        "missing `)` before the end of the script",
                    ))
                }
            }
        }
    }

    fn value(&mut self) -> Result<Value, BackendError> {
        let line = self.line();
        match self.next() {
            Some(Token::Str(text)) => Ok(Value::Str(text)),
            Some(Token::Num(number)) => Ok(Value::Num(number)),
            Some(Token::Punct(sign @ ('-' | '+'))) => match self.next() {
                Some(Token::Num(number)) => Ok(Value::Num(format!("{sign}{number}"))),
                _ => Err(syntax_error(
                    self.file,
                    line,
                    format!("expected a number after `{sign}`"),
                )),
            },
            Some(Token::Ident(name)) if name == "true" => Ok(Value::Bool(true)),
            Some(Token::Ident(name)) if name == "false" => Ok(Value::Bool(false)),
            Some(Token::Punct('{')) => {
                let mut items = Vec::new();
                if self.peek() == Some(&Token::Punct('}')) {
                    self.position += 1;
                    return Ok(Value::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    let line = self.line();
                    match self.next() {
                        Some(Token::Punct(',')) => continue,
                        Some(Token::Punct('}')) => return Ok(Value::Array(items)),
                        _ => return Err(syntax_error(self.file, line, "expected `,` or `}` in array")),
                    }
                }
            }
            Some(Token::Ident(name)) => Err(syntax_error(
                self.file,
                line,
                format!(
                    "`{name}` is not a literal; only strings, numbers, true/false and {{...}} arrays are supported as arguments"
                ),
            )),
            Some(other) => Err(syntax_error(
                self.file,
                line,
                format!("expected a value, found {}", describe(&other)),
            )),
            None => Err(syntax_error(
                self.file,
                line,
                "expected a value before the end of the script",
            )),
        }
    }

    /// Consume the right-hand side of an assignment up to `;` or the end, balancing brackets.
    fn skip_expression(&mut self) -> Result<(), BackendError> {
        let start = self.line();
        let mut depth = 0usize;
        while let Some(token) = self.peek() {
            match token {
                Token::Punct('(' | '{') => depth += 1,
                Token::Punct(')' | '}') => {
                    depth = depth.checked_sub(1).ok_or_else(|| {
                        syntax_error(self.file, self.line(), "unbalanced bracket")
                    })?;
                }
                Token::Punct(';') if depth == 0 => return Ok(()),
                _ => {}
            }
            self.position += 1;
        }
        if depth == 0 {
            Ok(())
        } else {
            Err(syntax_error(self.file, start, "unbalanced bracket"))
        }
    }
}

fn describe(token: &Token) -> String {
    match token {
        Token::Ident(name) => format!("`{name}`"),
        Token::Str(_) => "a string".into(),
        Token::Num(number) => format!("`{number}`"),
        Token::Punct(c) => format!("`{c}`"),
        Token::Assign => "`:=`".into(),
    }
}

/// Parse a Dymola script. `file` names the script in diagnostics.
pub fn parse(file: &str, source: &str) -> Result<Vec<Statement>, BackendError> {
    let tokens = tokenize(file, source)?;
    Parser {
        file,
        tokens,
        position: 0,
    }
    .statements()
}

// ---------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------

/// A supported command: its Dymola name, its parameters in positional order, and the
/// parameters that may only be given by name.
struct Signature {
    name: &'static str,
    positional: &'static [&'static str],
    named_only: &'static [&'static str],
}

const SIGNATURES: &[Signature] = &[
    Signature {
        name: "cd",
        positional: &["dir"],
        named_only: &[],
    },
    Signature {
        name: "openModel",
        positional: &["path", "mustRead", "changeDirectory"],
        named_only: &[],
    },
    Signature {
        name: "clear",
        positional: &[],
        named_only: &[],
    },
    Signature {
        name: "checkModel",
        positional: &["problem", "simulate"],
        named_only: &[],
    },
    Signature {
        name: "translateModel",
        positional: &["problem"],
        named_only: &[],
    },
    Signature {
        name: "simulateModel",
        positional: &[
            "problem",
            "startTime",
            "stopTime",
            "numberOfIntervals",
            "outputInterval",
            "method",
            "tolerance",
            "fixedstepsize",
            "resultFile",
        ],
        named_only: &["initialNames", "initialValues"],
    },
    Signature {
        name: "plot",
        positional: &["y"],
        named_only: &[],
    },
    Signature {
        name: "exportPlotAsImage",
        positional: &["fileName", "id"],
        named_only: &[],
    },
    Signature {
        name: "exit",
        positional: &[],
        named_only: &[],
    },
];

/// Commands supported by `run-script`, for docs and the bridge inventory.
pub fn supported_commands() -> Vec<&'static str> {
    SIGNATURES.iter().map(|signature| signature.name).collect()
}

/// Arguments bound to parameter names.
#[derive(Debug, Default)]
struct Bound {
    values: Vec<(&'static str, Value)>,
}

impl Bound {
    fn get(&self, name: &str) -> Option<&Value> {
        self.values
            .iter()
            .find(|(parameter, _)| *parameter == name)
            .map(|(_, value)| value)
    }

    fn string(&self, name: &str) -> Result<Option<&str>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(Value::Str(text)) => Ok(Some(text)),
            Some(other) => Err(format!("`{name}` must be a string, not {}", other.kind())),
        }
    }

    fn number(&self, name: &str) -> Result<Option<f64>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(Value::Num(number)) => number
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(Some)
                .ok_or_else(|| format!("`{name}` must be a finite number")),
            Some(other) => Err(format!("`{name}` must be a number, not {}", other.kind())),
        }
    }

    fn boolean(&self, name: &str) -> Result<Option<bool>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(other) => Err(format!(
                "`{name}` must be true or false, not {}",
                other.kind()
            )),
        }
    }
}

/// Why a statement could not run: an unsupported command or argument stops the script;
/// an invalid argument value is the script's own error and also stops it.
#[derive(Debug, PartialEq)]
enum Refusal {
    Unsupported(String),
    Invalid(String),
}

fn bind(function: &str, arguments: &[Argument]) -> Result<Bound, Refusal> {
    let signature = SIGNATURES
        .iter()
        .find(|signature| signature.name == function)
        .ok_or_else(|| Refusal::Unsupported(format!("unsupported Dymola command `{function}`")))?;
    let mut bound = Bound::default();
    let mut next_positional = 0;
    let mut seen_named = false;
    for argument in arguments {
        let parameter = match &argument.name {
            Some(name) => {
                seen_named = true;
                signature
                    .positional
                    .iter()
                    .chain(signature.named_only)
                    .find(|parameter| **parameter == name.as_str())
                    .copied()
                    .ok_or_else(|| {
                        Refusal::Unsupported(format!(
                            "unsupported argument `{name}` of Dymola command `{function}`"
                        ))
                    })?
            }
            None => {
                if seen_named {
                    return Err(Refusal::Invalid(format!(
                        "positional argument after a named argument in `{function}`"
                    )));
                }
                let parameter = signature
                    .positional
                    .get(next_positional)
                    .copied()
                    .ok_or_else(|| {
                        Refusal::Unsupported(format!(
                            "`{function}` takes at most {} positional argument(s) here",
                            signature.positional.len()
                        ))
                    })?;
                next_positional += 1;
                parameter
            }
        };
        if bound.get(parameter).is_some() {
            return Err(Refusal::Invalid(format!(
                "argument `{parameter}` of `{function}` is given twice"
            )));
        }
        bound.values.push((parameter, argument.value.clone()));
    }
    Ok(bound)
}

/// What `simulateModel` asks for, after Dymola defaults are applied.
#[derive(Debug, PartialEq)]
struct SimulateRequest {
    class: String,
    parameters: Vec<(String, String)>,
    start_time: f64,
    stop_time: f64,
    number_of_intervals: Option<u32>,
    method: Option<&'static str>,
    tolerance: f64,
    result_file: String,
    initial: Vec<(String, String)>,
}

/// Split `Pkg.Model(a=1, b=2)` into the class and numeric modifiers.
fn problem_class(problem: &str) -> Result<(String, Vec<(String, String)>), Refusal> {
    let problem = problem.trim();
    let Some(open) = problem.find('(') else {
        omola_core::validate_class_name(problem)
            .map_err(|_| Refusal::Invalid(format!("`{problem}` is not a Modelica class name")))?;
        return Ok((problem.to_owned(), Vec::new()));
    };
    let class = problem[..open].trim().to_owned();
    omola_core::validate_class_name(&class)
        .map_err(|_| Refusal::Invalid(format!("`{class}` is not a Modelica class name")))?;
    let inner = problem[open + 1..].strip_suffix(')').ok_or_else(|| {
        Refusal::Invalid(format!("modifier list of `{problem}` has no closing `)`"))
    })?;
    let mut modifiers = Vec::new();
    if inner.trim().is_empty() {
        return Ok((class, modifiers));
    }
    for item in omola_core::split_override_list(inner, "modifier")
        .map_err(|error| Refusal::Invalid(error.to_string()))?
        .into_iter()
        .map(str::trim)
    {
        let (name, value) = item.split_once('=').ok_or_else(|| {
            Refusal::Unsupported(format!(
                "modifier `{item}` in `{problem}`: only numeric `name=value` modifiers are supported"
            ))
        })?;
        let (name, value) = (name.trim().to_owned(), value.trim().to_owned());
        if value
            .parse::<f64>()
            .map_or(true, |number| !number.is_finite())
        {
            return Err(Refusal::Unsupported(format!(
                "modifier `{item}` in `{problem}`: only numeric `name=value` modifiers are supported"
            )));
        }
        modifiers.push((name, value));
    }
    omola_core::validate_parameter_overrides(&modifiers)
        .map_err(|error| Refusal::Invalid(error.to_string()))?;
    Ok((class, modifiers))
}

fn simulate_request(bound: &Bound) -> Result<SimulateRequest, Refusal> {
    let invalid = Refusal::Invalid;
    let problem = bound
        .string("problem")
        .map_err(invalid)?
        .filter(|problem| !problem.trim().is_empty())
        .ok_or_else(|| {
            Refusal::Unsupported(
                "`simulateModel` without a `problem` (the model shown in the Dymola GUI) has no equivalent; name the class".into(),
            )
        })?;
    let (class, parameters) = problem_class(problem)?;
    let start_time = bound
        .number("startTime")
        .map_err(invalid)?
        .unwrap_or(DYMOLA_DEFAULT_START_TIME);
    let stop_time = bound.number("stopTime").map_err(invalid)?.unwrap_or(1.0);
    if stop_time < start_time {
        return Err(Refusal::Invalid(format!(
            "stopTime {stop_time} is earlier than startTime {start_time}"
        )));
    }
    let intervals = bound
        .number("numberOfIntervals")
        .map_err(invalid)?
        .unwrap_or(0.0);
    if intervals < 0.0 || intervals.fract() != 0.0 || intervals > f64::from(u32::MAX) {
        return Err(Refusal::Invalid(
            "`numberOfIntervals` must be a non-negative integer".into(),
        ));
    }
    let output_interval = bound
        .number("outputInterval")
        .map_err(invalid)?
        .unwrap_or(0.0);
    if output_interval < 0.0 {
        return Err(Refusal::Invalid(
            "`outputInterval` must not be negative".into(),
        ));
    }
    // Dymola uses outputInterval when it is positive, else numberOfIntervals; 0 for both
    // keeps the default grid (500 intervals in both tools).
    let number_of_intervals = if output_interval > 0.0 {
        Some(
            crate::uniform_interval_count(start_time, stop_time, output_interval).map_err(
                |reason| {
                    Refusal::Unsupported(format!("outputInterval {output_interval}: {reason}"))
                },
            )?,
        )
    } else if intervals > 0.0 {
        Some(intervals as u32)
    } else {
        None
    };
    let method = match bound.string("method").map_err(invalid)? {
        Some(name) => omola_core::dymola_method_alias(name)
            .map_err(|error| Refusal::Unsupported(error.to_string()))?,
        None => Some("dassl"),
    };
    let tolerance = bound
        .number("tolerance")
        .map_err(invalid)?
        .unwrap_or(DYMOLA_DEFAULT_TOLERANCE);
    if tolerance <= 0.0 || tolerance >= 1.0 {
        return Err(Refusal::Invalid(
            "`tolerance` must be greater than 0 and smaller than 1".into(),
        ));
    }
    if bound
        .number("fixedstepsize")
        .map_err(invalid)?
        .unwrap_or(0.0)
        != 0.0
    {
        return Err(Refusal::Unsupported(
            "unsupported argument `fixedstepsize` of Dymola command `simulateModel`: OMC chooses the step of its fixed-step methods from the output grid".into(),
        ));
    }
    let result_file = bound
        .string("resultFile")
        .map_err(invalid)?
        .unwrap_or("dsres")
        .to_owned();
    omola_core::validate_result_file_name(&result_file)
        .map_err(|error| Refusal::Invalid(error.to_string()))?;
    let initial = match (bound.get("initialNames"), bound.get("initialValues")) {
        (None, None) => Vec::new(),
        (Some(Value::Array(names)), Some(Value::Array(values))) => {
            if names.len() != values.len() {
                return Err(Refusal::Invalid(format!(
                    "initialNames has {} names but initialValues has {} values",
                    names.len(),
                    values.len()
                )));
            }
            let mut pairs = Vec::new();
            for (name, value) in names.iter().zip(values) {
                match (name, value) {
                    (Value::Str(name), Value::Num(number)) => {
                        pairs.push((name.clone(), number.clone()))
                    }
                    _ => {
                        return Err(Refusal::Invalid(
                            "initialNames must be strings and initialValues numbers".into(),
                        ))
                    }
                }
            }
            omola_core::validate_numeric_overrides(&pairs, "start value")
                .map_err(|error| Refusal::Invalid(error.to_string()))?;
            pairs
        }
        (Some(_), Some(_)) => {
            return Err(Refusal::Invalid(
                "initialNames and initialValues must be {...} arrays".into(),
            ))
        }
        (Some(_), None) => {
            return Err(Refusal::Invalid(
                "initialNames requires initialValues in the same call".into(),
            ))
        }
        (None, Some(_)) => {
            return Err(Refusal::Invalid(
                "initialValues requires initialNames in the same call".into(),
            ))
        }
    };
    omola_core::reject_duplicate_overrides(&parameters, &initial)
        .map_err(|error| Refusal::Invalid(error.to_string()))?;
    Ok(SimulateRequest {
        class,
        parameters,
        start_time,
        stop_time,
        number_of_intervals,
        method,
        tolerance,
        result_file,
        initial,
    })
}

// ---------------------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------------------

/// State carried from one command to the next, as Dymola keeps it in its session.
#[derive(Debug)]
pub struct Session {
    /// Directory that relative paths and result files use (Dymola's `cd`).
    pub cwd: PathBuf,
    /// Files opened with `openModel`, in order, without duplicates.
    pub opened: Vec<PathBuf>,
    /// The result file of the last successful `simulateModel`.
    pub last_result: Option<PathBuf>,
    /// The result and variables of the last successful `plot`.
    pub plot: Option<(PathBuf, Vec<String>)>,
}

impl Session {
    pub fn new(cwd: PathBuf) -> Self {
        Self {
            cwd,
            opened: Vec::new(),
            last_result: None,
            plot: None,
        }
    }

    /// Detach only this script's remembered sources and views. The working
    /// directory and all user files remain intact. OMC is invoked afresh for
    /// model commands, and standard libraries are still inferred lazily.
    fn clear(&mut self) {
        self.opened.clear();
        self.last_result = None;
        self.plot = None;
    }

    fn resolve(&self, path: &str) -> PathBuf {
        let path = Path::new(path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        }
    }

    /// Libraries to load for `class`: MSL when the class or an opened file refers to it.
    fn libraries(&self, class: &str) -> Vec<(String, String)> {
        let uses_msl = class.starts_with("Modelica.")
            || self.opened.iter().any(|path| {
                std::fs::read_to_string(path).is_ok_and(|text| text.contains("Modelica."))
            });
        if uses_msl {
            vec![("Modelica".to_owned(), MSL_VERSION.to_owned())]
        } else {
            Vec::new()
        }
    }

    fn require_source(&self, class: &str, function: &str) -> Result<(), String> {
        if self.opened.is_empty() && !class.starts_with("Modelica.") {
            Err(format!(
                "`{function}(\"{class}\")` has no model to use: open the file that defines it with openModel first"
            ))
        } else {
            Ok(())
        }
    }
}

/// What one command did, for the caller to print.
enum Outcome {
    /// The command's Boolean result plus messages for standard error.
    Done(bool, Vec<String>),
    /// `exit()`: stop successfully.
    Exit,
}

fn execute(
    session: &mut Session,
    function: &str,
    bound: &Bound,
    omc: &mut dyn FnMut() -> Result<Omc, BackendError>,
) -> Result<Outcome, Refusal> {
    let invalid = Refusal::Invalid;
    match function {
        "exit" => Ok(Outcome::Exit),
        "clear" => {
            session.clear();
            Ok(Outcome::Done(true, vec![
                "cleared opened models, result and plot references; files and working directory unchanged".into()
            ]))
        }
        "cd" => match bound.string("dir").map_err(invalid)? {
            None => Ok(Outcome::Done(
                true,
                vec![format!("working directory: {}", session.cwd.display())],
            )),
            Some(dir) => {
                let target = session.resolve(dir);
                if target.is_dir() {
                    session.cwd = target.canonicalize().unwrap_or(target);
                    Ok(Outcome::Done(
                        true,
                        vec![format!("working directory: {}", session.cwd.display())],
                    ))
                } else {
                    Ok(Outcome::Done(
                        false,
                        vec![format!("directory does not exist: {}", target.display())],
                    ))
                }
            }
        },
        "openModel" => {
            let path = bound
                .string("path")
                .map_err(invalid)?
                .ok_or_else(|| Refusal::Invalid("openModel needs a file path".into()))?;
            bound.boolean("mustRead").map_err(invalid)?;
            let change_directory = bound
                .boolean("changeDirectory")
                .map_err(invalid)?
                .unwrap_or(true);
            let file = session.resolve(path);
            if !file.is_file() {
                return Ok(Outcome::Done(
                    false,
                    vec![format!("model file is not readable: {}", file.display())],
                ));
            }
            let file = file.canonicalize().unwrap_or(file);
            if !session.opened.contains(&file) {
                session.opened.push(file.clone());
            }
            let mut messages = vec![format!("opened {}", file.display())];
            if change_directory {
                if let Some(parent) = file.parent() {
                    session.cwd = parent.to_path_buf();
                    messages.push(format!("working directory: {}", session.cwd.display()));
                }
            }
            Ok(Outcome::Done(true, messages))
        }
        "checkModel" => {
            let class = bound
                .string("problem")
                .map_err(invalid)?
                .ok_or_else(|| Refusal::Invalid("checkModel needs a class name".into()))?
                .to_owned();
            if bound.boolean("simulate").map_err(invalid)? == Some(true) {
                return Err(Refusal::Unsupported(
                    "unsupported argument `simulate=true` of Dymola command `checkModel`; use translateModel".into(),
                ));
            }
            omola_core::validate_class_name(&class)
                .map_err(|_| Refusal::Invalid(format!("`{class}` is not a Modelica class name")))?;
            if let Err(message) = session.require_source(&class, "checkModel") {
                return Ok(Outcome::Done(false, vec![message]));
            }
            let result = omc().and_then(|omc| {
                omc.check_with_sources(&session.opened, &session.libraries(&class), &class)
            });
            Ok(match result {
                Ok(_) => Outcome::Done(true, vec![format!("check of {class} passed")]),
                Err(error) => Outcome::Done(false, vec![error.to_string()]),
            })
        }
        "translateModel" => {
            let class = bound
                .string("problem")
                .map_err(invalid)?
                .ok_or_else(|| Refusal::Invalid("translateModel needs a class name".into()))?
                .to_owned();
            omola_core::validate_class_name(&class)
                .map_err(|_| Refusal::Invalid(format!("`{class}` is not a Modelica class name")))?;
            if let Err(message) = session.require_source(&class, "translateModel") {
                return Ok(Outcome::Done(false, vec![message]));
            }
            let result = omc().and_then(|omc| {
                omc.translate_with_sources(
                    &session.opened,
                    &session.libraries(&class),
                    &class,
                    &session.cwd,
                )
            });
            Ok(match result {
                Ok(built) => Outcome::Done(
                    true,
                    vec![format!(
                        "translated {class}: {}",
                        built.executable.display()
                    )],
                ),
                Err(error) => Outcome::Done(false, vec![error.to_string()]),
            })
        }
        "simulateModel" => {
            let request = simulate_request(bound)?;
            if let Err(message) = session.require_source(&request.class, "simulateModel") {
                return Ok(Outcome::Done(false, vec![message]));
            }
            Ok(simulate(session, &request, omc))
        }
        "plot" => {
            let names = match bound.get("y") {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| match item {
                        Value::Str(name) => Ok(name.clone()),
                        other => Err(format!("`y` must hold strings, not {}", other.kind())),
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(invalid)?,
                Some(Value::Str(name)) => vec![name.clone()],
                Some(other) => {
                    return Err(Refusal::Invalid(format!(
                        "`y` must be an array of variable names, not {}",
                        other.kind()
                    )))
                }
                None => Vec::new(),
            };
            if names.is_empty() {
                return Err(Refusal::Invalid(
                    "plot needs at least one variable name in y".into(),
                ));
            }
            let Some(result) = session.last_result.clone() else {
                return Ok(Outcome::Done(
                    false,
                    vec!["there is no simulation result to plot; run simulateModel first".into()],
                ));
            };
            let read = match result.extension().and_then(|value| value.to_str()) {
                Some("csv") => omola_core::mat::read_csv_trajectory_file(&result),
                _ => omola_core::mat::read_trajectory_file(&result),
            };
            let trajectory = match read {
                Ok(trajectory) => trajectory,
                Err(error) => return Ok(Outcome::Done(false, vec![error.to_string()])),
            };
            let missing: Vec<String> = names
                .iter()
                .filter(|name| trajectory.series(name).is_none())
                .map(|name| format!("`{name}`"))
                .collect();
            if !missing.is_empty() {
                return Ok(Outcome::Done(
                    false,
                    vec![format!(
                        "{} has no variable {}",
                        result.display(),
                        missing.join(", ")
                    )],
                ));
            }
            let message = format!("plotting {} from {}", names.join(", "), result.display());
            session.plot = Some((result, names));
            Ok(Outcome::Done(true, vec![message]))
        }
        "exportPlotAsImage" => {
            let file = bound
                .string("fileName")
                .map_err(invalid)?
                .ok_or_else(|| Refusal::Invalid("exportPlotAsImage needs a file name".into()))?
                .to_owned();
            if let Some(id) = bound.number("id").map_err(invalid)? {
                if id != -1.0 {
                    return Err(Refusal::Unsupported(
                        "unsupported argument `id` of Dymola command `exportPlotAsImage`: only the current plot (id=-1) is exported".into(),
                    ));
                }
            }
            let path = session.resolve(&file);
            if !path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case("svg"))
            {
                return Err(Refusal::Unsupported(format!(
                    "unsupported image format for `exportPlotAsImage(\"{file}\")`: only .svg is written"
                )));
            }
            // Like Dymola's plot window, the plot follows the newest simulation result.
            let Some((plotted, names)) = session.plot.clone() else {
                return Ok(Outcome::Done(
                    false,
                    vec!["there is no plot to export; call plot first".into()],
                ));
            };
            Ok(
                match crate::results::plot_to_svg(
                    session.last_result.as_deref().unwrap_or(&plotted),
                    &names,
                    &path,
                    omola_core::plot::DEFAULT_SIZE,
                ) {
                    Ok(_) => {
                        Outcome::Done(true, vec![format!("exported plot to {}", path.display())])
                    }
                    Err(error) => Outcome::Done(false, vec![error.to_string()]),
                },
            )
        }
        other => Err(Refusal::Unsupported(format!(
            "unsupported Dymola command `{other}`"
        ))),
    }
}

fn simulate(
    session: &mut Session,
    request: &SimulateRequest,
    omc: &mut dyn FnMut() -> Result<Omc, BackendError>,
) -> Outcome {
    let started_at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    // Stage the replacement in a sibling directory, so a compilation,
    // simulation or override-validation failure cannot erase the last result.
    let stage = match omola_core::TempDir::new_in(&session.cwd, "script-result") {
        Ok(stage) => stage,
        Err(error) => {
            return Outcome::Done(false, vec![format!("could not stage result: {error}")])
        }
    };
    let prefix = stage.path().join(&request.result_file);
    let result_path = session.cwd.join(format!("{}.mat", request.result_file));
    let sidecar = result_path.with_extension("json");
    let mut messages = Vec::new();
    let libraries = session.libraries(&request.class);
    let result = omc().and_then(|omc| {
        omc.simulate_class_with_sources(
            &session.opened,
            &request.class,
            SimulationConfig {
                stop_time: request.stop_time,
                start_time: Some(request.start_time),
                number_of_intervals: request.number_of_intervals,
                csv_output: None,
                tolerance: Some(request.tolerance),
                method: request.method,
                result: Some(&prefix),
                result_file: Some(&request.result_file),
                libraries: &libraries,
                package_roots: &[],
                parameters: &request.parameters,
                initial: &request.initial,
            },
        )
    });
    match result {
        Ok(mut command) => {
            let Some(staged_result) = command.result_file.as_ref() else {
                return Outcome::Done(false, vec!["simulation produced no result file".into()]);
            };
            // Rename on the same filesystem only after the new file is ready.
            if let Err(error) = std::fs::rename(staged_result, &result_path) {
                return Outcome::Done(
                    false,
                    vec![format!(
                        "could not publish {}: {error}",
                        result_path.display()
                    )],
                );
            }
            command.result_file = Some(result_path.clone());
            // Invalidate the old result's metadata only after replacement.
            if sidecar.is_file() {
                if let Err(error) = std::fs::remove_file(&sidecar) {
                    messages.push(format!(
                        "could not replace old metadata {}: {error}",
                        sidecar.display()
                    ));
                }
            }
            let model = session
                .opened
                .last()
                .cloned()
                .unwrap_or_else(|| PathBuf::from(&request.class));
            if let Err(error) = crate::results::write_run_metadata(
                &command,
                &model,
                &request.class,
                started_at_unix_ms,
                &request.parameters,
                &request.initial,
            ) {
                messages.push(format!("run metadata was not written: {error}"));
            }
            let path = command.result_file.clone().unwrap_or(result_path);
            messages.push(format!("result: {}", path.display()));
            session.last_result = Some(path);
            Outcome::Done(true, messages)
        }
        Err(error) => {
            messages.push(error.to_string());
            Outcome::Done(false, messages)
        }
    }
}

// ---------------------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------------------

/// Run a parsed script. Returns `Ok(true)` when every command returned true (or the
/// script called `exit()`), `Ok(false)` when a command returned false (execution stops
/// there), and an error for an unsupported or invalid command.
pub fn run_statements(
    file: &str,
    statements: &[Statement],
    session: &mut Session,
    omc: &mut dyn FnMut() -> Result<Omc, BackendError>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<bool, BackendError> {
    for statement in statements {
        let line = statement.line;
        let (function, arguments) = match &statement.kind {
            StatementKind::Call {
                function,
                arguments,
            } => (function.as_str(), arguments.as_slice()),
            StatementKind::Assignment { target } => {
                return Err(BackendError::InvalidInput(format!(
                    "{file}:{line}: unsupported Dymola command `{target} = ...`: assignments and session settings are not supported"
                )))
            }
        };
        let function = function.strip_prefix("Dymola.").unwrap_or(function);
        let outcome = bind(function, arguments)
            .and_then(|bound| execute(session, function, &bound, omc))
            .map_err(|refusal| {
                let message = match refusal {
                    Refusal::Unsupported(message) | Refusal::Invalid(message) => message,
                };
                BackendError::InvalidInput(format!("{file}:{line}: {message}"))
            })?;
        match outcome {
            Outcome::Exit => return Ok(true),
            Outcome::Done(value, messages) => {
                for message in messages {
                    writeln!(err, "{file}:{line}: {function}: {message}")?;
                }
                writeln!(out, "{value}")?;
                out.flush()?;
                if !value {
                    writeln!(
                        err,
                        "{file}:{line}: `{function}` returned false; the script stops here"
                    )?;
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// `omola run-script FILE.mos [--work-dir DIR]`. Returns whether every command succeeded.
pub fn run(args: &[String]) -> Result<bool, BackendError> {
    let (script, work_dir) = match args {
        [script] => (script, None),
        [script, flag, dir] if flag == "--work-dir" => (script, Some(dir)),
        [flag, dir, script] if flag == "--work-dir" => (script, Some(dir)),
        _ => return Err(usage()),
    };
    let path = PathBuf::from(script);
    let source = std::fs::read_to_string(&path).map_err(|error| {
        BackendError::InvalidInput(format!("could not read script {}: {error}", path.display()))
    })?;
    let file = path.display().to_string();
    let statements = parse(&file, &source)?;
    let cwd = match work_dir {
        Some(dir) => {
            let dir = std::path::absolute(dir)?;
            std::fs::create_dir_all(&dir)?;
            dir
        }
        None => std::env::current_dir()?,
    };
    let mut session = Session::new(cwd);
    let mut cached: Option<Omc> = None;
    let mut omc = || -> Result<Omc, BackendError> {
        if let Some(omc) = &cached {
            return Ok(omc.clone());
        }
        let found = Omc::discover()?;
        cached = Some(found.clone());
        Ok(found)
    };
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    run_statements(
        &file,
        &statements,
        &mut session,
        &mut omc,
        &mut stdout.lock(),
        &mut stderr.lock(),
    )
}

fn usage() -> BackendError {
    BackendError::InvalidInput(format!(
        "usage: run-script FILE.mos [--work-dir DIR]\nsupported Dymola commands: {}",
        supported_commands().join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(statement: &Statement) -> (&str, &[Argument]) {
        match &statement.kind {
            StatementKind::Call {
                function,
                arguments,
            } => (function, arguments),
            other => panic!("expected a call, got {other:?}"),
        }
    }

    #[test]
    fn parses_calls_with_comments_strings_arrays_and_named_arguments() {
        let script = r#"// A Dymola script
cd("work dir");  /* block
comment */ openModel("models/Ball.mo", changeDirectory=false);
simulateModel("Ball(e=0.5)", 0, 3, 300, 0, "Dassl", 1e-6, 0, "run \"1\"",
    initialNames={"h", "v"}, initialValues={1.5, -2});
translateModel(problem="Ball")
exit()
"#;
        let statements = parse("s.mos", script).unwrap();
        assert_eq!(statements.len(), 5, "{statements:#?}");
        assert_eq!(statements[0].line, 2);
        assert_eq!(call(&statements[1]).0, "openModel");
        assert_eq!(statements[1].line, 3);
        let (function, arguments) = call(&statements[2]);
        assert_eq!(function, "simulateModel");
        assert_eq!(statements[2].line, 4);
        assert_eq!(arguments.len(), 11);
        assert_eq!(arguments[6].value, Value::Num("1e-6".into()));
        assert_eq!(arguments[8].value, Value::Str("run \"1\"".into()));
        assert_eq!(arguments[9].name.as_deref(), Some("initialNames"));
        assert_eq!(
            arguments[10].value,
            Value::Array(vec![Value::Num("1.5".into()), Value::Num("-2".into())])
        );
        assert_eq!(call(&statements[3]).1[0].name.as_deref(), Some("problem"));
        assert_eq!(statements[4].line, 7);
    }

    #[test]
    fn syntax_errors_name_the_file_and_line() {
        for (script, line, text) in [
            ("cd(\"a\");\nopenModel(\"x.mo\"\n", 2, "missing `)`"),
            (
                "cd(\"a\");\n\nsimulateModel(\"M\", stopTime=)",
                3,
                "expected a value",
            ),
            ("cd(\"a\")\n\"stray\"", 2, "found a string"),
            ("cd(\"unterminated);\n", 1, "unterminated string"),
            ("/* never closed\ncd(\"a\")", 1, "unterminated `/*`"),
            ("openModel(path=file);", 1, "not a literal"),
            ("cd(\"a\") $", 1, "unexpected character"),
        ] {
            let error = parse("s.mos", script).unwrap_err().to_string();
            assert!(
                error.contains(&format!("s.mos:{line}: syntax error")) && error.contains(text),
                "{script:?}: {error}"
            );
        }
    }

    fn run_text(
        script: &str,
        session: &mut Session,
    ) -> (Result<bool, BackendError>, String, String) {
        let statements = parse("s.mos", script).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut omc = || Err(BackendError::InvalidInput("no OMC in unit tests".into()));
        let result = run_statements("s.mos", &statements, session, &mut omc, &mut out, &mut err);
        (
            result,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omola-script-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(dir.join("models/Ball.mo"), "model Ball end Ball;").unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn open_model_and_cd_carry_session_state() {
        let dir = temp_dir("state");
        let mut session = Session::new(dir.clone());
        let (result, out, _) = run_text(
            "openModel(\"models/Ball.mo\", changeDirectory=false);\nopenModel(\"models/Ball.mo\", false, false);\ncd(\"models\");",
            &mut session,
        );
        assert!(result.unwrap());
        assert_eq!(out, "true\ntrue\ntrue\n");
        assert_eq!(session.opened, [dir.join("models/Ball.mo")]);
        assert_eq!(session.cwd, dir.join("models"));

        // openModel changes to the file's directory by default, as Dymola does.
        let mut session = Session::new(dir.clone());
        let (result, _, _) = run_text("openModel(\"models/Ball.mo\")", &mut session);
        assert!(result.unwrap());
        assert_eq!(session.cwd, dir.join("models"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn clear_only_accepts_a_bare_line_or_no_arguments() {
        let statements = parse(
            "s.mos",
            "clear\n// comment\nopenModel(\"a.mo\"); Dymola.clear(); clear;",
        )
        .unwrap();
        assert_eq!(statements.len(), 4);
        assert_eq!(statements[0].line, 1);
        assert_eq!(call(&statements[0]), ("clear", &[][..]));
        assert_eq!(call(&statements[2]), ("Dymola.clear", &[][..]));
        assert!(parse("s.mos", "clear openModel(\"a.mo\");").is_err());
        assert!(parse("s.mos", "clear \"a.mo\";").is_err());
        assert!(parse("s.mos", "unknown\nopenModel(\"a.mo\");").is_err());
    }

    #[test]
    fn clear_discards_only_own_session_references_without_touching_disk() {
        let dir = temp_dir("clear");
        let source = dir.join("models/Ball.mo");
        let csv = dir.join("result.csv");
        let result_bytes = b"time,x\n0,1\n1,2\n";
        std::fs::write(&csv, result_bytes).unwrap();
        let mut first = Session::new(dir.clone());
        let mut second = Session::new(dir.clone());
        for session in [&mut first, &mut second] {
            session.opened.push(source.clone());
            session.last_result = Some(csv.clone());
            assert!(run_text("plot({\"x\"});", session).0.unwrap());
        }
        let (result, _, _) = run_text("clear(true);", &mut first);
        assert!(result.is_err());
        assert_eq!(first.opened.as_slice(), std::slice::from_ref(&source));
        assert_eq!(first.last_result.as_ref(), Some(&csv));
        assert!(first.plot.is_some());
        let (result, out, _) = run_text("clear(); clear;", &mut first);
        assert!(result.unwrap());
        assert_eq!(out, "true\ntrue\n");
        assert_eq!(first.cwd, dir);
        assert!(first.opened.is_empty() && first.last_result.is_none() && first.plot.is_none());
        assert_eq!(second.opened.as_slice(), std::slice::from_ref(&source));
        assert_eq!(second.last_result.as_ref(), Some(&csv));
        assert!(second.plot.is_some());
        let (result, _, err) = run_text("exportPlotAsImage(\"stale.svg\");", &mut first);
        assert!(!result.unwrap());
        assert!(err.contains("there is no plot to export"));
        assert!(!dir.join("stale.svg").exists());
        let (result, _, err) = run_text("plot({\"x\"});", &mut first);
        assert!(!result.unwrap());
        assert!(err.contains("no simulation result"));
        assert_eq!(std::fs::read(&csv).unwrap(), result_bytes);
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            "model Ball end Ball;"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_false_result_stops_the_script_and_keeps_earlier_output() {
        let dir = temp_dir("false");
        let mut session = Session::new(dir.clone());
        let (result, out, err) = run_text(
            "cd(\"models\");\nopenModel(\"missing.mo\");\ncd(\"..\");",
            &mut session,
        );
        assert!(!result.unwrap());
        assert_eq!(out, "true\nfalse\n");
        assert!(
            err.contains("s.mos:2: openModel: model file is not readable"),
            "{err}"
        );
        assert!(err.contains("the script stops here"), "{err}");
        // Simulating before any openModel is a false result, not a crash.
        let mut session = Session::new(dir.clone());
        let (result, out, err) = run_text("simulateModel(\"Ball\")", &mut session);
        assert!(!result.unwrap());
        assert_eq!(out, "false\n");
        assert!(err.contains("openModel first"), "{err}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unsupported_commands_and_arguments_name_the_line() {
        let dir = temp_dir("unsupported");
        for (script, line, text) in [
            (
                "cd(\"models\");\nplotExpression(\"x\");",
                2,
                "unsupported Dymola command `plotExpression`",
            ),
            (
                "cd(\"models\");\n\nAdvanced.Define.DAEsolver = true;",
                3,
                "unsupported Dymola command `Advanced.Define.DAEsolver = ...`",
            ),
            (
                "simulateModel(\"Ball\", logLevel=3)",
                1,
                "unsupported argument `logLevel` of Dymola command `simulateModel`",
            ),
            (
                "simulateModel(\"Ball\", stopTime=1, outputInterval=0.3)",
                1,
                "partial final interval",
            ),
            (
                "simulateModel(\"Ball\", stopTime=0.30000000000000004, outputInterval=1e-1)",
                1,
                "partial final interval",
            ),
            ("simulateModel(\"Ball\", method=\"Heun\")", 1, "Heun"),
            (
                "simulateModel(\"Ball\", fixedstepsize=0.1)",
                1,
                "unsupported argument `fixedstepsize`",
            ),
            (
                "simulateModel(\"Ball\", method=\"NoSuchSolver\")",
                1,
                "NoSuchSolver",
            ),
            (
                "simulateModel(\"Ball(e=start)\")",
                1,
                "only numeric `name=value` modifiers",
            ),
            ("checkModel(\"Ball\", simulate=true)", 1, "simulate=true"),
            ("cd(1)", 1, "`dir` must be a string"),
            ("cd(\"a\", \"b\")", 1, "at most 1 positional"),
            (
                "simulateModel(stopTime=1, \"Ball\")",
                1,
                "positional argument after a named",
            ),
            (
                "simulateModel(\"Ball\", stopTime=1, stopTime=2)",
                1,
                "given twice",
            ),
        ] {
            let mut session = Session::new(dir.clone());
            let (result, _, _) = run_text(script, &mut session);
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains(&format!("s.mos:{line}: ")) && error.contains(text),
                "{script:?}: {error}"
            );
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn exit_stops_successfully_and_dymola_prefix_is_accepted() {
        let dir = temp_dir("exit");
        let mut session = Session::new(dir.clone());
        let (result, out, _) = run_text(
            "Dymola.cd(\"models\");\nexit();\nnoSuchCommand();",
            &mut session,
        );
        assert!(result.unwrap());
        assert_eq!(out, "true\n");
        std::fs::remove_dir_all(dir).ok();
    }

    fn bound(arguments: &str) -> Bound {
        let statements = parse("s.mos", &format!("simulateModel({arguments})")).unwrap();
        let (_, arguments) = call(&statements[0]);
        bind("simulateModel", arguments).unwrap()
    }

    #[test]
    fn simulate_model_applies_dymola_defaults_and_maps_arguments() {
        let request = simulate_request(&bound("\"Ball\"")).unwrap();
        assert_eq!(
            request,
            SimulateRequest {
                class: "Ball".into(),
                parameters: Vec::new(),
                start_time: 0.0,
                stop_time: 1.0,
                number_of_intervals: None,
                method: Some("dassl"),
                tolerance: 1e-4,
                result_file: "dsres".into(),
                initial: Vec::new(),
            }
        );
        let request = simulate_request(&bound(
            "\"Pkg.Ball(e=0.5, g=9.81)\", 1, 3, 0, 0.5, \"Dassl\", 1e-6, 0, \"run1\", initialNames={\"h\"}, initialValues={2}",
        ))
        .unwrap();
        assert_eq!(request.class, "Pkg.Ball");
        assert_eq!(
            request.parameters,
            [("e".into(), "0.5".into()), ("g".into(), "9.81".into())]
        );
        assert_eq!(request.number_of_intervals, Some(4));
        assert_eq!(request.method, Some("dassl"));
        assert_eq!(request.tolerance, 1e-6);
        assert_eq!(request.result_file, "run1");
        assert_eq!(request.initial, [("h".into(), "2".into())]);
        assert_eq!(
            simulate_request(&bound("\"Ball\", numberOfIntervals=250"))
                .unwrap()
                .number_of_intervals,
            Some(250)
        );
        assert_eq!(
            simulate_request(&bound(
                "\"Ball\", startTime=100, stopTime=100.3, outputInterval=0.1"
            ))
            .unwrap()
            .number_of_intervals,
            Some(3)
        );
        assert!(simulate_request(&bound(
            "\"Ball\", startTime=100, stopTime=100.30000000000002, outputInterval=0.1"
        ))
        .is_err());
        assert!(simulate_request(&bound(
            "\"Ball\", startTime=10000000000000000, stopTime=10000000000000002, outputInterval=0.1"
        ))
        .is_err());
        assert!(simulate_request(&bound(
            "\"Ball\", startTime=10000000000000000, stopTime=10000000000000006, outputInterval=2.9"
        ))
        .is_err());
        assert_eq!(
            simulate_request(&bound(
                "\"Ball\", startTime=100.1, stopTime=100.4, outputInterval=0.1"
            ))
            .unwrap()
            .number_of_intervals,
            Some(3)
        );
        assert!(simulate_request(&bound(
            "\"Ball\", startTime=100.1, stopTime=100.40000000000002, outputInterval=0.1"
        ))
        .is_err());
        assert!(simulate_request(&bound(
            "\"Ball\", startTime=100.1, stopTime=100.39999999999999, outputInterval=0.1"
        ))
        .is_err());
        for (arguments, text) in [
            ("\"\"", "without a `problem`"),
            ("\"Ball\", stopTime=-1", "earlier than startTime"),
            ("\"Ball\", numberOfIntervals=1.5", "non-negative integer"),
            ("\"Ball\", resultFile=\"../x\"", "result file name"),
            ("\"Ball\", initialNames={\"h\"}", "requires initialValues"),
            (
                "\"Ball\", initialNames={\"h\",\"v\"}, initialValues={1}",
                "2 names",
            ),
            (
                "\"Ball(e=1)\", initialNames={\"e\"}, initialValues={1}",
                "both as a parameter",
            ),
            ("\"Ball\", tolerance=0", "tolerance"),
        ] {
            let message = match simulate_request(&bound(arguments)).unwrap_err() {
                Refusal::Unsupported(message) | Refusal::Invalid(message) => message,
            };
            assert!(message.contains(text), "{arguments}: {message}");
        }
    }

    #[test]
    fn typed_initial_values_keep_original_numeric_literals() {
        let request = simulate_request(&bound(
            r#""Ball", initialNames={"a","b","c","d","e"}, initialValues={1.00000000000000001, - 2.00000000000000001, 1e-400, + 3e0, -0.0}"#,
        )).unwrap();
        assert_eq!(
            request.initial,
            [
                ("a".into(), "1.00000000000000001".into()),
                ("b".into(), "-2.00000000000000001".into()),
                ("c".into(), "1e-400".into()),
                ("d".into(), "+3e0".into()),
                ("e".into(), "-0.0".into()),
            ]
        );
    }

    #[test]
    fn every_supported_command_has_a_signature() {
        assert_eq!(
            supported_commands(),
            [
                "cd",
                "openModel",
                "clear",
                "checkModel",
                "translateModel",
                "simulateModel",
                "plot",
                "exportPlotAsImage",
                "exit"
            ]
        );
    }

    #[test]
    fn plot_and_export_use_the_last_result() {
        let dir = temp_dir("plot");
        std::fs::write(dir.join("r.csv"), "time,x,y\n0,1,2\n1,0.5,1\n").unwrap();
        let mut session = Session::new(dir.clone());

        let (result, out, err) = run_text("plot({\"x\"});", &mut session);
        assert!(!result.unwrap());
        assert_eq!(out, "false\n");
        assert!(err.contains("run simulateModel first"), "{err}");

        session.last_result = Some(dir.join("r.csv"));
        let (result, out, err) = run_text(
            "plot({\"x\", \"y\"});\nexportPlotAsImage(\"plots/xy.svg\");",
            &mut session,
        );
        assert!(result.unwrap(), "{err}");
        assert_eq!(out, "true\ntrue\n");
        let svg = std::fs::read_to_string(dir.join("plots/xy.svg")).unwrap();
        assert_eq!(svg.matches("<polyline").count(), 2);

        let (result, _, err) = run_text("plot({\"x\", \"nope\"});", &mut session);
        assert!(!result.unwrap());
        assert!(err.contains("has no variable `nope`"), "{err}");

        for (script, text) in [
            ("exportPlotAsImage(\"xy.png\");", "only .svg is written"),
            ("exportPlotAsImage(\"xy.svg\", 2);", "only the current plot"),
            (
                "plot({\"x\"}, legends={\"a\"});",
                "unsupported argument `legends`",
            ),
        ] {
            let (result, _, err) = run_text(script, &mut session);
            let message = match result {
                Err(error) => error.to_string(),
                Ok(passed) => {
                    assert!(!passed, "{script}");
                    err
                }
            };
            assert!(message.contains(text), "{script}: {message}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
