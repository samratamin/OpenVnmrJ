// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use rustfft::num_complex::Complex32;
use std::ops::Range;

// VNMR shifts acquired data before phase rotation, weighting and prediction.
// Its indirect transform clips the source to fn1 before a left shift.
pub(crate) struct TimeDomain {
    source: Range<usize>,
    leading: usize,
    rotation: Vec<Complex32>,
    drift: bool,
    indirect: bool,
}

impl TimeDomain {
    pub(crate) fn new(
        params: &Parameters,
        suffix: &str,
        acquired: usize,
        fft: usize,
        sweep: f64,
        positive: bool,
        drift: bool,
    ) -> Result<Self> {
        let indirect = !suffix.is_empty();
        let read = |name: &str| -> Result<f64> {
            let name = format!("{name}{suffix}");
            if params.is_active(&name) {
                params
                    .number(&name)
                    .with_context(|| format!("Invalid {name}"))
            } else {
                Ok(0.0)
            }
        };
        let shift = read("lsfid")?;
        ensure!(
            shift.fract() == 0.0 && shift >= -(fft as f64) && shift < acquired as f64,
            "lsfid{suffix} is outside the available complex points"
        );
        let start = shift.max(0.0) as usize;
        let leading = (-shift).max(0.0) as usize;
        let limit = if indirect && leading == 0 {
            fft
        } else {
            fft + start - leading
        };
        let end = acquired.min(limit);
        ensure!(
            end > start,
            "lsfid{suffix} removes the entire interferogram"
        );
        let used = end - start + leading;
        ensure!(
            !drift || used >= 16,
            "VNMR time-domain DC correction needs at least 16 complex points"
        );
        let phase = read("phfid")?;
        let frequency = read("lsfrq")?;
        let step = if frequency.abs() >= 0.01 {
            if positive {
                -frequency / sweep
            } else {
                frequency / sweep
            }
        } else {
            0.0
        };
        ensure!(
            (step * used as f64).is_finite(),
            "lsfrq{suffix} is too large for the saved sweep width"
        );
        let rotation = if phase.abs() > 0.005 || step != 0.0 {
            (0..used)
                .map(|point| {
                    let angle = (std::f64::consts::TAU * step * point as f64 - phase.to_radians())
                        .rem_euclid(std::f64::consts::TAU);
                    Complex32::from_polar(1.0, angle as f32)
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Self {
            source: start..end,
            leading,
            rotation,
            drift,
            indirect,
        })
    }

    pub(crate) fn used(&self) -> usize {
        self.source.len() + self.leading
    }

    pub(crate) fn apply(&self, points: &mut [Complex32]) {
        points.copy_within(self.source.clone(), self.leading);
        points[..self.leading].fill(Complex32::default());
        points[self.used()..].fill(Complex32::default());
        // The original applies direct drift correction before the FID phase,
        // and corrects indirect drift after the interferogram phase.
        if self.drift && !self.indirect {
            self.remove_dc(points);
        }
        for (point, rotation) in points.iter_mut().zip(&self.rotation) {
            *point *= *rotation;
        }
        if self.drift && self.indirect {
            self.remove_dc(points);
        }
    }

    fn remove_dc(&self, points: &mut [Complex32]) {
        let tail_end = self.used();
        let tail_count = tail_end / 16;
        let mean = points[tail_end - tail_count..tail_end]
            .iter()
            .rev()
            .copied()
            .sum::<Complex32>()
            / tail_count as f32;
        for point in &mut points[self.leading..tail_end] {
            *point -= mean;
        }
    }
}
