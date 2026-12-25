// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// The 400-MR contact envelopes from solidchoppers.h and RFController.cpp.
use super::{DECPROGOFF, DECPROGON, Fifo, Record};
use anyhow::{Result, ensure};

const LATCH: u32 = 0x8000_0000;
const AMPLITUDE: u32 = 0x1800_0000;
const PHASE: u32 = 0x1000_0000;
const REPEAT: u32 = 0x9200_0000;
pub(in super::super) const STEP_TICKS: u32 = 16;
pub(super) const TICK: f64 = 12.5e-9;
const MAX_SEGMENT_STEPS: u32 = 5;
const AMP_CHANGE: f64 = 0.87 * 1023.0 / 1024.0;

pub(in super::super) struct Ramp {
    pub observe: bool,
    pub fine: u32,
    duration: u32,
    words: Vec<u32>,
}

impl Ramp {
    pub fn build(
        observe: bool,
        mean: f64,
        width: f64,
        slope: f64,
        offset: f64,
        ticks: u32,
    ) -> Result<Self> {
        let peak = mean + width.abs();
        ensure!(
            mean >= width.abs()
                && (0.01..=4095.0).contains(&peak)
                && slope.is_finite()
                && slope > 0.0,
            "400-MR CP ramp requires fine amplitudes in 0–4095 and a positive bHX"
        );
        let duration = f64::from(ticks) * TICK;
        let scale = 1023.0 / peak;
        let angle = (width / slope).atan();
        let amplitude = |elapsed: f64| {
            scale * (mean - slope * (angle * (1.0 - 2.0 * elapsed / duration)).tan())
        };
        let mut words = Vec::new();
        let increment = if offset.abs() > 1.0 {
            360.0 * offset * TICK
        } else {
            0.0
        };
        let mut elapsed = 0.0;
        let mut phase = 0.0;
        let mut previous_phase = 0.0;
        let mut previous = amplitude(0.0);
        let mut previous_bits = None;
        let mut previous_phase_bits = None;
        let mut segment_steps = 0;
        for step in 1..=ticks / STEP_TICKS {
            let mut delta = 0.0;
            for _ in 0..STEP_TICKS {
                elapsed += TICK;
                delta += increment;
            }
            phase += delta;
            segment_steps += 1;
            let next = amplitude(elapsed);
            if (next - previous).abs() < AMP_CHANGE
                && (phase - previous_phase).abs() < 360.0 / 8192.0
                && segment_steps < MAX_SEGMENT_STEPS
                && step != ticks / STEP_TICKS
            {
                continue;
            }
            let midpoint = ((next + previous) / 2.0).clamp(0.0, 1023.0);
            let snapped = (midpoint * 64.0 + 0.5 + 1e-14).floor() / 64.0;
            let bits = ((snapped * (4095.0 / 1023.0)) * (65535.0 / 4095.0)) as u32;
            let phase_bits = (((phase + previous_phase) / 2.0).rem_euclid(360.0) * 65536.0 / 360.0
                + 0.5
                + 1e-14)
                .floor() as u32
                & 0xffff;
            let start = words.len();
            if previous_bits != Some(bits) {
                words.push(AMPLITUDE | bits);
            }
            if words.len() == start || previous_phase_bits != Some(phase_bits) {
                words.push(PHASE | phase_bits);
            }
            *words.last_mut().unwrap() |= LATCH;
            previous_phase_bits = Some(phase_bits);
            if segment_steps > 1 {
                words.push(REPEAT | ((segment_steps - 1) << 16));
            }
            previous_bits = Some(bits);
            previous = next;
            previous_phase = phase;
            segment_steps = 0;
        }
        Ok(Self {
            observe,
            fine: (peak * (65535.0 / 4095.0)) as u32,
            duration: ticks,
            words,
        })
    }

    pub fn into_waveform(self) -> (u32, u32, Vec<u32>) {
        (STEP_TICKS, self.duration / STEP_TICKS, self.words)
    }

    pub fn record(&self, id: u32) -> Record {
        super::super::pattern::record(id, self.words.clone())
    }

    pub fn play(&self, fifo: &mut Fifo, scans: u32, id: u32) {
        fifo.flush();
        let states = self.duration / STEP_TICKS;
        fifo.code.extend([
            DECPROGON,
            id,
            0,
            self.duration,
            0,
            STEP_TICKS,
            self.words.len() as u32 / states,
            0,
            0,
            self.duration / scans,
            1,
            0,
            0,
        ]);
        let (gate, restore) = if self.observe {
            (0x0803_f03f, 0x0800_f000)
        } else {
            (0x0803_e03e, 0x0800_e000)
        };
        fifo.pending.extend([gate, 0x0400_0000 | STEP_TICKS]);
        fifo.flush();
        fifo.code
            .extend([DECPROGOFF, id, 2, 0, self.duration, 1, 0]);
        fifo.pending.extend([restore, 0x1800_ffff]);
    }
}
