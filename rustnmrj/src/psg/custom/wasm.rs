use super::{Event, validate_time};
use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use wasmi::{
    Caller, Config, Engine, Error, Linker, Module, Store, StoreLimits, StoreLimitsBuilder,
};

const HEADER: &str = include_str!("standard.h");
const RUNTIME: &str = include_str!("psg.c");
const TEXT_BYTES: usize = 256;
const MAX_MODULE: u64 = 1024 * 1024;
const MAX_EVENTS: usize = 8192;
const MAX_MEMORY: usize = 4 * 1024 * 1024;
const FUEL: u64 = 1_000_000;
const TABLE_BASE: i32 = 128;
const TABLES: i32 = 60;
const MAX_TABLE_PHASES: i32 = 256;
const PHASE_VARS: std::ops::RangeInclusive<i32> = 30..=71;

pub(super) struct Program(Module);

struct Compiler {
    path: PathBuf,
    zig: bool,
}

impl Compiler {
    fn find() -> Result<Self> {
        if let Some(path) = std::env::var_os("RUSTNMRJ_PSG_CC") {
            let path = PathBuf::from(path);
            ensure!(
                path.is_absolute() && path.is_file(),
                "RUSTNMRJ_PSG_CC must identify an absolute compiler executable"
            );
            let zig = path.file_name().is_some_and(|name| name == "zig");
            return Ok(Self { path, zig });
        }
        // Desktop packages can ship the same compiler as the simulator.
        if let Ok(executable) = std::env::current_exe()
            && let Some(bin) = executable.parent()
        {
            for path in [
                bin.join("psg-compiler/zig"),
                bin.join("../Resources/psg-compiler/zig"),
            ] {
                if path.is_file() {
                    return Ok(Self { path, zig: true });
                }
            }
        }
        for path in [
            "/opt/homebrew/opt/llvm/bin/clang",
            "/usr/local/opt/llvm/bin/clang",
            "/opt/homebrew/bin/zig",
            "/usr/local/bin/zig",
            "/usr/bin/zig",
        ] {
            let path = PathBuf::from(path);
            if path.is_file() {
                let zig = path.file_name().is_some_and(|name| name == "zig");
                return Ok(Self { path, zig });
            }
        }
        if cfg!(target_os = "linux") && Path::new("/usr/bin/clang").is_file() {
            return Ok(Self {
                path: "/usr/bin/clang".into(),
                zig: false,
            });
        }
        bail!(
            "C PSG needs Zig or Clang with the WebAssembly target and wasm-ld. Set RUSTNMRJ_PSG_CC to its absolute path"
        )
    }

    fn compile(&self, source: &Path, contents: &str) -> Result<Vec<u8>> {
        let source = source.canonicalize().context("Locate the C PSG source")?;
        let workspace = tempfile::Builder::new().prefix("rustnmrj-psg-").tempdir()?;
        let work = workspace.path();
        fs::write(work.join("standard.h"), HEADER)?;
        fs::write(work.join("psg.c"), RUNTIME)?;
        fs::write(work.join("sequence.c"), contents)?;
        let log = work.join("compile.log");
        let mut command = Command::new(&self.path);
        if self.zig {
            command.args(["cc", "-target", "wasm32-freestanding"]);
            command.env("ZIG_LOCAL_CACHE_DIR", work.join("cache"));
        } else {
            command.arg("--target=wasm32-unknown-unknown");
        }
        let mut child = command
            .args([
                "-std=gnu17",
                "-O1",
                "-fno-builtin",
                "-ffreestanding",
                "-nostdlib",
            ])
            .args([
                "-Werror=implicit-function-declaration",
                "-Werror=incompatible-pointer-types",
            ])
            .args(["-I.", "-iquote"])
            .arg(source.parent().context("Missing C PSG source directory")?)
            .args([
                "-Wl,--no-entry",
                "-Wl,--export=rustnmrj_sequence",
                "-Wl,--export-memory",
            ])
            .args(["-Wl,--max-memory=4194304", "-Wl,-z,stack-size=32768"])
            .args(["-o", "sequence.wasm", "sequence.c", "psg.c"])
            .current_dir(work)
            .stdin(Stdio::null())
            .stdout(File::create(&log)?)
            .stderr(Stdio::from(File::options().append(true).open(&log)?))
            .spawn()
            .with_context(|| format!("Start C PSG compiler {}", self.path.display()))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("C PSG compiler timed out");
            }
            thread::sleep(Duration::from_millis(25));
        };
        if !status.success() {
            let mut details = Vec::new();
            File::open(log)?.take(16 * 1024).read_to_end(&mut details)?;
            bail!(
                "C PSG compiler failed for {}:\n{}",
                source.display(),
                String::from_utf8_lossy(&details)
            );
        }
        let mut wasm = Vec::new();
        File::open(work.join("sequence.wasm"))?
            .take(MAX_MODULE + 1)
            .read_to_end(&mut wasm)?;
        ensure!(
            wasm.len() as u64 <= MAX_MODULE,
            "C PSG module exceeds {MAX_MODULE} bytes"
        );
        Ok(wasm)
    }
}

