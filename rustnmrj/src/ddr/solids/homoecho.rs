// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::multipulse;
use super::{
    AcquisitionDecoupling, CTSS, Fifo, Fslg, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN,
    TICKS_2US, decoupling, delay_ticks, observe_phase, ramp, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const AMP_OBSERVE: u32 = 0x0802_9029;
const AMP_DECOUPLE: u32 = 0x0802_8028;
const OBSERVE_READY: u32 = 0x0803_9039;
const OBSERVE_AFTER: u32 = 0x0800_9000;
const EXCITATION_PHASES: [u32; 4] = [0, 2, 1, 3];

pub(super) struct HomoEcho {
    initial: (u32, u64),
    echo: (u32, u64),
    intervals: [u64; 2],
    spinlock: Option<HomoProgram>,
    cycle: u64,
    short: u64,
    short_power: u32,
}

pub(in super::super) struct HomoProgram {
    power: u32,
    state_ticks: u32,
    states: u32,
    words: Vec<u32>,
}

impl HomoProgram {
    pub(super) fn read(params: &Parameters) -> Result<Option<Self>> {
        Self::read_on(params, "Hhdec1")
    }

    pub(super) fn read_on(params: &Parameters, suffix: &str) -> Result<Option<Self>> {
        match params.text(&format!("dm{suffix}")) {
            Some("n") => Ok(None),
            Some("y") => Self::waveform_on(params, suffix).map(Some),
            _ => anyhow::bail!("400-MR homonuclear decoupling dm{suffix} must be y or n"),
        }
    }

    pub(in super::super) fn waveform(params: &Parameters) -> Result<Self> {
        Self::waveform_on(params, "Hhdec1")
    }

    pub(in super::super) fn waveform_on(params: &Parameters, suffix: &str) -> Result<Self> {
        let number = |prefix: &str| {
            let name = format!("{prefix}{suffix}");
            params
                .number(&name)
                .with_context(|| format!("Missing 400-MR homonuclear decoupling {name}"))
        };
        let time = |name: &str, min, max| -> Result<f64> {
            let unit = if params.is_pulse(&format!("{name}{suffix}")) {
                1e-6
            } else {
                1.0
            };
            let value = number(name)? * unit;
            ensure!(
                (min..=max).contains(&value),
                "400-MR homonuclear decoupling {name} is outside {min}–{max} s"
            );
            Ok(value)
        };
        let fine = |name: &str| -> Result<u32> {
            let power = number(name)?;
            ensure!(
                (0.01..=4095.0).contains(&power),
                "400-MR homonuclear decoupling {name} is outside 0–4095"
            );
            Ok((power * (65535.0 / 4095.0)) as u32)
        };
        let power = fine("a")?;
        let program = match params.text(&format!("seq{suffix}")) {
            Some("fslg") => {
                let (state_ticks, states, words) =
                    Fslg::read_with_suffix(params, suffix, "homonuclear decoupling")?
                        .into_waveform();
                HomoProgram {
                    power,
                    state_ticks,
                    states,
                    words,
                }
            }
            Some("pmlg") => {
                let (power, waveform) = multipulse::Acquisition::read_with_suffix(
                    params,
                    multipulse::Method::Pmlg,
                    suffix,
                )?
                .into_program()?;
                HomoProgram {
                    power,
                    state_ticks: ramp::STEP_TICKS,
                    states: waveform.states,
                    words: waveform.words,
                }
            }
            Some("sam") => {
                let cycles = number("q")?;
                let repeats = number("n")?;
                let offset = number("of")?;
                ensure!(
                    (1.0..=128.0).contains(&cycles)
                        && cycles.fract() == 0.0
                        && (1.0..=128.0).contains(&repeats)
                        && repeats.fract() == 0.0
                        && (-50_000.0..=50_000.0).contains(&offset),
                    "400-MR SAM needs bounded cycle and repeat counts and offset"
                );
                sam_program(
                    power,
                    time("pw", 0.2e-6, 0.01)?,
                    cycles as u32,
                    repeats as u32,
                    offset,
                    &mut 0.0,
                )?
            }
            Some("tppm" | "spinal") => {
                let pulses = number("q")?;
                let table_size = number("n")?;
                let phases = [number("ph1")?, number("ph2")?];
                let offset = number("of")?;
                ensure!(
                    (1.0..=8192.0).contains(&pulses)
                        && pulses.fract() == 0.0
                        && (1.0..=64.0).contains(&table_size)
                        && table_size.fract() == 0.0
                        && phases.iter().all(|phase| (-360.0..=360.0).contains(phase))
                        && (-50_000.0..=50_000.0).contains(&offset),
                    "400-MR SPINAL needs bounded pulse count, phase values and offset"
                );
                let table_size = match table_size as u32 {
                    1..=2 => 2,
                    3..=16 => 16,
                    17..=32 => 32,
                    _ => 64,
                };
                spinal_program(
                    power,
                    time("pw", 0.2e-6, 100e-6)?,
                    pulses as u32,
                    table_size,
                    phases,
                    offset,
                )?
            }
            _ => {
                anyhow::bail!("400-MR homonuclear decoupling uses FSLG, PMLG, SAM, TPPM, or SPINAL")
            }
        };
        Ok(program)
    }

    pub(in super::super) fn into_waveform(self) -> (u32, u32, Vec<u32>) {
        (self.state_ticks, self.states, self.words)
    }

    pub(super) fn power(&self) -> u32 {
        self.power
    }

    pub(super) fn record(&self, id: u32) -> Record {
        super::super::pattern::record(id, self.words.clone())
    }

    pub(super) fn finish(&self, fifo: &mut Fifo, id: u32, duration: u64) {
        decoupling::stop_on_channel(
            fifo,
            id,
            self.state_ticks,
            duration,
            [0x0803_e03e, 0x0800_e000, 0x0802_8028],
        );
    }

    pub(super) fn finish_observe(&self, fifo: &mut Fifo, id: u32, duration: u64) {
        decoupling::stop_on_channel(
            fifo,
            id,
            self.state_ticks,
            duration,
            [0x0803_f03f, 0x0800_f000, AMP_OBSERVE],
        );
    }

    pub(in super::super) fn ticks(&self) -> u64 {
        u64::from(self.state_ticks) * u64::from(self.states)
    }

    pub(super) fn start(&self, fifo: &mut Fifo, id: u32, scans: u32) {
        fifo.pending.extend([0x0800_6006, 0x1c00_0000 | self.power]);
        decoupling::start_program(
            fifo,
            id,
            self.state_ticks,
            self.ticks() as u32,
            self.words.len() as u32 / self.states,
            scans,
        );
    }
}

pub(super) fn sam_program(
    power: u32,
    width: f64,
    cycles: u32,
    repeats: u32,
    offset: f64,
    offset_phase: &mut f64,
) -> Result<HomoProgram> {
    // getsamn calculates its cosine grid at 16 ticks before MPinitializer
    // resets the playback step to eight ticks on this controller profile.
    let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
    let pairs = 2 * cycles;
    let states_per_rotor = pairs * (width / f64::from(pairs) / step + 0.5).floor() as u32;
    let states = states_per_rotor.checked_mul(repeats).unwrap_or(u32::MAX);
    ensure!(
        (1..=250_000).contains(&states),
        "400-MR SAM waveform exceeds its supported size"
    );
    let state_ticks = 8;
    let increment = if offset.abs() > 1.0 {
        360.0 * offset * f64::from(state_ticks) * ramp::TICK
    } else {
        0.0
    };
    let mut words = Vec::with_capacity(states as usize * 2);
    let mut last_amplitude = None;
    let mut last_phase = None;
    for index in 0..states {
        let angle =
            std::f64::consts::TAU * (f64::from(index % states_per_rotor) + 0.5) * f64::from(cycles)
                / f64::from(states_per_rotor);
        let signed = 1023.0 * angle.cos();
        let amplitude = if increment == 0.0 {
            // The zero-offset chopper writes amplitude directly at one decimal place.
            (10.0 * signed.abs()).round_ties_even() / 10.0
        } else {
            (64.0 * signed.abs() + 0.5).floor() / 64.0
        };
        let amplitude_word =
            0x1800_0000 | (amplitude * (4095.0 / 1023.0) * (65535.0 / 4095.0)) as u32;
        let phase = if signed < 0.0 { 180.0 } else { 0.0 };
        let phase_word = decoupling::phase_word_precise(phase + *offset_phase + increment / 2.0);
        let different_amplitude = last_amplitude != Some(amplitude_word);
        if different_amplitude {
            words.push(amplitude_word);
            last_amplitude = Some(amplitude_word);
        }
        if last_phase != Some(phase_word) || !different_amplitude {
            words.push(phase_word);
            last_phase = Some(phase_word);
        } else {
            *words.last_mut().unwrap() |= 0x8000_0000;
        }
        *offset_phase += increment;
    }
    Ok(HomoProgram {
        power,
        state_ticks,
        states,
        words,
    })
}

fn spinal_program(
    power: u32,
    width: f64,
    pulses: u32,
    table_size: u32,
    phases: [f64; 2],
    offset: f64,
) -> Result<HomoProgram> {
    let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
    let pulse_states = (width / step + 0.5).floor() as u32;
    let states = pulse_states * pulses;
    ensure!(
        (1..=250_000).contains(&states),
        "400-MR SPINAL pattern exceeds its supported size"
    );
    let signs = [1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0];
    let increments = [0.0, 0.0, 1.0, -1.0, 2.0, -2.0, 1.0, -1.0];
    let segments = (0..pulses).map(|pulse| {
        let index = (pulse % table_size) as usize;
        let position = index % 8;
        let alternating = if position % 2 == 0 { 1.0 } else { -1.0 };
        let phase = signs[index / 8] * (alternating * phases[0] + increments[position] * phases[1]);
        super::recoupling::Segment {
            states: pulse_states,
            phase,
            gate: None,
        }
    });
    let waveform = super::recoupling::Program::build(segments, offset, &mut 0.0, states);
    Ok(HomoProgram {
        power,
        state_ticks: ramp::STEP_TICKS,
        states,
        words: waveform.words,
    })
}

impl HomoEcho {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let number = |name: &str| {
            params
                .number(name)
                .with_context(|| format!("Missing 400-MR homonuclear echo {name}"))
        };
        let time = |name: &str, min, max| -> Result<f64> {
            let unit = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            let value = number(name)? * unit;
            ensure!(
                (min..=max).contains(&value),
                "400-MR homonuclear echo {name} is outside {min}–{max} s"
            );
            Ok(value)
        };
        let fine = |name: &str| -> Result<u32> {
            let power = number(name)?;
            ensure!(
                (0.01..=4095.0).contains(&power),
                "400-MR homonuclear echo {name} is outside 0–4095"
            );
            Ok((power * (65535.0 / 4095.0)) as u32)
        };
        let first = time("pwH90", 0.05e-6, 100e-6)?;
        let echo = time("pwHecho", 0.05e-6, 100e-6)?;
        let spinlock = HomoProgram::read(params)?;
        let short = if spinlock.is_some() {
            time("pwHshort1", 0.0, 100e-6)?
        } else {
            0.0
        };
        let before = (time("t1Hecho", 0.0, 0.05)? - echo / 2.0 - 2.0 * short).max(0.0);
        let after = (time("t2Hecho", 0.0, 0.05)?
            - echo / 2.0
            - 2.0 * short
            - number("rd")? * 1e-6
            - number("ad")? * 1e-6)
            .max(0.0);
        let period = spinlock.as_ref().map_or(0, HomoProgram::ticks);
        let cycle = if period == 0 {
            0
        } else {
            let seconds = period as f64 * ramp::TICK;
            (after / seconds).floor() as u64 * period
        };
        let remainder = |seconds: f64| delay_ticks((seconds - cycle as f64 * ramp::TICK).max(0.0));
        Ok(Self {
            initial: (fine("aH90")?, delay_ticks(first)),
            echo: (fine("aHecho")?, delay_ticks(echo)),
            intervals: [remainder(before), remainder(after)],
            spinlock,
            cycle,
            short: delay_ticks(short),
            short_power: if short > 0.0 { fine("aHhdec1")? } else { 0 },
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.spinlock.is_some()
    }

    pub(super) fn pattern(&self) -> Option<Record> {
        self.spinlock
            .as_ref()
            .map(|program| super::super::pattern::record(1, program.words.clone()))
    }

    pub(super) fn active_ticks(&self) -> u64 {
        self.initial.1 + self.echo.1 + 2 * self.cycle + 4 * self.short
    }

    pub(super) fn ticks(&self) -> u64 {
        self.active_ticks() + self.intervals.iter().sum::<u64>()
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 2, &EXCITATION_PHASES);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        table(fifo, 0, &EXCITATION_PHASES);
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | self.initial.0, AMP_OBSERVE]);
                scan.probe_trigger(fifo);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, self.initial.1, OBSERVE_AFTER);
                fifo.pending.push(AMP_OBSERVE);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(AMP_DECOUPLE);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, self.initial.1] {
                    fifo.delay(ticks);
                }
                fifo.pending.push(AMP_DECOUPLE);
            }
            "lock1" => {}
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, self.initial.1] {
                    fifo.delay(ticks);
                }
            }
        }

        if node != "lock1" {
            fifo.delay(self.intervals[0]);
        }
        self.half_echo(scan, fifo, node, true);
        fifo.flush();
        table(fifo, 1, &[1, 1, 2, 2, 3, 3, 0, 0]);
        match node {
            "rf1" => {
                observe_phase(fifo, 1);
                fifo.pending
                    .extend([0x1c00_0000 | self.echo.0, OBSERVE_READY]);
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, self.echo.1, OBSERVE_AFTER);
                fifo.pending.push(AMP_OBSERVE);
            }
            "lock1" => {}
            _ => fifo.delay(self.echo.1),
        }
        self.half_echo(scan, fifo, node, false);
        if node != "lock1" {
            fifo.delay(self.intervals[1]);
        }

        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                let id = scan.decoupler_pattern_id();
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                if matches!(&scan.decoupling, AcquisitionDecoupling::Cpm(_)) {
                    fifo.pending.push(0x0802_e000);
                }
                transfers::stop(
                    &scan.decoupling,
                    fifo,
                    id,
                    &[
                        scan.receiver_delay,
                        scan.acquisition_delay,
                        scan.acquisition,
                    ],
                );
                fifo.pending.push(AMP_DECOUPLE);
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.receiver_delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                }
            }
        }
        Ok(())
    }

    fn half_echo(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, first: bool) {
        let Some(spinlock) = &self.spinlock else {
            return;
        };
        match node {
            "rf1" => {
                if self.short != 0 {
                    fifo.pending
                        .extend([0x1c00_0000 | self.short_power, OBSERVE_READY]);
                    fifo.phase(PHASE_ZERO + 3);
                    scan.hard_pulse(fifo, self.short, OBSERVE_AFTER);
                    fifo.pending.push(AMP_OBSERVE);
                }
                fifo.pending.push(AMP_OBSERVE);
                fifo.phase(PHASE_ZERO);
                spinlock.start(fifo, 1, scan.scans);
                decoupling::stop_on_channel(
                    fifo,
                    1,
                    spinlock.state_ticks,
                    self.cycle,
                    [0x0803_f03f, 0x0800_f000, AMP_OBSERVE],
                );
                if self.short != 0 {
                    fifo.pending.push(0x1c00_0000 | self.short_power);
                    if first {
                        fifo.phase(PHASE_ZERO + 1);
                    }
                    fifo.pending.push(OBSERVE_READY);
                    fifo.phase(PHASE_ZERO + 1);
                    scan.hard_pulse(fifo, self.short, OBSERVE_AFTER);
                    fifo.pending.push(AMP_OBSERVE);
                }
            }
            "lock1" => {}
            _ => {
                for ticks in [self.short, self.cycle, self.short] {
                    fifo.delay(ticks);
                }
            }
        }
    }
}
