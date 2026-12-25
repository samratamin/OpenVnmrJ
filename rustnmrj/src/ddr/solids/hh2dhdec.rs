// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN, TICKS_2US, binary_table,
    delay_ticks, homoecho::HomoProgram, observe_phase, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE_AMP: u32 = 0x0802_9029;
const PROTON_AMP: u32 = 0x0802_8028;
const PULSE_GATE: u32 = 0x0803_9039;

pub(super) struct Settings {
    homonuclear: Option<HomoProgram>,
    width: u64,
    power: u32,
    short: u64,
    short_power: u32,
    storage: u64,
}

impl Settings {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR hh2dhdec {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR hh2dhdec {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        let ticks = |name: &str, min, max| -> Result<u64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(delay_ticks(
                bounded(name, min / scale, max / scale)? * scale,
            ))
        };
        let fine =
            |name| -> Result<u32> { Ok((bounded(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32) };
        let homonuclear = HomoProgram::read(params)?;
        let short = if homonuclear.is_some() {
            ticks("pwHshort1", 0.0, 100e-6)?
        } else {
            0
        };
        Ok(Self {
            homonuclear,
            width: ticks("pwH90", 0.05e-6, 100e-6)?,
            power: fine("aH90")?,
            short,
            short_power: if short > 0 { fine("aHhdec1")? } else { 0 },
            storage: ticks("tZF", 0.0, 1.0)?,
        })
    }
}

pub(super) struct ProtonCorrelation {
    settings: Arc<Settings>,
    evolution: u64,
    phase: u32,
}

impl ProtonCorrelation {
    pub(super) fn new(
        settings: Arc<Settings>,
        evolution: f64,
        increment: u32,
        quadrature: bool,
    ) -> Self {
        Self {
            settings,
            evolution: delay_ticks(evolution),
            phase: u32::from(quadrature) + 2 * (increment % 2),
        }
    }

    pub(super) fn ticks(&self) -> u64 {
        let settings = &self.settings;
        3 * settings.width + 2 * settings.short + self.evolution + settings.storage
    }

    pub(super) fn duty_times(&self) -> (f64, f64) {
        let active = if self.settings.homonuclear.is_some() {
            self.ticks() - self.settings.storage
        } else {
            3 * self.settings.width
        };
        let clock = super::super::CLOCK;
        (
            active as f64 / clock,
            (self.ticks() - active) as f64 / clock,
        )
    }

    pub(super) fn pattern(&self) -> Option<Record> {
        Some(self.settings.homonuclear.as_ref()?.record(1))
    }

    pub(super) fn acquisition_id(&self) -> u32 {
        1 + u32::from(self.settings.homonuclear.is_some())
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let settings = &self.settings;
        let observe = node == "rf1";
        let timed = node != "lock1";
        table(fifo, 2, &[0, 2, 1, 3, 2, 0, 3, 1]);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        table(
            fifo,
            0,
            &[0, 2, 0, 2, 0, 2, 0, 2].map(|value| (value + self.phase) % 4),
        );
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | settings.power, OBSERVE_AMP]);
                scan.probe_trigger(fifo);
                self.pulse(scan, fifo, 0, true);
                fifo.pending.push(OBSERVE_AMP);
            }
            "lock1" => {}
            _ => {
                if node == "rf2" {
                    fifo.phase(PHASE_ZERO);
                    fifo.pending.push(PROTON_AMP);
                }
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, settings.width] {
                    fifo.delay(ticks);
                }
            }
        }
        if let Some(program) = &settings.homonuclear {
            if observe {
                self.homodecouple(scan, fifo, program);
                fifo.pending.push(PULSE_GATE);
            } else if timed {
                for ticks in [settings.short, self.evolution, settings.short] {
                    fifo.delay(ticks);
                }
            }
        }
        fifo.flush();
        binary_table(fifo, 1, 8, 0);
        if settings.homonuclear.is_none() {
            if observe {
                observe_phase(fifo, 1);
                fifo.pending.push(0x1c00_0000 | settings.power);
            }
            if timed {
                fifo.delay(self.evolution);
            }
        }
        if observe {
            self.pulse(scan, fifo, 1, settings.homonuclear.is_none());
        } else if timed {
            fifo.delay(settings.width);
        }
        fifo.flush();
        table(fifo, 3, &[0, 0, 1, 1, 2, 2, 3, 3]);
        match node {
            "rf1" => {
                observe_phase(fifo, 3);
                fifo.pending.push(OBSERVE_AMP);
                fifo.delay(settings.storage);
                self.pulse(scan, fifo, 3, true);
                fifo.pending.push(OBSERVE_AMP);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                fifo.delay(settings.storage);
                fifo.delay(settings.width);
                let id = self.acquisition_id();
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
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
                fifo.pending.push(PROTON_AMP);
            }
            "lock1" => {}
            _ => {
                fifo.delay(settings.storage);
                fifo.delay(settings.width);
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

    fn pulse(&self, scan: &Onepul, fifo: &mut Fifo, phase: u32, needs_gate: bool) {
        if needs_gate {
            fifo.pending.push(PULSE_GATE);
        }
        observe_phase(fifo, phase);
        scan.hard_pulse(fifo, self.settings.width, 0x0800_9000);
    }

    fn homodecouple(&self, scan: &Onepul, fifo: &mut Fifo, program: &HomoProgram) {
        let settings = &self.settings;
        if settings.short > 0 {
            self.short_pulse(scan, fifo, PHASE_ZERO + 3);
            fifo.pending.push(OBSERVE_AMP);
        }
        fifo.pending.push(OBSERVE_AMP);
        fifo.phase(PHASE_ZERO);
        program.start(fifo, 1, scan.scans);
        program.finish_observe(fifo, 1, self.evolution);
        if settings.short > 0 {
            self.short_pulse(scan, fifo, PHASE_ZERO + 1);
            fifo.pending
                .extend([0x1c00_0000 | settings.power, OBSERVE_AMP]);
        }
    }

    fn short_pulse(&self, scan: &Onepul, fifo: &mut Fifo, phase: u32) {
        fifo.pending
            .extend([0x1c00_0000 | self.settings.short_power, PULSE_GATE]);
        fifo.phase(phase);
        scan.hard_pulse(fifo, self.settings.short, 0x0800_9000);
    }
}
