// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{decoupling::phase_word_precise, ramp};
use anyhow::{Result, ensure};

/// A constant-amplitude Solidspack pulse with a coherent transmitter offset.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PhasePulse {
    states: u32,
    initial: f64,
    advance: f64,
}

impl PhasePulse {
    pub(crate) fn new(width: f64, offset: f64, phase: f64, remainder: f64) -> Result<Self> {
        ensure!(
            (0.2e-6..=0.05).contains(&width)
                && (-50_000.0..=50_000.0).contains(&offset)
                && (-10_000_000.0..=10_000_000.0).contains(&phase)
                && (-360.0..=360.0).contains(&remainder),
            "400-MR offset pulse width, frequency, or initial phase is outside the supported range"
        );
        let state_period = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let states = (width / state_period + 0.5 + 1e-14).floor() as u32;
        let tick_advance = if offset.abs() > 1.0 {
            360.0 * offset * ramp::TICK
        } else {
            0.0
        };
        let advance = (0..ramp::STEP_TICKS).fold(0.0, |phase, _| phase + tick_advance);
        Ok(Self {
            states,
            initial: phase + remainder,
            advance,
        })
    }

    pub(crate) fn ending_phase(&self) -> f64 {
        (0..self.states).fold(self.initial, |phase, _| phase + self.advance)
    }

    pub(in crate::ddr) fn into_waveform(self) -> (u32, u32, Vec<u32>) {
        const MIN_PHASE_CHANGE: f64 = 360.0 / 8192.0;
        const MAX_SEGMENT_STATES: u32 = 5;
        // Constant full amplitude and transmit gate. Following states change phase only.
        let mut words = vec![0x0800_4004, 0x1800_ffff];
        let mut phase = self.initial;
        let mut segment_phase = phase;
        let mut segment_states = 0;
        for step in 1..=self.states {
            phase += self.advance;
            segment_states += 1;
            if (phase - segment_phase).abs() >= MIN_PHASE_CHANGE
                || segment_states == MAX_SEGMENT_STATES
                || step == self.states
            {
                words.push(phase_word_precise((phase + segment_phase) / 2.0));
                if segment_states > 1 {
                    words.push(0x9200_0000 | ((segment_states - 1) << 16));
                }
                segment_phase = phase;
                segment_states = 0;
            }
        }
        (ramp::STEP_TICKS, self.states, words)
    }
}
