// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::{
    Fifo, Onepul, PHASE_ZERO, Parameters, Record, delay_ticks, homoecho::HomoProgram,
    observe_phase, table,
};
use super::{AMP, PULSE_END, READY, channel, fine, number, pulse, seconds};
use anyhow::{Context, Result, ensure};

pub(super) const RECEIVER: [u32; 16] = [0, 0, 2, 2, 1, 1, 3, 3, 0, 0, 2, 2, 1, 1, 3, 3];
pub(super) const ROTARY: [u32; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 2, 2, 2, 2, 2];

const FIRST_INVERSION: [u32; 4] = [0, 2, 0, 2];
const SECOND_CARBON: [u32; 4] = [1, 1, 3, 3];
const SECOND_PROTON: [u32; 16] = [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];
const THIRD_PROTON: [u32; 8] = [0, 2, 0, 2, 1, 3, 1, 3];

struct Pair {
    carbon_leads: bool,
    common: u64,
    padding: u64,
}

impl Pair {
    fn new(proton: f64, carbon: f64) -> Self {
        let common = delay_ticks(proton.min(carbon));
        let padding = delay_ticks((proton - carbon).abs() / 2.0);
        Self {
            carbon_leads: carbon > proton,
            common,
            padding,
        }
    }

    fn ticks(&self) -> u64 {
        self.common + 2 * self.padding
    }

    fn emit(&self, fifo: &mut Fifo, node: &str, carbon_phase: u32, proton_phase: u32) {
        if node == "lock1" {
            return;
        }
        if let Some(current) = channel(node) {
            fifo.pending.push(AMP[current]);
            // The original gen_RFsimPulse assigns its first phase to the longer pulse.
            let shorter = current != usize::from(self.carbon_leads);
            observe_phase(fifo, if shorter { proton_phase } else { carbon_phase });
            if shorter {
                fifo.delay(self.padding);
            }
            fifo.pending.push(0x0800_6006);
            if !shorter {
                fifo.delay(self.padding);
            }
            fifo.delay(self.common);
            if !shorter {
                fifo.delay(self.padding);
            }
            fifo.pending.push(0x0800_6000);
            if shorter {
                fifo.delay(self.padding);
            }
        } else {
            for ticks in [self.padding, self.common, self.padding] {
                fifo.delay(ticks);
            }
        }
    }
}

struct Window {
    waits: [u64; 2],
    short: u64,
    program: Option<HomoProgram>,
    play_time: u64,
}

impl Window {
    fn new(waits: [f64; 2], short: f64, program: Option<HomoProgram>) -> Result<Self> {
        ensure!(
            waits.iter().all(|&time| time >= 0.0),
            "400-MR INEPT delays are shorter than the requested pulses and receiver delays"
        );
        let period = program.as_ref().map_or(0.0, |program| {
            program.ticks() as f64 / super::super::super::CLOCK
        });
        let play_time = if period == 0.0 {
            0.0
        } else {
            (waits[0].min(waits[1]) / period).floor() * period
        };
        Ok(Self {
            waits: waits.map(|seconds| delay_ticks(seconds - play_time)),
            short: delay_ticks(short),
            program,
            play_time: delay_ticks(play_time),
        })
    }

    fn duty(&self) -> (u64, u64) {
        let wait = self.waits.iter().sum();
        if self.program.is_some() {
            (wait + 2 * (self.play_time + 2 * self.short), 0)
        } else {
            (0, wait)
        }
    }

    fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        id: u32,
        index: usize,
        power: [u32; 2],
    ) {
        if node == "lock1" {
            return;
        }
        if let Some(program) = &self.program {
            if node == "rf1" {
                self.magic_pulse(scan, fifo, program.power(), PHASE_ZERO + 3);
                fifo.pending.push(AMP[0]);
                fifo.phase(PHASE_ZERO);
                program.start(fifo, id, scan.scans);
                program.finish_observe(fifo, id, self.play_time);
                self.magic_pulse(scan, fifo, program.power(), PHASE_ZERO + 1);
                fifo.pending.extend([0x1c00_0000 | power[0], AMP[0]]);
            } else {
                for ticks in [self.short, self.play_time, self.short] {
                    fifo.delay(ticks);
                }
                if node == "rf2" {
                    fifo.pending.extend([0x1c00_0000 | power[1], AMP[1]]);
                }
            }
        }
        fifo.delay(self.waits[index]);
    }

    fn magic_pulse(&self, scan: &Onepul, fifo: &mut Fifo, power: u32, phase: u32) {
        if self.short != 0 {
            fifo.pending.extend([0x1c00_0000 | power, READY[0]]);
            fifo.phase(phase);
            scan.hard_pulse(fifo, self.short, PULSE_END[0]);
            fifo.pending.push(AMP[0]);
        }
    }
}

pub(super) struct Inept {
    power: [u32; 2],
    inversion: Pair,
    transfer: Pair,
    first: Window,
    second: Option<Window>,
}

