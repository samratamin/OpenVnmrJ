use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

use super::{
    MINIMUM_DELAY,
    waveform::{TRIGGER_DELAY, TRIGGER_RECOVERY, TRIGGER_SETUP},
};

const MAX_SOURCE: u64 = 64 * 1024;

pub(crate) struct Program(Vec<Statement>);

enum Statement {
    Local(String, Expr),
    Status {
        acquire: bool,
    },
    Delay(Expr),
    ObserveFinePower(Expr),
    Pulse {
        width: Expr,
        phase: u16,
        shape: Option<String>,
        recovery: Option<[Expr; 2]>,
    },
}

enum Expr {
    Number(f64),
    Name(String),
    Parameter(String),
    Negate(Box<Expr>),
    Compute(char, Box<Expr>, Box<Expr>),
}

pub(crate) enum Event<'a> {
    Status {
        acquire: bool,
    },
    Delay(f64),
    ObserveFinePower(f64),
    Pulse {
        width: f64,
        phase: u16,
        shape: Option<&'a str>,
        before: f64,
        after: f64,
    },
}

impl Program {
    pub fn open(name: &str, runtime: &Path) -> Result<Self> {
        ensure!(
            (1..=32).contains(&name.len())
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "Invalid VNMR pulse sequence name {name:?}"
        );
        let filename = format!("{name}.c");
        let user = directories::UserDirs::new()
            .map(|user| user.home_dir().join("vnmrsys/psglib").join(&filename));
        let path = user
            .into_iter()
            .chain([runtime.join("psglib").join(filename)])
            .find(|path| path.is_file())
            .with_context(|| {
                format!("No native pulse sequence or VNMR psglib source was found for {name}")
            })?;
        let mut source = String::new();
        fs::File::open(&path)?
            .take(MAX_SOURCE + 1)
            .read_to_string(&mut source)?;
        ensure!(
            source.len() as u64 <= MAX_SOURCE,
            "Pulse sequence source exceeds {MAX_SOURCE} bytes"
        );
        Self::parse(&source)
            .with_context(|| format!("Read custom INOVA sequence {}", path.display()))
    }

    fn parse(source: &str) -> Result<Self> {
        let mut parser = Parser {
            tokens: tokenize(source)?.into_iter().peekable(),
        };
        for token in ["void", "pulsesequence", "("] {
            parser.expect(token)?;
        }
        parser.consume("void");
        parser.expect(")")?;
        parser.expect("{")?;

        let mut statements = Vec::new();
        let mut last_status = None;
        while !parser.consume("}") {
            ensure!(
                statements.len() < 128,
                "Custom PSG supports at most 128 statements"
            );
            let command = parser.next()?;
            if command == "double" {
                let name = parser.next()?;
                ensure!(identifier(name), "Invalid local parameter {name:?}");
                parser.expect("=")?;
                statements.push(Statement::Local(name.into(), parser.expression(0, 0)?));
            } else {
                parser.expect("(")?;
                let statement = match command {
                    "status" => {
                        let status = parser.next()?;
                        ensure!(
                            matches!(status, "A" | "B" | "C")
                                && last_status.is_none_or(|last| status > last),
                            "Expected increasing VNMR status blocks A, B, C"
                        );
                        last_status = Some(status);
                        Statement::Status {
                            acquire: status == "C",
                        }
                    }
                    "delay" | "hsdelay" => Statement::Delay(parser.expression(0, 0)?),
                    "obspwrf" => Statement::ObserveFinePower(parser.expression(0, 0)?),
                    "pulse" | "rgpulse" | "shaped_pulse" => {
                        let shape = if command == "shaped_pulse" {
                            let name = parser.next()?;
                            let shape = name
                                .strip_prefix('"')
                                .and_then(|name| name.strip_suffix('"'))
                                .context("shaped_pulse requires a quoted RF shape name")?;
                            parser.expect(",")?;
                            Some(shape.to_owned())
                        } else {
                            None
                        };
                        let width = parser.expression(0, 0)?;
                        parser.expect(",")?;
                        let phase = match parser.next()? {
                            "zero" => 18,
                            "one" => 19,
                            "two" => 20,
                            "three" => 21,
                            "oph" => 6,
                            phase => bail!("Unsupported INOVA pulse phase {phase:?}"),
                        };
                        let recovery = if command != "pulse" {
                            parser.expect(",")?;
                            let before = parser.expression(0, 0)?;
                            parser.expect(",")?;
                            Some([before, parser.expression(0, 0)?])
                        } else {
                            None
                        };
                        Statement::Pulse {
                            width,
                            phase,
                            shape,
                            recovery,
                        }
                    }
                    _ => bail!("Native custom INOVA PSG does not support {command}()"),
                };
                parser.expect(")")?;
                statements.push(statement);
            }
            parser.expect(";")?;
        }
        ensure!(
            parser.tokens.next().is_none(),
            "Expected a single pulsesequence() function"
        );
        ensure!(
            last_status.is_some(),
            "Custom sequence requires a VNMR status block"
        );
        Ok(Self(statements))
    }

