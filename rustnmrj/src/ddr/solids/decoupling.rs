// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack's TPPM and SPINAL waveform encoding and asynchronous RF windows.
use super::{DEC_STATES, DECPROGOFF, DECPROGON, Fifo, Record, delay_ticks};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(in super::super) struct Decoupler {
    power: u32,
    state: u32,
    cycle: u32,
    words: Vec<u32>,
}

impl Decoupler {
    pub(super) fn power_word(&self) -> u32 {
        self.power
    }

    pub(super) fn read(params: &Parameters, suffix: &str) -> Result<Self> {
        let scheme = format!("{suffix}seq");
        let mode = params
            .text(&scheme)
            .context("Missing solid-state decoupling scheme")?;
        ensure!(
            matches!(mode, "tppm" | "spinal" | "spinal2" | "waltz" | "paris"),
            "Unsupported 400-MR decoupling scheme {mode}"
        );
        let value = |prefix: &str, minimum, maximum| -> Result<f64> {
            let name = format!("{prefix}{suffix}{mode}");
            let value = params
                .number(&name)
                .with_context(|| format!("Missing solids parameter {name}"))?;
            ensure!(
                (minimum..=maximum).contains(&value),
                "400-MR solids {name}={value} is outside {minimum}–{maximum}"
            );
            Ok(value)
        };
        let power = value("a", 0.01, 4095.0)?;
        let width_name = format!("pw{suffix}{mode}");
        let width = if suffix == "H" || params.is_pulse(&width_name) {
            value("pw", 0.500_001, 100.0)? * 1e-6
        } else {
            value("pw", 0.500_001e-6, 100e-6)?
        };
        let angle = if matches!(mode, "tppm" | "spinal" | "spinal2") {
            value("ph", 0.001, 360.0)?
        } else {
            0.0
        };
        let increment = if mode == "spinal2" {
            value("alp", -360.0, 360.0)?
        } else {
            0.0
        };
        Ok(Self::from_solid_dseq(mode, power, width, angle, increment))
    }

    pub(in super::super) fn from_solid_dseq(
        mode: &str,
        power: f64,
        width: f64,
        angle: f64,
        increment: f64,
    ) -> Self {
        const SPINAL_SIGNS: [f64; 8] = [1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0];
        let state = delay_ticks(width) as u32;
        let mut words = Vec::new();
        let mut states = DEC_STATES;
        match mode {
            "tppm" | "spinal" | "spinal2" => {
                let (signs, phases) = if mode == "tppm" {
                    (
                        [1.0; 8],
                        [angle, -angle, angle, -angle, angle, -angle, angle, -angle],
                    )
                } else {
                    let (mid, high) = if mode == "spinal" {
                        (angle * 1.5, angle * 2.0)
                    } else {
                        (angle + increment, angle + 2.0 * increment)
                    };
                    (
                        SPINAL_SIGNS,
                        [angle, -angle, mid, -mid, high, -high, mid, -mid],
                    )
                };
                for sign in signs {
                    words.extend(phases.map(|phase| phase_word(sign * phase)));
                }
            }
            "waltz" => {
                let composite = [
                    (270.0, 1),
                    (0.0, 2),
                    (180.0, 1),
                    (270.0, 2),
                    (90.0, 1),
                    (180.0, 2),
                    (0.0, 1),
                    (180.0, 2),
                    (270.0, 1),
                ];
                states = 8 * composite.iter().map(|(_, repeats)| repeats).sum::<u32>();
                for _ in 0..8 {
                    for (phase, repeats) in composite {
                        words.push(phase_word(phase));
                        if repeats > 1 {
                            words.push(0x9200_0000 | (repeats - 1) << 16);
                        }
                    }
                }
            }
            "paris" => words.extend([phase_word(0.0), phase_word(180.0)].repeat(32)),
            _ => unreachable!("decoupling mode validated above"),
        }
        Self {
            power: (power * (65535.0 / 4095.0)) as u32,
            state,
            cycle: states * state,
            words,
        }
    }

