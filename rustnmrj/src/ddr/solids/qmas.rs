// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack pulse programs with explicit DDS acquisition.
use super::{AcquisitionDecoupling, CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, RT_TABLE, TASSIGN};
use super::{
    cpm::Cpm,
    decoupling,
    decoupling::Decoupler,
    ramp,
    recoupling::{Program, Segment, states},
};
use std::sync::Arc;

#[path = "qmas/dfs.rs"]
mod dfs;
pub(super) use dfs::Sweep;
#[path = "qmas/repeated_sweep.rs"]
mod repeated_sweep;
use crate::fid::Parameters;
pub(super) use repeated_sweep::RepeatedSweep;

#[path = "qmas/experiments.rs"]
mod experiments;
#[path = "qmas/phase_cycles.rs"]
mod phase_cycles;
use anyhow::{Context, Result, ensure};
use experiments::Experiment;

const FINE_PHASE: u32 = 0xacd0_012f;
const FINE_REGISTER: u32 = 75;
const COARSE_SWITCH: u64 = 4;

#[derive(Clone, Copy)]
enum Phase {
    Zero,
    Table(usize),
}

#[derive(Clone, Copy)]
enum Operation {
    ObservePhase(Phase),
    FinePhase(Phase),
    DecouplerPhase(Phase),
    Blank(bool),
    Coarse(f64),
    Fine(u32),
    DecouplerFine(u32),
    DecouplerTransmit(bool),
    Delay(u64),
    DipolarEvolution {
        ticks: u64,
        power: u32,
    },
    StartAcquisitionDecoupling,
    Pulse {
        width: u64,
        phase: Phase,
    },
    Fam(Fam),
    Sweep {
        index: usize,
        width: u64,
        phase: Phase,
    },
}

#[derive(Clone, Copy)]
struct Fam {
    count: u32,
    widths: [u64; 4],
    alternating: bool,
}

impl Fam {
    fn ticks(self) -> u64 {
        self.widths.iter().sum()
    }
}

pub(in super::super) struct Sweeps {
    excitation: Vec<dfs::Sweep>,
    dipolar: Option<Program>,
}

pub(super) fn dipshift(name: &str) -> bool {
    matches!(name, "dipshftr12dfs" | "dipshftsr4dfs")
}

impl Sweeps {
    pub(in super::super) fn read(params: &Parameters) -> Result<Arc<Self>> {
        let name = params
            .text("seqfil")
            .context("Missing quadrupolar seqfil")?;
        let suffixes: &[&str] = if name == "mqmas3qdfs2spltse2d" {
            &["dfsp", "dfs"]
        } else if name.starts_with("mqmas3qdfs")
            || matches!(name, "onepuldfs" | "hahnechodfs1d")
            || dipshift(name)
        {
            &["dfs"]
        } else if name == "onepulsfs" {
            &["sfs"]
        } else {
            &[]
        };
        let sweeps = suffixes
            .iter()
            .map(|name| dfs::Sweep::read(params, name))
            .collect::<Result<_>>()?;
        let dipolar = dipshift(name)
            .then(|| {
                let suffix = if name == "dipshftr12dfs" {
                    "r12"
                } else {
                    "sr4"
                };
                let steps =
                    states(duration(params, &format!("pwH{suffix}"), 0.4e-6, 200e-6)? / 2.0);
                let offset = bound(params, &format!("ofH{suffix}"), -50_000.0, 50_000.0)?;
                let count = bound(params, &format!("qH{suffix}"), 1.0, 32_767.0)?;
                ensure!(
                    count.fract() == 0.0,
                    "400-MR DIPSHIFT repeat count must be an integer"
                );
                let total = u64::from(steps) * count as u64;
                ensure!(
                    total <= 250_000,
                    "400-MR DIPSHIFT exceeds 250,000 waveform states"
                );
                let (phases, stride) = if suffix == "r12" {
                    ([77.0, 285.0], 12)
                } else {
                    ([90.0, 270.0], 4)
                };
                let shifts = [0.0, 180.0, 120.0, 300.0, 240.0, 60.0];
                let segment = (0..count as usize).map(|index| Segment {
                    phase: (phases[index % 2] + shifts[index / stride % shifts.len()]) % 360.0,
                    states: steps,
                    gate: None,
                });
                Ok::<_, anyhow::Error>(Program::build(segment, offset, &mut 0.0, total as u32))
            })
            .transpose()?;
        Ok(Arc::new(Self {
            excitation: sweeps,
            dipolar,
        }))
    }

