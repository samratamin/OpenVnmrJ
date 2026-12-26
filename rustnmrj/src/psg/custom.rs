// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use super::{
    MINIMUM_DELAY,
    waveform::{TRIGGER_DELAY, TRIGGER_RECOVERY, TRIGGER_SETUP},
};

mod wasm;

#[cfg(test)]
pub(crate) fn compiler_available() -> bool {
    wasm::Compiler::find().is_ok()
}

const MAX_SOURCE: u64 = 64 * 1024;

pub(crate) struct Program(Source);

enum Source {
    Native(Vec<Statement>),
    C(wasm::Program, PathBuf),
}

enum Statement {
    Local(String, Kind, Expr),
    Assign(String, Expr),
    Update(String, i32),
    If(Expr, Vec<Statement>, Vec<Statement>),
    For(Box<Statement>, Expr, Box<Statement>, Vec<Statement>),
    While(Expr, Vec<Statement>),
    Status(u8),
    Delay(Expr),
    ObserveFinePower(Expr),
    Pulse {
        width: Expr,
        phase: u16,
        shape: Option<String>,
        recovery: Option<[Expr; 2]>,
    },
}

#[derive(Clone, Copy)]
enum Kind {
    Int,
    Double,
}

#[derive(Clone, Copy)]
enum Scalar {
    Int(i32),
    Double(f64),
}

enum Expr {
    Number(Scalar),
    Name(String),
    Parameter(String),
    Flag(String),
    Cast(Kind, Box<Expr>),
    Negate(Box<Expr>),
    Not(Box<Expr>),
    Compute(String, Box<Expr>, Box<Expr>),
}

// NVPSG uses a phase increment with 2^31 counts per turn for VPHASEC.
pub(crate) fn phase_increment(degrees: f64) -> u32 {
    ((degrees.rem_euclid(360.0) * 32768.0 * 65536.0 / 360.0 + 0.5) as u32) & 0x7fff_ffff
}

pub(crate) struct TablePhase {
    pub definition: Vec<u32>,
    pub lookup: [u32; 2],
}

pub(crate) struct SolidDseq {
    pub suffix: String,
    pub mode: String,
    pub width: f64,
    pub angle: f64,
    pub increment: f64,
}

