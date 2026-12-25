// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Frequency sweeps from solidstates.h, solidchoppers.h, and RFController.cpp.
use super::{amplitude_word, bound, duration};
use crate::fid::Parameters;
use anyhow::{Result, ensure};
use std::f64::consts::TAU;

const TICK: f64 = 12.5e-9;
pub(super) const STATE_TICKS: u32 = 16;
const STATE_SECONDS: f64 = STATE_TICKS as f64 * TICK;
const PHASE_GRID: f64 = 360.0 / 65_536.0;
const AMPLITUDE_CHANGE: f64 = 0.87 * 1023.0 / 1024.0;

pub(in super::super) struct Sweep {
    pub width: u32,
    pub power: u32,
    pub words: Vec<u32>,
}

impl Sweep {
    pub(in super::super) fn read(params: &Parameters, suffix: &str) -> Result<Self> {
        let width = duration(params, &format!("pwX{suffix}"), STATE_SECONDS, 0.05)?;
        let states = round(width, STATE_SECONDS) as u32;
        ensure!(
            states >= 1,
            "400-MR sweep must have at least one waveform state"
        );
        let width = states * STATE_TICKS;
        let initial = bound(params, &format!("of1X{suffix}"), -2_000_000.0, 2_000_000.0)?;
        let final_ = bound(params, &format!("of2X{suffix}"), -2_000_000.0, 2_000_000.0)?;
        let rate = (final_ - initial) / (f64::from(states) * STATE_SECONDS);
        let power = amplitude_word(bound(params, &format!("aX{suffix}"), 0.0, 4095.0)?);
        let offset = bound(params, &format!("ofX{suffix}"), -200_000.0, 200_000.0)?;
        let increment = if offset.abs() > 1.0 {
            360.0 * offset * TICK
        } else {
            0.0
        };
        let single_frequency = suffix == "sfs";
        let state = |time: f64| {
            let cycles = initial * time + rate * time * time / 2.0;
            if single_frequency {
                let grid = 360.0 / 8192.0;
                return (
                    1023.0,
                    round((360.0 * cycles).rem_euclid(360.0), grid) * grid,
                );
            }
            let raw = 1023.0 * (TAU * cycles).cos();
            (
                round(raw.abs(), 1.0 / 16.0) / 16.0,
                if raw < 0.0 { 180.0 } else { 0.0 },
            )
        };

        let mut words = vec![0x0800_4004];
        let mut time = 0.0;
        let mut carrier = 0.0;
        let (mut amplitude, mut phase) = state(time);
        let mut previous_amp = None;
        let mut previous_phase = None;
        let mut repeats = 0;
        for index in 1..=states {
            let mut offset_phase = 0.0;
            for _ in 0..STATE_TICKS {
                time += TICK;
                offset_phase += increment;
            }
            carrier += offset_phase;
            let (next_amp, next_phase) = state(time);
            let next_phase = next_phase + carrier;
            repeats += 1;
            if (next_amp - amplitude).abs() < AMPLITUDE_CHANGE
                && (next_phase - phase).abs() < 8.0 * PHASE_GRID
                && repeats < 5
                && index != states
            {
                continue;
            }
            let output_amp = round((next_amp + amplitude) / 2.0, 1.0 / 64.0) / 64.0;
            let output_phase =
                round(((next_phase + phase) / 2.0).rem_euclid(360.0), PHASE_GRID) * PHASE_GRID;
            let output_phase = (output_phase * 1e6).round_ties_even() / 1e6;
            let amp_bits = ((output_amp * (4095.0 / 1023.0)) * (65535.0 / 4095.0)) as u32;
            let phase_bits = (round(output_phase, PHASE_GRID) as u32) & 0xffff;

            let start = words.len();
            if previous_amp != Some(amp_bits) {
                words.push(0x1800_0000 | amp_bits);
            }
            if previous_phase != Some(phase_bits) || words.len() == start {
                words.push(0x1000_0000 | phase_bits);
            }
            *words.last_mut().unwrap() |= 0x8000_0000;
            if repeats > 1 {
                words.push(0x9200_0000 | (repeats - 1) << 16);
            }
            previous_amp = Some(amp_bits);
            previous_phase = Some(phase_bits);
            amplitude = next_amp;
            phase = next_phase;
            repeats = 0;
        }
        Ok(Self {
            width,
            power,
            words,
        })
    }

    pub(in super::super) fn into_waveform(self) -> (u32, u32, Vec<u32>) {
        (STATE_TICKS, self.width / STATE_TICKS, self.words)
    }

    pub(super) fn record(&self, id: u32) -> super::super::Record {
        super::super::super::pattern::record(id, self.words.clone())
    }
}

fn round(value: f64, grid: f64) -> f64 {
    (value / grid + 0.5 + 1e-14).floor()
}
