use crate::{Component, Domain, LoadedTrace};
use egui_plot::PlotPoint;
use rustfft::num_complex::Complex32;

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
    ) {
        let axis = Axis::for_trace(trace, domain);
        let data = match domain {
            Domain::Spectrum => trace.spectrum.as_deref().unwrap_or_default(),
            Domain::Fid => &trace.fid.points,
        };
        self.points.clear();

        // Keep both extrema in each bucket, in data order, so downsampling retains narrow peaks.
        let stride = data.len().div_ceil(12_000).max(1);
        for (bucket, points) in data.chunks(stride).enumerate() {
            let mut high = (0, f32::NEG_INFINITY);
            let mut low = (0, f32::INFINITY);
            for (offset, &sample) in points.iter().enumerate() {
                let index = bucket * stride + offset;
                let rotated = if domain == Domain::Spectrum && component != Component::Magnitude {
                    // OpenVnmrJ rotate2 phases from rp + lp at the left edge to rp at the right.
                    let fraction = index as f32 / (data.len() - 1).max(1) as f32;
                    sample * Complex32::from_polar(1.0, -(rp + lp * (1.0 - fraction)).to_radians())
                } else {
                    sample
                };
                let amplitude = match component {
                    Component::Real => rotated.re,
                    Component::Imaginary => rotated.im,
                    Component::Magnitude => rotated.norm(),
                };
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
    fn matches_vnmr_reference_formula_and_window_on_fid1d() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
        let dataset = Dataset::open(&path).unwrap();
        let fid = dataset.trace(0).unwrap();
        let spectrum = fid::transform_with(&fid, Some(131_072), None).unwrap();
        let trace = LoadedTrace {
            dataset,
            spectrum: Some(spectrum),
            fid,
            index: 0,
            new_archive: true,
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