    fn width(&self, index: usize) -> u64 {
        u64::from(self.excitation[index].width)
    }
}

pub(super) struct Quadrupolar {
    receiver: usize,
    sweeps: Arc<Sweeps>,
    tables: Vec<Vec<u32>>,
    fine_step: u32,
    decouples_before_pulses: bool,
    preparation: Vec<Operation>,
    acquisition: Vec<Operation>,
}

pub(super) fn supports(name: &str) -> bool {
    Experiment::read(name).is_some()
}

pub(super) fn supports_whole_echo(name: &str) -> bool {
    Experiment::read(name).is_some_and(Experiment::whole_echo)
}

pub(super) fn decoupling(params: &Parameters) -> Result<AcquisitionDecoupling> {
    if params.text("seqfil") == Some("phasetest") {
        return Ok(AcquisitionDecoupling::Cpm(Cpm::Off));
    }
    decoupling_on(params, "H")
}

pub(super) fn decoupling_on(params: &Parameters, nucleus: &str) -> Result<AcquisitionDecoupling> {
    let name = format!("{nucleus}seq");
    let mode = params
        .text(&name)
        .with_context(|| format!("Missing 400-MR {name}"))?;
    ensure!(
        matches!(mode, "tppm" | "spinal" | "spinal2" | "waltz" | "paris"),
        "Unsupported 400-MR {name} {mode}"
    );
    if matches!(mode, "spinal2" | "waltz" | "paris") {
        ensure!(
            params.text(&format!("ch{nucleus}{mode}")) == Some("dec"),
            "400-MR quadrupolar {mode} requires the saved RF2 channel"
        );
    }
    let amplitude = bound(params, &format!("a{nucleus}{mode}"), 0.0, 4095.0)?;
    if amplitude == 0.0 {
        return Ok(AcquisitionDecoupling::Cpm(Cpm::Off));
    }
    let angle = if matches!(mode, "waltz" | "paris") {
        1.0
    } else {
        bound(params, &format!("ph{nucleus}{mode}"), 0.0, 360.0)?
    };
    if angle == 0.0 || duration(params, &format!("pw{nucleus}{mode}"), 0.0, 100e-6)? <= 0.5e-6 {
        return Ok(AcquisitionDecoupling::Cpm(Cpm::Cw(amplitude_word(
            amplitude,
        ))));
    }
    Ok(AcquisitionDecoupling::PhaseModulated(Decoupler::read(
        params, nucleus,
    )?))
}

impl Quadrupolar {
    pub(super) fn read(
        params: &Parameters,
        evolution: f64,
        maximum: f64,
        second_phase: bool,
        decoupled: bool,
        sweeps: Arc<Sweeps>,
    ) -> Result<(Self, f64, f64)> {
        let name = params
            .text("seqfil")
            .context("Missing quadrupolar seqfil")?;
        let experiment =
            Experiment::read(name).context("Unsupported quadrupolar pulse sequence")?;
        let whole = !second_phase && params.number("phase") == Some(0.0);
        let phases = phase_cycles::cycle(name, second_phase, whole);
        let (preparation, acquisition, observed, conditional) =
            experiment.operations(params, evolution, maximum, &sweeps)?;
        let (tx, off) = if decoupled && (experiment.decouples_before_pulses() || dipshift(name)) {
            (observed + conditional, 0.0)
        } else {
            (observed, conditional)
        };
        Ok((
            Self {
                receiver: phases.receiver,
                sweeps,
                tables: phases.tables,
                fine_step: phases.fine_step,
                decouples_before_pulses: experiment.decouples_before_pulses(),
                preparation,
                acquisition,
            },
            tx,
            off,
        ))
    }

    pub(super) fn drives_decoupler(&self) -> bool {
        self.sweeps.dipolar.is_some()
            || self
                .acquisition
                .iter()
                .any(|op| matches!(op, Operation::DecouplerTransmit(true)))
    }

    pub(super) fn initial_phase(&self) -> Option<(usize, u32)> {
        self.acquisition
            .iter()
            .find_map(|operation| match operation {
                Operation::Fam(fam) => Some((33, fam.count)),
                _ => None,
            })
    }

