// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{Event, validate_time};
#[path = "pbox.rs"]
mod pbox;
#[path = "tables.rs"]
mod tables;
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
const PBOX_PULSE_HEADER: &str = include_str!("pboxpulse.h");
const PBOX_HEADER: &str = include_str!("Pbox_psg.h");
const SOLID_HEADER: &str = include_str!("solidstandard.h");
const STRING_HEADER: &str = include_str!("string.h");
const CONTACT_HEADER: &str = include_str!("solidcontact.h");
const DSEQ_HEADER: &str = include_str!("soliddseq.h");
const MPSEQ_HEADER: &str = include_str!("solidmpseqs.h");
const SOLID_PULSES_HEADER: &str = include_str!("solidpulses.h");
const HOMONUCLEAR_HEADER: &str = include_str!("solidhhdec.h");
const DUTY_HEADER: &str = include_str!("soliddutycycle.h");
const ELEMENTS_HEADER: &str = include_str!("solidelements.h");
const OBJECTS_HEADER: &str = include_str!("solidobjects.h");
const RUNTIME: &str = include_str!("psg.c");
const TEXT_BYTES: usize = 256;
const MAX_MODULE: u64 = 1024 * 1024;
const MAX_EVENTS: usize = 8192;
const MAX_MEMORY: usize = 4 * 1024 * 1024;
const FUEL: u64 = 1_000_000;
const TABLE_BASE: i32 = 128;
const TABLES: i32 = 60;
const MAX_TABLE_PHASES: i32 = 1024;
const PHASE_VARS: std::ops::RangeInclusive<i32> = 30..=71;

pub(super) struct Program(Module);

pub(super) struct Compiler {
    path: PathBuf,
    zig: bool,
}