impl Program {
    pub fn compile(path: &Path, source: &str) -> Result<Self> {
        let binary = Compiler::find()?.compile(path, source)?;
        Self::from_binary(&binary)
    }

    fn from_binary(binary: &[u8]) -> Result<Self> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        Ok(Self(
            Module::new(&engine, binary).context("Validate the C PSG module")?,
        ))
    }

    pub fn events(
        &self,
        params: &Parameters,
        d1: f64,
        d2: f64,
        rof: [f64; 2],
    ) -> Result<Vec<Event>> {
        let engine = self.0.engine();
        let mut store = Store::new(
            engine,
            State {
                params,
                d1,
                d2,
                rof,
                status: None,
                tables: BTreeMap::new(),
                active_phases: BTreeSet::new(),
                known_registers: BTreeMap::new(),
                hardware_loops: Vec::new(),
                events: Vec::new(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(MAX_MEMORY)
                    .memories(1)
                    .instances(1)
                    .tables(1)
                    .table_elements(4096)
                    .build(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(FUEL)?;
        let mut linker = Linker::new(engine);
        linker.func_wrap("psg", "number", number)?;
        linker.func_wrap("psg", "text", string)?;
        linker.func_wrap("psg", "status", status)?;
        linker.func_wrap("psg", "loop_begin", loop_begin)?;
        linker.func_wrap("psg", "loop_end", loop_end)?;
        linker.func_wrap("psg", "program_start", program_start)?;
        linker.func_wrap("psg", "program_stop", program_stop)?;
        linker.func_wrap("psg", "spinlock", spinlock)?;
        linker.func_wrap("psg", "transmit_gate", transmit_gate)?;
        linker.func_wrap("psg", "table", table)?;
        linker.func_wrap("psg", "table_element", table_element)?;
        linker.func_wrap("psg", "delay", delay)?;
        linker.func_wrap("psg", "fine_power", fine_power)?;
        linker.func_wrap("psg", "coarse_power", coarse_power)?;
        linker.func_wrap("psg", "pulse_pair", pulse_pair)?;
        linker.func_wrap("psg", "rt", real_time)?;
        linker.func_wrap("psg", "rt_init", initial_phase)?;
        linker.func_wrap("psg", "gradient", gradient)?;
        linker.func_wrap("psg", "gradient_level", gradient_level)?;
        linker.func_wrap("psg", "pulse", pulse)?;
        linker.func_wrap("psg", "abort", abort)?;
        let instance = linker
            .instantiate(&mut store, &self.0)?
            .ensure_no_start(&mut store)?;
        instance
            .get_typed_func::<(), ()>(&store, "rustnmrj_sequence")?
            .call(&mut store, ())
            .context("Run C pulsesequence()")?;
        let state = store.into_data();
        ensure!(
            state.hardware_loops.is_empty(),
            "Custom C PSG left a hardware loop open"
        );
        ensure!(
            state.status.is_some(),
            "Custom sequence requires a VNMR status block"
        );
        Ok(state.events)
    }
}

struct State<'a> {
    params: &'a Parameters,
    d1: f64,
    d2: f64,
    rof: [f64; 2],
    status: Option<i32>,
    tables: BTreeMap<u32, PhaseTable>,
    active_phases: BTreeSet<i32>,
    known_registers: BTreeMap<i32, i32>,
    hardware_loops: Vec<(i32, i32)>,
    events: Vec<Event>,
    limits: StoreLimits,
}

struct PhaseTable {
    phases: Vec<u32>,
    written: bool,
}

fn table_index(table: i32) -> Result<u32, Error> {
    if !(TABLE_BASE..TABLE_BASE + TABLES).contains(&table) {
        return Err(Error::new("C PSG phase table must be t1 through t60"));
    }
    Ok((table - TABLE_BASE) as u32)
}

fn table(mut caller: Caller<'_, State<'_>>, name: i32, count: i32, ptr: i32) -> Result<(), Error> {
    let index = table_index(name)?;
    if !(1..=MAX_TABLE_PHASES).contains(&count) {
        return Err(Error::new("C PSG phase table must contain 1–256 entries"));
    }
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    let mut bytes = vec![0; count as usize * 4];
    memory
        .read(&caller, ptr as u32 as usize, &mut bytes)
        .map_err(|error| Error::new(error.to_string()))?;
    let phases: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect();
    if phases.iter().any(|&phase| phase > 3) {
        return Err(Error::new(
            "C PSG phase tables can contain quadrants 0 through 3",
        ));
    }
    let tables = &mut caller.data_mut().tables;
    if tables.contains_key(&index) {
        return Err(Error::new("C PSG phase table was defined twice"));
    }
    tables.insert(
        index,
        PhaseTable {
            phases,
            written: false,
        },
    );
    Ok(())
}

fn table_element(
    mut caller: Caller<'_, State<'_>>,
    name: i32,
    index: i32,
    destination: i32,
) -> Result<(), Error> {
    let name = table_index(name)?;
    let state = caller.data_mut();
    if !(matches!(index, 2 | 9) || state.active_phases.contains(&index))
        || !(destination == 13 || PHASE_VARS.contains(&destination))
    {
        return Err(Error::new(
            "Unsupported C PSG phase table index or destination",
        ));
    }
    state.check_loop_write(destination)?;
    state.known_registers.remove(&destination);
    let table = state
        .tables
        .get_mut(&name)
        .ok_or_else(|| Error::new("C PSG phase table must be defined by settable() first"))?;
    const RT_TABLE: u32 = 0xacd0_0081;
    const TASSIGN: u32 = 0xacd0_007f;
    let mut words = Vec::new();
    if !table.written {
        let length = table.phases.len() as u32;
        let packed = length > 1 && table.phases.iter().all(|&phase| phase <= 1);
        let payload = if packed { length.div_ceil(32) } else { length };
        words.extend([
            RT_TABLE,
            0x4000_0000 | name,
            length,
            0,
            1,
            0,
            if packed { 1 } else { 32 },
            payload + 7,
        ]);
        if packed {
            words.extend(table.phases.chunks(32).map(|chunk| {
                chunk
                    .iter()
                    .enumerate()
                    .map(|(offset, phase)| phase << offset)
                    .sum::<u32>()
            }));
        } else {
            words.extend_from_slice(&table.phases);
        }
        table.written = true;
    }
    words.extend([TASSIGN, name, index as u32, destination as u32]);
    state.active_phases.insert(destination);
    state.emit(Event::PhaseCode(words))
}

impl State<'_> {
    fn check_loop_write(&self, register: i32) -> Result<(), Error> {
        if self
            .hardware_loops
            .iter()
            .any(|&(count, counter)| register == count || register == counter)
        {
            return Err(Error::new(
                "C PSG cannot modify an active hardware loop count or counter",
            ));
        }
        Ok(())
    }

    fn register_value(&self, register: i32) -> Option<i32> {
        match register {
            26..=29 => Some(register - 26),
            _ => self.known_registers.get(&register).copied(),
        }
    }

    fn emit(&mut self, event: Event) -> Result<(), Error> {
        if self.events.len() == MAX_EVENTS {
            return Err(Error::new("Custom C PSG exceeded its event limit"));
        }
        self.events.push(event);
        Ok(())
    }
}

fn read_string(caller: &Caller<'_, State<'_>>, ptr: i32) -> Result<String, Error> {
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    let start = ptr as u32 as usize;
    let bytes = memory
        .data(caller)
        .get(start..)
        .ok_or_else(|| Error::new("Invalid C PSG string pointer"))?;
    let end = bytes
        .iter()
        .take(TEXT_BYTES)
        .position(|&byte| byte == 0)
        .ok_or_else(|| Error::new("C PSG string exceeds MAXSTR"))?;
    String::from_utf8(bytes[..end].to_vec())
        .map_err(|_| Error::new("C PSG string is not valid UTF-8"))
}

fn number(caller: Caller<'_, State<'_>>, ptr: i32, required: i32) -> Result<f64, Error> {
    let name = read_string(&caller, ptr)?;
    let state = caller.data();
    let value = match name.as_str() {
        "d1" => Some(state.d1),
        "d2" => Some(state.d2),
        "rof1" if required == 0 => Some(state.rof[0]),
        "rof2" if required == 0 => Some(state.rof[1]),
        _ => state.params.number(&name).map(|value| {
            if state.params.is_pulse(&name) {
                value * 1e-6
            } else {
                value
            }
        }),
    };
    match value {
        Some(value) if value.is_finite() => Ok(value),
        None if required == 0 => Ok(0.0),
        _ => Err(Error::new(format!(
            "Missing or invalid numeric PSG parameter {name}"
        ))),
    }
}

fn string(mut caller: Caller<'_, State<'_>>, name: i32, destination: i32) -> Result<(), Error> {
    let name = read_string(&caller, name)?;
    let value = caller
        .data()
        .params
        .text(&name)
        .unwrap_or_default()
        .as_bytes();
    if value.len() >= TEXT_BYTES {
        return Err(Error::new(format!("PSG parameter {name} exceeds MAXSTR")));
    }
    let mut result = value.to_vec();
    result.push(0);
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    memory
        .write(&mut caller, destination as u32 as usize, &result)
        .map_err(|error| Error::new(error.to_string()))
}

fn status(mut caller: Caller<'_, State<'_>>, block: i32) -> Result<(), Error> {
    let state = caller.data_mut();
    if !(0..=2).contains(&block) || state.status.is_some_and(|last| last >= block) {
        return Err(Error::new("Expected increasing VNMR status blocks A, B, C"));
    }
    state.status = Some(block);
    state.emit(Event::Status {
        acquire: block == 2,
    })
}

fn loop_begin(mut caller: Caller<'_, State<'_>>, count: i32, counter: i32) -> Result<i32, Error> {
    let state = caller.data_mut();
    if !(PHASE_VARS.contains(&counter) || counter == 94)
        || counter == count
        || state.hardware_loops.len() == 10
    {
        return Err(Error::new(
            "Invalid or excessively nested C PSG hardware loop",
        ));
    }
    state.check_loop_write(counter)?;
    let repetitions = state
        .register_value(count)
        .filter(|repetitions| (0..=65_535).contains(repetitions))
        .ok_or_else(|| {
            Error::new("Hardware loop count must be a known positive VNMR register value")
        })?;
    state.hardware_loops.push((count, counter));
    state.active_phases.insert(counter);
    state.known_registers.remove(&counter);
    state.emit(Event::LoopBegin {
        count: count as u32,
        counter: counter as u32,
        repetitions: repetitions as u32,
    })?;
    Ok(repetitions.max(1))
}

fn loop_end(mut caller: Caller<'_, State<'_>>, counter: i32) -> Result<(), Error> {
    let state = caller.data_mut();
    if !state
        .hardware_loops
        .pop()
        .is_some_and(|(_, expected)| expected == counter)
    {
        return Err(Error::new("Mismatched C PSG hardware loop end"));
    }
    state.emit(Event::LoopEnd)
}

fn program_start(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    name: i32,
    width: f64,
    resolution: f64,
) -> Result<(), Error> {
    if !matches!(channel, 0 | 1)
        || !(0.0..=1.0).contains(&width)
        || !(1.0..=360.0).contains(&resolution)
    {
        return Err(Error::new(
            "Invalid C PSG programmable decoupling channel or time base",
        ));
    }
    let name = read_string(&caller, name)?;
    caller.data_mut().emit(Event::ProgramStart {
        channel: channel as usize,
        name,
        width,
        resolution,
    })
}

fn spinlock(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    name: i32,
    width: f64,
    resolution: f64,
    phase: i32,
    cycles: i32,
) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    if cycles <= 0 || !(0.0..=1.0).contains(&width) || !(1.0..=360.0).contains(&resolution) {
        return Err(Error::new(
            "Invalid C PSG spinlock cycle count or time base",
        ));
    }
    let name = read_string(&caller, name)?;
    let phase = pulse_phase(caller.data(), phase)?;
    caller.data_mut().emit(Event::Spinlock {
        channel,
        name,
        time_base: [width, resolution],
        phase,
        cycles: cycles as u32,
    })
}