    pub(super) fn records(&self, first: u32, records: &mut Vec<super::Record>) {
        records.extend(
            self.sweeps
                .excitation
                .iter()
                .enumerate()
                .map(|(i, sweep)| sweep.record(first + i as u32)),
        );
    }

    pub(super) fn dipolar_record(&self) -> Option<super::Record> {
        self.sweeps
            .dipolar
            .as_ref()
            .map(|program| super::super::pattern::record(2, program.words.clone()))
    }

    pub(super) fn dipolar_decoupling_id(&self) -> Option<u32> {
        self.sweeps.dipolar.as_ref().map(|_| 3)
    }

    pub(super) fn ticks(&self) -> u64 {
        self.preparation
            .iter()
            .chain(&self.acquisition)
            .map(operation_ticks)
            .sum::<u64>()
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        observe: &super::super::startup::Rf,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let mut output = Output {
            scan,
            sequence: self,
            fifo,
            node,
            observe,
            tables_sent: 0,
            decoupling_asynchronously: false,
        };
        if let Some((register, count)) = self.initial_phase() {
            output
                .fifo
                .code
                .extend([super::super::RTINIT, count, register as u32]);
        }
        output.phase_table(self.receiver);
        output
            .fifo
            .code
            .extend([TASSIGN, self.receiver as u32, CTSS, PHASE_OPH]);
        for &op in &self.preparation {
            output.apply(op)?;
        }
        match node {
            "rf1" => {
                output.fifo.pending.push(0x0802_9029);
                scan.probe_trigger(output.fifo);
            }
            "lock1" => {}
            _ => {
                if node == "rf2" {
                    output.fifo.pending.push(0x0802_8028);
                }
                output.delay(scan.d1);
                output.delay(super::TICKS_2US);
                output.delay(super::TICKS_2US);
            }
        }
        if self.decouples_before_pulses {
            output.start_decoupling();
        }
        for &op in &self.acquisition {
            output.apply(op)?;
        }
        if !self.decouples_before_pulses && self.sweeps.dipolar.is_none() {
            output.start_decoupling();
        }
        match node {
            "rf1" => scan.observe_acquire(output.fifo),
            "rf2" if output.decoupling_asynchronously => {
                // NVLOOP adds the later FAM iterations on RF2. DECPROGOFF
                // carries the time for the first iteration.
                let irradiation = self
                    .acquisition
                    .iter()
                    .skip_while(|operation| {
                        !self.decouples_before_pulses
                            && !matches!(operation, Operation::StartAcquisitionDecoupling)
                    })
                    .map(|operation| match operation {
                        Operation::Fam(fam) => fam.ticks(),
                        _ => operation_ticks(operation),
                    })
                    .sum::<u64>();
                let ticks =
                    irradiation + scan.receiver_delay + scan.acquisition_delay + scan.acquisition;
                scan.stop_decoupling(output.fifo, ticks);
                output.fifo.pending.push(0x0802_8028);
            }
            "lock1" => {}
            "ddr1" => {
                output.delay(scan.receiver_delay);
                output.fifo.flush();
                receive(output.fifo)?;
            }
            _ => {
                output.delay(scan.receiver_delay);
                output.delay(scan.acquisition_delay);
                output.delay(scan.acquisition);
                if node == "rf2" {
                    if matches!(&scan.decoupling, AcquisitionDecoupling::Cpm(Cpm::Cw(_))) {
                        output.fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                    }
                    output.fifo.pending.push(0x0802_8028);
                }
            }
        }
        output.fifo.flush();
        Ok(())
    }
}

struct Output<'a> {
    scan: &'a Onepul,
    sequence: &'a Quadrupolar,
    fifo: &'a mut Fifo,
    node: &'a str,
    observe: &'a super::super::startup::Rf,
    tables_sent: u32,
    decoupling_asynchronously: bool,
}