pub(crate) enum Event {
    Status {
        acquire: bool,
    },
    Delay(f64),
    ObserveFinePower(f64),
    DecouplerFinePower(f64),
    ThirdFinePower(f64),
    VariableFineStep {
        channel: usize,
        step: u32,
    },
    VariableFinePower {
        channel: usize,
        register: u32,
    },
    CoarsePower {
        channel: usize,
        power: f64,
    },
    CarrierOffset {
        channel: usize,
        offset: f64,
    },
    OffsetDelay {
        channel: usize,
        seconds: f64,
        offset: f64,
    },
    AmplifierBlank {
        channel: usize,
        blank: bool,
    },
    PhaseCode(Vec<u32>),
    SetPhase {
        channel: usize,
        register: u32,
        table: Option<[u32; 2]>,
        increment: Option<u32>,
    },
    ConditionalBegin {
        register: u32,
        even: bool,
    },
    ConditionalElse,
    ConditionalEnd,
    LoopBegin {
        count: u32,
        counter: u32,
        repetitions: [u32; 2],
    },
    LoopEnd,
    RotorSync {
        register: u32,
        maximum: u32,
    },
    ExternalGate(u32),
    VariableDelay {
        register: u32,
        factor: u32,
        maximum: u64,
    },
    ReceiverGate(bool),
    ReceiverPhase(i32),
    ReceiverStep(f64),
    SpareLine {
        channel: usize,
        line: u32,
        on: bool,
    },
    StartAcquisition(f64),
    Acquire {
        points: f64,
        dwell: f64,
    },
    AdcWindow {
        clocks: u32,
        tail: f64,
    },
    EndAcquisition,
    DefinePboxShape {
        name: String,
        shape: crate::ddr::PboxRsnob,
    },
    ProgramStart {
        channel: usize,
        name: String,
        width: f64,
        resolution: f64,
    },
    ProgramStop(usize),
    CoherentTrainStart {
        channel: usize,
        name: String,
        record: u32,
        repeats: u32,
        supercycle: u32,
        phase: f64,
        remainder: f64,
    },
    HomonuclearStart {
        channel: usize,
        index: u32,
        record: u32,
    },
    OffsetPulseStart {
        channel: usize,
        name: String,
        record: u32,
        pulse: crate::ddr::PhasePulse,
    },
    SweepStart {
        channel: usize,
        suffix: &'static str,
    },
    Contact {
        programmed: bool,
        channel: usize,
        fixed: usize,
        name: String,
        mean: f64,
        span: f64,
        slope: f64,
        offset: f64,
        duration: f64,
    },
    SolidDseqStart {
        channel: usize,
        power: f64,
        waveform: Option<SolidDseq>,
        gate_after_power: bool,
    },
    SolidDseqStop {
        channel: usize,
        gate_before_stop: bool,
    },
    Spinlock {
        channel: usize,
        name: String,
        time_base: [f64; 2],
        phase: u16,
        cycles: u32,
    },
    TransmitGate {
        channel: usize,
        on: bool,
    },
    GradientLevel(f64),
    InitialPhase {
        register: usize,
        value: u32,
        force: bool,
    },
    PulsePair {
        shapes: Option<[String; 2]>,
        widths: [f64; 2],
        phases: [u32; 2],
        tables: [Option<TablePhase>; 2],
        before: f64,
        after: f64,
    },
    PulseTriplet {
        widths: [f64; 3],
        phases: [u32; 3],
        tables: [Option<TablePhase>; 3],
        before: f64,
        after: f64,
    },
    ShapedTriplet {
        shapes: [String; 3],
        widths: [f64; 3],
        phases: [u32; 3],
        tables: [Option<TablePhase>; 3],
        before: f64,
        after: f64,
    },
    Gradient {
        amplitude: f64,
        duration: f64,
    },
    Pulse {
        channel: usize,
        width: f64,
        phase: u16,
        table: Option<TablePhase>,
        shape: Option<String>,
        before: f64,
        after: f64,
    },
}

pub(crate) type AcquisitionEdits = BTreeMap<&'static str, AcquisitionValue>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AcquisitionValue {
    Channel(&'static str),
    IndirectTime(f64),
}

impl AcquisitionValue {
    pub fn record_edit(self) -> crate::fid::RecordEdit<'static> {
        match self {
            Self::Channel(channel) => crate::fid::RecordEdit::SetAcquisitionChannel(channel),
            Self::IndirectTime(seconds) => crate::fid::RecordEdit::SetAcquisitionTime(seconds),
        }
    }
}

pub(crate) struct ScanEvents {
    pub events: Vec<Event>,
    pub phase_steps: [u32; 3],
    pub archive_edits: AcquisitionEdits,
    pub current_edits: AcquisitionEdits,
}

#[derive(Default)]
pub(crate) struct ScanMemory(Vec<u8>);

#[derive(Clone, Copy)]
pub(crate) struct ScanInput {
    pub delays: [f64; 2],
    pub recovery: [f64; 2],
    pub element: [u32; 2],
    pub transmitters: usize,
    pub phase_steps: [u32; 3],
}

impl Program {
    pub fn open(name: &str, runtime: &Path) -> Result<Self> {
        Self::open_source(name, runtime, false)
    }

    pub fn open_mr(name: &str, runtime: &Path) -> Result<Self> {
        Self::open_source(name, runtime, true)
    }

    fn open_source(name: &str, runtime: &Path, allow_c: bool) -> Result<Self> {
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
        match Self::parse(&source) {
            Ok(program) => Ok(program),
            Err(parse) if allow_c => wasm::Program::compile(&path, &source)
                .map(|program| Self(Source::C(program, runtime.to_path_buf())))
                .with_context(|| {
                    format!(
                        "Read custom VNMR sequence {}. Native PSG parser reported {parse:#}",
                        path.display()
                    )
                }),
            Err(error) => {
                Err(error).with_context(|| format!("Read custom VNMR sequence {}", path.display()))
            }
        }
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
        let statements = parser.block(0)?;
        ensure!(
            parser.tokens.next().is_none(),
            "Expected a single pulsesequence() function"
        );
        Ok(Self(Source::Native(statements)))
    }

