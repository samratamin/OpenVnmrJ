// SPDX-License-Identifier: Apache-2.0
// Drift correction adapted from OpenVnmrJ by the University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::{Component, Domain, LoadedTrace};
use anyhow::{Result, ensure};
use egui_plot::PlotPoint;
use rustfft::num_complex::Complex32;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) enum Axis {
    Spectrum {
        sweep: f64,
        offset: f64,
        divisor: f64,
    },
    FrequencyBin,
    Time {
        sweep: f64,
    },
    Sample,
}

impl Axis {
    pub(crate) fn for_trace(trace: &LoadedTrace, domain: Domain) -> Self {
        let params = &trace.dataset.params;
        let sweep = params.number("sw").filter(|value| *value > 0.0);
        let reference = params.number("rfl").zip(params.number("rfp"));
        let frequency = params
            .number("reffrq")
            .filter(|value| *value > 1.0)
            .or_else(|| params.number("sfrq").filter(|value| *value > 1.0));
        match (domain, sweep) {
            (Domain::Spectrum, Some(sweep)) => {
                // VnmrJ uses sw - index * sw / N - (rfl - rfp).
                let offset = reference.map_or(sweep / 2.0, |(rfl, rfp)| rfl - rfp);
                let divisor = if reference.is_some() && params.text("axis") != Some("h") {
                    frequency.unwrap_or(1.0)
                } else {
                    1.0
                };
                Self::Spectrum {
                    sweep,
                    offset,
                    divisor,
                }
            }
            (Domain::Spectrum, None) => Self::FrequencyBin,
            (Domain::Fid, Some(sweep)) => Self::Time { sweep },
            (Domain::Fid, None) => Self::Sample,
        }
    }

