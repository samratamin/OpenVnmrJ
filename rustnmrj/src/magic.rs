// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// MAGICAL syntax is defined in src/vnmr/magic.gram.y and magic.lex.l.
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeMap, fs::File, io::Read, path::PathBuf};

const SOURCE_LIMIT: u64 = 128 * 1024;
const FRAME_LIMIT: usize = 32;
const STEP_LIMIT: usize = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Real(f64),
    Text(String),
}

impl Value {
    pub fn real(&self) -> Result<f64> {
        match self {
            Self::Real(number) => Ok(*number),
            Self::Text(_) => bail!("Expected a numeric value"),
        }
    }

    pub fn text(&self) -> Result<&str> {
        match self {
            Self::Text(string) => Ok(string),
            Self::Real(_) => bail!("Expected a string value"),
        }
    }

    fn truth(&self) -> Result<bool> {
        Ok(self.real()? != 0.0)
    }

    pub fn display(&self) -> String {
        match self {
            Self::Real(number) => number.to_string(),
            Self::Text(text) => text.clone(),
        }
    }
}

pub(crate) type ReturnSlots = Vec<Option<Value>>;

pub(crate) fn filled_slots(values: Vec<Value>) -> ReturnSlots {
    values.into_iter().map(Some).collect()
}

pub(crate) enum SavedArray {
    MissingArchive,
    MissingParameter,
    Values(Vec<Value>),
}

pub(crate) trait Host {
    fn read(&mut self, name: &str, index: usize) -> Result<Value>;
    fn assign(&mut self, name: &str, index: usize, value: Value) -> Result<()>;
    fn read_saved_array(
        &mut self,
        path: &str,
        parameter: &str,
        noabort: bool,
    ) -> Result<SavedArray> {
        crate::archive::read_saved_array(None, path, parameter, noabort)
    }
    fn call(
        &mut self,
        name: &str,
        arguments: &[Value],
        returns: usize,
    ) -> Result<Option<ReturnSlots>>;
}