impl Output<'_> {
    fn start_decoupling(&mut self) {
        if self.node != "rf2" {
            return;
        }
        match &self.scan.decoupling {
            AcquisitionDecoupling::Cpm(Cpm::Off) => {}
            AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => {
                self.fifo
                    .pending
                    .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
            }
            _ => {
                self.scan.start_decoupling(self.fifo);
                self.decoupling_asynchronously = true;
            }
        }
    }

    fn delay(&mut self, ticks: u64) {
        if self.node != "lock1" && !self.decoupling_asynchronously {
            self.fifo.delay(ticks);
        }
    }

    fn phase_table(&mut self, index: usize) {
        if self.tables_sent & (1 << index) != 0 {
            return;
        }
        self.tables_sent |= 1 << index;
        self.fifo.flush();
        let phases = &self.sequence.tables[index];
        if phases.len() > 1 && phases.iter().all(|&value| value <= 1) {
            let size = phases.len() as u32;
            let words = size.div_ceil(32);
            self.fifo.code.extend([
                RT_TABLE,
                0x4000_0000 | index as u32,
                size,
                0,
                1,
                0,
                1,
                7 + words,
            ]);
            self.fifo.code.extend(phases.chunks(32).map(|chunk| {
                chunk
                    .iter()
                    .enumerate()
                    .map(|(bit, value)| value << bit)
                    .sum::<u32>()
            }));
        } else {
            super::table(self.fifo, index as u32, phases);
        }
    }

    fn phase(&mut self, phase: Phase, channel: &str, fine: bool) {
        if let Phase::Table(index) = phase {
            self.phase_table(index);
        }
        if self.node != channel {
            return;
        }
        self.fifo.flush();
        let dest = if fine {
            FINE_REGISTER
        } else {
            super::PHASE_TABLE
        };
        let register = match phase {
            Phase::Zero => PHASE_ZERO,
            Phase::Table(index) => {
                self.fifo.code.extend([TASSIGN, index as u32, CTSS, dest]);
                dest
            }
        };
        if fine {
            self.fifo
                .code
                .extend([FINE_PHASE, self.sequence.fine_step, register]);
        } else {
            self.fifo.phase(register);
        }
    }

    fn fam(&mut self, fam: Fam) {
        const COUNT: u32 = 33;
        const COUNTER: u32 = 34;
        self.fifo.flush();
        let start = self.fifo.code.len();
        self.fifo.code.extend([0xacd0_0082, COUNT, COUNTER, 0]);
        if !fam.alternating {
            self.phase(Phase::Table(1), "rf1", false);
        }
        self.irradiate(fam.widths[0]);
        self.phase(Phase::Table(2), "rf1", false);
        self.delay(fam.widths[1]);
        self.irradiate(fam.widths[2]);
        self.phase(
            Phase::Table(if fam.alternating { 2 } else { 1 }),
            "rf1",
            false,
        );
        self.delay(fam.widths[3]);
        self.fifo.flush();
        let length = self.fifo.code.len() - start - 1;
        if self.decoupling_asynchronously {
            let ticks = fam.ticks();
            self.fifo
                .code
                .extend([0xacd0_0084, (ticks >> 32) as u32, ticks as u32]);
        }
        if self.node != "lock1" {
            self.fifo.code[start + 3] = length as u32;
        }
        self.fifo.code.extend([0xacd0_0083, 0, COUNTER]);
    }

    fn irradiate(&mut self, width: u64) {
        if self.node == "rf1" {
            self.fifo.pending.push(0x0800_6006);
        }
        self.delay(width);
        if self.node == "rf1" {
            self.fifo.pending.push(0x0800_6000);
        }
    }

    fn apply(&mut self, op: Operation) -> Result<()> {
        use Operation::*;
        match op {
            ObservePhase(phase) => self.phase(phase, "rf1", false),
            DecouplerPhase(phase) => self.phase(phase, "rf2", false),
            FinePhase(phase) => self.phase(phase, "rf1", true),
            Blank(blank) if self.node == "rf1" => {
                self.fifo
                    .pending
                    .push(if blank { 0x0802_f000 } else { 0x0802_9029 })
            }
            Blank(_) => {}
            Fine(power) if self.node == "rf1" => self.fifo.pending.push(0x1c00_0000 | power),
            Fine(_) => {}
            DecouplerFine(power) if self.node == "rf2" => {
                self.fifo.pending.push(0x1c00_0000 | power)
            }
            DecouplerTransmit(on) if self.node == "rf2" => {
                self.fifo
                    .pending
                    .push(if on { 0x0800_6006 } else { 0x0800_6000 })
            }
            DecouplerFine(_) | DecouplerTransmit(_) => {}
            Coarse(power) if self.node == "rf1" => {
                self.fifo.pending.push(self.observe.coarse_word(power)?)
            }
            Coarse(_) => self.delay(COARSE_SWITCH),
            Delay(ticks) => self.delay(ticks),
            StartAcquisitionDecoupling => self.start_decoupling(),
            DipolarEvolution { ticks, power } => {
                if self.node == "rf2" {
                    let waveform = self
                        .sequence
                        .sweeps
                        .dipolar
                        .as_ref()
                        .context("Missing DIPSHIFT waveform")?;
                    self.fifo.pending.push(0x0802_8028);
                    self.phase(Phase::Table(2), "rf2", false);
                    self.fifo.pending.extend([0x0800_6006, 0x1c00_0000 | power]);
                    decoupling::start_program(
                        self.fifo,
                        2,
                        ramp::STEP_TICKS,
                        waveform.ticks() as u32,
                        waveform.words.len() as u32 / waveform.states,
                        self.scan.scans,
                    );
                    decoupling::stop_program(self.fifo, 2, ramp::STEP_TICKS, ticks);
                } else {
                    self.delay(ticks);
                }
            }

            Fam(fam) => self.fam(fam),
            Sweep {
                index,
                width,
                phase,
            } => {
                if self.node == "rf1" {
                    self.fifo.pending.push(0x0802_9029);
                }
                self.phase(phase, "rf1", false);
                if self.node == "rf1" {
                    let sweep = &self.sequence.sweeps.excitation[index];
                    let id = first_sweep(self.scan) + index as u32;
                    let states = sweep.width / dfs::STATE_TICKS;
                    self.fifo
                        .pending
                        .extend([0x0800_6006, 0x1c00_0000 | sweep.power]);
                    decoupling::start_program(
                        self.fifo,
                        id,
                        dfs::STATE_TICKS,
                        sweep.width,
                        sweep.words.len() as u32 / states,
                        self.scan.scans,
                    );
                    self.fifo
                        .pending
                        .extend([0x0803_f03f, 0x0400_0000 | dfs::STATE_TICKS]);
                    self.fifo.flush();
                    self.fifo
                        .code
                        .extend([super::DECPROGOFF, id, 2, 0, sweep.width, 1, 0]);
                    self.fifo
                        .pending
                        .extend([0x0800_f000, 0x1800_ffff, 0x0800_6000, 0x0802_9029]);
                } else {
                    self.delay(width);
                }
            }
            Pulse { width, phase } => {
                if self.node == "rf1" {
                    self.fifo.pending.push(0x0803_9039);
                }
                self.phase(phase, "rf1", false);
                if self.node == "rf1" {
                    self.scan.hard_pulse(self.fifo, width, 0x0800_9000);
                } else {
                    self.delay(width);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn first_sweep(scan: &Onepul) -> u32 {
    if scan
        .quadrupolar
        .as_ref()
        .and_then(Quadrupolar::dipolar_decoupling_id)
        .is_some()
    {
        return 1;
    }
    1 + u32::from(matches!(
        &scan.decoupling,
        AcquisitionDecoupling::PhaseModulated(_)
    ))
}

fn operation_ticks(op: &Operation) -> u64 {
    match *op {
        Operation::Fam(fam) => fam.ticks() * u64::from(fam.count),
        Operation::Delay(ticks)
        | Operation::DipolarEvolution { ticks, .. }
        | Operation::Pulse { width: ticks, .. }
        | Operation::Sweep { width: ticks, .. } => ticks,
        Operation::Coarse(_) => COARSE_SWITCH,
        _ => 0,
    }
}

fn shifted(table: &[u32], second_phase: bool, shift: u32, modulus: u32) -> Vec<u32> {
    table
        .iter()
        .map(|&v| {
            if second_phase {
                (v + shift) % modulus
            } else {
                v
            }
        })
        .collect()
}

fn bound(params: &Parameters, name: &str, minimum: f64, maximum: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing quadrupolar parameter {name}"))?;
    ensure!(
        (minimum..=maximum).contains(&value),
        "400-MR quadrupolar {name} is outside {minimum}–{maximum}"
    );
    Ok(value)
}

fn duration(params: &Parameters, name: &str, minimum: f64, maximum: f64) -> Result<f64> {
    let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
    Ok(bound(params, name, minimum / scale, maximum / scale)? * scale)
}

fn amplitude_word(power: f64) -> u32 {
    (power * (65535.0 / 4095.0)) as u32
}