    pub fn events(
        &self,
        params: &Parameters,
        d1: f64,
        d2: f64,
        rof: [f64; 2],
    ) -> Result<Vec<Event>> {
        self.events_from_saved(
            params,
            params,
            ScanInput {
                delays: [d1, d2],
                recovery: rof,
                element: [1, 0],
                transmitters: 2,
                phase_steps: [0; 3],
            },
            &mut ScanMemory::default(),
        )
        .map(|scan| scan.events)
    }

    pub fn events_from_saved(
        &self,
        params: &Parameters,
        saved: &Parameters,
        input: ScanInput,
        memory: &mut ScanMemory,
    ) -> Result<ScanEvents> {
        let [d1, d2] = input.delays;
        let statements = match &self.0 {
            Source::Native(statements) => statements,
            Source::C(program, runtime) => {
                return program.events(params, saved, input, runtime, memory);
            }
        };
        let mut context = Evaluate {
            params,
            d1,
            d2,
            rof: input.recovery,
            scopes: Vec::new(),
            events: Vec::new(),
            status: None,
            budget: 8192,
        };
        context.block(statements)?;
        ensure!(
            context.status.is_some(),
            "Custom sequence requires a VNMR status block"
        );
        Ok(ScanEvents {
            events: context.events,
            phase_steps: input.phase_steps,
            archive_edits: AcquisitionEdits::new(),
            current_edits: AcquisitionEdits::new(),
        })
    }
}

struct Evaluate<'a, 'p> {
    params: &'p Parameters,
    d1: f64,
    d2: f64,
    rof: [f64; 2],
    scopes: Vec<BTreeMap<&'a str, Scalar>>,
    events: Vec<Event>,
    status: Option<u8>,
    budget: usize,
}

