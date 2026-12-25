// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::startup::Startup;
use super::{
    AcquisitionDecoupling, CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN, TICKS_2US,
    binary_table, observe_phase, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::fmt::Write;

const STEPSIZE: f64 = 0.2e-6;
const ATTENUATOR_TICKS: u64 = 4;
const ATTENUATOR_SETTLE: u64 = 240;
const SHAPE_UNBLANK: u64 = 160;
const RECOVERY_DELAY: u64 = 16_000;
const AMPLIFIER: [u32; 2] = [0x0802_9029, 0x0802_8028];
const OBSERVE_READY: u32 = 0x0803_9039;
const OBSERVE_BLANK: u32 = 0x0802_f000;
const OBSERVE_POST: u32 = 0x0800_9000;
const PHASE_CYCLE: [u32; 4] = [0, 2, 1, 3];

pub(super) struct ShapedOnepul {
    words: Vec<u32>,
    state: u32,
    width: u64,
    fine: u32,
    coarse: f64,
    excite_coarse: f64,
}

impl ShapedOnepul {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR shaped one-pulse {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR shaped one-pulse {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        ensure!(
            params.text("wvXshp1") == Some("rsnob"),
            "400-MR shaped one-pulse currently generates the r-SNOB waveform"
        );
        let scale = if params.is_pulse("pwXshp1") {
            1e-6
        } else {
            1.0
        };
        let width = bounded("pwXshp1", 10e-6 / scale, 0.05 / scale)? * scale;
        let legacy_width = (width * 1e7).round_ties_even() / 1e7;
        let offset = rounded_hundredth(bounded("ofXshp1", -50_000.0, 50_000.0)?);
        let phase = rounded_hundredth(bounded("phXshp1", -360.0, 360.0)?);
        ensure!(
            rounded_hundredth(bounded("stXshp1", 0.0, 1.0)?) == 0.5,
            "400-MR r-SNOB requires the saved refocusing status of 0.5"
        );
        bounded("srate", 500.0, 80_000.0)?;
        let text = rsnob(legacy_width, offset, phase);
        let (state, width, words) = super::super::pattern::generated_rf("r-SNOB", &text, width)?;
        Ok(Self {
            words,
            state,
            width,
            fine: (bounded("aXshp1", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32,
            coarse: bounded("dbXshp1", -16.0, 63.0)?,
            excite_coarse: bounded("tpwr", -16.0, 63.0)?,
        })
    }

    fn pattern_id(scan: &Onepul) -> u32 {
        1 + u32::from(matches!(
            scan.decoupling,
            AcquisitionDecoupling::PhaseModulated(_)
        ))
    }

    pub(super) fn pattern(&self, scan: &Onepul) -> Record {
        super::super::pattern::record(Self::pattern_id(scan), self.words.clone())
    }

    pub(super) fn ticks(&self) -> u64 {
        2 * ATTENUATOR_TICKS + ATTENUATOR_SETTLE + SHAPE_UNBLANK + self.width + RECOVERY_DELAY
    }

    pub(super) fn duty_ticks(&self, decoupling_enabled: bool) -> u64 {
        if decoupling_enabled {
            self.ticks()
        } else {
            self.width
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup =
            startup.context("Use 400-MR site settings for shaped pulse power validation")?;
        let waveform_power = startup.channels[0].coarse_word(self.coarse)?;
        let excite_power = startup.channels[0].coarse_word(self.excite_coarse)?;
        table(fifo, 2, &PHASE_CYCLE);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        binary_table(fifo, 0, 4, 0);
        let setup = [
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
            SHAPE_UNBLANK,
            self.width,
        ];
        let recovery = [ATTENUATOR_TICKS, RECOVERY_DELAY, scan.observe_width];
        let sampling = [
            scan.receiver_delay,
            scan.acquisition_delay,
            scan.acquisition,
        ];
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending.extend([0x1c00_0000 | self.fine, AMPLIFIER[0]]);
                scan.probe_trigger(fifo);
                fifo.pending
                    .extend([OBSERVE_BLANK, waveform_power, 0x1c00_0000 | self.fine]);
                observe_phase(fifo, 0);
                fifo.delay(ATTENUATOR_SETTLE);
                fifo.pending.push(AMPLIFIER[0]);
                fifo.delay(SHAPE_UNBLANK);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 0);
                fifo.pending.extend([0x0800_6006, 0x0400_0000 | self.state]);
                fifo.flush();
                fifo.code.extend([0xacd0_0008, Self::pattern_id(scan)]);
                fifo.pending.extend([
                    0x0800_6000,
                    0x1000_0000,
                    0x1800_ffff,
                    OBSERVE_POST,
                    AMPLIFIER[0],
                ]);
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                observe_phase(fifo, 1);
                fifo.pending
                    .extend([excite_power, 0x1c00_0000 | scan.observe_power]);
                fifo.delay(RECOVERY_DELAY);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, scan.observe_width, OBSERVE_POST);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(AMPLIFIER[1]);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                    fifo.delay(ticks);
                }
                transfers::start(&scan.decoupling, fifo, 1, scan.scans);
                let programmed =
                    matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_));
                if !programmed {
                    for ticks in setup {
                        fifo.delay(ticks);
                    }
                }
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                let mut delays = Vec::from(recovery);
                delays.extend(sampling);
                if programmed {
                    delays.extend(setup);
                }
                transfers::stop(&scan.decoupling, fifo, 1, &delays);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => table(fifo, 1, &PHASE_CYCLE),
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US].into_iter().chain(setup) {
                    fifo.delay(ticks);
                }
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                for ticks in recovery {
                    fifo.delay(ticks);
                }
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
}