pub(crate) fn run(source: &str, directories: &[PathBuf], host: &mut impl Host) -> Result<()> {
    let program = parse(source)?;
    let mut machine = Machine {
        host,
        directories,
        steps: STEP_LIMIT,
        frames: 0,
    };
    machine.block(&program, &mut BTreeMap::new())?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Name(String),
    Value(Value),
    Symbol(&'static str),
    End,
}

#[derive(Clone)]
struct Lexeme {
    token: Token,
    line: usize,
}

fn tokenize(source: &str) -> Result<Vec<Lexeme>> {
    ensure!(
        source.len() as u64 <= SOURCE_LIMIT,
        "MAGICAL source is too large"
    );
    let mut tokens = Vec::new();
    let mut chars = source.chars().peekable();
    let mut line = 1;
    while let Some(c) = chars.next() {
        let token = match c {
            '\n' => {
                line += 1;
                continue;
            }
            c if c.is_whitespace() => continue,
            '/' if chars.peek() == Some(&'/') => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        line += 1;
                        break;
                    }
                }
                continue;
            }
            '/' if chars.next_if_eq(&'*').is_some() => {
                let start = line;
                loop {
                    match chars.next() {
                        Some('*') if chars.next_if_eq(&'/').is_some() => break,
                        Some('\n') => line += 1,
                        Some(_) => {}
                        None => bail!("Line {start}: unclosed block comment"),
                    }
                }
                continue;
            }
            '"' => {
                let start = line;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\n') => line += 1,
                        Some(_) => {}
                        None => bail!("Line {start}: unclosed comment"),
                    }
                }
                continue;
            }
            '\'' => {
                let mut value = String::new();
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some('\\') if matches!(chars.peek(), Some('\'' | '\\')) => {
                            value.push(chars.next().unwrap());
                        }
                        Some(next) if next != '\n' => value.push(next),
                        _ => bail!("Line {line}: unclosed string"),
                    }
                }
                Token::Value(Value::Text(value))
            }
            c if c.is_ascii_alphabetic() || matches!(c, '_' | '$') => {
                let mut name = String::from(c);
                if c == '$' && chars.next_if_eq(&'#').is_some() {
                    name.push('#');
                    if chars.next_if_eq(&'#').is_some() {
                        name.push('#');
                    }
                }
                while let Some(next) =
                    chars.next_if(|next| next.is_ascii_alphanumeric() || *next == '_')
                {
                    name.push(next);
                }
                Token::Name(name)
            }
            c if c.is_ascii_digit() || c == '.' => {
                let mut number = String::from(c);
                while let Some(next) = chars.next_if(|next| next.is_ascii_digit() || *next == '.') {
                    number.push(next);
                }
                if let Some(exponent) = chars.next_if(|next| matches!(next, 'E' | 'e')) {
                    number.push(exponent);
                    if let Some(sign) = chars.next_if(|next| matches!(next, '+' | '-')) {
                        number.push(sign);
                    }
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        number.push(digit);
                    }
                }
                let value: f64 = number
                    .parse()
                    .with_context(|| format!("Line {line}: invalid number {number}"))?;
                ensure!(value.is_finite(), "Line {line}: number out of range");
                Token::Value(Value::Real(value))
            }
            '<' if chars.next_if_eq(&'=').is_some() => Token::Symbol("<="),
            '<' if chars.next_if_eq(&'>').is_some() => Token::Symbol("<>"),
            '>' if chars.next_if_eq(&'=').is_some() => Token::Symbol(">="),
            '(' => Token::Symbol("("),
            ')' => Token::Symbol(")"),
            '[' => Token::Symbol("["),
            ']' => Token::Symbol("]"),
            '?' => Token::Symbol("?"),
            ',' => Token::Symbol(","),
            ':' => Token::Symbol(":"),
            '=' => Token::Symbol("="),
            '<' => Token::Symbol("<"),
            '>' => Token::Symbol(">"),
            '+' => Token::Symbol("+"),
            '-' => Token::Symbol("-"),
            '*' => Token::Symbol("*"),
            '/' => Token::Symbol("/"),
            _ => bail!("Line {line}: unsupported MAGICAL character {c:?}"),
        };
        tokens.push(Lexeme { token, line });
    }
    tokens.push(Lexeme {
        token: Token::End,
        line,
    });
    Ok(tokens)
}

struct Variable {
    name: String,
    index: Option<Box<Expression>>,
}

enum Expression {
    Value(Value),
    Variable(Variable),
    Unary(Unary, Box<Self>),
    Binary(Binary, Box<Self>, Box<Self>),
}

#[derive(Clone, Copy)]
enum Unary {
    Minus,
    Not,
    Sqrt,
    Trunc,
    Size,
}

#[derive(Clone, Copy)]
enum Binary {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

struct Statement {
    line: usize,
    kind: StatementKind,
}

enum StatementKind {
    Assign(Variable, Expression),
    Query(Variable),
    Call(String, Vec<Expression>, Vec<Variable>),
    If(Vec<(Expression, Vec<Statement>)>, Vec<Statement>),
    While(Expression, Vec<Statement>),
    Repeat(Vec<Statement>, Expression),
    Break,
    Return(Vec<Expression>),
}

struct Parser {
    lexemes: Vec<Lexeme>,
    next: usize,
    depth: usize,
}

fn parse(source: &str) -> Result<Vec<Statement>> {
    let mut parser = Parser {
        lexemes: tokenize(source)?,
        next: 0,
        depth: 0,
    };
    let statements = parser.sequence(&[])?;
    Ok(statements)
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.lexemes[self.next].token
    }
    fn line(&self) -> usize {
        self.lexemes[self.next].line
    }

    fn take(&mut self) -> Token {
        let token = self.peek().clone();
        if token != Token::End {
            self.next += 1;
        }
        token
    }

    fn word(&self, name: &str) -> bool {
        matches!(self.peek(), Token::Name(word) if word.eq_ignore_ascii_case(name))
    }

    fn symbol(&mut self, symbol: &'static str) -> bool {
        if self.peek() == &Token::Symbol(symbol) {
            self.take();
            true
        } else {
            false
        }
    }