impl Inept {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let read_pulse = |name| seconds(params, name, 0.05e-6, 100e-6);
        let [h1, x1] = [read_pulse("pw1Hxhinept")?, read_pulse("pw1Xxhinept")?];
        let [h2, x2] = [read_pulse("pw2Hxhinept")?, read_pulse("pw2Xxhinept")?];
        let first_half = h1.max(x1) / 2.0;
        let second_half = h2.max(x2) / 2.0;
        let carbon = read_pulse("pwX90")?;
        let rd = number(params, "rd", 0.05, 1000.0)? * 1e-6;
        let t1 = seconds(params, "t1XHinept", 0.0, 0.25)? - first_half;
        let t2 = t1 - first_half - second_half;
        let short1 = seconds(params, "pwHshort1", 0.0, 100e-6)?;
        let refocused = match params.text("refXHinept").context("Missing refXHinept")? {
            "y" => true,
            "n" => false,
            _ => anyhow::bail!("400-MR refXHinept must be y or n"),
        };
        let first = Window::new(
            [
                t1 - carbon / 2.0 - 2.0 * short1,
                t2 - 2.0 * short1 - if refocused { 0.0 } else { rd },
            ],
            short1,
            HomoProgram::read_on(params, "Hhdec1")?,
        )?;
        let second = if refocused {
            let t3 = seconds(params, "t2XHinept", 0.0, 0.25)? - first_half - second_half;
            let t4 = t3 - first_half;
            let short2 = seconds(params, "pwHshort2", 0.0, 100e-6)?;
            Some(Window::new(
                [t3 - 2.0 * short2, t4 - 2.0 * short2 - rd],
                short2,
                HomoProgram::read_on(params, "Hhdec2")?,
            )?)
        } else {
            None
        };
        Ok(Self {
            power: [
                fine(number(params, "aHxhinept", 0.0, 4095.0)?),
                fine(number(params, "aXxhinept", 0.0, 4095.0)?),
            ],
            inversion: Pair::new(h1, x1),
            transfer: Pair::new(h2, x2),
            first,
            second,
        })
    }

    pub(super) fn patterns(&self) -> u32 {
        u32::from(self.first.program.is_some())
            + u32::from(
                self.second
                    .as_ref()
                    .is_some_and(|window| window.program.is_some()),
            )
    }

    pub(super) fn records(&self, id: u32, records: &mut Vec<Record>) {
        if let Some(program) = &self.first.program {
            records.push(program.record(id));
        }
        if let Some(program) = self
            .second
            .as_ref()
            .and_then(|window| window.program.as_ref())
        {
            records.push(program.record(id + u32::from(self.first.program.is_some())));
        }
    }

    pub(super) fn duty(&self) -> (u64, u64) {
        let (active, idle) = self.first.duty();
        let inversion_and_transfer = self.inversion.ticks() + self.transfer.ticks();
        self.second
            .as_ref()
            .map_or((active + inversion_and_transfer, idle), |second| {
                let (refocused, refocused_idle) = second.duty();
                (
                    active + inversion_and_transfer + refocused + self.inversion.ticks(),
                    idle + refocused_idle,
                )
            })
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        id: u32,
        z: u64,
        carbon: u64,
    ) {
        let rf = channel(node);
        fifo.flush();
        table(fifo, 6, &FIRST_INVERSION);
        if rf == Some(0) {
            observe_phase(fifo, 6);
            fifo.pending.push(0x1c00_0000 | self.power[0]);
        }
        if node != "lock1" {
            fifo.delay(z);
            if rf == Some(1) {
                pulse(scan, fifo, 1, 4, carbon);
                fifo.pending.push(0x1c00_0000 | self.power[1]);
            } else {
                fifo.delay(carbon);
            }
        }
        self.phases(fifo, rf, [5, 6], &[FIRST_INVERSION.as_slice(), &[]], true);
        if let Some(current) = rf {
            fifo.pending
                .extend([0x1c00_0000 | self.power[current], AMP[current]]);
        }
        self.first.emit(scan, fifo, node, id, 0, self.power);
        self.inversion.emit(fifo, node, 5, 6);
        self.phases(fifo, rf, [7, 8], &[&SECOND_CARBON, &SECOND_PROTON], false);
        self.first.emit(scan, fifo, node, id, 1, self.power);
        self.transfer.emit(fifo, node, 7, 8);
        if let Some(second) = &self.second {
            self.phases(fifo, rf, [9, 10], &[&FIRST_INVERSION, &THIRD_PROTON], false);
            let id = id + u32::from(self.first.program.is_some());
            second.emit(scan, fifo, node, id, 0, self.power);
            self.inversion.emit(fifo, node, 9, 10);
            second.emit(scan, fifo, node, id, 1, self.power);
        }
    }

    fn phases(
        &self,
        fifo: &mut Fifo,
        rf: Option<usize>,
        tables: [u32; 2],
        phases: &[&[u32]; 2],
        first: bool,
    ) {
        for (index, current) in [1, 0].into_iter().enumerate() {
            if !(first && current == 0) {
                fifo.flush();
                table(fifo, tables[index], phases[index]);
            }
            if rf == Some(current) {
                observe_phase(fifo, tables[index]);
            }
        }
    }
}