fn program_stop(mut caller: Caller<'_, State<'_>>, channel: i32) -> Result<(), Error> {
    caller
        .data_mut()
        .emit(Event::ProgramStop(checked_channel(channel)?))
}

fn transmit_gate(mut caller: Caller<'_, State<'_>>, channel: i32, on: i32) -> Result<(), Error> {
    caller.data_mut().emit(Event::TransmitGate {
        channel: checked_channel(channel)?,
        on: on != 0,
    })
}

fn checked_channel(channel: i32) -> Result<usize, Error> {
    if !matches!(channel, 0 | 1) {
        return Err(Error::new("Invalid 400-MR RF channel"));
    }
    Ok(channel as usize)
}

fn delay(mut caller: Caller<'_, State<'_>>, seconds: f64) -> Result<(), Error> {
    validate_time(seconds, 8190.0, "delay").map_err(|error| Error::new(error.to_string()))?;
    caller.data_mut().emit(Event::Delay(seconds))
}

fn fine_power(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    amplitude: f64,
) -> Result<(), Error> {
    if !(0.0..=4095.0).contains(&amplitude) {
        return Err(Error::new("C PSG fine power is outside 0–4095"));
    }
    let event = match channel {
        0 => Event::ObserveFinePower(amplitude),
        1 => Event::DecouplerFinePower(amplitude),
        _ => return Err(Error::new("Invalid 400-MR RF channel")),
    };
    caller.data_mut().emit(event)
}