    pub(in super::super) fn into_waveform(self) -> (u32, u32, Vec<u32>) {
        (self.state, self.cycle / self.state, self.words)
    }

    pub(super) fn record(&self, id: u32) -> Record {
        super::super::pattern::record(id, self.words.clone())
    }

    pub(super) fn start(&self, fifo: &mut Fifo, id: u32, scans: u32) {
        self.begin(fifo, id, scans, 0x0802_8028);
    }

    pub(super) fn observe_window(&self, fifo: &mut Fifo, id: u32, scans: u32, ticks: u64) {
        self.begin(fifo, id, scans, 0x0802_9029);
        stop_on_channel(
            fifo,
            id,
            self.state,
            ticks,
            [0x0803_f03f, 0x0800_f000, 0x0802_9029],
        );
    }

    fn begin(&self, fifo: &mut Fifo, id: u32, scans: u32, unblank: u32) {
        fifo.pending
            .extend([unblank, 0x0800_6006, 0x1c00_0000 | self.power]);
        start_program(
            fifo,
            id,
            self.state,
            self.cycle,
            self.words.len() as u32 / (self.cycle / self.state),
            scans,
        );
    }

    pub(super) fn interrupt(&self, fifo: &mut Fifo, id: u32, scans: u32, before: u64, gap: u64) {
        fifo.pending.extend([0x0803_e03e, 0x0400_0000 | self.state]);
        fifo.flush();
        fifo.code.extend([
            DECPROGOFF,
            id,
            2,
            (before >> 32) as u32,
            before as u32,
            1,
            0,
        ]);
        // Preset 1 leaves the transmitter off until the restarted program.
        fifo.pending.extend([0x0800_e000, 0x1800_ffff, 0x0802_8028]);
        fifo.delay(gap);
        fifo.pending.extend([0x0802_8028, 0x1c00_0000 | self.power]);
        start_program(
            fifo,
            id,
            self.state,
            self.cycle,
            self.words.len() as u32 / (self.cycle / self.state),
            scans,
        );
    }

    pub(super) fn stop(&self, fifo: &mut Fifo, id: u32, ticks: u64) {
        stop_program(fifo, id, self.state, ticks);
    }
}

pub(super) fn phase_word_precise(angle: f64) -> u32 {
    let steps = (angle.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5 + 1e-14).floor();
    0x9000_0000 | (steps as u32 & 0xffff)
}

fn phase_word(angle: f64) -> u32 {
    // The original solidspack writes decoupling phases to three decimals.
    let decimal = (angle * 1000.0).round_ties_even() / 1000.0;
    let bits = ((decimal.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5) as u32) & 0xffff;
    0x9000_0000 | bits
}

pub(super) fn start_program(
    fifo: &mut Fifo,
    id: u32,
    state: u32,
    cycle: u32,
    words: u32,
    scans: u32,
) {
    fifo.flush();
    fifo.code.extend([
        DECPROGON,
        id,
        0,
        cycle,
        0,
        state,
        words,
        0,
        0,
        cycle / scans,
        1,
        0,
        0,
    ]);
}

pub(super) fn stop_program(fifo: &mut Fifo, id: u32, state: u32, ticks: u64) {
    stop_on_channel(
        fifo,
        id,
        state,
        ticks,
        [0x0803_e03e, 0x0800_e000, 0x0802_8028],
    );
}

pub(super) fn stop_on_channel(
    fifo: &mut Fifo,
    id: u32,
    state: u32,
    ticks: u64,
    [latch, idle, unblank]: [u32; 3],
) {
    if ticks == 0 {
        fifo.code.extend([DECPROGOFF, 0, 3, 0, 0, 1, 0]);
    } else {
        fifo.pending.extend([latch, 0x0400_0000 | state]);
        fifo.flush();
        fifo.code
            .extend([DECPROGOFF, id, 2, (ticks >> 32) as u32, ticks as u32, 1, 0]);
    }
    fifo.pending
        .extend([idle, 0x1800_ffff, 0x0800_6000, unblank]);
}