fn rounded_hundredth(value: f64) -> f64 {
    (100.0 * value).round_ties_even() / 100.0
}

fn rsnob(width: f64, offset: f64, initial_phase: f64) -> String {
    // r-SNOB coefficients from OpenVnmrJ's common/wavelib/refocusing/rsnob.
    const COEFFICIENTS: [f64; 5] = [0.5, -1.1472, 0.5572, -0.0829, 0.0525];
    let states = (width / STEPSIZE + 0.5).floor() as usize;
    let last = (states - 1) as f64;
    let amplitudes: Vec<_> = (0..states)
        .map(|index| {
            let angle = std::f64::consts::TAU * index as f64 / last;
            COEFFICIENTS
                .iter()
                .enumerate()
                .map(|(harmonic, coefficient)| coefficient * (harmonic as f64 * angle).cos())
                .sum::<f64>()
        })
        .collect();
    let maximum = amplitudes
        .iter()
        .map(|value| value.abs())
        .fold(0.0, f64::max);
    let step = 360.0 * offset * STEPSIZE;
    let samples = amplitudes
        .into_iter()
        .enumerate()
        .map(|(index, amplitude)| {
            let sign = if amplitude < 0.0 { 180.0 } else { 0.0 };
            let phase =
                (sign + initial_phase + (index as f64 - last / 2.0) * step).rem_euclid(360.0);
            let amplitude = 1024.0 * amplitude.abs() / maximum;
            (
                (1000.0 * phase).round_ties_even() as u32,
                (1000.0 * amplitude).round_ties_even() as u32,
            )
        });
    let mut text = String::new();
    let mut previous = None;
    let mut repeats = 0;
    let emit = |text: &mut String, (phase, amplitude): (u32, u32), repeats| {
        let phase = f64::from(phase) / 1000.0;
        let amplitude = f64::from(amplitude.saturating_sub(1000)) / 1000.0;
        writeln!(text, "{phase:.3} {amplitude:.3} {repeats}").unwrap();
    };
    for sample in samples {
        if let Some(prior) = previous
            && (prior != sample || repeats == 255)
        {
            emit(&mut text, prior, repeats);
            repeats = 0;
        }
        previous = Some(sample);
        repeats += 1;
    }
    if let Some(last) = previous {
        emit(&mut text, last, repeats);
    }
    text
}
