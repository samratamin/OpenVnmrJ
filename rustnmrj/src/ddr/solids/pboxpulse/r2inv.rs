// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::{AcquisitionDecoupling, Contact, Fifo, Onepul, Record, table};
use super::{
    AMPLIFIER, ATTENUATOR_SETTLE, ATTENUATOR_TICKS, CalibratedShape, OBSERVE_BLANK, OBSERVE_POST,
    OBSERVE_READY, Refocused, Startup, cpm, delay_ticks, observe_phase, programmed, qmas,
    receive_delays, receive_other, rsnob_wave, saved_rate, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const DEFAULT_STATES: f64 = 200.0;
const PBOX_STEP_RESOLUTION: f64 = 0.05e-6;
const PBOX_MIN_STEP: f64 = 0.2e-6;
const DETECTION: [u32; 4] = [0, 2, 1, 3];
const INVERSION: [u32; 4] = [1, 3, 2, 0];

pub(in super::super) struct RotationalResonance {
    pulse: CalibratedShape,
    hard_width: u64,
    hard_power: u32,
    initial_coarse: f64,
    rotor: [u64; 2],
    mixing_delay: u64,
    mixing: AcquisitionDecoupling,
}

impl RotationalResonance {
    pub(in super::super) fn read(params: &Parameters, saved_mix: f64) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR r2inv1d {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR r2inv1d {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        let seconds = |name: &str, min, max| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(bounded(name, min / scale, max / scale)? * scale)
        };
        let hard = seconds("pwXr2inv", 0.05e-6, 100e-6)?;
        let width = seconds("pwsXr2inv", 0.4e-6, 0.05)?;
        let offset = (bounded("ofsXr2inv", -50_000.0, 50_000.0)? * 10.0).round_ties_even() / 10.0;
        let coarse = bounded("dbsXr2inv", -16.0, 63.0)?;
        let fine = bounded("asXr2inv", 0.01, 4095.0)?;
        let nominal = (width * 1e7).round_ties_even() / 1e7;
        // Pbox's default grid also limits the offset phase increment to 30 degrees.
        // The five Fourier coefficients contribute 27 minimum states.
        let minimum = (nominal * 360.0 * offset.abs() / 30.0).round() + 27.0;
        let step = ((nominal / DEFAULT_STATES.max(minimum)) / PBOX_STEP_RESOLUTION).round()
            * PBOX_STEP_RESOLUTION;
        let step = step.max(PBOX_MIN_STEP);
        let states = (nominal / step).round() as usize;
        let pulse = CalibratedShape::generated(
            &rsnob_wave(states, step, offset, 0.0),
            width,
            coarse,
            fine,
        )?;
        let period = delay_ticks(1.0 / saved_rate(params)?) as f64 / super::super::super::CLOCK;
        let mut turns = ((width + hard + 3e-6) / period) as u32;
        turns += turns % 2;
        let padding = 0.5 * (f64::from(turns) * period - width - hard - 6.05e-6);
        let before = if padding < 0.0 {
            padding + period
        } else {
            padding
        };
        let mix = (saved_mix / period + 0.5 + 1e-14).floor() * period;
        let (after, mixing_delay) = if mix < hard {
            (before, 0)
        } else {
            (before + hard / 2.0, delay_ticks(mix - hard / 2.0))
        };
        Ok(Self {
            pulse,
            hard_width: delay_ticks(hard),
            hard_power: (bounded("aXr2inv", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32,
            initial_coarse: bounded("tpwr", -16.0, 63.0)?,
            rotor: [delay_ticks(before), delay_ticks(after)],
            mixing_delay,
            mixing: qmas::decoupling_on(params, "Hmix")?,
        })
    }

    fn shape_intervals(&self) -> [u64; 7] {
        [
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
            self.rotor[0],
            self.pulse.width,
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
            self.rotor[1],
        ]
    }

    pub(in super::super) fn ticks(&self) -> u64 {
        2 * self.hard_width + self.shape_intervals().iter().sum::<u64>() + self.mixing_delay
    }

    pub(in super::super) fn duty_ticks(&self) -> u64 {
        if matches!(self.mixing, AcquisitionDecoupling::Cpm(cpm::Cpm::Off)) {
            self.pulse.width + 2 * self.hard_width
        } else {
            self.ticks() - self.mixing_delay
        }
    }

    fn pulse_id(&self, scan: &Onepul) -> u32 {
        Refocused::mix_id(scan) + u32::from(programmed(&self.mixing))
    }

    pub(in super::super) fn acquisition_id(&self, scan: &Onepul) -> u32 {
        self.pulse_id(scan) + 1
    }

    pub(in super::super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        match (&self.mixing, node) {
            (_, "rf1") => Some(self.pulse.record(self.pulse_id(scan))),
            (AcquisitionDecoupling::PhaseModulated(program), "rf2") => {
                Some(program.record(Refocused::mix_id(scan)))
            }
            _ => None,
        }
    }

    pub(in super::super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup = startup
            .context("Use 400-MR site settings for rotational-resonance RF power validation")?;
        let initial = startup.channels[0].coarse_word(self.initial_coarse)?;
        let shaped = startup.channels[0].coarse_word(self.pulse.coarse)?;
        transfers::prepare_contact(
            scan,
            fifo,
            node,
            contact,
            [6, 1],
            [DETECTION, [0, 0, 1, 1], [0, 2, 0, 2]],
        );
        fifo.flush();
        transfers::publish(fifo, 2, [1; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);
        let mix_id = Refocused::mix_id(scan);
        if node == "rf2" {
            transfers::start(&self.mixing, fifo, mix_id, scan.scans);
        } else if node == "rf1" {
            fifo.pending
                .extend([0x1c00_0000 | self.hard_power, OBSERVE_READY]);
        }
        fifo.flush();
        table(fifo, 3, &INVERSION);
        let timed =
            !matches!(node, "rf1" | "lock1") && (node != "rf2" || !programmed(&self.mixing));
        if node == "rf1" {
            observe_phase(fifo, 3);
            scan.hard_pulse(fifo, self.hard_width, OBSERVE_POST);
        } else if timed {
            fifo.delay(self.hard_width);
        }
        fifo.flush();
        table(fifo, 4, &INVERSION);
        match node {
            "rf1" => {
                observe_phase(fifo, 4);
                fifo.pending.extend([OBSERVE_BLANK, shaped]);
                fifo.delay(ATTENUATOR_SETTLE);
                fifo.pending
                    .extend([AMPLIFIER[0], 0x1c00_0000 | self.pulse.fine]);
                fifo.delay(self.rotor[0]);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 4);
                fifo.pending
                    .extend([0x0800_6006, 0x0400_0000 | self.pulse.state]);
                fifo.flush();
                fifo.code.extend([0xacd0_0008, self.pulse_id(scan)]);
                fifo.pending.extend([
                    0x0800_6000,
                    0x1000_0000,
                    0x1800_ffff,
                    OBSERVE_POST,
                    OBSERVE_BLANK,
                    initial,
                ]);
                fifo.delay(ATTENUATOR_SETTLE);
                fifo.pending
                    .extend([AMPLIFIER[0], 0x1c00_0000 | self.hard_power]);
                fifo.delay(self.rotor[1]);
                fifo.delay(self.mixing_delay);
                fifo.pending.push(OBSERVE_READY);
            }
            "rf2" => {
                if programmed(&self.mixing) {
                    transfers::stop(
                        &self.mixing,
                        fifo,
                        mix_id,
                        &[self.hard_width + self.shape_intervals().iter().sum::<u64>()],
                    );
                } else {
                    transfers::stop(&self.mixing, fifo, mix_id, &self.shape_intervals());
                }
                fifo.delay(self.mixing_delay);
                transfers::start(&self.mixing, fifo, mix_id, scan.scans);
            }
            "lock1" => {}
            _ => {
                for ticks in self.shape_intervals() {
                    fifo.delay(ticks);
                }
                fifo.delay(self.mixing_delay);
            }
        }
        fifo.flush();
        table(fifo, 5, &DETECTION);
        match node {
            "rf1" => {
                observe_phase(fifo, 5);
                scan.hard_pulse(fifo, self.hard_width, OBSERVE_POST);
                fifo.pending.push(AMPLIFIER[0]);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                transfers::stop(&self.mixing, fifo, mix_id, &[self.hard_width]);
                let id = self.acquisition_id(scan);
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                transfers::stop(&scan.decoupling, fifo, id, &receive_delays(scan));
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => {}
            _ => {
                fifo.delay(self.hard_width);
                receive_other(scan, fifo, node, receive)?;
            }
        }
        Ok(())
    }
}