fn coarse_power(mut caller: Caller<'_, State<'_>>, channel: i32, power: f64) -> Result<(), Error> {
    if !(0..=1).contains(&channel) || !power.is_finite() {
        return Err(Error::new("Invalid C PSG coarse power or RF channel"));
    }
    caller.data_mut().emit(Event::CoarsePower {
        channel: channel as usize,
        power,
    })
}

fn pulse_pair(
    mut caller: Caller<'_, State<'_>>,
    observe: f64,
    decouple: f64,
    first: i32,
    second: i32,
    before: f64,
    after: f64,
) -> Result<(), Error> {
    let mut phases = [0; 2];
    for (i, (width, phase)) in [(observe, first), (decouple, second)]
        .into_iter()
        .enumerate()
    {
        validate_time(width, 1.0, "pulse width").map_err(|error| Error::new(error.to_string()))?;
        if width > 0.0 {
            phases[i] = u32::from(pulse_phase(caller.data(), phase)?);
        }
    }
    for recovery in [before, after] {
        validate_time(recovery, 1.0, "receiver recovery")
            .map_err(|error| Error::new(error.to_string()))?;
    }
    caller.data_mut().emit(Event::PulsePair {
        widths: [observe, decouple],
        phases,
        before,
        after,
    })
}

fn real_time(
    mut caller: Caller<'_, State<'_>>,
    operation: i32,
    left: i32,
    right: i32,
    destination: i32,
) -> Result<(), Error> {
    let read = |variable| {
        matches!(variable, 2 | 9 | 13 | 23 | 26..=29)
            || caller.data().active_phases.contains(&variable)
    };
    if !read(left) || !(destination == 13 || PHASE_VARS.contains(&destination)) {
        return Err(Error::new(
            "Invalid or uninitialized VNMR real-time variable",
        ));
    }
    let words = match operation {
        2 | 3 if destination == left => vec![0xacd0_0064, operation as u32, left as u32],
        20 | 21 | 23 | 24 => vec![
            0xacd0_0065,
            operation as u32,
            left as u32,
            destination as u32,
        ],
        30 | 31 if read(right) => vec![
            0xacd0_0066,
            operation as u32,
            left as u32,
            right as u32,
            destination as u32,
        ],
        _ => return Err(Error::new("Invalid VNMR real-time phase operation")),
    };
    let state = caller.data_mut();
    state.check_loop_write(destination)?;
    let left = state.register_value(left);
    let right = state.register_value(right);
    let known = left.and_then(|left| match operation {
        2 => left.checked_add(1),
        3 => left.checked_sub(1),
        20 => Some(left),
        21 => Some(left & 1),
        23 => Some(left / 2),
        24 => left.checked_mul(2),
        30 => left.checked_add(right?),
        31 => left.checked_sub(right?),
        _ => None,
    });
    if let Some(known) = known.filter(|_| state.hardware_loops.is_empty()) {
        state.known_registers.insert(destination, known);
    } else {
        state.known_registers.remove(&destination);
    }
    state.active_phases.insert(destination);
    state.emit(Event::PhaseCode(words))
}