impl<'a> Evaluate<'a, '_> {
    fn tick(&mut self) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(1)
            .context("Custom PSG control flow exceeded its execution limit")?;
        Ok(())
    }

    fn block(&mut self, statements: &'a [Statement]) -> Result<()> {
        self.scopes.push(BTreeMap::new());
        for statement in statements {
            self.statement(statement)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn local(&mut self, name: &str) -> Result<&mut Scalar> {
        self.scopes
            .iter_mut()
            .rev()
            .find_map(|scope| scope.get_mut(name))
            .with_context(|| format!("Custom PSG assignment requires a local variable {name}"))
    }

    fn statement(&mut self, statement: &'a Statement) -> Result<()> {
        self.tick()?;
        match statement {
            Statement::Local(name, kind, expr) => {
                let value = self.eval(expr)?.cast(*kind)?;
                ensure!(
                    self.scopes
                        .last_mut()
                        .unwrap()
                        .insert(name, value)
                        .is_none(),
                    "Repeated custom local {name}"
                );
            }
            Statement::Assign(name, expr) => {
                let value = self.eval(expr)?;
                let target = self.local(name)?;
                *target = value.cast(target.kind())?;
            }
            Statement::Update(name, step) => {
                let target = self.local(name)?;
                *target = target.binary("+", Scalar::Int(*step))?;
            }
            Statement::If(test, yes, no) => {
                self.block(if self.eval(test)?.truth() { yes } else { no })?
            }
            Statement::For(init, test, step, body) => {
                self.scopes.push(BTreeMap::new());
                self.statement(init)?;
                while self.eval(test)?.truth() {
                    self.tick()?;
                    self.block(body)?;
                    self.statement(step)?;
                }
                self.scopes.pop();
            }
            Statement::While(test, body) => {
                while self.eval(test)?.truth() {
                    self.tick()?;
                    self.block(body)?;
                }
            }
            Statement::Status(status) => {
                ensure!(
                    self.status.is_none_or(|last| *status > last),
                    "Expected increasing VNMR status blocks A, B, C"
                );
                self.status = Some(*status);
                self.events.push(Event::Status {
                    acquire: *status == b'C',
                });
            }
            Statement::Delay(expr) => {
                let seconds = self.eval(expr)?.as_double();
                validate_time(seconds, 8190.0, "delay")?;
                self.events.push(Event::Delay(seconds));
            }
            Statement::ObserveFinePower(expr) => {
                let value = self.eval(expr)?.as_double();
                self.events.push(Event::ObserveFinePower(value));
            }
            Statement::Pulse {
                width,
                phase,
                shape,
                recovery,
            } => {
                let width = self.eval(width)?.as_double();
                let [before, after] = match recovery {
                    Some([before, after]) => [
                        self.eval(before)?.as_double(),
                        self.eval(after)?.as_double(),
                    ],
                    None => self.rof,
                };
                validate_time(width, 1.0, "pulse width")?;
                for seconds in [before, after] {
                    validate_time(seconds, 1.0, "receiver recovery delay")?;
                }
                self.events.push(Event::Pulse {
                    channel: 0,
                    width,
                    phase: *phase,
                    table: None,
                    shape: shape.clone(),
                    before,
                    after,
                });
            }
        }
        Ok(())
    }

    fn eval(&self, expr: &Expr) -> Result<Scalar> {
        let parameter = |name: &str| {
            match name {
                "d1" => Some(self.d1),
                "d2" => Some(self.d2),
                _ => self.params.number(name).map(|value| {
                    if self.params.is_pulse(name) {
                        value * 1e-6
                    } else {
                        value
                    }
                }),
            }
            .map(Scalar::Double)
            .with_context(|| format!("Missing numeric pulse parameter {name}"))
        };
        match expr {
            Expr::Number(number) => Ok(*number),
            Expr::Name(name) => self
                .scopes
                .iter()
                .rev()
                .find_map(|scope| scope.get(name.as_str()).copied())
                .map_or_else(|| parameter(name), Ok),
            Expr::Parameter(name) => parameter(name),
            Expr::Flag(name) => Ok(Scalar::Int(i32::from(
                self.params
                    .text(name)
                    .is_some_and(|value| value.starts_with(['y', 'Y'])),
            ))),
            Expr::Cast(kind, value) => self.eval(value)?.cast(*kind),
            Expr::Negate(value) => Scalar::Int(0).binary("-", self.eval(value)?),
            Expr::Not(value) => Ok(Scalar::Int(i32::from(!self.eval(value)?.truth()))),
            Expr::Compute(op, lhs, rhs) => {
                let left = self.eval(lhs)?;
                if op == "&&" && !left.truth() {
                    return Ok(Scalar::Int(0));
                }
                if op == "||" && left.truth() {
                    return Ok(Scalar::Int(1));
                }
                left.binary(op, self.eval(rhs)?)
            }
        }
    }
}

impl Scalar {
    fn kind(self) -> Kind {
        if matches!(self, Self::Int(_)) {
            Kind::Int
        } else {
            Kind::Double
        }
    }

    fn as_double(self) -> f64 {
        match self {
            Self::Int(value) => f64::from(value),
            Self::Double(value) => value,
        }
    }

    fn truth(self) -> bool {
        self.as_double() != 0.0
    }

    fn cast(self, kind: Kind) -> Result<Self> {
        let value = self.as_double();
        match kind {
            Kind::Double => Ok(Self::Double(value)),
            Kind::Int => {
                let value = value.trunc();
                ensure!(
                    (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value),
                    "Custom PSG integer conversion overflow"
                );
                Ok(Self::Int(value as i32))
            }
        }
    }

    fn binary(self, operation: &str, other: Self) -> Result<Self> {
        let (left, right) = (self.as_double(), other.as_double());
        let comparison = match operation {
            "==" => Some(left == right),
            "!=" => Some(left != right),
            "<" => Some(left < right),
            "<=" => Some(left <= right),
            ">" => Some(left > right),
            ">=" => Some(left >= right),
            "&&" => Some(self.truth() && other.truth()),
            "||" => Some(self.truth() || other.truth()),
            _ => None,
        };
        if let Some(result) = comparison {
            return Ok(Self::Int(i32::from(result)));
        }
        if let (Self::Int(left), Self::Int(right)) = (self, other) {
            let result = match operation {
                "+" => left.checked_add(right),
                "-" => left.checked_sub(right),
                "*" => left.checked_mul(right),
                "/" => left.checked_div(right),
                "%" => left.checked_rem(right),
                _ => unreachable!(),
            };
            return result
                .map(Self::Int)
                .context("Custom PSG integer overflow or zero divisor");
        }
        let result = match operation {
            "+" => left + right,
            "-" => left - right,
            "*" => left * right,
            "/" => left / right,
            _ => bail!("Custom PSG remainder requires two integers"),
        };
        ensure!(
            result.is_finite(),
            "The pulse expression produced a nonfinite number"
        );
        Ok(Self::Double(result))
    }
}

fn validate_time(seconds: f64, max: f64, label: &str) -> Result<()> {
    ensure!(
        (0.0..=max).contains(&seconds),
        "Invalid {label} {seconds} seconds"
    );
    Ok(())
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

    fn block(&mut self, depth: u8) -> Result<Vec<Statement>> {
        self.expect("{")?;
        let mut result = Vec::new();
        while !self.consume("}") {
            ensure!(
                result.len() < 128,
                "Too many statements in a custom PSG block"
            );
            result.push(self.statement(depth)?);
        }
        Ok(result)
    }

    fn body(&mut self, depth: u8) -> Result<Vec<Statement>> {
        if self.tokens.peek() == Some(&"{") {
            self.block(depth)
        } else {
            Ok(vec![self.statement(depth)?])
        }
    }

    fn statement(&mut self, depth: u8) -> Result<Statement> {
        ensure!(depth < 24, "Custom PSG control flow is nested too deeply");
        let command = self.next()?;
        if command == "if" || command == "while" {
            self.expect("(")?;
            let test = self.expression(0, 0)?;
            self.expect(")")?;
            let yes = self.body(depth + 1)?;
            if command == "while" {
                return Ok(Statement::While(test, yes));
            }
            let no = if self.consume("else") {
                self.body(depth + 1)?
            } else {
                Vec::new()
            };
            return Ok(Statement::If(test, yes, no));
        }
        if command == "for" {
            self.expect("(")?;
            let name = self.next()?;
            let init = self.assignment(name)?;
            self.expect(";")?;
            let test = self.expression(0, 0)?;
            self.expect(";")?;
            let name = self.next()?;
            let step = self.assignment(name)?;
            self.expect(")")?;
            let body = self.body(depth + 1)?;
            return Ok(Statement::For(Box::new(init), test, Box::new(step), body));
        }
        let statement = if self.consume("(") {
            let call = self.call(command)?;
            self.expect(")")?;
            call
        } else {
            self.assignment(command)?
        };
        self.expect(";")?;
        Ok(statement)
    }

    fn assignment(&mut self, name: &str) -> Result<Statement> {
        if matches!(name, "double" | "int") {
            let kind = if name == "int" {
                Kind::Int
            } else {
                Kind::Double
            };
            let name = self.next()?;
            ensure!(identifier(name), "Invalid local parameter {name:?}");
            self.expect("=")?;
            return Ok(Statement::Local(name.into(), kind, self.expression(0, 0)?));
        }
        if matches!(name, "++" | "--") {
            let label = self.next()?;
            ensure!(identifier(label), "Invalid pulse counter {label:?}");
            return Ok(Statement::Update(
                label.into(),
                if name == "++" { 1 } else { -1 },
            ));
        }
        ensure!(identifier(name), "Invalid local parameter {name:?}");
        if self.consume("++") {
            return Ok(Statement::Update(name.into(), 1));
        }
        if self.consume("--") {
            return Ok(Statement::Update(name.into(), -1));
        }
        self.expect("=")?;
        Ok(Statement::Assign(name.into(), self.expression(0, 0)?))
    }

    fn call(&mut self, command: &str) -> Result<Statement> {
        Ok(match command {
            "status" => match self.next()? {
                "A" => Statement::Status(b'A'),
                "B" => Statement::Status(b'B'),
                "C" => Statement::Status(b'C'),
                status => bail!("Unsupported VNMR status block {status:?}"),
            },
            "delay" | "hsdelay" => Statement::Delay(self.expression(0, 0)?),
            "obspwrf" => Statement::ObserveFinePower(self.expression(0, 0)?),
            "pulse" | "rgpulse" | "shaped_pulse" => {
                let shape = if command == "shaped_pulse" {
                    let name = self.quoted()?;
                    self.expect(",")?;
                    Some(name.to_owned())
                } else {
                    None
                };
                let width = self.expression(0, 0)?;
                self.expect(",")?;
                let phase = match self.next()? {
                    "zero" => 18,
                    "one" => 19,
                    "two" => 20,
                    "three" => 21,
                    "oph" => 6,
                    phase => bail!("Unsupported VNMR pulse phase {phase:?}"),
                };
                let recovery = if command != "pulse" {
                    self.expect(",")?;
                    let before = self.expression(0, 0)?;
                    self.expect(",")?;
                    Some([before, self.expression(0, 0)?])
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
            _ => bail!("Native custom PSG does not support {command}()"),
        })
    }

    fn quoted(&mut self) -> Result<&'a str> {
        self.next()?
            .strip_prefix('"')
            .and_then(|name| name.strip_suffix('"'))
            .context("Expected a double-quoted PSG string")
    }

    fn expression(&mut self, precedence: u8, depth: u8) -> Result<Expr> {
        ensure!(depth < 32, "Pulse expression is nested too deeply");
        let token = self.next()?;
        let mut value = match token {
            "-" => Expr::Negate(Box::new(self.expression(8, depth + 1)?)),
            "!" => Expr::Not(Box::new(self.expression(8, depth + 1)?)),
            "+" => self.expression(8, depth + 1)?,
            "(" => {
                let cast = if self.consume("int") {
                    Some(Kind::Int)
                } else if self.consume("double") {
                    Some(Kind::Double)
                } else {
                    None
                };
                if let Some(kind) = cast {
                    self.expect(")")?;
                    Expr::Cast(kind, Box::new(self.expression(8, depth + 1)?))
                } else {
                    let expression = self.expression(0, depth + 1)?;
                    self.expect(")")?;
                    expression
                }
            }
            "getval" | "getflag" => {
                self.expect("(")?;
                let name = self.quoted()?;
                ensure!(identifier(name), "Expected a VNMR parameter name");
                self.expect(")")?;
                if token == "getval" {
                    Expr::Parameter(name.into())
                } else {
                    Expr::Flag(name.into())
                }
            }
            name if identifier(name) => Expr::Name(name.into()),
            number => {
                let value = if number.bytes().all(|byte| byte.is_ascii_digit()) {
                    ensure!(
                        number.len() == 1 || !number.starts_with('0'),
                        "Octal PSG literals are unsupported"
                    );
                    Scalar::Int(
                        number
                            .parse()
                            .with_context(|| format!("Invalid integer pulse value {number:?}"))?,
                    )
                } else {
                    let value: f64 = number
                        .parse()
                        .with_context(|| format!("Invalid pulse value {number:?}"))?;
                    ensure!(
                        value.is_finite(),
                        "Custom PSG requires a finite pulse value"
                    );
                    Scalar::Double(value)
                };
                Expr::Number(value)
            }
        };
        let mut terms = 0;
        while let Some(op) = self.tokens.peek().copied() {
            let rank = match op {
                "||" => 1,
                "&&" => 2,
                "==" | "!=" => 3,
                "<" | "<=" | ">" | ">=" => 4,
                "+" | "-" => 5,
                "*" | "/" | "%" => 6,
                _ => break,
            };
            if rank < precedence {
                break;
            }
            terms += 1;
            ensure!(terms <= 32, "Pulse expression has too many terms");
            self.next()?;
            value = Expr::Compute(
                op.into(),
                Box::new(value),
                Box::new(self.expression(rank + 1, depth + 1)?),
            );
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
            b'=' | b'!' | b'<' | b'>' if bytes.get(1) == Some(&b'=') => 2,
            b'+' | b'-' | b'&' | b'|' if bytes.get(1) == Some(&first) => 2,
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
            b'(' | b')' | b'{' | b'}' | b';' | b',' | b'=' | b'+' | b'-' | b'*' | b'/' | b'%'
            | b'!' | b'<' | b'>' => 1,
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

pub(super) fn check_probe(power: u16, events: &[Event]) -> Result<()> {
    let watts = 2.0 * 10_f64.powf((f64::from(power) - 47.0) / 10.0);
    let mut intervals = Vec::new();
    for event in events {
        match event {
            Event::Status { .. } | Event::VariableFineStep { .. } => {}
            Event::ObserveFinePower(_)
            | Event::Gradient { .. }
            | Event::PhaseCode(_)
            | Event::SetPhase { .. }
            | Event::CarrierOffset { .. }
            | Event::OffsetDelay { .. }
            | Event::AmplifierBlank { .. }
            | Event::ConditionalBegin { .. }
            | Event::ConditionalElse
            | Event::ConditionalEnd
            | Event::LoopBegin { .. }
            | Event::LoopEnd
            | Event::RotorSync { .. }
            | Event::VariableDelay { .. }
            | Event::ExternalGate(_)
            | Event::StartAcquisition(_)
            | Event::Acquire { .. }
            | Event::EndAcquisition
            | Event::AdcWindow { .. }
            | Event::DefinePboxShape { .. }
            | Event::ProgramStart { .. }
            | Event::ProgramStop(_)
            | Event::CoherentTrainStart { .. }
            | Event::SweepStart { .. }
            | Event::OffsetPulseStart { .. }
            | Event::HomonuclearStart { .. }
            | Event::Contact { .. }
            | Event::SolidDseqStart { .. }
            | Event::SolidDseqStop { .. }
            | Event::Spinlock { .. }
            | Event::TransmitGate { .. }
            | Event::GradientLevel(_)
            | Event::DecouplerFinePower(_)
            | Event::ThirdFinePower(_)
            | Event::VariableFinePower { .. }
            | Event::CoarsePower { .. }
            | Event::ReceiverGate(_)
            | Event::ReceiverPhase(_)
            | Event::ReceiverStep(_)
            | Event::SpareLine { .. }
            | Event::PulsePair { .. }
            | Event::PulseTriplet { .. }
            | Event::ShapedTriplet { .. }
            | Event::Pulse { channel: 1.., .. }
            | Event::Pulse { table: Some(_), .. }
            | Event::InitialPhase { .. } => {
                bail!("Unsupported operation in native INOVA custom PSG")
            }
            Event::Delay(seconds) => intervals.push((*seconds, false)),
            Event::Pulse {
                width,
                before,
                after,
                ..
            } if *width >= MINIMUM_DELAY => {
                intervals.extend([(*before, false), (*width, true), (*after, false)]);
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

pub(super) fn decoupler_timing(events: &[Event]) -> Result<(f64, f64)> {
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
    let time = |events: &[Event], decoupler_on| {
        events
            .iter()
            .map(|event| match event {
                Event::Delay(seconds) => delay(*seconds),
                Event::Pulse {
                    width,
                    before,
                    after,
                    shape,
                    ..
                } if *width >= MINIMUM_DELAY => {
                    let setup = if shape.is_some() && decoupler_on {
                        TRIGGER_SETUP + TRIGGER_DELAY + TRIGGER_RECOVERY
                    } else {
                        0.0
                    };
                    width + delay(*before) + delay(*after) + setup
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
