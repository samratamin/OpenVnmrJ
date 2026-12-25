// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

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
    spinlock: Option<Fslg>,
    cycle: u64,
    short: u64,
    short_power: u32,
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
        let spinlock = match params.text("dmHhdec1") {
            Some("n") => None,
            Some("y") => {
                ensure!(
                    params.text("seqHhdec1") == Some("fslg"),
                    "400-MR homonuclear echo currently requires FSLG when RF1 decoupling is enabled"
                );
                Some(Fslg::read_with_suffix(
                    params,
                    "Hhdec1",
                    "homonuclear echo",
                )?)
            }
            _ => anyhow::bail!("400-MR homonuclear echo dmHhdec1 must be y or n"),
        };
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
        let period = spinlock.as_ref().map_or(0, Fslg::cycle_ticks);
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
        self.spinlock.as_ref().map(|program| program.record(1))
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
                    ramp::STEP_TICKS,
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