fn initial_phase(
    mut caller: Caller<'_, State<'_>>,
    value: f64,
    variable: i32,
) -> Result<(), Error> {
    if !PHASE_VARS.contains(&variable) || !(-2147483648.0..=2147483647.0).contains(&value) {
        return Err(Error::new("Invalid VNMR initval() value or destination"));
    }
    // lc_hdl.c::G_initval adds half a count and a small same-sign guard.
    let value = (value + 0.5005_f64.copysign(value)) as i32 as u32;
    let state = caller.data_mut();
    state.check_loop_write(variable)?;
    if !state.hardware_loops.is_empty() {
        return Err(Error::new("C PSG initval() must be outside hardware loops"));
    }
    state.known_registers.insert(variable, value as i32);
    state.active_phases.insert(variable);
    state.emit(Event::InitialPhase {
        register: variable as usize,
        value,
    })
}

fn gradient_level(
    mut caller: Caller<'_, State<'_>>,
    axis: i32,
    amplitude: f64,
) -> Result<(), Error> {
    if !matches!(axis as u8, b'z' | b'Z') || !(-2047.5..=2047.5).contains(&amplitude) {
        return Err(Error::new(
            "400-MR rgradient requires z and a level between -2047.5 and 2047.5",
        ));
    }
    caller.data_mut().emit(Event::GradientLevel(amplitude))
}