    fn require(&mut self, symbol: &'static str) -> Result<()> {
        ensure!(self.symbol(symbol), "Expected {symbol}");
        Ok(())
    }

    fn require_word(&mut self, word: &str) -> Result<()> {
        ensure!(self.word(word), "Expected {word}");
        self.take();
        Ok(())
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        ensure!(self.depth < 96, "MAGICAL syntax is nested too deeply");
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn sequence(&mut self, stop: &[&str]) -> Result<Vec<Statement>> {
        self.nested(|parser| {
            let mut statements = Vec::new();
            while *parser.peek() != Token::End && !stop.iter().any(|word| parser.word(word)) {
                let line = parser.line();
                let kind = parser
                    .statement()
                    .with_context(|| format!("MAGICAL line {line}"))?;
                statements.push(Statement { line, kind });
            }
            Ok(statements)
        })
    }

    fn statement(&mut self) -> Result<StatementKind> {
        if self.word("if") {
            self.take();
            let mut branches = Vec::new();
            loop {
                let condition = self.expression(0)?;
                self.require_word("then")?;
                branches.push((condition, self.sequence(&["elseif", "else", "endif"])?));
                if !self.word("elseif") {
                    break;
                }
                self.take();
            }
            let otherwise = if self.word("else") {
                self.take();
                self.sequence(&["endif"])?
            } else {
                Vec::new()
            };
            self.require_word("endif")?;
            return Ok(StatementKind::If(branches, otherwise));
        }
        if self.word("while") {
            self.take();
            let condition = self.expression(0)?;
            self.require_word("do")?;
            let body = self.sequence(&["endwhile"])?;
            self.require_word("endwhile")?;
            return Ok(StatementKind::While(condition, body));
        }
        if self.word("repeat") {
            self.take();
            let body = self.sequence(&["until"])?;
            self.require_word("until")?;
            return Ok(StatementKind::Repeat(body, self.expression(0)?));
        }
        if self.word("return") {
            self.take();
            return Ok(StatementKind::Return(self.arguments()?));
        }
        if self.word("break") {
            self.take();
            return Ok(StatementKind::Break);
        }
        let variable = self.variable()?;
        if self.symbol("=") {
            Ok(StatementKind::Assign(variable, self.expression(0)?))
        } else if self.symbol("?") {
            Ok(StatementKind::Query(variable))
        } else {
            ensure!(
                variable.index.is_none() && !variable.name.starts_with('$'),
                "Expected an assignment or query"
            );
            let arguments = self.arguments()?;
            let mut returns = Vec::new();
            if self.symbol(":") {
                loop {
                    returns.push(self.variable()?);
                    if !self.symbol(",") {
                        break;
                    }
                }
            }
            Ok(StatementKind::Call(variable.name, arguments, returns))
        }
    }

    fn variable(&mut self) -> Result<Variable> {
        let Token::Name(name) = self.take() else {
            bail!("Expected a name")
        };
        self.index(name)
    }

    fn index(&mut self, name: String) -> Result<Variable> {
        let index = if self.symbol("[") {
            let expression = self.expression(0)?;
            self.require("]")?;
            Some(Box::new(expression))
        } else {
            None
        };
        Ok(Variable { name, index })
    }

    fn arguments(&mut self) -> Result<Vec<Expression>> {
        let mut arguments = Vec::new();
        if self.symbol("(") && !self.symbol(")") {
            loop {
                arguments.push(self.expression(0)?);
                if !self.symbol(",") {
                    break;
                }
            }
            self.require(")")?;
        }
        Ok(arguments)
    }

    fn expression(&mut self, priority: u8) -> Result<Expression> {
        self.nested(|parser| {
            let start = parser.next;
            let mut left = match parser.take() {
                Token::Value(value) => Expression::Value(value),
                Token::Symbol("(") => {
                    let grouped = parser.expression(0)?;
                    parser.require(")")?;
                    grouped
                }
                Token::Symbol("-") => {
                    Expression::Unary(Unary::Minus, Box::new(parser.expression(7)?))
                }
                Token::Symbol("+") => parser.expression(7)?,
                Token::Name(name) => {
                    let operation = match name.to_ascii_lowercase().as_str() {
                        "not" => Some(Unary::Not),
                        "sqrt" => Some(Unary::Sqrt),
                        "trunc" => Some(Unary::Trunc),
                        "size" => Some(Unary::Size),
                        _ => None,
                    };
                    if let Some(operation) = operation {
                        Expression::Unary(
                            operation,
                            Box::new(parser.expression(if matches!(operation, Unary::Not) {
                                3
                            } else {
                                7
                            })?),
                        )
                    } else {
                        Expression::Variable(parser.index(name)?)
                    }
                }
                _ => bail!("Expected an expression"),
            };
            while let Some((power, op)) = binary(parser.peek()) {
                if power < priority {
                    break;
                }
                ensure!(parser.next - start < 250, "MAGICAL expression is too long");
                parser.take();
                let right = parser.expression(power + 1)?;
                left = Expression::Binary(op, Box::new(left), Box::new(right));
            }
            Ok(left)
        })
    }
}

fn binary(token: &Token) -> Option<(u8, Binary)> {
    use Binary::*;
    Some(match token {
        Token::Name(name) if name.eq_ignore_ascii_case("or") => (1, Or),
        Token::Name(name) if name.eq_ignore_ascii_case("and") => (2, And),
        Token::Symbol("=") => (3, Eq),
        Token::Symbol("<>") => (3, Ne),
        Token::Symbol("<") => (3, Lt),
        Token::Symbol("<=") => (3, Le),
        Token::Symbol(">") => (3, Gt),
        Token::Symbol(">=") => (3, Ge),
        Token::Symbol("+") => (4, Add),
        Token::Symbol("-") => (4, Sub),
        Token::Symbol("*") => (5, Mul),
        Token::Symbol("/") => (5, Div),
        Token::Name(name) if name.eq_ignore_ascii_case("mod") => (5, Mod),
        _ => return None,
    })
}

fn saved_array_arguments(values: &[Value]) -> Option<(&str, &str, &str, bool)> {
    let (path, parameter, destination, noabort) = match values {
        [path, parameter, destination] => (path, parameter, destination, false),
        [path, Value::Text(flag), parameter, destination] if flag == "noabort" => {
            (path, parameter, destination, true)
        }
        _ => return None,
    };
    let destination = destination.text().ok()?;
    if !destination.starts_with('$') {
        return None;
    }
    Some((
        path.text().ok()?,
        parameter.text().ok()?,
        destination,
        noabort,
    ))
}

type Frame = BTreeMap<String, Vec<Value>>;

enum Flow {
    Next,
    Break,
    Return(Vec<Value>),
}

struct Machine<'a, H> {
    host: &'a mut H,
    directories: &'a [PathBuf],
    steps: usize,
    frames: usize,
}

