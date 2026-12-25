// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Cosine phase-modulated proton decoupling from solidpulses.h and solidchoppers.h.
use super::{Fifo, Record, decoupling, ramp};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::f64::consts::TAU;

pub(super) enum Cpm {
    Off,
    Cw(u32),
    Shaped {
        power: u32,
        cycle: u32,
        words: Vec<u32>,
    },
}

impl Cpm {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing solids parameter {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR solids {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let mode = bounded("decmode", 0.0, 32767.0)?;
        ensure!(
            mode.fract() == 0.0,
            "400-MR solids decmode must be a whole number"
        );
        if mode == 0.0 {
            return Ok(Self::Off);
        }
        let power = (bounded("aHcpm", 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32;
        if mode == 1.0 {
            return Ok(Self::Cw(power));
        }
        let width = if params.is_pulse("pwHcpm") {
            bounded("pwHcpm", 0.2, 50_000.0)? * 1e-6
        } else {
            bounded("pwHcpm", 0.2e-6, 0.05)?
        };
        let repeat = bounded("qHcpm", 1.0, 32768.0)?;
        ensure!(
            repeat.fract() == 0.0,
            "400-MR solids qHcpm must be a whole number"
        );
        let excursion = bounded("phHcpm", -360.0, 360.0)?;
        let offset = params.number("ofHcpm").unwrap_or(0.0);
        ensure!(
            (-50_000.0..=50_000.0).contains(&offset),
            "400-MR solids ofHcpm is outside ±50 kHz"
        );

        let interval = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let half_steps = (width / interval + 0.5).floor() as u32;
        // The NVPSG chopper exhausts its tick count once, then the decoupler
        // repeats that cosine period on the controller for the RF gate window.
        let states = 2 * half_steps;
        ensure!(states <= 65_500, "400-MR CPM waveform exceeds 65500 states");
        let period = f64::from(states) * interval;
        let delta = if offset.abs() > 1.0 {
            360.0 * offset * ramp::TICK
        } else {
            0.0
        };
        let mut words = vec![0x0800_4004, 0x1800_ffff];
        let mut elapsed = 0.0;
        let mut carrier = 0.0;
        let mut last = excursion;
        let mut span = 0;
        for step in 1..=states {
            let mut phase_increment = 0.0;
            for _ in 0..ramp::STEP_TICKS {
                elapsed += ramp::TICK;
                phase_increment += delta;
            }
            carrier += phase_increment;
            let phase = excursion * (TAU * elapsed / period).cos() + carrier;
            span += 1;
            if (phase - last).abs() >= 360.0 / 8192.0 || span >= 5 || step == states {
                let midpoint = 0.5 * (phase + last);
                let bits = ((midpoint.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5 + 1e-14).floor()
                    as u32)
                    & 0xffff;
                words.push(0x9000_0000 | bits);
                if span > 1 {
                    words.push(0x9200_0000 | ((span - 1) << 16));
                }
                last = phase;
                span = 0;
            }
        }

        Ok(Self::Shaped {
            power,
            cycle: states * ramp::STEP_TICKS,
            words,
        })
    }

    pub(super) fn record(&self, id: u32) -> Option<Record> {
        match self {
            Self::Shaped { words, .. } => Some(super::super::pattern::record(id, words.clone())),
            _ => None,
        }
    }

    pub(super) fn prepare(&self, fifo: &mut Fifo, node: &str, table: u32) {
        let power = match self {
            Self::Off => return,
            Self::Cw(power) | Self::Shaped { power, .. } => *power,
        };
        if node == "rf2" {
            fifo.pending.extend([0x1c00_0000 | power, 0x0800_6006]);
        }
        if matches!(self, Self::Shaped { .. }) {
            if node == "rf2" {
                fifo.pending.push(0x0802_8028);
            }
            fifo.flush();
            let phases = if table == 1 { 0 } else { 0b1111 };
            super::binary_table(fifo, table, 4, phases);
            if node == "rf2" {
                super::observe_phase(fifo, table);
            }
        }
    }

    pub(super) fn play(&self, fifo: &mut Fifo, scan: &super::Onepul, id: u32) {
        let durations = [
            scan.receiver_delay,
            scan.acquisition_delay,
            scan.acquisition,
        ];
        if let Self::Shaped {
            power,
            cycle,
            words,
        } = self
        {
            fifo.pending.extend([0x0800_6006, 0x1c00_0000 | power]);
            decoupling::start_program(
                fifo,
                id,
                ramp::STEP_TICKS,
                *cycle,
                words.len() as u32 / (cycle / ramp::STEP_TICKS),
                scan.scans,
            );
            decoupling::stop_program(fifo, id, ramp::STEP_TICKS, durations.into_iter().sum());
        } else {
            for ticks in durations {
                fifo.delay(ticks);
            }
            if matches!(self, Self::Cw(_)) {
                fifo.pending.push(0x0800_6000);
            }
        }
        fifo.pending.push(0x0802_8028);
    }
}