    pub(crate) fn unit(self) -> &'static str {
        match self {
            Self::Spectrum { divisor, .. } if divisor != 1.0 => "ppm",
            Self::Spectrum { .. } => "Hz",
            Self::FrequencyBin => "bin",
            Self::Time { .. } => "s",
            Self::Sample => "sample",
        }
    }

    fn at(self, index: usize, len: usize) -> f64 {
        match self {
            Self::Spectrum {
                sweep,
                offset,
                divisor,
            } => (sweep - index as f64 * sweep / len as f64 - offset) / divisor,
            Self::FrequencyBin => (len / 2) as f64 - index as f64,
            Self::Time { sweep } => index as f64 / sweep,
            Self::Sample => index as f64,
        }
    }

    pub(crate) fn spectral_window(self, points: usize, range: Option<[f64; 2]>) -> Range<usize> {
        let Some([low, high]) = range else {
            return 0..points;
        };
        if points < 2 {
            return 0..points;
        }
        let first = self.at(0, points);
        let low = low.max(self.at(points - 1, points));
        let high = high.min(first);
        if low > high {
            return 0..0;
        }
        let width = first - self.at(1, points);
        let start = (((first - high) / width + 0.01) as usize).min(points.saturating_sub(5));
        let count = ((high - low) / width + 0.01) as usize;
        start..start.saturating_add(count).saturating_add(1).min(points)
    }

    pub(crate) fn saved_range(self, trace: &LoadedTrace) -> Option<[f64; 2]> {
        let Self::Spectrum {
            sweep,
            offset,
            divisor,
        } = self
        else {
            return None;
        };
        let params = &trace.dataset.params;
        params.number("rfl").zip(params.number("rfp"))?;
        let start = params.number("sp")?;
        let width = params.number("wp")?;
        let count = trace.spectrum.as_ref()?.len();
        if width < sweep / count as f64 {
            return None;
        }
        let min = (start / divisor).max(self.at(count - 1, count));
        let max = ((start + width) / divisor).min((sweep - offset) / divisor);
        (min < max).then_some([min, max])
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Baseline {
    pub(crate) level: f64,
    pub(crate) tilt: f64,
}

impl Baseline {
    const SCALE: f64 = 10_000.0;

    pub(crate) fn fit(
        spectrum: &[Complex32],
        range: Range<usize>,
        edge: Option<usize>,
        component: Component,
        rp: f32,
        lp: f32,
    ) -> Result<Self> {
        let count = range.len();
        let edge = edge.unwrap_or_else(|| 1 + 2 * (count / 40)).min(351);
        ensure!(
            edge != 0 && edge < count,
            "Choose a drift window shorter than the displayed spectrum"
        );
        let mean = |points: Range<usize>| {
            points
                .map(|index| {
                    amplitude(
                        spectrum[index],
                        index,
                        spectrum.len(),
                        Domain::Spectrum,
                        component,
                        rp,
                        lp,
                    )
                })
                .sum::<f32>()
                / edge as f32
        };
        let spacing = count - edge;
        let left = mean(range.start..range.start + edge);
        let right = mean(range.end - edge..range.end);
        let slope = (left - right) / spacing as f32;
        let level = -left - slope * (range.start + edge / 2) as f32;
        ensure!(
            level.is_finite() && slope.is_finite(),
            "The spectrum contains non-finite baseline values"
        );
        Ok(Self {
            level: f64::from(level) * Self::SCALE,
            tilt: f64::from(slope) * spectrum.len() as f64 * Self::SCALE,
        })
    }
}

fn amplitude(
    sample: Complex32,
    index: usize,
    length: usize,
    domain: Domain,
    component: Component,
    rp: f32,
    lp: f32,
) -> f32 {
    let rotated = if domain == Domain::Spectrum && component != Component::Magnitude {
        // OpenVnmrJ rotate2 phases from rp + lp at the left edge to rp at the right.
        let fraction = index as f32 / (length - 1).max(1) as f32;
        sample * Complex32::from_polar(1.0, -(rp + lp * (1.0 - fraction)).to_radians())
    } else {
        sample
    };
    match component {
        Component::Real => rotated.re,
        Component::Imaginary => rotated.im,
        Component::Magnitude => rotated.norm(),
    }
}

#[derive(Default)]
pub(crate) struct Curve {
    pub(crate) points: Vec<PlotPoint>,
    pub(crate) cursors: [Option<f64>; 2],
    pub(crate) x_range: Option<[f64; 2]>,
    pub(crate) reset_bounds: bool,
    pub(crate) drawn_bounds_x: Option<[f64; 2]>,
    pub(crate) vertical_scale: f64,
}

impl Curve {
    pub(crate) fn reset(&mut self) {
        self.cursors = [None, None];
        self.x_range = None;
        self.reset_bounds = true;
        self.drawn_bounds_x = None;
        self.vertical_scale = 1.0;
    }

    pub(crate) fn cursor_range(&self) -> Option<[f64; 2]> {
        let [Some(a), Some(b)] = self.cursors else {
            return None;
        };
        let [left, right] = self.drawn_bounds_x?;
        ((a - b).abs() > (right - left) / 1000.0).then_some([a.min(b), a.max(b)])
    }

    pub(crate) fn rebuild(
        &mut self,
        trace: &LoadedTrace,
        domain: Domain,
        component: Component,
        rp: f32,
        lp: f32,
        baseline: Baseline,
    ) {
        let axis = Axis::for_trace(trace, domain);
        let data = match domain {
            Domain::Spectrum => trace.spectrum.as_deref().unwrap_or_default(),
            Domain::Fid => &trace.fid.points,
        };
        self.points.clear();
        let (mut correction, increment) = if domain == Domain::Spectrum {
            (
                (baseline.level / Baseline::SCALE) as f32,
                (baseline.tilt / Baseline::SCALE / data.len().max(1) as f64) as f32,
            )
        } else {
            (0.0, 0.0)
        };

        // Keep both extrema in each bucket, in data order, so downsampling retains narrow peaks.
        let stride = data.len().div_ceil(12_000).max(1);
        for (bucket, points) in data.chunks(stride).enumerate() {
            let mut high = (0, f32::NEG_INFINITY);
            let mut low = (0, f32::INFINITY);
            for (offset, &sample) in points.iter().enumerate() {
                let index = bucket * stride + offset;
                let amplitude =
                    amplitude(sample, index, data.len(), domain, component, rp, lp) + correction;
                correction += increment;
                if amplitude.is_finite() {
                    if amplitude > high.1 {
                        high = (index, amplitude);
                    }
                    if amplitude < low.1 {
                        low = (index, amplitude);
                    }
                }
            }
            if low.1.is_finite() {
                if low.0 > high.0 {
                    std::mem::swap(&mut low, &mut high);
                }
                self.points
                    .push(PlotPoint::new(axis.at(low.0, data.len()), low.1));
                if high.0 != low.0 {
                    self.points
                        .push(PlotPoint::new(axis.at(high.0, data.len()), high.1));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fid::{self, Dataset};
    use std::path::Path;

    #[test]
    fn drift_window_excludes_plot_padding_and_handles_panning_outside_the_data() {
        let axis = Axis::Spectrum {
            sweep: 100.0,
            offset: 0.0,
            divisor: 1.0,
        };
        assert_eq!(axis.spectral_window(100, Some([64.0, 120.0])), 0..37);
        assert_eq!(axis.spectral_window(100, Some([-10.0, 120.0])), 0..100);
        assert_eq!(axis.spectral_window(100, Some([120.0, 180.0])), 0..0);
    }

    #[test]
    fn direct_spectral_drift_matches_openvnmrj() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
        let dataset = Dataset::open(&path).unwrap();
        let fid = dataset.trace(0).unwrap();
        let spectrum = fid::Processing {
            params: dataset.params.clone(),
            weighted: false,
            dc: Some(false),
        }
        .transform(&fid, Some(16_384), dataset.header.status & 0x80 != 0)
        .unwrap();
        let axis = Axis::Spectrum {
            sweep: 8012.82051282,
            offset: 1008.20125636,
            divisor: 1.0,
        };
        let zoom = axis.spectral_window(spectrum.len(), Some([299.555216496, 3799.295425826]));
        for (window, edge, level, tilt) in [
            (0..spectrum.len(), Some(31), 36.6706695076, 0.229833585763),
            (0..spectrum.len(), None, 33.2754893995, 6.43640290946),
            (zoom, None, -175.381796444, 691.527277231),
        ] {
            let actual =
                Baseline::fit(&spectrum, window, edge, Component::Real, -17.3, 23.5).unwrap();
            assert!(
                (actual.level - level).abs() < 0.01,
                "{actual:?}, expected level {level}"
            );
            assert!(
                (actual.tilt - tilt).abs() < 0.01,
                "{actual:?}, expected tilt {tilt}"
            );
        }
        assert!(Baseline::fit(&spectrum, 12..15, Some(5), Component::Real, 0.0, 0.0).is_err());
    }

    #[test]
    fn matches_vnmr_reference_formula_and_window_on_fid1d() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
        let dataset = Dataset::open(&path).unwrap();
        let fid = dataset.trace(0).unwrap();
        let spectrum = fid::transform_with(&fid, Some(131_072), None).unwrap();
        let trace = LoadedTrace {
            dataset: dataset.into(),
            spectrum: Some(spectrum),
            fid,
            index: 0,
            new_archive: true,
            transformed: false,
            notes: String::new(),
        };
        let axis = Axis::for_trace(&trace, Domain::Spectrum);
        let [min, max] = axis.saved_range(&trace).unwrap();
        assert_eq!(axis.unit(), "ppm");
        assert!((min - 0.800).abs() < 0.001);
        assert!((max - 8.000).abs() < 0.001);
        assert!((axis.at(106_229, 131_072) - 1.023).abs() < 0.002);
        assert!(axis.at(0, 131_072) > axis.at(106_229, 131_072));
    }
}