impl<H: Host> Machine<'_, H> {
    fn step(&mut self) -> Result<()> {
        self.steps = self
            .steps
            .checked_sub(1)
            .context("MAGICAL execution limit reached")?;
        Ok(())
    }

    fn block(&mut self, statements: &[Statement], locals: &mut Frame) -> Result<Flow> {
        for statement in statements {
            self.step()?;
            let flow = self
                .execute(&statement.kind, locals)
                .with_context(|| format!("MAGICAL line {}", statement.line))?;
            if !matches!(flow, Flow::Next) {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    fn execute(&mut self, kind: &StatementKind, locals: &mut Frame) -> Result<Flow> {
        match kind {
            StatementKind::Assign(variable, expression) => {
                let value = self.evaluate(expression, locals)?;
                self.assign(variable, value, locals)?;
            }
            StatementKind::Query(variable) => {
                let value = self.variable(variable, locals)?.display();
                self.host.call(
                    "echo",
                    &[Value::Text(format!("{} = {value}", variable.name))],
                    0,
                )?;
            }
            StatementKind::Call(name, arguments, returns) => {
                let values = self.evaluate_list(arguments, locals)?;
                let output = if name == "rtv"
                    && returns.len() == 1
                    && let Some((path, parameter, destination, noabort)) =
                        saved_array_arguments(&values)
                {
                    match self.host.read_saved_array(path, parameter, noabort)? {
                        SavedArray::Values(elements) => {
                            let count = elements.len() as f64;
                            locals.insert(destination.to_owned(), elements);
                            vec![Some(Value::Real(count))]
                        }
                        SavedArray::MissingArchive => Vec::new(),
                        SavedArray::MissingParameter => vec![Some(Value::Real(0.0))],
                    }
                } else {
                    match self.host.call(name, &values, returns.len())? {
                        Some(output) => output,
                        None => filled_slots(self.macro_call(name, &values, returns.len())?),
                    }
                };
                if name == "rtv"
                    && returns.is_empty()
                    && self
                        .directories
                        .iter()
                        .any(|directory| crate::appdirs::readable(&directory.join("fixpar")))
                    && let Err(error) = self.macro_call("fixpar", &[], 0)
                {
                    // The original rtv reports the nested command error,
                    // then lets the caller continue with its imported records.
                    self.host
                        .call("echo", &[Value::Text(format!("fixpar: {error:#}"))], 0)?;
                }
                // VNMR leaves each destination untouched if the call returns
                // no value in that position.
                for (destination, value) in returns.iter().zip(output) {
                    if let Some(value) = value {
                        self.assign(destination, value, locals)?;
                    }
                }
            }
            StatementKind::If(branches, otherwise) => {
                for (condition, body) in branches {
                    if self.evaluate(condition, locals)?.truth()? {
                        return self.block(body, locals);
                    }
                }
                return self.block(otherwise, locals);
            }
            StatementKind::While(condition, body) => {
                while self.evaluate(condition, locals)?.truth()? {
                    self.step()?;
                    match self.block(body, locals)? {
                        Flow::Break => break,
                        Flow::Next => {}
                        output => return Ok(output),
                    }
                }
            }
            StatementKind::Repeat(body, condition) => loop {
                self.step()?;
                match self.block(body, locals)? {
                    Flow::Break => break,
                    Flow::Next => {}
                    output => return Ok(output),
                }
                if self.evaluate(condition, locals)?.truth()? {
                    break;
                }
            },
            StatementKind::Break => return Ok(Flow::Break),
            StatementKind::Return(expressions) => {
                return Ok(Flow::Return(self.evaluate_list(expressions, locals)?));
            }
        }
        Ok(Flow::Next)
    }

    fn evaluate_list(&mut self, list: &[Expression], locals: &Frame) -> Result<Vec<Value>> {
        list.iter()
            .map(|value| self.evaluate(value, locals))
            .collect()
    }

    fn macro_call(&mut self, name: &str, values: &[Value], returns: usize) -> Result<Vec<Value>> {
        ensure!(
            self.frames < FRAME_LIMIT,
            "MAGICAL macro recursion limit reached"
        );
        let (path, source) = self.find_macro(name)?;
        let program = parse(&source).with_context(|| format!("Reading {}", path.display()))?;
        let mut locals = BTreeMap::new();
        locals.insert("$0".to_owned(), vec![Value::Text(name.to_owned())]);
        locals.insert("$#".to_owned(), vec![Value::Real(values.len() as f64)]);
        locals.insert("$##".to_owned(), vec![Value::Real(returns as f64)]);
        for (index, value) in values.iter().enumerate() {
            locals.insert(format!("${}", index + 1), vec![value.clone()]);
        }
        self.frames += 1;
        let outcome = self
            .block(&program, &mut locals)
            .with_context(|| format!("Macro {name}"));
        self.frames -= 1;
        match outcome? {
            Flow::Return(values) => Ok(values),
            Flow::Next => Ok(Vec::new()),
            Flow::Break => bail!("break outside a loop"),
        }
    }

    fn find_macro(&self, name: &str) -> Result<(PathBuf, String)> {
        for directory in self.directories {
            let path = directory.join(name);
            if !crate::appdirs::readable(&path) {
                continue;
            }
            ensure!(
                path.is_file(),
                "{} is not a regular macro file",
                path.display()
            );
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("Opening {}", path.display()));
                }
            };
            ensure!(
                file.metadata()?.is_file(),
                "{} is not a regular macro file",
                path.display()
            );
            let mut source = String::new();
            file.take(SOURCE_LIMIT + 1)
                .read_to_string(&mut source)
                .with_context(|| format!("Reading {}", path.display()))?;
            return Ok((path, source));
        }
        bail!("Unknown command or macro {name}");
    }

    fn index(&mut self, variable: &Variable, locals: &Frame) -> Result<usize> {
        if let Some(expression) = &variable.index {
            let index = self.evaluate(expression, locals)?.real()?;
            ensure!(
                (1.0..=1_048_576.0).contains(&index) && index.fract() == 0.0,
                "Invalid MAGICAL array index"
            );
            Ok(index as usize)
        } else {
            Ok(1)
        }
    }

    fn assign(&mut self, variable: &Variable, value: Value, locals: &mut Frame) -> Result<()> {
        let index = self.index(variable, locals)?;
        if variable.name.starts_with('$') {
            if variable.index.is_none() {
                locals.insert(variable.name.clone(), vec![value]);
            } else {
                let array = locals.entry(variable.name.clone()).or_default();
                ensure!(
                    index <= array.len() + 1,
                    "Local array indexes must be assigned in order"
                );
                if index == array.len() + 1 {
                    array.push(value);
                } else {
                    array[index - 1] = value;
                }
            }
            Ok(())
        } else {
            self.host.assign(&variable.name, index, value)
        }
    }

    fn variable(&mut self, variable: &Variable, locals: &Frame) -> Result<Value> {
        let index = self.index(variable, locals)?;
        if variable.name.starts_with('$') {
            locals
                .get(&variable.name)
                .with_context(|| format!("Undefined local variable {}", variable.name))?
                .get(index - 1)
                .cloned()
                .with_context(|| format!("No value for {}[{index}]", variable.name))
        } else {
            self.host.read(&variable.name, index)
        }
    }

    fn evaluate(&mut self, expression: &Expression, locals: &Frame) -> Result<Value> {
        match expression {
            Expression::Value(value) => Ok(value.clone()),
            Expression::Variable(variable) => self.variable(variable, locals),
            Expression::Unary(op, expr) => {
                let value = self.evaluate(expr, locals)?;
                if matches!(op, Unary::Size) {
                    return self
                        .host
                        .call("size", &[value], 1)?
                        .and_then(|values| values.into_iter().next().flatten())
                        .context("size returned no value");
                }
                let number = value.real()?;
                finite(match op {
                    Unary::Minus => -number,
                    Unary::Not => f64::from(number == 0.0),
                    Unary::Sqrt => number.sqrt(),
                    Unary::Trunc => number.trunc(),
                    Unary::Size => unreachable!(),
                })
            }
            Expression::Binary(op, left, right) => {
                let left = self.evaluate(left, locals)?;
                if (matches!(op, Binary::And) && !left.truth()?)
                    || (matches!(op, Binary::Or) && left.truth()?)
                {
                    return Ok(Value::Real(f64::from(matches!(op, Binary::Or))));
                }
                let right = self.evaluate(right, locals)?;
                evaluate_binary(*op, left, right)
            }
        }
    }
}

