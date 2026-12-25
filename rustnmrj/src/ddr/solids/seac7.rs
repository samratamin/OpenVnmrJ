// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::{CLOCK, IFZERO, TIMER_LIMIT, startup::Startup};
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, Record, TASSIGN, decoupling, delay_ticks,
    observe_phase, pboxpulse, ramp,
    recoupling::{Program, Segment},
    table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const PARITY: u32 = 30;
const AMP: u32 = 0x0802_9029;
const OBSERVE_READY: u32 = 0x0803_9039;
const OBSERVE_POST: u32 = 0x0800_9000;
const COARSE_TICKS: u64 = 4;

pub(super) struct Seac7 {
    gaussian: Vec<u32>,
    gaussian_state: u32,
    gaussian_on: u64,
    gaussian_off: u64,
    gaussian_power: u32,
    gaussian_coarse: f64,
    initial_coarse: f64,
    program: Program,
    program_power: u32,
    mixing_power: u32,
    pulse_width: u64,
    pulse_power: u32,
    storage: u64,
    rotor_gap: u64,
}

impl Seac7 {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR SEAC7 {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR SEAC7 {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        let seconds = |name: &str, min, max| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(bounded(name, min / scale, max / scale)? * scale)
        };
        let fine =
            |name| -> Result<u32> { Ok((bounded(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32) };
        let count = |name, min, max| -> Result<u32> {
            let value = bounded(name, min, max)?;
            ensure!(
                value.fract() == 0.0,
                "400-MR SEAC7 {name} must be a whole number"
            );
            Ok(value as u32)
        };
        let m = count("mXseac7", 1.0, 256.0)?;
        let n = count("nXseac7", 1.0, 256.0)?;
        let repeats = count("qXseac7", 1.0, 32767.0)?;
        let segments = 7 * m / 2;
        let unit = 4.0 * 12.5e-9 * f64::from(ramp::STEP_TICKS);
        let quarter_turn = (seconds("pwXseac7", unit, 100e-6)? / unit + 0.5 + 1e-14).floor() as u32;
        let skip = 28 * quarter_turn * n;
        let states = (8 * quarter_turn * segments + skip)
            .checked_mul(repeats)
            .context("400-MR SEAC7 waveform is too long")?;
        ensure!(
            u64::from(states) * u64::from(ramp::STEP_TICKS) < TIMER_LIMIT,
            "400-MR SEAC7 waveform exceeds the controller duration"
        );
        let offset = bounded("ofXseac7", -200_000.0, 200_000.0)?;
        let mut train = Vec::new();
        for _ in 0..repeats {
            for step in 0..segments {
                let base = step as f64 * (360.0 / 7.0);
                for (phase, length) in [(base, 1), (base + 180.0, 4), (base, 3)] {
                    train.push(Segment {
                        states: quarter_turn * length,
                        phase,
                        gate: Some(true),
                    });
                }
            }
            train.push(Segment {
                states: skip,
                phase: 0.0,
                gate: Some(false),
            });
        }
        let program = Program::build(train.into_iter(), offset, &mut 0.0, states);
        let gaussian_width = seconds("pwXgauss", 1e-6, 0.05)?;
        let gaussian_offset = bounded("ofXgauss", -50_000.0, 50_000.0)?;
        let (gaussian_state, gaussian_on, gaussian) =
            pboxpulse::gaussian_inversion(gaussian_width, gaussian_offset)?;
        let rate = bounded("srate", 500.0, 80_000.0)?;
        let period = 1.0 / rate;
        let turns = (gaussian_width / period).floor() + 1.0;
        Ok(Self {
            gaussian,
            gaussian_state,
            gaussian_on,
            gaussian_off: delay_ticks(gaussian_width),
            gaussian_power: fine("aXgauss")?,
            gaussian_coarse: bounded("dbXgauss", -16.0, 63.0)?,
            initial_coarse: bounded("tpwr", -16.0, 63.0)?,
            program,
            program_power: fine("aXseac7")?,
            mixing_power: fine("aHmix")?,
            pulse_width: delay_ticks(seconds("pwX90", 0.05e-6, 100e-6)?),
            pulse_power: fine("aX90")?,
            storage: delay_ticks(seconds("tZF", 0.0, 1.0)?),
            rotor_gap: delay_ticks(0.5 * (turns * period - gaussian_width)),
        })
    }

    pub(super) fn ticks(&self) -> u64 {
        2 * (self.pulse_width + self.storage + COARSE_TICKS + self.rotor_gap)
            + self.gaussian_on.max(self.gaussian_off)
            + self.program.ticks()
    }

    pub(super) fn duty_time(&self) -> f64 {
        (self.ticks() - self.storage) as f64 / CLOCK
    }

    fn gaussian_id(scan: &Onepul) -> u32 {
        1 + u32::from(
            scan.contact
                .as_ref()
                .is_some_and(|contact| contact.ramp.is_some()),
        )
    }

    pub(super) fn acquisition_id(scan: &Onepul) -> u32 {
        Self::gaussian_id(scan) + 2
    }

    pub(super) fn patterns(&self, scan: &Onepul) -> [Record; 2] {
        let id = Self::gaussian_id(scan);
        [
            super::super::pattern::record(id, self.gaussian.clone()),
            super::super::pattern::record(id + 1, self.program.words.clone()),
        ]
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup = startup.context("Use 400-MR site settings for SEAC7 RF power validation")?;
        let initial = startup.channels[0].coarse_word(self.initial_coarse)?;
        let gaussian = startup.channels[0].coarse_word(self.gaussian_coarse)?;
        table(fifo, 7, &[0, 2, 0, 2]);
        fifo.code
            .extend([TASSIGN, 7, CTSS, PHASE_OPH, 0xacd0_0065, 21, 2, PARITY]);
        transfers::excite_contact(scan, fifo, node, contact, 1, [0; 4], [0; 4]);
        fifo.flush();
        transfers::publish(fifo, 2, [1; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);
        if node == "rf1" {
            fifo.pending
                .extend([0x1c00_0000 | self.pulse_power, OBSERVE_READY]);
        }
        fifo.flush();
        transfers::publish(fifo, 3, [1; 4]);
        match node {
            "rf1" => {
                observe_phase(fifo, 3);
                scan.hard_pulse(fifo, self.pulse_width, OBSERVE_POST);
                fifo.pending.push(AMP);
            }
            "lock1" => {}
            _ => fifo.delay(self.pulse_width),
        }
        if node == "rf2" {
            fifo.pending.push(0x1c00_0000 | self.mixing_power);
        }
        if node != "lock1" {
            fifo.delay(self.storage);
        }
        if node == "rf2" {
            fifo.pending.push(0x0800_6006);
        }
        fifo.flush();
        transfers::publish(fifo, 4, [0; 4]);
        if node == "rf1" {
            observe_phase(fifo, 4);
            fifo.pending
                .extend([gaussian, 0x1c00_0000 | self.gaussian_power]);
        } else if node != "lock1" {
            fifo.delay(COARSE_TICKS);
        }
        if node != "lock1" {
            fifo.delay(self.rotor_gap);
            self.alternating_inversion(scan, fifo, node);
        }
        if node == "rf1" {
            fifo.pending.extend([initial, AMP]);
        } else if node != "lock1" {
            fifo.delay(COARSE_TICKS);
        }
        fifo.flush();
        transfers::publish(fifo, 5, [0; 4]);
        if node == "rf1" {
            observe_phase(fifo, 5);
            fifo.pending.push(0x1c00_0000 | self.program_power);
        }
        if node != "lock1" {
            fifo.delay(self.rotor_gap);
        }
        match node {
            "rf1" => self.recouple(scan, fifo),
            "lock1" => {}
            _ => fifo.delay(self.program.ticks()),
        }
        fifo.flush();
        transfers::publish(fifo, 6, [0; 4]);
        match node {
            "rf1" => {
                observe_phase(fifo, 6);
                fifo.pending.push(0x1c00_0000 | self.pulse_power);
                fifo.delay(self.storage);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 6);
                scan.hard_pulse(fifo, self.pulse_width, OBSERVE_POST);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                fifo.delay(self.storage);
                fifo.delay(self.pulse_width);
                fifo.pending.push(0x0800_6000);
                let id = Self::acquisition_id(scan);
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
                fifo.pending.push(0x0802_8028);
            }
            "lock1" => {}
            _ => {
                fifo.delay(self.storage);
                fifo.delay(self.pulse_width);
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

    fn alternating_inversion(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let mut even = Fifo::default();
        if node == "rf1" {
            even.pending.push(OBSERVE_READY);
            observe_phase(&mut even, 4);
            even.pending
                .extend([0x0800_6006, 0x0400_0000 | self.gaussian_state]);
            even.flush();
            even.code.extend([0xacd0_0008, Self::gaussian_id(scan)]);
            even.pending
                .extend([0x0800_6000, 0x1000_0000, 0x1800_ffff, OBSERVE_POST]);
        } else {
            even.delay(self.gaussian_on);
        }
        even.flush();
        let mut odd = Fifo::default();
        odd.delay(self.gaussian_off);
        odd.flush();

        fifo.flush();
        let when_even = even.code.len() as u32;
        let when_odd = odd.code.len() as u32;
        fifo.code
            .extend([IFZERO, PARITY, 1, when_even, when_even + 3 + when_odd]);
        fifo.code.extend(even.code);
        fifo.code.extend([0xacd0_0088, PARITY, when_odd]);
        fifo.code.extend(odd.code);
        fifo.code.extend([0xacd0_0089, PARITY]);
    }

    fn recouple(&self, scan: &Onepul, fifo: &mut Fifo) {
        fifo.pending.push(AMP);
        observe_phase(fifo, 5);
        fifo.pending
            .extend([0x0800_6006, 0x1c00_0000 | self.program_power]);
        let id = Self::gaussian_id(scan) + 1;
        let step = ramp::STEP_TICKS;
        decoupling::start_program(
            fifo,
            id,
            step,
            self.program.ticks() as u32,
            self.program.words.len() as u32 / self.program.states,
            scan.scans,
        );
        decoupling::stop_on_channel(
            fifo,
            id,
            step,
            self.program.ticks(),
            [0x0803_f03f, 0x0800_f000, AMP],
        );
    }
}