    pub fn events(
        &self,
        params: &Parameters,
        d1: f64,
        d2: f64,
        rof: [f64; 2],
    ) -> Result<Vec<Event<'_>>> {
        let mut locals = BTreeMap::new();
        let mut events = Vec::new();
        for code in &self.0 {
            let evaluate = |expr: &Expr| expr.evaluate(params, &locals, d1, d2);
            match code {
                Statement::Local(name, expr) => {
                    let value = evaluate(expr)?;
                    ensure!(
                        locals.insert(name.as_str(), value).is_none(),
                        "Repeated custom local {name}"
                    );
                }
                Statement::Status { acquire } => events.push(Event::Status { acquire: *acquire }),
                Statement::Delay(expr) => {
                    let seconds = evaluate(expr)?;
                    validate_time(seconds, 8190.0, "delay")?;
                    events.push(Event::Delay(seconds));
                }
                Statement::ObserveFinePower(expr) => {
                    events.push(Event::ObserveFinePower(evaluate(expr)?))
                }
                Statement::Pulse {
                    width,
                    phase,
                    shape,
                    recovery,
                } => {
                    let width = evaluate(width)?;
                    let [before, after] = match recovery {
                        Some([before, after]) => [evaluate(before)?, evaluate(after)?],
                        None => rof,
                    };
                    validate_time(width, 1.0, "pulse width")?;
                    for seconds in [before, after] {
                        validate_time(seconds, 1.0, "receiver recovery delay")?;
                    }
                    events.push(Event::Pulse {
                        width,
                        phase: *phase,
                        shape: shape.as_deref(),
                        before,
                        after,
                    });
                }
            }
        }
        Ok(events)
    }
}

fn validate_time(seconds: f64, max: f64, label: &str) -> Result<()> {
    ensure!(
        (0.0..=max).contains(&seconds),
        "Invalid {label} {seconds} seconds"
    );
    Ok(())
}

impl Expr {
    fn evaluate(
        &self,
        params: &Parameters,
        locals: &BTreeMap<&str, f64>,
        d1: f64,
        d2: f64,
    ) -> Result<f64> {
        let parameter = |name: &str| {
            match name {
                "d1" => Some(d1),
                "d2" => Some(d2),
                _ => params.number(name).map(|value| {
                    if params.is_pulse(name) {
                        value * 1e-6
                    } else {
                        value
                    }
                }),
            }
            .with_context(|| format!("Missing numeric pulse parameter {name}"))
        };
        let eval = |value: &Self| value.evaluate(params, locals, d1, d2);
        let result = match self {
            Self::Number(number) => *number,
            Self::Name(name) => locals
                .get(name.as_str())
                .copied()
                .map_or_else(|| parameter(name), Ok)?,
            Self::Parameter(name) => parameter(name)?,
            Self::Negate(value) => -eval(value)?,
            Self::Compute(op, lhs, rhs) => {
                let left = eval(lhs)?;
                let right = eval(rhs)?;
                match op {
                    '+' => left + right,
                    '-' => left - right,
                    '*' => left * right,
                    '/' => left / right,
                    _ => unreachable!(),
                }
            }
        };
        ensure!(
            result.is_finite(),
            "The pulse expression produced a nonfinite number"
        );
        Ok(result)
    }
}