fn finite(value: f64) -> Result<Value> {
    ensure!(
        value.is_finite(),
        "MAGICAL arithmetic produced a non-finite value"
    );
    Ok(Value::Real(value))
}

fn evaluate_binary(op: Binary, a: Value, b: Value) -> Result<Value> {
    use Binary::*;
    if let (Value::Text(a), Value::Text(b)) = (&a, &b) {
        return Ok(match op {
            Add => {
                ensure!(
                    a.len().saturating_add(b.len()) as u64 <= SOURCE_LIMIT,
                    "MAGICAL string is too long"
                );
                Value::Text(format!("{a}{b}"))
            }
            Eq => Value::Real(f64::from(a == b)),
            Ne => Value::Real(f64::from(a != b)),
            _ => bail!("Unsupported string operation"),
        });
    }
    let (a, b) = (a.real()?, b.real()?);
    finite(match op {
        Or => f64::from(a != 0.0 || b != 0.0),
        And => f64::from(a != 0.0 && b != 0.0),
        Eq => f64::from(a == b),
        Ne => f64::from(a != b),
        Lt => f64::from(a < b),
        Le => f64::from(a <= b),
        Gt => f64::from(a > b),
        Ge => f64::from(a >= b),
        Add => a + b,
        Sub => a - b,
        Mul => a * b,
        Div => a / b,
        Mod => a % b,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fid::Dataset;
    use std::{fs, path::Path};

    #[derive(Default)]
    struct TestHost {
        parameters: BTreeMap<String, Value>,
        outputs: Vec<String>,
    }

    impl Host for TestHost {
        fn read(&mut self, name: &str, index: usize) -> Result<Value> {
            assert_eq!(index, 1);
            self.parameters
                .get(name)
                .cloned()
                .context("Unknown parameter")
        }
        fn assign(&mut self, name: &str, index: usize, value: Value) -> Result<()> {
            assert_eq!(index, 1);
            self.parameters.insert(name.to_owned(), value);
            Ok(())
        }
        fn call(
            &mut self,
            name: &str,
            args: &[Value],
            wanted: usize,
        ) -> Result<Option<ReturnSlots>> {
            if name == "rtv" {
                return crate::archive::read_values(None, args, wanted)
                    .map(|v| Some(filled_slots(v)));
            }
            if name != "echo" {
                return Ok(None);
            }
            self.outputs.extend(args.iter().map(Value::display));
            Ok(Some(Vec::new()))
        }
    }

    #[test]
    fn rtv_noabort_keeps_a_macro_variable_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("reference.par");
        fs::create_dir(&archive).unwrap();
        fs::write(
            archive.join("procpar"),
            "phase 7 1 8 0 1 3 1 0 1 64\n2 1 2\n0\n",
        )
        .unwrap();
        let mut host = TestHost::default();
        let command = format!(
            "$phase=10 rtv('{0}','phase',2):$phase \
             rtv('{0}','noabort','missing'):$phase echo($phase) \
             rtv('{0}','noabort','phase',3):$phase echo($phase) \
             rtv('{0}/missing.par','noabort','phase'):$phase echo($phase)",
            archive.display()
        );
        run(&command, &[], &mut host).unwrap();
        assert_eq!(host.outputs, ["2", "2", "2"]);
    }

    #[test]
    fn runs_the_shipped_getppm_macro_and_chains_results() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
        let archive = Dataset::open(&source.join("common/fidlib/fid1d.fid")).unwrap();
        let mut host = TestHost::default();
        for name in ["sw", "tof", "rfl", "rfp", "reffrq"] {
            host.parameters.insert(
                name.into(),
                Value::Real(archive.params.number(name).unwrap()),
            );
        }
        run(
            "getppm(tof):$ppm echo($ppm)",
            &[source.join("common/maclib")],
            &mut host,
        )
        .unwrap();
        let ppm = host.outputs[0].parse::<f64>().unwrap();
        assert!((ppm - 6.0001).abs() < 0.001);
    }

    #[test]
    fn evaluates_commands_in_order_and_keeps_nested_macro_locals_separate() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("pulsecount"),
            r#"
"macro pulsecount"
$index=0 $sum=0
while $index<$1 do
    $index=$index+1
    if $index mod 2 = 0 and $index <= $1 then $sum=$sum+$index endif
endwhile
return($sum,$#)
"#,
        )
        .unwrap();
        let mut host = TestHost::default();
        run(
            "$index=20 pulsecount(6):$sum,$argc rp=$sum+$index echo('args: '+ 'ok',$argc)",
            &[directory.path().into()],
            &mut host,
        )
        .unwrap();
        assert_eq!(host.parameters["rp"], Value::Real(32.0));
        assert_eq!(host.outputs, ["args: ok", "1"]);
        assert!(
            run("while 1 do endwhile", &[], &mut host)
                .unwrap_err()
                .chain()
                .any(|error| error.to_string().contains("execution limit"))
        );
    }
}