fn gradient(mut caller: Caller<'_, State<'_>>, amplitude: f64, duration: f64) -> Result<(), Error> {
    validate_time(duration, 1.0, "zgradpulse duration")
        .map_err(|error| Error::new(error.to_string()))?;
    caller.data_mut().emit(Event::Gradient {
        amplitude,
        duration,
    })
}

fn pulse(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    shape: i32,
    width: f64,
    phase: i32,
    before: f64,
    after: f64,
) -> Result<(), Error> {
    if !matches!(channel, 0 | 1) || (channel == 1 && shape == 0) {
        return Err(Error::new("Invalid 400-MR RF channel or shaped pulse name"));
    }
    let phase = pulse_phase(caller.data(), phase)?;
    for (time, label) in [
        (width, "pulse width"),
        (before, "pre-pulse delay"),
        (after, "post-pulse delay"),
    ] {
        validate_time(time, 1.0, label).map_err(|error| Error::new(error.to_string()))?;
    }
    let shape = (shape != 0)
        .then(|| read_string(&caller, shape))
        .transpose()?;
    caller.data_mut().emit(Event::Pulse {
        channel: channel as usize,
        width,
        phase,
        shape,
        before,
        after,
    })
}

fn pulse_phase(state: &State<'_>, phase: i32) -> Result<u16, Error> {
    match phase {
        13 => Ok(6),
        26..=29 => Ok((phase - 8) as u16),
        phase if state.active_phases.contains(&phase) => Ok((phase - 8) as u16),
        _ => Err(Error::new(
            "Custom C PSG pulse needs a fixed quadrant, oph, or a configured real-time phase",
        )),
    }
}

fn abort(caller: Caller<'_, State<'_>>, message: i32) -> Result<(), Error> {
    Err(Error::new(format!(
        "Custom C PSG aborted: {}",
        read_string(&caller, message)?
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_c_psg_that_never_returns() {
        if std::env::var_os("RUSTNMRJ_PSG_CC").is_none() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let source = work.path().join("loop.c");
        let contents = r#"
#include <standard.h>

void pulsesequence(void)
{
    status(A);
    volatile unsigned int i = 0;
    for (;;) i++;
}
"#;
        fs::write(&source, contents).unwrap();
        let program = Program::compile(&source, contents).unwrap();
        let parameters = Parameters::load_bytes(b"").unwrap();
        let error = program
            .events(&parameters, 0.0, 0.0, [0.0, 0.0])
            .err()
            .expect("unbounded execution must fail");
        assert!(format!("{error:#}").contains("fuel"), "{error:#}");
    }
}