struct Parser<'a> {
    tokens: std::iter::Peekable<std::vec::IntoIter<&'a str>>,
}

impl<'a> Parser<'a> {
    fn next(&mut self) -> Result<&'a str> {
        self.tokens
            .next()
            .context("Unexpected end of pulse sequence")
    }

    fn consume(&mut self, token: &str) -> bool {
        self.tokens.next_if(|&next| next == token).is_some()
    }

    fn expect(&mut self, token: &str) -> Result<()> {
        let found = self.next()?;
        ensure!(
            found == token,
            "Expected {token:?} in pulse sequence, found {found:?}"
        );
        Ok(())
    }

    fn expression(&mut self, precedence: u8, depth: u8) -> Result<Expr> {
        ensure!(depth < 32, "Pulse expression is nested too deeply");
        let token = self.next()?;
        let mut value = match token {
            "-" => Expr::Negate(Box::new(self.expression(3, depth + 1)?)),
            "+" => self.expression(3, depth + 1)?,
            "(" => {
                let expression = self.expression(0, depth + 1)?;
                self.expect(")")?;
                expression
            }
            "getval" => {
                self.expect("(")?;
                let arg = self.next()?;
                let name = arg
                    .strip_prefix('"')
                    .and_then(|name| name.strip_suffix('"'))
                    .filter(|name| identifier(name))
                    .context("Expected a quoted numeric VNMR parameter name")?;
                self.expect(")")?;
                Expr::Parameter(name.into())
            }
            name if identifier(name) => Expr::Name(name.into()),
            number => Expr::Number(
                number
                    .parse()
                    .with_context(|| format!("Invalid pulse expression token {number:?}"))?,
            ),
        };
        let mut terms = 0;
        while let Some(op) = self.tokens.peek().copied() {
            let rank = match op {
                "+" | "-" => 1,
                "*" | "/" => 2,
                _ => break,
            };
            if rank < precedence {
                break;
            }
            terms += 1;
            ensure!(terms <= 32, "Pulse expression has too many terms");
            self.next()?;
            let right = self.expression(rank + 1, depth + 1)?;
            value = Expr::Compute(op.chars().next().unwrap(), Box::new(value), Box::new(right));
        }
        Ok(value)
    }
}

