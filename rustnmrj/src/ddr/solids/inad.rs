// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Refocused INADEQUATE with cross-polarization from solidspack/cpinad2d.c.
use super::{
    CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, binary_table, decoupling::Decoupler,
    delay_ticks, observe_phase, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const FINE_PHASE: u32 = 0xacd0_012f;
const PHASE_STEP: u32 = 32_768;
const FINE_REGISTER: usize = 30;

pub(super) struct Inad {
    preparation: u64,
    mixing: u64,
    evolution: u64,
    pulse: [u64; 2],
    power: u32,
    increment: u32,
    quadrature: bool,
    pub(super) decoupling: Decoupler,
}

impl Inad {
    pub(super) fn read(
        params: &Parameters,
        evolution: f64,
        maximum: f64,
        increment: u32,
        quadrature: bool,
    ) -> Result<(Self, f64)> {
        let seconds = |name: &str, low, high| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            let duration = params
                .number(name)
                .with_context(|| format!("Missing 400-MR cpinad2d {name}"))?
                * scale;
            ensure!(
                (low..=high).contains(&duration),
                "400-MR cpinad2d {name} is outside {low}–{high} seconds"
            );
            Ok(duration)
        };
        let pulse = [
            seconds("pw1Xinad", 0.05e-6, 100e-6)?,
            seconds("pw2Xinad", 0.05e-6, 100e-6)?,
        ];
        let preparation = (seconds("t1Xinad", 0.0, 1.0)? - pulse[0] / 2.0).max(0.0);
        let mixing = (seconds("t2Xinad", 0.0, 1.0)? - (pulse[0] + pulse[1]) / 2.0).max(0.0);
        let power = params
            .number("aXinad")
            .context("Missing 400-MR cpinad2d aXinad")?;
        ensure!(
            (0.0..=4095.0).contains(&power),
            "400-MR cpinad2d aXinad is outside 0–4095"
        );
        let rf_limit = 2.0 * (pulse[0] + pulse[1] + preparation + mixing) + maximum;
        Ok((
            Self {
                preparation: delay_ticks(preparation),
                mixing: delay_ticks(mixing),
                evolution: delay_ticks((evolution - pulse[1]).max(0.0)),
                pulse: pulse.map(delay_ticks),
                power: (power * (65535.0 / 4095.0)) as u32,
                increment,
                quadrature,
                decoupling: Decoupler::read(params, "Hmix")?,
            },
            rf_limit,
        ))
    }

    pub(super) fn ticks(&self) -> u64 {
        2 * (self.preparation + self.mixing + self.pulse[0] + self.pulse[1]) + self.evolution
    }

    pub(super) fn initial_phase(&self) -> (usize, u32) {
        (FINE_REGISTER, if self.quadrature { 57_344 } else { 0 })
    }

    pub(super) fn receiver(&self, fifo: &mut Fifo, observe: bool) {
        let (register, value) = self.initial_phase();
        fifo.code
            .extend([super::super::RTINIT, value, register as u32]);
        let cycle = [0, 2, 2, 0, 0, 2, 2, 0, 2, 0, 0, 2, 2, 0, 0, 2];
        table(
            fifo,
            7,
            &cycle.map(|phase| (phase + 2 * self.increment) % 4),
        );
        fifo.code.extend([TASSIGN, 7, CTSS, PHASE_OPH]);
        if observe {
            fifo.flush();
            fifo.code.extend([FINE_PHASE, PHASE_STEP, register as u32]);
        }
        table(
            fifo,
            1,
            &[1, 1, 2, 2, 3, 3, 0, 0].map(|phase| (phase + self.increment) % 4),
        );
    }

    pub(super) fn play(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, waveform: u32) {
        if node == "rf1" {
            fifo.pending.push(0x1c00_0000 | self.power);
        } else if node == "rf2" {
            self.decoupling.start(fifo, waveform, scan.scans);
        }
        for (index, before, width) in [
            (3, self.preparation, self.pulse[0]),
            (4, self.mixing, self.pulse[1]),
            (5, self.evolution, self.pulse[1]),
            (6, self.mixing, self.pulse[0]),
        ] {
            if index == 5 && node == "rf1" {
                fifo.flush();
                fifo.code.extend([FINE_PHASE, PHASE_STEP, PHASE_ZERO]);
            }
            if index == 6 {
                if matches!(node, "rf1" | "ddr1" | "pfg1" | "master1") {
                    fifo.delay(before);
                }
                if node == "rf1" {
                    fifo.pending.push(0x0803_9039);
                }
            }
            fifo.flush();
            match index {
                3 => {
                    let phases: [u32; 32] =
                        std::array::from_fn(|i| ((i / 8 + i % 8 / 2) as u32 + self.increment) % 4);
                    table(fifo, index, &phases);
                }
                4 => table(
                    fifo,
                    index,
                    &[0, 0, 1, 1, 2, 2, 3, 3].map(|phase| (phase + self.increment) % 4),
                ),
                5 => binary_table(fifo, index, 4, 0),
                _ => binary_table(fifo, index, 4, 0b1111),
            }
            match node {
                "rf1" => {
                    observe_phase(fifo, index);
                    if index != 6 {
                        fifo.delay(before);
                        fifo.pending.push(0x0803_9039);
                        observe_phase(fifo, index);
                    }
                    scan.hard_pulse(fifo, width, 0x0800_9000);
                }
                "lock1" | "rf2" => {}
                _ => {
                    if index != 6 {
                        fifo.delay(before);
                    }
                    fifo.delay(width);
                }
            }
        }
        match node {
            "rf2" => self.decoupling.stop(fifo, waveform, self.ticks()),
            "lock1" => {}
            _ => fifo.delay(self.preparation),
        }
    }
}
