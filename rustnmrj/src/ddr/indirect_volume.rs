// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const DELAY_QUANTUM: f64 = 12.5e-9;
const MAX_REPORTED_DELAY: f64 = (i32::MAX as f64 - 1.0) * DELAY_QUANTUM;

pub(super) fn reported_delay(seconds: f64) -> f64 {
    let rounded = (seconds / DELAY_QUANTUM + 0.5 + 1e-14).trunc() * DELAY_QUANTUM;
    format!("{rounded:.6}").parse().expect("finite VNMR delay")
}

pub(super) fn is_volume_contact(name: &str) -> bool {
    matches!(name, "dcp2tan3drad" | "dcptan3drad" | "dcptan3dspc5")
}

struct Axis {
    increments: u32,
    start: f64,
    sweep: f64,
    delays: Vec<f64>,
}

impl Axis {
    fn read(params: &Parameters, name: &str, delay: &str, sweep: &str) -> Result<Self> {
        let increments = params
            .number(name)
            .with_context(|| format!("Missing 400-MR {name}"))?;
        let start = params
            .number(delay)
            .with_context(|| format!("Missing 400-MR {delay}"))?;
        let sweep = params
            .number(sweep)
            .with_context(|| format!("Missing 400-MR {sweep}"))?;
        ensure!(
            (1.0..=8192.0).contains(&increments)
                && increments.fract() == 0.0
                && (0.0..=600.0).contains(&start)
                && (1.0..=100_000.0).contains(&sweep)
                && start + (increments - 1.0) / sweep <= 600.0,
            "Invalid 400-MR count, start, or sweep for {name}"
        );
        Ok(Self::uniform(increments as u32, start, sweep))
    }

    fn uniform(increments: u32, start: f64, sweep: f64) -> Self {
        // NVPSG populates each acquisition dimension by repeatedly adding
        // its dwell time. Closed-form multiplication can differ at a timer tie.
        let dwell = 1.0 / sweep;
        let delays = std::iter::successors(Some(start), |delay| Some(delay + dwell))
            .take(increments as usize)
            .collect();
        Self {
            increments,
            start,
            sweep,
            delays,
        }
    }

    fn delay(&self, index: u32) -> f64 {
        self.delays[index as usize]
    }

    fn reported_last(&self) -> f64 {
        self.start + f64::from(self.increments - 1) / self.sweep
    }
}

pub(super) struct Volume {
    axes: [Axis; 2],
    phase_counts: [u32; 2],
}

#[derive(Clone, Copy)]
pub(super) struct VolumeElement {
    pub delays: [f64; 2],
    pub second_phase: [bool; 2],
    pub counters: [Option<u32>; 2],
}

impl Volume {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let axes = [
            Axis::read(params, "ni", "d2", "sw1")?,
            Axis::read(params, "ni2", "d3", "sw2")?,
        ];
        ensure!(
            ["ni3", "ss2"]
                .into_iter()
                .all(|name| { params.number(name).is_none_or(|value| value == 0.0) }),
            "400-MR volume acquisition requires uniform sampling and two indirect dimensions"
        );

        let [d2, d3] = &axes;
        ensure!(
            params.text("sampling") != Some("sparse"),
            "Sparse 400-MR volume sampling needs its original schedule"
        );
        ensure!(
            d2.reported_last() <= MAX_REPORTED_DELAY,
            "400-MR saved d2acqret exceeds the legacy reporting range"
        );
        ensure!(
            d3.start + f64::from(d2.increments - 1) / d2.sweep <= MAX_REPORTED_DELAY,
            "400-MR saved d3acqret exceeds the legacy reporting range"
        );
        let phases = [params.values("phase"), params.values("phase2")];
        let array = params.text("array").unwrap_or_default();
        let phase_counts = if array == "phase,phase2"
            && phases
                .iter()
                .all(|phase| phase.is_some_and(|phase| phase == ["1", "2"]))
        {
            [2, 2]
        } else {
            ensure!(
                axes.iter().all(|axis| axis.increments == 1)
                    && array.is_empty()
                    && phases
                        .iter()
                        .all(|phase| phase.is_some_and(|phase| phase == ["1"])),
                "400-MR volumes require phase=1,2 and phase2=1,2 in array='phase,phase2'"
            );
            [1, 1]
        };
        let volume = Self { axes, phase_counts };
        ensure!(
            volume.count() <= 32_767,
            "400-MR volume exceeds the maximum number of firmware elements"
        );
        Ok(volume)
    }

    pub(super) fn count(&self) -> u32 {
        self.axes[0].increments * self.axes[1].increments * self.phase_count()
    }

    pub(super) fn phase_count(&self) -> u32 {
        self.phase_counts[0] * self.phase_counts[1]
    }

    pub(super) fn array_elements(&self) -> u32 {
        let phase_axes = self.phase_counts.iter().filter(|&&count| count > 1).count();
        let indirect_axes = self.axes.iter().filter(|axis| axis.increments > 1).count();
        (phase_axes + indirect_axes) as u32
    }

    pub(super) fn increments(&self) -> [u32; 2] {
        [self.axes[0].increments, self.axes[1].increments]
    }

    pub(super) fn element(&self, position: u32) -> VolumeElement {
        let states = position / self.phase_counts[1];
        let increment = position / self.phase_count();
        let d2 = increment % self.axes[0].increments;
        let d3 = increment / self.axes[0].increments;
        let first_phase = position.is_multiple_of(self.phase_count());
        VolumeElement {
            delays: [self.axes[0].delay(d2), self.axes[1].delay(d3)],
            second_phase: [
                !states.is_multiple_of(self.phase_counts[0]),
                !position.is_multiple_of(self.phase_counts[1]),
            ],
            counters: [
                (first_phase && self.axes[0].increments > 1).then_some(d2),
                (first_phase && d2 == 0 && self.axes[1].increments > 1).then_some(d3),
            ],
        }
    }

    pub(super) fn archived_timing(&self) -> [f64; 4] {
        // The stock RAD and SPC5 PSG macros use ni/sw1 to report the d3
        // range. The actual d3 pulse delay still advances at 1/sw2.
        let [d2, d3] = &self.axes;
        [
            reported_delay(d2.reported_last()),
            reported_delay(1.0 / d2.sweep),
            reported_delay(d3.start + f64::from(d2.increments - 1) / d2.sweep),
            reported_delay(1.0 / d3.sweep),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_reproduces_legacy_roundoff_at_half_microsecond_ties() {
        assert_eq!(reported_delay(3.5e-6), 3e-6);
        assert_eq!(reported_delay(50.5e-6), 51e-6);
        let axis = Axis::uniform(8, 0.0, 79_960.019_990_004_99);
        assert_eq!(super::super::delay_ticks(axis.delay(7)), 7003);
        assert_eq!(super::super::delay_ticks(axis.reported_last()), 7004);
    }
}