fn identifier(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn tokenize(mut source: &str) -> Result<Vec<&str>> {
    let mut tokens = Vec::new();
    while !source.is_empty() {
        source = source.trim_start();
        if source.is_empty() {
            break;
        }
        let line = || source.find('\n').unwrap_or(source.len());
        if source.starts_with("//") {
            source = &source[line()..];
            continue;
        }
        if let Some(comment) = source.strip_prefix("/*") {
            let end = comment
                .find("*/")
                .context("Unterminated comment in pulse sequence")?;
            source = &comment[end + 2..];
            continue;
        }
        if source.starts_with('#') {
            let tail = source[1..line()].trim();
            ensure!(
                tail.strip_prefix("include").is_some_and(|header| matches!(
                    header.trim(),
                    "<standard.h>" | "\"standard.h\""
                )),
                "Unsupported PSG preprocessor directive {tail:?}"
            );
            source = &source[line()..];
            continue;
        }
        let bytes = source.as_bytes();
        let first = bytes[0];
        let length = match first {
            b'"' => {
                source[1..]
                    .find('"')
                    .context("Unterminated quoted PSG parameter")?
                    + 2
            }
            b'0'..=b'9' | b'.' => {
                let mut length = 1;
                while let Some(&byte) = bytes.get(length) {
                    if byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'e' | b'E')
                        || (matches!(byte, b'+' | b'-') && matches!(bytes[length - 1], b'e' | b'E'))
                    {
                        length += 1;
                    } else {
                        break;
                    }
                }
                length
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => bytes
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_')
                .count(),
            b'(' | b')' | b'{' | b'}' | b';' | b',' | b'=' | b'+' | b'-' | b'*' | b'/' => 1,
            _ => bail!(
                "Unsupported character {:?} in native pulse source",
                source.chars().next().unwrap()
            ),
        };
        tokens.push(&source[..length]);
        ensure!(
            tokens.len() <= 4096,
            "Too many tokens in custom pulse sequence"
        );
        source = &source[length..];
    }
    Ok(tokens)
}

pub(super) fn check_probe(power: u16, events: &[Event<'_>]) -> Result<()> {
    let watts = 2.0 * 10_f64.powf((f64::from(power) - 47.0) / 10.0);
    let mut intervals = Vec::new();
    for event in events {
        match *event {
            Event::Status { .. } => {}
            Event::ObserveFinePower(_) => {
                bail!("Native INOVA custom PSG does not support obspwrf()")
            }
            Event::Delay(seconds) => intervals.push((seconds, false)),
            Event::Pulse {
                width,
                before,
                after,
                ..
            } if width >= MINIMUM_DELAY => {
                intervals.extend([(before, false), (width, true), (after, false)]);
            }
            Event::Pulse { .. } => {}
        }
    }
    let cycle = intervals.iter().map(|(time, _)| time).sum::<f64>();
    let heat = |mut energy: f64| -> Result<f64> {
        for &(seconds, transmit) in &intervals {
            if transmit {
                let mut remaining = seconds;
                while remaining > 0.0 {
                    let interval = remaining.min(0.2);
                    energy = energy * 10_f64.powf(-interval / 10.0) + interval * watts;
                    ensure!(
                        energy <= 15.0,
                        "INOVA probe power limit exceeded at tpwr={power}"
                    );
                    remaining -= interval;
                }
            } else {
                energy *= 10_f64.powf(-seconds / 10.0);
            }
        }
        Ok(energy)
    };
    let one_cycle = heat(0.0)?;
    if one_cycle > 0.0 {
        // Consider the repeating program at thermal equilibrium. Acquisition
        // and inter-scan overhead contribute additional uncounted cooling.
        let cooled_fraction = -(-cycle * std::f64::consts::LN_10 / 10.0).exp_m1();
        heat(one_cycle / cooled_fraction)?;
    }
    Ok(())
}

pub(super) fn decoupler_timing(events: &[Event<'_>]) -> Result<(f64, f64)> {
    let status = events
        .iter()
        .position(|event| matches!(event, Event::Status { acquire: true }))
        .context("Custom INOVA acquisition decoupling requires status(C)")?;
    let delay = |seconds: f64| {
        if seconds >= MINIMUM_DELAY {
            seconds
        } else {
            0.0
        }
    };
    let time = |events: &[Event<'_>], decoupler_on| {
        events
            .iter()
            .map(|event| match *event {
                Event::Delay(seconds) => delay(seconds),
                Event::Pulse {
                    width,
                    before,
                    after,
                    shape,
                    ..
                } if width >= MINIMUM_DELAY => {
                    let setup = if shape.is_some() && decoupler_on {
                        TRIGGER_SETUP + TRIGGER_DELAY + TRIGGER_RECOVERY
                    } else {
                        0.0
                    };
                    width + delay(before) + delay(after) + setup
                }
                _ => 0.0,
            })
            .sum::<f64>()
    };
    Ok((
        time(&events[..status], false),
        time(&events[status + 1..], true),
    ))
}