impl Compiler {
    pub(super) fn find() -> Result<Self> {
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
        fs::write(work.join("Pbox_psg.h"), PBOX_HEADER)?;
        fs::write(work.join("pboxpulse.h"), PBOX_PULSE_HEADER)?;
        fs::write(work.join("solidstandard.h"), SOLID_HEADER)?;
        fs::write(work.join("soliddseq.h"), DSEQ_HEADER)?;
        fs::write(work.join("solidmpseqs.h"), MPSEQ_HEADER)?;
        fs::write(work.join("solidpulses.h"), SOLID_PULSES_HEADER)?;
        fs::write(work.join("solidhhdec.h"), HOMONUCLEAR_HEADER)?;
        fs::write(work.join("soliddutycycle.h"), DUTY_HEADER)?;
        fs::write(work.join("solidelements.h"), ELEMENTS_HEADER)?;
        fs::write(work.join("solidcontact.h"), CONTACT_HEADER)?;
        fs::write(work.join("solidobjects.h"), OBJECTS_HEADER)?;
        fs::write(work.join("string.h"), STRING_HEADER)?;
        fs::write(work.join("psg.c"), RUNTIME)?;
        fs::write(work.join("sequence.c"), contents)?;
        let log = work.join("compile.log");
        let mut command = Command::new(&self.path);
        if self.zig {
            command.args(["cc", "-target", "wasm32-freestanding"]);
            command.env("ZIG_LOCAL_CACHE_DIR", work.join("cache"));
            if std::env::var_os("ZIG_GLOBAL_CACHE_DIR").is_none() {
                command.env("ZIG_GLOBAL_CACHE_DIR", work.join("global-cache"));
            }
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
        saved: &Parameters,
        input: super::ScanInput,
        runtime: &Path,
        scan_memory: &mut super::ScanMemory,
    ) -> Result<super::ScanEvents> {
        let engine = self.0.engine();
        let mut store = Store::new(
            engine,
            State {
                params,
                saved,
                runtime,
                d1: input.delays[0],
                d2: input.delays[1],
                rof: input.recovery,
                element: input.element,
                transmitters: input.transmitters,
                phase_steps: input.phase_steps,
                current_edits: super::AcquisitionEdits::new(),
                archive_edits: super::AcquisitionEdits::new(),
                status: None,
                tables: BTreeMap::new(),
                active_phases: BTreeSet::new(),
                registers: BTreeMap::new(),
                initial_values: BTreeMap::new(),
                rf3_loop_counts: BTreeSet::new(),
                rf3_dynamic_registers: BTreeSet::new(),
                rf3_scan_counts: BTreeSet::new(),
                receiver_modified: false,
                hardware_loops: Vec::new(),
                conditionals: Vec::new(),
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
        linker.func_wrap(
            "psg",
            "element",
            |caller: Caller<'_, State<'_>>, part: i32| {
                caller
                    .data()
                    .element
                    .get(part as usize)
                    .copied()
                    .map_or(0, |value| value as i32)
            },
        )?;
        linker.func_wrap("psg", "text", string)?;
        linker.func_wrap("psg", "arrayed", arrayed)?;
        linker.func_wrap("psg", "transmitters", |caller: Caller<'_, State<'_>>| {
            caller.data().transmitters as i32
        })?;
        linker.func_wrap("psg", "parameter_active", parameter_active)?;
        linker.func_wrap("psg", "parameter_array", parameter_array)?;
        linker.func_wrap("psg", "pbox_header", pbox_header)?;
        linker.func_wrap("psg", "define_pbox_shape", define_pbox_shape)?;
        linker.func_wrap("psg", "status", status)?;
        linker.func_wrap("psg", "archive_command", archive_command)?;
        linker.func_wrap("psg", "receiver_gate", receiver_gate)?;
        linker.func_wrap("psg", "receiver_phase", receiver_phase)?;
        linker.func_wrap("psg", "receiver_step", receiver_step)?;
        linker.func_wrap("psg", "spare_line", spare_line)?;
        linker.func_wrap("psg", "startacq", startacq)?;
        linker.func_wrap("psg", "acquire", acquire)?;
        linker.func_wrap("psg", "adc_window", adc_window)?;
        linker.func_wrap("psg", "dumbo_fine_phases", dumbo_fine_phases)?;
        linker.func_wrap("psg", "dumbo_fourier_phases", dumbo_fourier_phases)?;
        linker.func_wrap("psg", "endacq", endacq)?;
        linker.func_wrap("psg", "loop_begin", loop_begin)?;
        linker.func_wrap("psg", "loop_end", loop_end)?;
        linker.func_wrap("psg", "branch", branch::branch)?;
        linker.func_wrap("psg", "set_phase", set_phase)?;
        linker.func_wrap("psg", "phase_step", phase_step)?;
        linker.func_wrap("psg", "rotor_sync", rotor_sync)?;
        linker.func_wrap("psg", "xgate", xgate)?;
        linker.func_wrap("psg", "vdelay", variable_delay)?;
        linker.func_wrap("psg", "program_start", program_start)?;
        linker.func_wrap("psg", "coherent_train_start", coherent_train_start)?;
        linker.func_wrap("psg", "coherent_train_info", coherent_train_info)?;
        linker.func_wrap("psg", "sweep_start", sweep_start)?;
        linker.func_wrap("psg", "offset_pulse_start", offset_pulse_start)?;
        linker.func_wrap("psg", "offset_pulse_phase", offset_pulse_phase)?;
        linker.func_wrap("psg", "homonuclear_duration", homonuclear_duration)?;
        linker.func_wrap("psg", "homonuclear_start", homonuclear_start)?;
        linker.func_wrap("psg", "program_stop", program_stop)?;
        linker.func_wrap("psg", "contact", contact)?;
        linker.func_wrap("psg", "solid_dseq_on", solid_dseq_on)?;
        linker.func_wrap("psg", "solid_dseq_off", solid_dseq_off)?;
        linker.func_wrap("psg", "spinlock", spinlock)?;
        linker.func_wrap("psg", "transmit_gate", transmit_gate)?;
        linker.func_wrap("psg", "table", table)?;
        linker.func_wrap("psg", "load_table", load_table)?;
        linker.func_wrap("psg", "table_math", table_math)?;
        linker.func_wrap("psg", "table_element", table_element)?;
        linker.func_wrap("psg", "delay", delay)?;
        linker.func_wrap("psg", "fine_power", fine_power)?;
        linker.func_wrap("psg", "variable_fine_power", variable_fine_power)?;
        linker.func_wrap("psg", "variable_fine_step", variable_fine_step)?;
        linker.func_wrap("psg", "coarse_power", coarse_power)?;
        linker.func_wrap("psg", "carrier_offset", carrier_offset)?;
        linker.func_wrap("psg", "offset_delay", offset_delay)?;
        linker.func_wrap("psg", "amplifier_blank", amplifier_blank)?;
        linker.func_wrap("psg", "pulse_pair", pulse_pair)?;
        linker.func_wrap("psg", "pulse_triplet", pulse_triplet)?;
        linker.func_wrap("psg", "shaped_triplet", shaped_triplet)?;
        linker.func_wrap("psg", "rt", real_time)?;
        linker.func_wrap("psg", "rt_init", initial_phase)?;
        linker.func_wrap("psg", "rt_force_init", force_initial_phase)?;
        linker.func_wrap("psg", "gradient", gradient)?;
        linker.func_wrap("psg", "gradient_level", gradient_level)?;
        linker.func_wrap("psg", "pulse", pulse)?;
        linker.func_wrap("psg", "abort", abort)?;
        let instance = linker
            .instantiate(&mut store, &self.0)?
            .ensure_no_start(&mut store)?;
        // NVPSG calls the same loaded C program for every generated
        // element. Restore its C storage while keeping the Rust event
        // state and Wasm fuel fresh for each call.
        let memory = instance
            .get_memory(&store, "memory")
            .context("C PSG memory is missing")?;
        if !scan_memory.0.is_empty() {
            let stored_pages = scan_memory.0.len() as u64 / 65_536;
            let initial_pages = memory.size(&store);
            if let Some(additional) = stored_pages.checked_sub(initial_pages)
                && additional > 0
            {
                memory.grow(&mut store, additional)?;
            }
            memory.write(&mut store, 0, &scan_memory.0)?;
        }
        instance
            .get_typed_func::<(), ()>(&store, "rustnmrj_sequence")?
            .call(&mut store, ())
            .context("Run C pulsesequence()")?;
        scan_memory.0.clear();
        scan_memory.0.extend_from_slice(memory.data(&store));
        let state = store.into_data();
        ensure!(
            state.hardware_loops.is_empty(),
            "Custom C PSG left a hardware loop open"
        );
        ensure!(
            state.conditionals.is_empty(),
            "Custom C PSG left a real-time conditional open"
        );
        ensure!(
            state.status.is_some()
                || state.events.iter().any(|event| {
                    matches!(event, Event::StartAcquisition(_) | Event::Acquire { .. })
                }),
            "Custom sequence requires a VNMR status block or explicit acquisition"
        );
        Ok(super::ScanEvents {
            events: state.events,
            phase_steps: state.phase_steps,
            archive_edits: state.archive_edits,
            current_edits: state.current_edits,
        })
    }
}

#[path = "branch.rs"]
mod branch;
#[path = "register.rs"]
mod register;
use register::Bounds;

struct ActiveLoop {
    count: i32,
    counter: i32,
    may_skip: bool,
    max_repetitions: u32,
    initialized: BTreeSet<i32>,
    protected: BTreeSet<i32>,
    fine_power_reads: BTreeSet<i32>,
    table_writes: BTreeSet<i32>,
}

struct State<'a> {
    params: &'a Parameters,
    saved: &'a Parameters,
    runtime: &'a Path,
    d1: f64,
    d2: f64,
    rof: [f64; 2],
    element: [u32; 2],
    transmitters: usize,
    phase_steps: [u32; 3],
    current_edits: super::AcquisitionEdits,
    archive_edits: super::AcquisitionEdits,
    status: Option<i32>,
    tables: BTreeMap<u32, PhaseTable>,
    active_phases: BTreeSet<i32>,
    registers: BTreeMap<i32, Bounds>,
    initial_values: BTreeMap<i32, i32>,
    rf3_loop_counts: BTreeSet<i32>,
    rf3_dynamic_registers: BTreeSet<i32>,
    rf3_scan_counts: BTreeSet<i32>,
    receiver_modified: bool,
    hardware_loops: Vec<ActiveLoop>,
    conditionals: Vec<branch::ActiveBranch>,
    events: Vec<Event>,
    limits: StoreLimits,
}

struct PhaseTable {
    phases: Vec<i32>,
    division: u32,
    // The firmware stores its running lookup count in the table header.
    auto_increment_reads: Option<u64>,
    written: Option<usize>,
    used: bool,
    index: u32,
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
        return Err(Error::new("C PSG phase table must contain 1–1024 entries"));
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
        .map(i32::from_le_bytes)
        .collect();
    caller.data_mut().define_table(index, phases, 1, false)
}

fn load_table(mut caller: Caller<'_, State<'_>>, ptr: i32) -> Result<i32, Error> {
    let name = read_string(&caller, ptr)?;
    if name.is_empty() {
        return Ok(1);
    }
    let state = caller.data_mut();
    let definitions =
        tables::load(state.runtime, &name).map_err(|error| Error::new(format!("{error:#}")))?;
    for definition in definitions {
        state.define_table(
            definition.index,
            definition.elements,
            definition.division,
            definition.auto_increment,
        )?;
    }
    Ok(0)
}

impl State<'_> {
    fn define_table(
        &mut self,
        index: u32,
        phases: Vec<i32>,
        division: u32,
        auto_increment: bool,
    ) -> Result<(), Error> {
        if self.tables.contains_key(&index) {
            return Err(Error::new(format!(
                "C PSG phase table t{} was defined twice",
                index + 1
            )));
        }
        self.tables.insert(
            index,
            PhaseTable {
                phases,
                division,
                auto_increment_reads: auto_increment.then_some(0),
                written: None,
                used: false,
                index: 9,
            },
        );
        Ok(())
    }
}

fn table_math(
    mut caller: Caller<'_, State<'_>>,
    operation: i32,
    name: i32,
    value: i32,
    modulus: i32,
    from_table: i32,
) -> Result<(), Error> {
    let name = table_index(name)?;
    let tables = &mut caller.data_mut().tables;
    let left = tables
        .get(&name)
        .ok_or_else(|| Error::new("Undefined C PSG destination table"))?;
    if left.used {
        return Err(Error::new(
            "C PSG cannot change a table after its first firmware use",
        ));
    }
    let scalar = [value];
    let right = if from_table == 0 {
        &scalar[..]
    } else {
        &tables
            .get(&table_index(value)?)
            .ok_or_else(|| Error::new("Undefined C PSG source table"))?
            .phases
    };
    if left.phases.len() < right.len() {
        return Err(Error::new(
            "C PSG table arithmetic requires a destination at least as long as the source",
        ));
    }
    let phases = left
        .phases
        .iter()
        .zip(right.iter().cycle())
        .map(|(&left, &right)| {
            let result = match operation {
                30 => left.checked_add(right),
                31 => left.checked_sub(right),
                32 => left.checked_mul(right),
                33 => left.checked_div(right),
                _ => None,
            }
            .ok_or_else(|| {
                Error::new("Invalid C PSG table arithmetic: division by zero or integer overflow")
            })?;
            Ok(if modulus > 0 {
                result.rem_euclid(modulus)
            } else {
                result
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    tables
        .get_mut(&name)
        .expect("table was checked above")
        .phases = phases;
    Ok(())
}

impl PhaseTable {
    fn account_auto_increment(&mut self, table: u32, reads: u64) -> Result<(), Error> {
        let Some(total) = &mut self.auto_increment_reads else {
            return Ok(());
        };
        // A32Interp.c divides the monotonically increasing count by DIVN
        // and by the table length. Bound the largest possible index across
        // all scans, rather than relying on the legacy comment about modulo.
        let length = self.phases.len() as u64;
        let safe_reads = length * length * u64::from(self.division);
        *total = total.saturating_add(reads);
        if *total > safe_reads {
            return Err(Error::new(format!(
                "VNMR auto-increment table t{} can exceed its firmware bounds: up to {} reads, maximum {}",
                table + 1,
                total,
                safe_reads
            )));
        }
        Ok(())
    }

    fn write(&mut self, name: u32, scope: Option<usize>) -> Vec<u32> {
        if self.written.is_some() {
            return Vec::new();
        }
        const RT_TABLE: u32 = 0xacd0_0081;
        let mut words = Vec::new();

        let length = self.phases.len() as u32;
        let packed = length > 1 && self.phases.iter().all(|&phase| matches!(phase, 0 | 1));
        let payload = if packed { length.div_ceil(32) } else { length };
        words.extend([
            RT_TABLE,
            0x4000_0000 | name,
            length,
            u32::from(self.auto_increment_reads.is_some()),
            self.division,
            0,
            if packed { 1 } else { 32 },
            payload + 7,
        ]);
        if packed {
            words.extend(self.phases.chunks(32).map(|chunk| {
                chunk
                    .iter()
                    .enumerate()
                    .map(|(offset, phase)| (*phase as u32) << offset)
                    .sum::<u32>()
            }));
        } else {
            words.extend(self.phases.iter().map(|&phase| phase as u32));
        }
        self.written = Some(scope.map_or(0, |level| level + 1));
        self.used = true;

        words
    }
}

fn table_element(
    mut caller: Caller<'_, State<'_>>,
    operation: i32,
    name: i32,
    index: i32,
    register: i32,
) -> Result<(), Error> {
    const TASSIGN: u32 = 0xacd0_007f;
    const TPUT: u32 = 0xacd0_0080;
    const TCOUNT: u32 = 0xacd0_008b;
    let instruction = match operation {
        0 => TASSIGN,
        1 => TPUT,
        2 => TCOUNT,
        _ => return Err(Error::new("Invalid VNMR table operation")),
    };
    let name = table_index(name)?;
    let state = caller.data_mut();
    if !(matches!(index, 2 | 9) || state.active_phases.contains(&index))
        || !(register == 13 || PHASE_VARS.contains(&register))
    {
        return Err(Error::new(
            "Unsupported C PSG phase table index or real-time register",
        ));
    }
    if state.transmitters == 3 && !state.hardware_loops.is_empty() {
        return Err(Error::new(
            "RF3 hardware loops require table-based pulse phase without explicit table operations",
        ));
    }
    if instruction != TPUT {
        state.check_loop_write(register)?;
        state.record_rf3_dynamic_write(register)?;
    }
    let index_bounds = state.bounds(index);
    let value_bounds = state.bounds(register);
    let scope = state.hardware_loops.iter().position(|frame| frame.may_skip);
    let table = state
        .tables
        .get_mut(&name)
        .ok_or_else(|| Error::new("C PSG phase table must be defined by settable() first"))?;
    if table.auto_increment_reads.is_some() {
        return Err(Error::new(
            "Use VNMR auto-increment tables directly for RF phase; indexed and receiver operations on them are unsupported",
        ));
    }
    let lo = table.phases.iter().copied().min().unwrap_or_default();
    let hi = table.phases.iter().copied().max().unwrap_or_default();
    if instruction == TPUT {
        // Firmware writes only 32-bit tables. Keep mutations within the
        // original bounds so earlier or looped reads retain valid RF limits.
        if table.phases.len() > 1 && lo >= 0 && hi <= 1 {
            return Err(Error::new("VNMR putelem requires an unpacked 32-bit table"));
        }
        if !state.active_phases.contains(&register) || value_bounds.0 < lo || value_bounds.1 > hi {
            return Err(Error::new(
                "VNMR putelem value exceeds the table's proven range",
            ));
        }
    }
    let count = table.phases.len() as i32;
    if instruction == TCOUNT && index_bounds.1 > count {
        return Err(Error::new("VNMR getTabSkip index exceeds the table length"));
    }
    table.index = index as u32;
    let mut words = table.write(name, scope);
    words.extend([instruction, name, index as u32, register as u32]);
    if instruction != TPUT {
        state.registers.insert(
            register,
            if instruction == TCOUNT {
                Bounds(0, count)
            } else {
                Bounds(lo, hi)
            },
        );
        for frame in &mut state.hardware_loops {
            frame.table_writes.insert(register);
        }
        state.receiver_modified |= register == 13;
        state.active_phases.insert(register);
    }
    state.emit(Event::PhaseCode(words))
}

impl State<'_> {
    fn record_rf3_dynamic_write(&mut self, register: i32) -> Result<(), Error> {
        if self.transmitters == 3 {
            if self.rf3_loop_counts.contains(&register) {
                return Err(Error::new(
                    "RF3 hardware loop count must stay fixed across all transients",
                ));
            }
            self.rf3_dynamic_registers.insert(register);
            self.rf3_scan_counts.remove(&register);
        }
        Ok(())
    }

    fn scan_local_rf3_operand(&self, register: i32) -> bool {
        matches!(register, 2 | 26..=29) || self.rf3_scan_counts.contains(&register)
    }

    fn check_loop_write(&self, register: i32) -> Result<(), Error> {
        if self
            .hardware_loops
            .iter()
            .any(|frame| frame.fine_power_reads.contains(&register))
        {
            return Err(Error::new(
                "400-MR C PSG cannot change a fine-power register after using it in its hardware loop",
            ));
        }
        if self.hardware_loops.iter().any(|frame| {
            register == frame.count
                || register == frame.counter
                || frame.protected.contains(&register)
        }) {
            return Err(Error::new(
                "C PSG cannot modify an active hardware loop count or counter",
            ));
        }
        Ok(())
    }

    fn bounds(&self, register: i32) -> Bounds {
        if let Some(bounds) = self.registers.get(&register) {
            return *bounds;
        }
        match register {
            2 | 9 => self.transient_bounds(),
            // NEXTSCAN copies the unmasked phase-cycle index into oph.
            13 if !self.receiver_modified => self.transient_bounds(),
            23 => Bounds(
                0,
                self.params
                    .number("ni")
                    .map_or(0, |ni| (ni as i32).saturating_sub(1).max(0)),
            ),
            26..=29 => Bounds::exact(register - 26),
            _ => Bounds::ALL,
        }
    }

    fn transient_bounds(&self) -> Bounds {
        Bounds(
            0,
            self.params
                .number("nt")
                .map_or(i32::MAX, |nt| (nt as i32).saturating_sub(1).max(0)),
        )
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

fn pbox_header(
    mut caller: Caller<'_, State<'_>>,
    name: i32,
    decoupling: i32,
    destination: i32,
) -> Result<i32, Error> {
    let name = read_string(&caller, name)?;
    let (count, values) = pbox::load(caller.data().runtime, &name, decoupling != 0)
        .map_err(|error| Error::new(format!("{error:#}")))?;
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    let bytes = values.map(f64::to_le_bytes);
    memory
        .write(
            &mut caller,
            destination as u32 as usize,
            bytes.as_flattened(),
        )
        .map_err(|error| Error::new(error.to_string()))?;
    Ok(count)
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
    let mut buffer = [0; TEXT_BYTES];
    let result = match caller.data().params.text(&name) {
        Some(value) => {
            if value.len() >= TEXT_BYTES {
                return Err(Error::new(format!("PSG parameter {name} exceeds MAXSTR")));
            }
            buffer[..value.len()].copy_from_slice(value.as_bytes());
            &buffer[..]
        }
        None => &buffer[..1],
    };
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    memory
        .write(&mut caller, destination as u32 as usize, result)
        .map_err(|error| Error::new(error.to_string()))
}

fn arrayed(caller: Caller<'_, State<'_>>, parameter: i32) -> Result<i32, Error> {
    let parameter = read_string(&caller, parameter)?;
    let array = caller.data().params.text("array").unwrap_or_default();
    Ok(i32::from(pbox_array_contains(
        array.as_bytes(),
        parameter.as_bytes(),
    )))
}

fn pbox_array_contains(array: &[u8], parameter: &[u8]) -> bool {
    // Pbox_psg.c isarry reads CURRENT through the legacy 256-byte buffer.
    let array = &array[..array.len().min(255)];
    let mut remaining = match array {
        [b'(', middle @ .., _] => middle,
        [b'('] => return false,
        other => other,
    };
    while !remaining.is_empty() {
        let matched = remaining
            .iter()
            .zip(parameter)
            .take_while(|(value, search)| value == search)
            .count();
        remaining = &remaining[matched..];
        if matched == parameter.len() && remaining.first().is_none_or(|byte| *byte == b',') {
            return true;
        }
        let Some(comma) = remaining.iter().position(|byte| *byte == b',') else {
            break;
        };
        remaining = &remaining[comma + 1..];
    }
    false
}

#[cfg(test)]
#[test]
fn pbox_array_membership_uses_the_legacy_text_limit() {
    let mut array = vec![b'a'; 252];
    array.extend(b",pw,tail");
    assert!(pbox_array_contains(&array, b"pw"));
    assert!(!pbox_array_contains(&array, b"tail"));
    assert!(!pbox_array_contains(b"d1,(pw,p1)", b"pw"));
    assert!(pbox_array_contains(b"(pw,p1)", b"p1"));
    assert!(pbox_array_contains(b"d1,pw", b"d1,pw"));
}

fn parameter_active(caller: Caller<'_, State<'_>>, name: i32, tree: i32) -> Result<i32, Error> {
    if tree != 1 {
        return Err(Error::new(
            "400-MR custom PSG var_active supports the CURRENT tree",
        ));
    }
    let name = read_string(&caller, name)?;
    let params = caller.data().params;
    let Some(value) = params.text(&name) else {
        return Ok(-1);
    };
    let active = if params.is_string(&name) {
        !value.starts_with("unused") && !value.starts_with("Unused")
    } else {
        params.is_active(&name)
    };
    Ok(i32::from(active))
}

fn parameter_array(
    mut caller: Caller<'_, State<'_>>,
    name: i32,
    destination: i32,
    bytes: i32,
) -> Result<i32, Error> {
    let name = read_string(&caller, name)?;
    let params = caller.data().saved;
    let values = params
        .values(&name)
        .filter(|_| !params.is_string(&name))
        .ok_or_else(|| Error::new(format!("PSG getarray requires a real parameter: {name}")))?;
    let capacity = usize::try_from(bytes).unwrap_or_default() / size_of::<f64>();
    if values.len() > capacity || values.len() > 8192 {
        return Err(Error::new(format!(
            "PSG getarray destination is too small for {name}"
        )));
    }
    let mut result = Vec::with_capacity(values.len() * size_of::<f64>());
    let scale = if params.is_pulse(&name) { 1e-6 } else { 1.0 };
    for value in values {
        let parsed = value
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .ok_or_else(|| Error::new(format!("Invalid numeric PSG array element in {name}")))?;
        result.extend((parsed * scale).to_le_bytes());
    }
    let count = values.len() as i32;
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    memory
        .write(&mut caller, destination as u32 as usize, &result)
        .map_err(|error| Error::new(error.to_string()))?;
    Ok(count)
}

fn archive_command(mut caller: Caller<'_, State<'_>>, ptr: i32, number: f64) -> Result<(), Error> {
    use super::AcquisitionValue::{Channel, IndirectTime};
    let state = caller.data();
    // NVPSG closes the command stream after compiling element one.
    if state.element[0] != 1 {
        return Ok(());
    }
    if state.transmitters != 3 {
        return Err(Error::new(
            "PSG archive commands require the validated three-channel site",
        ));
    }
    let command = read_string(&caller, ptr)?;
    let state = caller.data_mut();
    let (name, value) = match command.as_str() {
        "d2acqret = %f\n" | "d2dwret = %f\n" => {
            let name = if command.starts_with("d2acqret") {
                "d2acqret"
            } else {
                "d2dwret"
            };
            if !(0.0..=8190.0).contains(&number) {
                return Err(Error::new("Invalid PSG indirect acquisition time"));
            }
            // NVPSG puts the assignment on the command stream with
            // printf's default six places for %f.
            let seconds = format!("{number:.6}")
                .parse::<f64>()
                .map_err(|_| Error::new("Invalid PSG indirect acquisition time"))?;
            (name, IndirectTime(seconds))
        }
        literal => match literal.trim() {
            "frHX='dec'" => ("frHX", Channel("dec")),
            "toHX='obs'" => ("toHX", Channel("obs")),
            "frYX='dec2'" => ("frYX", Channel("dec2")),
            "toYX='obs'" => ("toYX", Channel("obs")),
            "chHtppm='dec'" => ("chHtppm", Channel("dec")),
            "chHspinal='dec'" => ("chHspinal", Channel("dec")),
            "chYtppm='dec2'" => ("chYtppm", Channel("dec2")),
            "chYspinal='dec2'" => ("chYspinal", Channel("dec2")),
            "groupcopy('current','processed','acquisition')" => {
                state.archive_edits.clone_from(&state.current_edits);
                return Ok(());
            }
            _ => return Err(Error::new("Unsupported PSG archive command")),
        },
    };
    state.current_edits.insert(name, value);
    Ok(())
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

fn receiver_gate(mut caller: Caller<'_, State<'_>>, on: i32) -> Result<(), Error> {
    caller.data_mut().emit(Event::ReceiverGate(on != 0))
}

fn spare_line(mut caller: Caller<'_, State<'_>>, line: i32, on: i32) -> Result<(), Error> {
    if !(1..=6).contains(&line) {
        return Err(Error::new("400-MR has six RF spare lines"));
    }
    let index = (line - 1) as u32;
    caller.data_mut().emit(Event::SpareLine {
        channel: (index / 3) as usize,
        line: index % 3,
        on: on != 0,
    })
}

fn loop_begin(mut caller: Caller<'_, State<'_>>, count: i32, counter: i32) -> Result<i32, Error> {
    let state = caller.data_mut();
    if !state.conditionals.is_empty() {
        return Err(Error::new(
            "400-MR does not support a hardware loop inside a real-time conditional",
        ));
    }
    if !(PHASE_VARS.contains(&counter) || counter == 94)
        || !(matches!(count, 2 | 9 | 13 | 23 | 26..=29) || state.active_phases.contains(&count))
        || counter == count
        || state.hardware_loops.len() == 10
    {
        return Err(Error::new(
            "Invalid or excessively nested C PSG hardware loop",
        ));
    }
    state.check_loop_write(counter)?;
    if state.transmitters == 3 {
        // RTINIT only writes on the first scan. A register modified later in
        // the body or elsewhere in the FID cannot bound this firmware loop.
        let invariant = (matches!(count, 27..=29) || state.initial_values.contains_key(&count))
            && !state.rf3_dynamic_registers.contains(&count);
        if counter != 94 || !(invariant || state.rf3_scan_counts.contains(&count)) {
            return Err(Error::new(
                "RF3 hardware loops require a fixed count or a count recomputed from the current transient, and the dedicated hard-loop counter",
            ));
        }
        state.rf3_loop_counts.insert(count);
    }
    let Bounds(lo, hi) = state.bounds(count);
    if hi == i32::MAX {
        return Err(Error::new(
            "400-MR hardware loop count needs a bounded runtime register",
        ));
    }
    let repetitions = [lo.max(0) as u32, hi.max(0) as u32];
    for parent in &mut state.hardware_loops {
        parent.protected.insert(count);
    }
    let nominal = match count {
        26..=29 => count - 26,
        _ => state
            .initial_values
            .get(&count)
            .copied()
            .unwrap_or_default(),
    };
    state.hardware_loops.push(ActiveLoop {
        count,
        counter,
        may_skip: repetitions[0] == 0,
        max_repetitions: repetitions[1],
        initialized: state.active_phases.clone(),
        protected: BTreeSet::new(),
        fine_power_reads: BTreeSet::new(),
        table_writes: BTreeSet::new(),
    });
    state.active_phases.insert(counter);
    state
        .registers
        .insert(counter, Bounds(0, hi.saturating_sub(1).max(0)));
    state.emit(Event::LoopBegin {
        count: count as u32,
        counter: counter as u32,
        repetitions,
    })?;
    Ok(nominal.max(1))
}

fn loop_end(mut caller: Caller<'_, State<'_>>, counter: i32) -> Result<(), Error> {
    let state = caller.data_mut();
    let Some(frame) = state
        .hardware_loops
        .pop()
        .filter(|frame| frame.counter == counter)
    else {
        return Err(Error::new("Mismatched C PSG hardware loop end"));
    };
    state.registers.remove(&counter);
    // Bounds derived from a table load inside the loop describe that load.
    // The runtime loop may skip it or update its destination again.
    for register in frame.table_writes {
        state.registers.remove(&register);
    }
    if frame.may_skip {
        state
            .active_phases
            .retain(|phase| frame.initialized.contains(phase));
        for table in state.tables.values_mut() {
            if table.written == Some(state.hardware_loops.len() + 1) {
                table.written = None;
            }
        }
    }
    state.emit(Event::LoopEnd)
}

fn rotor_sync(mut caller: Caller<'_, State<'_>>, register: i32) -> Result<(), Error> {
    let state = caller.data_mut();
    let Bounds(minimum, maximum) = state.bounds(register);
    if !(matches!(register, 2 | 9 | 13 | 23 | 26..=29) || state.active_phases.contains(&register))
        || minimum < 0
        || !(0..=0x03ff_ffff).contains(&maximum)
    {
        return Err(Error::new(
            "400-MR rotorsync needs a bounded nonnegative rotor count",
        ));
    }
    state.emit(Event::RotorSync {
        register: register as u32,
        maximum: maximum as u32,
    })
}

fn xgate(mut caller: Caller<'_, State<'_>>, events: f64) -> Result<(), Error> {
    let count = (events + 0.5).trunc();
    if !events.is_finite() || !(0.0..=f64::from(0x03ff_ffff)).contains(&count) {
        return Err(Error::new(
            "400-MR xgate count does not fit the master duration word",
        ));
    }
    if count == 0.0 {
        return Ok(());
    }
    caller.data_mut().emit(Event::ExternalGate(count as u32))
}

fn variable_delay(
    mut caller: Caller<'_, State<'_>>,
    units: i32,
    register: i32,
) -> Result<(), Error> {
    let factor = match units {
        1 => 1,
        2 => 80,
        3 => 80_000,
        4 => 80_000_000,
        _ => return Err(Error::new("400-MR vdelay needs NSEC, USEC, MSEC, or SEC")),
    };
    let state = caller.data_mut();
    let Bounds(minimum, maximum) = state.bounds(register);
    if minimum < 0 || !matches!(register, 2 | 9 | 13 | 23 | 26..=71) {
        return Err(Error::new(
            "400-MR vdelay requires a known nonnegative real-time register",
        ));
    }
    let maximum = maximum as u64 * u64::from(factor);
    if maximum > 86_400 * 80_000_000 {
        return Err(Error::new("400-MR vdelay can exceed one day"));
    }
    state.emit(Event::VariableDelay {
        register: register as u32,
        factor,
        maximum,
    })
}

fn startacq(mut caller: Caller<'_, State<'_>>, delay: f64) -> Result<(), Error> {
    validate_time(delay, 1.0, "startacq delay").map_err(|error| Error::new(error.to_string()))?;
    caller.data_mut().emit(Event::StartAcquisition(delay))
}

fn acquire(mut caller: Caller<'_, State<'_>>, points: f64, dwell: f64) -> Result<(), Error> {
    if !(2.0..=8_388_608.0).contains(&points)
        || points % 2.0 != 0.0
        || !(0.0..=1.0).contains(&dwell)
        || dwell == 0.0
    {
        return Err(Error::new(
            "C PSG acquire needs an even sample count and a positive dwell",
        ));
    }
    caller.data_mut().emit(Event::Acquire { points, dwell })
}

fn define_pbox_shape(
    mut caller: Caller<'_, State<'_>>,
    name: i32,
    width: f64,
    offset: f64,
    phase: f64,
) -> Result<(), Error> {
    if !(10e-6..=0.05).contains(&width)
        || !(-50_000.0..=50_000.0).contains(&offset)
        || !(-360.0..=360.0).contains(&phase)
    {
        return Err(Error::new("400-MR r-SNOB pulse bounds exceeded"));
    }
    let name = read_string(&caller, name)?;
    if name.is_empty()
        || name.len() > 32
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(Error::new("Invalid 400-MR Pbox pattern name"));
    }
    caller.data_mut().emit(Event::DefinePboxShape {
        name,
        shape: crate::ddr::PboxRsnob {
            width,
            offset,
            phase,
        },
    })
}

fn dumbo_fine_phases(mut caller: Caller<'_, State<'_>>, destination: i32) -> Result<(), Error> {
    let mut bytes = [0; 256];
    for (value, target) in crate::ddr::dumbo_fine_phases()
        .into_iter()
        .zip(bytes.chunks_exact_mut(4))
    {
        target.copy_from_slice(&value.to_le_bytes());
    }
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    memory
        .write(&mut caller, destination as u32 as usize, &bytes)
        .map_err(|error| Error::new(error.to_string()))
}

fn dumbo_fourier_phases(
    mut caller: Caller<'_, State<'_>>,
    steps: i32,
    supercycle: i32,
    coefficients: i32,
    destination: i32,
) -> Result<(), Error> {
    if !(2..=512).contains(&steps) || steps % 2 != 0 || !matches!(supercycle, 0 | 1) {
        return Err(Error::new(
            "400-MR Fourier DUMBO needs 2–512 even steps and supercycle 0 or 1",
        ));
    }
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    let mut bytes = [0; 12 * 8];
    memory
        .read(&caller, coefficients as u32 as usize, &mut bytes)
        .map_err(|error| Error::new(error.to_string()))?;
    let words = bytes.as_chunks::<8>().0;
    let a = std::array::from_fn(|index| f64::from_le_bytes(words[index]));
    let b = std::array::from_fn(|index| f64::from_le_bytes(words[index + 6]));
    if !a
        .iter()
        .chain(&b)
        .all(|coefficient| (-360.0..=360.0).contains(coefficient))
    {
        return Err(Error::new(
            "400-MR Fourier DUMBO coefficients are outside the validated range",
        ));
    }
    let bytes: Vec<_> = crate::ddr::dumbo_fourier_phases(steps as u32, supercycle != 0, a, b)
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    memory
        .write(&mut caller, destination as u32 as usize, &bytes)
        .map_err(|error| Error::new(error.to_string()))
}

fn adc_window(mut caller: Caller<'_, State<'_>>, samples: f64, tail: f64) -> Result<(), Error> {
    if !(2.0..=8_388_608.0).contains(&samples) || samples % 2.0 != 0.0 {
        return Err(Error::new(
            "400-MR ADC window needs a positive even sample count",
        ));
    }
    if !(0.0..=2e-7).contains(&tail) {
        return Err(Error::new(
            "400-MR receiver tail cannot exceed one ADC period",
        ));
    }
    caller.data_mut().emit(Event::AdcWindow {
        clocks: samples as u32 / 2,
        tail,
    })
}

fn endacq(mut caller: Caller<'_, State<'_>>) -> Result<(), Error> {
    caller.data_mut().emit(Event::EndAcquisition)
}

fn check_coherent_train(
    repeats: i32,
    supercycle: i32,
    phase: f64,
    remainder: f64,
) -> Result<(), Error> {
    if !(0..=8192).contains(&repeats)
        || !(0..=255).contains(&supercycle)
        || !(-10_000_000.0..=10_000_000.0).contains(&phase)
        || !(-360.0..=360.0).contains(&remainder)
    {
        return Err(Error::new(
            "Invalid C PSG multipulse repeat count or initial phase",
        ));
    }
    Ok(())
}

fn coherent_train_info(
    mut caller: Caller<'_, State<'_>>,
    name: i32,
    repeats: i32,
    supercycle: i32,
    phase: f64,
    remainder: f64,
    destination: i32,
) -> Result<(), Error> {
    check_coherent_train(repeats, supercycle, phase, remainder)?;
    let name = read_string(&caller, name)?;
    let (values, states) = crate::ddr::coherent_train_details(
        caller.data().params,
        &name,
        repeats as u32,
        supercycle as u32,
        phase,
        remainder,
    )
    .map_err(|error| Error::new(format!("{error:#}")))?;
    let fuel = caller.get_fuel()?;
    caller.set_fuel(fuel.checked_sub(u64::from(states)).ok_or_else(|| {
        Error::new("400-MR C PSG multipulse waveform calculation exceeds its work budget")
    })?)?;
    let mut result = [0_u8; 24];
    for (target, value) in result.chunks_exact_mut(8).zip(values) {
        target.copy_from_slice(&value.to_le_bytes());
    }
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("C PSG memory is missing"))?;
    memory
        .write(&mut caller, destination as u32 as usize, &result)
        .map_err(|error| Error::new(error.to_string()))
}

#[allow(clippy::too_many_arguments)]
fn coherent_train_start(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    name: i32,
    record: i32,
    repeats: i32,
    supercycle: i32,
    phase: f64,
    remainder: f64,
) -> Result<(), Error> {
    check_coherent_train(repeats, supercycle, phase, remainder)?;
    let channel = checked_channel(channel)?;
    let name = read_string(&caller, name)?;
    if !(0..=255).contains(&record) || repeats == 0 {
        return Err(Error::new(
            "Invalid C PSG multipulse waveform record or empty train",
        ));
    }
    caller.data_mut().emit(Event::CoherentTrainStart {
        channel,
        name,
        record: record as u32,
        repeats: repeats as u32,
        supercycle: supercycle as u32,
        phase,
        remainder,
    })
}

fn homonuclear_index(index: i32) -> Result<u32, Error> {
    if !(1..=3).contains(&index) {
        return Err(Error::new(
            "400-MR getmpdec supports hdec1H, hdec2H and hdec3H",
        ));
    }
    Ok(index as u32)
}

fn homonuclear_duration(caller: Caller<'_, State<'_>>, index: i32) -> Result<f64, Error> {
    crate::ddr::homonuclear_duration(caller.data().params, homonuclear_index(index)?)
        .map_err(|error| Error::new(format!("{error:#}")))
}

fn homonuclear_start(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    index: i32,
    record: i32,
) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    let index = homonuclear_index(index)?;
    if !(0..=255).contains(&record) {
        return Err(Error::new("400-MR getmpdec record index is outside 0–255"));
    }
    caller.data_mut().emit(Event::HomonuclearStart {
        channel,
        index,
        record: record as u32,
    })
}

fn offset_pulse_phase(
    _: Caller<'_, State<'_>>,
    width: f64,
    offset: f64,
    phase: f64,
    remainder: f64,
) -> Result<f64, Error> {
    crate::ddr::PhasePulse::new(width, offset, phase, remainder)
        .map(|pulse| pulse.ending_phase())
        .map_err(|error| Error::new(error.to_string()))
}

fn offset_pulse_start(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    name: i32,
    record: i32,
    width: f64,
    offset: f64,
    phase: f64,
    remainder: f64,
) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    let name = read_string(&caller, name)?;
    if !(2..=255).contains(&name.len())
        || !name.bytes().all(|byte| byte.is_ascii_alphanumeric())
        || !(0..=255).contains(&record)
    {
        return Err(Error::new(
            "Invalid C PSG offset pulse name or record index",
        ));
    }
    let pulse = crate::ddr::PhasePulse::new(width, offset, phase, remainder)
        .map_err(|error| Error::new(error.to_string()))?;
    caller.data_mut().emit(Event::OffsetPulseStart {
        channel,
        name,
        record: record as u32,
        pulse,
    })
}

fn sweep_start(mut caller: Caller<'_, State<'_>>, channel: i32, name: i32) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    let name = read_string(&caller, name)?;
    let suffix = match name.as_str() {
        "dfsX" => "dfs",
        "dfspX" => "dfsp",
        "sfsX" => "sfs",
        _ => return Err(Error::new("400-MR C PSG sweep needs dfsX, dfspX or sfsX")),
    };
    caller
        .data_mut()
        .emit(Event::SweepStart { channel, suffix })
}

fn program_start(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    name: i32,
    width: f64,
    resolution: f64,
) -> Result<(), Error> {
    let channel = physical_channel(caller.data(), channel)?;
    if !(0.0..=1.0).contains(&width) || !(1.0..=360.0).contains(&resolution) {
        return Err(Error::new(
            "Invalid C PSG programmable decoupling channel or time base",
        ));
    }
    let name = read_string(&caller, name)?;
    caller.data_mut().emit(Event::ProgramStart {
        channel,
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
    let channel = physical_channel(caller.data(), channel)?;
    caller.data_mut().emit(Event::ProgramStop(channel))
}

fn contact(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    fixed: i32,
    name: i32,
    programmed: i32,
    mean: f64,
    span: f64,
    slope: f64,
    offset: f64,
    duration: f64,
) -> Result<(), Error> {
    let channel = physical_channel(caller.data(), channel)?;
    let fixed = physical_channel(caller.data(), fixed)?;
    if (channel == 0) == (fixed == 0) {
        return Err(Error::new("400-MR CP requires obs and one decoupler"));
    }
    let name = read_string(&caller, name)?;
    if !(0.2e-6..=0.1).contains(&duration) || !(-50_000.0..=50_000.0).contains(&offset) {
        return Err(Error::new(
            "400-MR custom CP ramp duration or offset is outside its supported range",
        ));
    }
    caller.data_mut().emit(Event::Contact {
        programmed: programmed != 0,
        channel,
        fixed,
        name,
        mean,
        span,
        slope,
        offset,
        duration,
    })
}

fn solid_dseq_on(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    suffix: i32,
    mode: i32,
    power: f64,
    width: f64,
    angle: f64,
    increment: f64,
    preset: i32,
) -> Result<(), Error> {
    let channel = physical_channel(caller.data(), channel)?;
    let suffix = read_string(&caller, suffix)?;
    let mode = read_string(&caller, mode)?;
    if !matches!(preset, 0 | 1)
        || suffix.is_empty()
        || !suffix.bytes().all(|value| value.is_ascii_alphanumeric())
        || !matches!(
            mode.as_str(),
            "tppm" | "spinal" | "spinal2" | "waltz" | "paris"
        )
        || !(0.0..=4095.0).contains(&power)
        || !(0.0..=100e-6).contains(&width)
        || !(0.0..=360.0).contains(&angle)
        || !(-360.0..=360.0).contains(&increment)
    {
        return Err(Error::new(
            "Invalid parameter in 400-MR Solidspack decoupling",
        ));
    }
    if power == 0.0 {
        return Ok(());
    }
    let cw = match mode.as_str() {
        "waltz" | "paris" => {
            if width <= 0.5e-6 {
                return Err(Error::new(
                    "400-MR WALTZ/PARIS waveform needs a state longer than 0.5 µs",
                ));
            }
            false
        }
        _ => width <= 0.5e-6 || angle == 0.0,
    };
    let waveform = (!cw).then_some(super::SolidDseq {
        suffix,
        mode,
        width,
        angle,
        increment,
    });
    caller.data_mut().emit(Event::SolidDseqStart {
        channel,
        power,
        waveform,
        gate_after_power: preset == 1,
    })
}

fn solid_dseq_off(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    preset: i32,
) -> Result<(), Error> {
    if !matches!(preset, 0 | 1) {
        return Err(Error::new(
            "Invalid 400-MR Solidspack decoupling stop preset",
        ));
    }
    let channel = physical_channel(caller.data(), channel)?;
    caller.data_mut().emit(Event::SolidDseqStop {
        channel,
        gate_before_stop: preset == 1,
    })
}

fn transmit_gate(mut caller: Caller<'_, State<'_>>, channel: i32, on: i32) -> Result<(), Error> {
    let channel = physical_channel(caller.data(), channel)?;
    caller.data_mut().emit(Event::TransmitGate {
        channel,
        on: on != 0,
    })
}

fn physical_channel(state: &State<'_>, channel: i32) -> Result<usize, Error> {
    if !(0..state.transmitters as i32).contains(&channel) {
        return Err(Error::new(
            "RF channel is absent from the validated 400-MR site",
        ));
    }
    Ok(channel as usize)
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
    let event = match physical_channel(caller.data(), channel)? {
        0 => Event::ObserveFinePower(amplitude),
        1 => Event::DecouplerFinePower(amplitude),
        2 => Event::ThirdFinePower(amplitude),
        _ => unreachable!("RF site is limited to three transmitters"),
    };
    caller.data_mut().emit(event)
}

fn variable_fine_step(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    step: f64,
) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    if !step.is_finite() {
        return Err(Error::new("C PSG real-time amplitude step must be finite"));
    }
    // RFController::setVAmpScale uses the same amplitude DAC conversion
    // as fixed power, scaled by the nominal 16-count step.
    let step = (step.clamp(1.0, 16.0) / 16.0 * (65535.0 / 4095.0)) as u32;
    caller
        .data_mut()
        .emit(Event::VariableFineStep { channel, step })
}

fn variable_fine_power(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    register: i32,
) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    let state = caller.data_mut();
    let Bounds(minimum, maximum) = state.bounds(register);
    if minimum < 0 || maximum > 4095 {
        return Err(Error::new(
            "400-MR real-time fine power requires a proven register range of 0–4095",
        ));
    }
    for frame in &mut state.hardware_loops {
        frame.fine_power_reads.insert(register);
    }
    state.emit(Event::VariableFinePower {
        channel,
        register: register as u32,
    })
}

fn coarse_power(mut caller: Caller<'_, State<'_>>, channel: i32, power: f64) -> Result<(), Error> {
    if !power.is_finite() {
        return Err(Error::new("Invalid C PSG coarse power"));
    }
    let channel = physical_channel(caller.data(), channel)?;
    caller
        .data_mut()
        .emit(Event::CoarsePower { channel, power })
}

fn carrier_offset(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    offset: f64,
) -> Result<(), Error> {
    if !(-200_000.0..=200_000.0).contains(&offset) {
        return Err(Error::new("C PSG offset must be within ±200 kHz"));
    }
    let channel = physical_channel(caller.data(), channel)?;
    caller
        .data_mut()
        .emit(Event::CarrierOffset { channel, offset })
}

fn offset_delay(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    seconds: f64,
    offset: f64,
) -> Result<(), Error> {
    let channel = checked_channel(channel)?;
    validate_time(seconds, 8190.0, "offset delay")
        .map_err(|error| Error::new(error.to_string()))?;
    if !(-50_000.0..=50_000.0).contains(&offset) {
        return Err(Error::new(
            "C PSG offset-delay increment must be within ±50 kHz",
        ));
    }
    caller.data_mut().emit(Event::OffsetDelay {
        channel,
        seconds,
        offset,
    })
}

fn amplifier_blank(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    blank: i32,
) -> Result<(), Error> {
    let channel = physical_channel(caller.data(), channel)?;
    caller.data_mut().emit(Event::AmplifierBlank {
        channel,
        blank: blank != 0,
    })
}

fn pulse_triplet(
    mut caller: Caller<'_, State<'_>>,
    observe: f64,
    first: f64,
    second: f64,
    observe_phase: i32,
    first_phase: i32,
    second_phase: i32,
    before: f64,
    after: f64,
) -> Result<(), Error> {
    if caller.data().transmitters != 3 {
        return Err(Error::new("sim3pulse requires RF1, RF2 and RF3"));
    }
    let widths = [observe, first, second];
    for width in widths {
        if width != 0.0 && !(1.0e-6..=100.0e-6).contains(&width) {
            return Err(Error::new("sim3pulse widths must be zero or 1–100 µs"));
        }
    }
    for recovery in [before, after] {
        validate_time(recovery, 100.0e-6, "sim3pulse receiver recovery")
            .map_err(|error| Error::new(error.to_string()))?;
    }
    let state = caller.data_mut();
    let (phases, tables) = state.triplet_phases(
        [observe_phase, first_phase, second_phase],
        widths.map(|width| width > 0.0),
    )?;
    state.emit(Event::PulseTriplet {
        widths,
        phases,
        tables,
        before,
        after,
    })
}

fn shaped_triplet(
    mut caller: Caller<'_, State<'_>>,
    observe_shape: i32,
    first_shape: i32,
    second_shape: i32,
    observe: f64,
    first: f64,
    second: f64,
    observe_phase: i32,
    first_phase: i32,
    second_phase: i32,
    before: f64,
    after: f64,
) -> Result<(), Error> {
    if caller.data().transmitters != 3 {
        return Err(Error::new("sim3shaped_pulse requires RF1, RF2 and RF3"));
    }
    let widths = [observe, first, second];
    let mut shapes = std::array::from_fn(|_| String::new());
    for (channel, pointer) in [observe_shape, first_shape, second_shape]
        .into_iter()
        .enumerate()
    {
        validate_time(widths[channel], 1.0, "pulse width")
            .map_err(|error| Error::new(error.to_string()))?;
        if pointer == 0 {
            return Err(Error::new(
                "sim3shaped_pulse requires a waveform string for each RF channel",
            ));
        }
        if crate::ddr::delay_ticks(widths[channel]) != 0 {
            let name = read_string(&caller, pointer)?;
            shapes[channel] = if name.is_empty() {
                "hard".to_owned()
            } else {
                name
            };
        }
    }
    for recovery in [before, after] {
        validate_time(recovery, 1.0, "receiver recovery")
            .map_err(|error| Error::new(error.to_string()))?;
    }
    let state = caller.data_mut();
    let active = shapes.each_ref().map(|name| !name.is_empty());
    let (phases, tables) =
        state.triplet_phases([observe_phase, first_phase, second_phase], active)?;
    state.emit(Event::ShapedTriplet {
        shapes,
        widths,
        phases,
        tables,
        before,
        after,
    })
}

impl State<'_> {
    fn triplet_phases(
        &mut self,
        requested: [i32; 3],
        active: [bool; 3],
    ) -> Result<([u32; 3], [Option<super::TablePhase>; 3]), Error> {
        let mut phases = [0; 3];
        let mut tables = [None, None, None];
        for (channel, phase) in requested.into_iter().enumerate() {
            if active[channel] {
                tables[channel] = self.phase_table(phase)?;
                phases[channel] = if tables[channel].is_some() {
                    74 - 8
                } else {
                    u32::from(pulse_phase(self, phase)?)
                };
            }
        }
        Ok((phases, tables))
    }
}

fn pulse_pair(
    mut caller: Caller<'_, State<'_>>,
    observe_shape: i32,
    decouple_shape: i32,
    observe: f64,
    decouple: f64,
    first: i32,
    second: i32,
    before: f64,
    after: f64,
) -> Result<(), Error> {
    let mut phases = [0; 2];
    let mut tables = [None, None];
    let state = caller.data_mut();
    for (i, (width, phase)) in [(observe, first), (decouple, second)]
        .into_iter()
        .enumerate()
    {
        validate_time(width, 1.0, "pulse width").map_err(|error| Error::new(error.to_string()))?;
        if width > 0.0 {
            tables[i] = state.phase_table(phase)?;
            phases[i] = if tables[i].is_some() {
                74 - 8
            } else {
                u32::from(pulse_phase(state, phase)?)
            };
        }
    }
    for recovery in [before, after] {
        validate_time(recovery, 1.0, "receiver recovery")
            .map_err(|error| Error::new(error.to_string()))?;
    }
    let shapes = if observe_shape == 0 && decouple_shape == 0 {
        None
    } else {
        let read = |pointer| {
            if pointer == 0 {
                Ok(String::new())
            } else {
                read_string(&caller, pointer)
            }
        };
        Some([read(observe_shape)?, read(decouple_shape)?])
    };
    caller.data_mut().emit(Event::PulsePair {
        shapes,
        widths: [observe, decouple],
        phases,
        tables,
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
        20..=24 => vec![
            0xacd0_0065,
            operation as u32,
            left as u32,
            destination as u32,
        ],
        30..=34 if read(right) => vec![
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
    if state.transmitters == 3 && !state.hardware_loops.is_empty() {
        return Err(Error::new(
            "RF3 hardware loops do not support real-time arithmetic in the repeated body",
        ));
    }
    // The operand proof is evaluated before recording the write, so a
    // second operation can update a register already assigned this scan.
    let scan_local = state.transmitters == 3
        && state.conditionals.is_empty()
        && state.scan_local_rf3_operand(left)
        && (operation < 30 || state.scan_local_rf3_operand(right));
    state.record_rf3_dynamic_write(destination)?;
    let left = state.bounds(left);
    let right = state.bounds(right);
    if (operation == 33 && right.0 <= 0 && right.1 >= 0)
        || (operation == 33 && left.0 == i32::MIN && right.0 <= -1 && right.1 >= -1)
        || (operation == 34 && right.0 < 1)
    {
        return Err(Error::new(
            "400-MR real-time division or modulus has an unsafe divisor",
        ));
    }
    if let Some(bounds) = left
        .arithmetic(operation, right)
        .filter(|_| state.hardware_loops.is_empty())
    {
        state.registers.insert(destination, bounds);
        if scan_local {
            state.rf3_scan_counts.insert(destination);
        }
    } else {
        state.registers.remove(&destination);
    }
    state.receiver_modified |= destination == 13;
    state.active_phases.insert(destination);
    state.emit(Event::PhaseCode(words))
}

fn initial_phase(caller: Caller<'_, State<'_>>, value: f64, variable: i32) -> Result<(), Error> {
    initialize_register(caller, value, variable, false)
}

fn force_initial_phase(
    caller: Caller<'_, State<'_>>,
    value: f64,
    variable: i32,
) -> Result<(), Error> {
    initialize_register(caller, value, variable, true)
}

fn initialize_register(
    mut caller: Caller<'_, State<'_>>,
    value: f64,
    variable: i32,
    force: bool,
) -> Result<(), Error> {
    let range = f64::from(i32::MIN)..=f64::from(i32::MAX);
    if !PHASE_VARS.contains(&variable) || !value.is_finite() || !force && !range.contains(&value) {
        return Err(Error::new(
            "Invalid VNMR initialization value or real-time destination",
        ));
    }
    // lc_hdl.c::F_initval clips and adds positive 0.5. G_initval instead
    // adds a signed half-count and guard. Both then truncate toward zero.
    let value = if force {
        (value.clamp(*range.start(), *range.end()) + 0.5) as i32
    } else {
        (value + 0.5005_f64.copysign(value)) as i32
    };
    let state = caller.data_mut();
    state.check_loop_write(variable)?;
    if !state.hardware_loops.is_empty() || !state.conditionals.is_empty() {
        return Err(Error::new(
            "C PSG initval() must be outside hardware loops and real-time conditionals",
        ));
    }
    if force
        || state.initial_values.contains_key(&variable)
        || state.rf3_scan_counts.contains(&variable)
    {
        state.record_rf3_dynamic_write(variable)?;
    }
    state.initial_values.insert(variable, value);
    state.registers.insert(variable, Bounds::exact(value));
    state.active_phases.insert(variable);
    state.emit(Event::InitialPhase {
        register: variable as usize,
        value: value as u32,
        force,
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
    let channel = physical_channel(caller.data(), channel)?;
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
    if width == 0.0 {
        return Ok(());
    }
    let state = caller.data_mut();
    let table = state.phase_table(phase)?;
    let phase = if table.is_some() {
        74 - 8
    } else {
        pulse_phase(state, phase)?
    };
    state.emit(Event::Pulse {
        channel,
        width,
        phase,
        table,
        shape,
        before,
        after,
    })
}

impl State<'_> {
    fn phase_table(&mut self, phase: i32) -> Result<Option<super::TablePhase>, Error> {
        if !(TABLE_BASE..TABLE_BASE + TABLES).contains(&phase) {
            return Ok(None);
        }
        let id = table_index(phase)?;
        let scope = self.hardware_loops.iter().position(|frame| frame.may_skip);
        let transients = self.transient_bounds().1 as u64 + 1;
        let source = self
            .tables
            .get_mut(&id)
            .ok_or_else(|| Error::new("Undefined C PSG phase table"))?;
        if !matches!(source.index, 2 | 9) && !self.active_phases.contains(&(source.index as i32)) {
            return Err(Error::new(
                "C PSG phase table index must be initialized on every path",
            ));
        }
        if source.auto_increment_reads.is_some() {
            let reads = self.hardware_loops.iter().fold(transients, |reads, frame| {
                reads.saturating_mul(u64::from(frame.max_repetitions))
            });
            source.account_auto_increment(id, reads)?;
        }
        Ok(Some(super::TablePhase {
            lookup: [id, source.index],
            definition: source.write(id, scope),
        }))
    }
}

fn receiver_phase(mut caller: Caller<'_, State<'_>>, register: i32) -> Result<(), Error> {
    let state = caller.data_mut();
    if register != -1
        && !(matches!(register, 2 | 9 | 13 | 23 | 26..=29)
            || (30..=71).contains(&register) && state.registers.contains_key(&register))
    {
        return Err(Error::new(
            "C PSG rcvrphase needs an initialized real-time register or -1",
        ));
    }
    state.emit(Event::ReceiverPhase(register))
}

fn receiver_step(mut caller: Caller<'_, State<'_>>, step: f64) -> Result<(), Error> {
    if !(-360.0..=360.0).contains(&step) {
        return Err(Error::new(
            "C PSG receiver phase step must be within ±360 degrees",
        ));
    }
    caller.data_mut().emit(Event::ReceiverStep(step))
}

fn phase_step(mut caller: Caller<'_, State<'_>>, channel: i32, step: f64) -> Result<(), Error> {
    if !(-360.0..=360.0).contains(&step) {
        return Err(Error::new(
            "C PSG RF phase step must be within ±360 degrees",
        ));
    }
    let channel = physical_channel(caller.data(), channel)?;
    caller.data_mut().phase_steps[channel] = super::phase_increment(step);
    Ok(())
}

fn set_phase(
    mut caller: Caller<'_, State<'_>>,
    channel: i32,
    phase: i32,
    fine: i32,
) -> Result<(), Error> {
    let channel = physical_channel(caller.data(), channel)?;
    let state = caller.data_mut();
    let (register, table) = if let Some(table) = state.phase_table(phase)? {
        if !table.definition.is_empty() {
            state.emit(Event::PhaseCode(table.definition))?;
        }
        (if fine == 0 { 74 } else { 75 }, Some(table.lookup))
    } else {
        let phase = pulse_phase(state, phase)?;
        (if phase == 6 { 13 } else { u32::from(phase) + 8 }, None)
    };
    state.emit(Event::SetPhase {
        channel,
        register,
        table,
        increment: (fine != 0).then(|| state.phase_steps[channel]),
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
    fn rejects_auto_increment_reads_beyond_firmware_table_storage() {
        let mut table = PhaseTable {
            phases: vec![0, 2, 1, 3],
            division: 2,
            auto_increment_reads: Some(0),
            written: None,
            used: false,
            index: 9,
        };
        table.account_auto_increment(0, 16).unwrap();
        table.account_auto_increment(0, 16).unwrap();
        let error = table.account_auto_increment(0, 1).unwrap_err();
        assert!(error.to_string().contains("33 reads, maximum 32"));
        assert_eq!(table.write(0, None)[3], 1);
    }

    #[test]
    fn stops_c_psg_that_never_returns() {
        if Compiler::find().is_err() {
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
            .events(
                &parameters,
                &parameters,
                super::super::ScanInput {
                    delays: [0.0; 2],
                    recovery: [0.0; 2],
                    element: [1, 0],
                    transmitters: 2,
                    phase_steps: [0; 3],
                },
                work.path(),
                &mut super::super::ScanMemory::default(),
            )
            .err()
            .expect("unbounded execution must fail");
        assert!(format!("{error:#}").contains("fuel"), "{error:#}");
    }
}
