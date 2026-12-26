// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::{
    fid::{Dataset, Parameters},
    prediction::Prediction,
    time_domain::TimeDomain,
};
use anyhow::{Context, Result, bail, ensure};
use rustfft::{FftPlanner, num_complex::Complex32};

mod mas;
pub(crate) use mas::MasReference;

const MAX_POINTS: usize = 8 * 1024 * 1024;
// Historical decimal constant from src/vnmr/weight.c.
#[allow(clippy::approx_constant)]
const VNMR_WEIGHT_FACTOR: f64 = 0.31831;
const MIN_WEIGHT_FUNCTION: f64 = 3.9754497e-31;
const MAX_WEIGHT_FUNCTION: f64 = 2.5154387e30;

fn legacy_weight_exp(exponent: f64) -> f64 {
    if exponent < -70.0 {
        MIN_WEIGHT_FUNCTION
    } else if exponent > 70.0 {
        MAX_WEIGHT_FUNCTION
    } else {
        exponent.exp()
    }
}
const VNMR_DDR: u16 = 0x80;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Options {
    pub weighted: bool,
    pub positive: Option<bool>,
    pub coefficients: Option<[f32; 8]>,
    pub four_trace_coefficients: Option<[f32; 16]>,
    pub whole_echo_coefficients: Option<[f32; 4]>,
    pub archive_coefficients: bool,
    pub four_trace_wrapper_sign: Option<bool>,
    pub direct_dc: Option<bool>,
    pub indirect_dc: bool,
    pub skip_parameter_copy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dimension {
    F1,
    F2,
}

pub(crate) struct Spectrum {
    pub f2: FrequencyAxis,
    pub f1: FrequencyAxis,
    // F2-major. The two complex values are the real and imaginary F1 channels.
    points: Vec<[Complex32; 2]>,
    phase: [Vec<Complex32>; 2],
    magnitude: bool,
    // Existing transforms use the F2/F1 layout. A reduced 3D plane keeps its
    // original pair of axes through later display-only updates.
    plane_axes: Option<[usize; 2]>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct FrequencyAxis {
    pub count: usize,
    reference: f64,
    sweep: f64,
    divisor: f64,
    display_scale: f64,
    unit: &'static str,
}

impl FrequencyAxis {
    fn new(
        params: &Parameters,
        display: &Parameters,
        indirect: bool,
        count: usize,
    ) -> Result<Self> {
        Self::with_dimension(params, display, usize::from(indirect), count)
    }

    fn with_dimension(
        params: &Parameters,
        display: &Parameters,
        dimension: usize,
        count: usize,
    ) -> Result<Self> {
        let (sw, rfl, rfp, scale, reffrq, frequency) = match dimension {
            0 => ("sw", "rfl", "rfp", "scalesw", "reffrq", "sfrq"),
            1 => ("sw1", "rfl1", "rfp1", "scalesw1", "reffrq1", "dfrq"),
            2 => ("sw2", "rfl2", "rfp2", "scalesw2", "reffrq2", "dfrq2"),
            _ => bail!("Unknown VNMR frequency dimension"),
        };
        let indirect = dimension != 0;
        let sweep = params
            .number(sw)
            .filter(|value| *value > 0.0)
            .with_context(|| format!("2D processing requires positive {sw}"))?;
        let reference = display.number(rfl).zip(display.number(rfp));
        let quadrupolar = indirect
            && params
                .text("seqfil")
                .is_some_and(crate::ddr::quadrupolar_sequence);
        let active_scale = |name| {
            display
                .number(name)
                .filter(|value| display.is_active(name) && *value > 0.0)
                .unwrap_or(1.0)
        };
        let divisor = if indirect {
            1.0
        } else {
            active_scale("downsamp")
        };
        let display_scale = active_scale(scale) / divisor;
        ensure!(
            display_scale.is_finite() && display_scale > 0.0,
            "Invalid 2D axis scaling"
        );
        let component = display
            .text("axis")
            .and_then(|axis| axis.chars().nth(dimension));
        let frequency_source = match component {
            Some('p') => Some(("reffrq", "sfrq")),
            Some('d' | '1') => Some(("reffrq1", "dfrq")),
            Some('2') => Some(("dreffrq2", "dfrq2")),
            Some('3') => Some(("dreffrq3", "dfrq3")),
            _ => None,
        };
        let explicit_axis = frequency_source.is_some() || matches!(component, Some('h' | 'k'));
        let reference = if explicit_axis {
            Some((
                display.number(rfl).unwrap_or_default(),
                display.number(rfp).unwrap_or_default(),
            ))
        } else {
            reference
        };
        let reference_frequency = params
            .number(reffrq)
            .filter(|value| *value > 1.0)
            // An explicit indirect reference is required unless it shares the observe frequency.
            .or_else(|| {
                if indirect
                    && (quadrupolar
                        || params.text("refsource1") == Some("sfrq")
                        || matches!(
                            params.text("seqfil"),
                            Some(
                                "COSY"
                                    | "cosy"
                                    | "gCOSY"
                                    | "gcosy"
                                    | "DQCOSY"
                                    | "dqcosy"
                                    | "gDQCOSY"
                                    | "gdqcosy"
                                    | "NOESY"
                                    | "noesy"
                                    | "exsy2d"
                            )
                        ))
                {
                    params.number("sfrq")
                } else {
                    params.number(frequency)
                }
                .filter(|value| *value > 1.0)
            });
        let (divisor, unit) = match (component, frequency_source) {
            (Some('h'), _) => (1.0, "Hz"),
            (Some('k'), _) => (1000.0, "kHz"),
            (_, Some((calibrated, nominal))) => params
                .number(calibrated)
                .filter(|value| *value > 1.0)
                .or_else(|| params.number(nominal).filter(|value| *value >= 1.0))
                .map_or((1.0, "Hz"), |frequency| (frequency, "ppm")),
            _ => match (reference, reference_frequency) {
                (Some(_), Some(frequency)) => (frequency, "ppm"),
                _ => (1.0, "Hz"),
            },
        };
        let axis = Self {
            count,
            reference: reference.map_or(sweep / 2.0, |(left, point)| left - point),
            sweep,
            display_scale,
            divisor,
            unit,
        };
        ensure!(
            axis.reference.is_finite()
                && axis.at(0.0).is_finite()
                && axis.at((count - 1) as f64).is_finite(),
            "Invalid 2D frequency reference"
        );
        Ok(axis)
    }

    fn for_plane_axis(
        acquired: &Parameters,
        display: &Parameters,
        axis: usize,
        count: usize,
    ) -> Result<Self> {
        Self::with_dimension(acquired, display, [1, 2, 0][axis], count)
    }

    pub fn at(&self, index: f64) -> f64 {
        (self.sweep * (1.0 - index / self.count as f64) - self.reference)
            * (self.display_scale / self.divisor)
    }

    pub fn unit(&self) -> &'static str {
        self.unit
    }
}

#[cfg(test)]
pub(crate) fn transform(
    dataset: &Dataset,
    params: &Parameters,
    options: &Options,
) -> Result<Spectrum> {
    transform_with_display(dataset, params, &dataset.params, params, options)
}

pub(crate) fn transform_with_display(
    dataset: &Dataset,
    params: &Parameters,
    acquired: &Parameters,
    display: &Parameters,
    options: &Options,
) -> Result<Spectrum> {
    ensure!(
        !dataset.header.is_spectrum(),
        "2D processing requires the acquired FID"
    );
    let increments = integer(params, "ni")
        .filter(|&value| value > 1)
        .context("This experiment has no incremented indirect dimension (ni)")?;
    ensure!(
        integer(params, "ni2").unwrap_or(1) <= 1,
        "3D processing is pending"
    );
    let four_trace_coefficients = if options.archive_coefficients
        && options.coefficients.is_none()
        && options.four_trace_coefficients.is_none()
        && options.whole_echo_coefficients.is_none()
        && let Some(saved) = params.text("f1coef")
        && saved.split_whitespace().count() == 16
    {
        Some(
            parse_coefficient_string(saved)?
                .try_into()
                .expect("16 coefficient tokens"),
        )
    } else {
        options.four_trace_coefficients
    };
    let four_traces = four_trace_coefficients.is_some();
    if four_traces {
        ensure!(
            params.number("arraydim") == Some((4 * increments) as f64),
            "Sixteen coefficients require four saved FIDs per indirect increment"
        );
        ensure!(
            params.text("pmode") == Some("full"),
            "Sixteen coefficients require VNMR full phase-sensitive processing"
        );
    }
    let phase = params.values("phase");
    let array = params.text("array").unwrap_or_default().trim();
    let paired = array == "phase" && phase.is_some_and(|values| values == ["1", "2"]);
    let whole_echo = array.is_empty()
        && phase.is_some_and(|values| values == ["0"])
        && params
            .text("seqfil")
            .is_some_and(crate::ddr::quadrupolar_whole_echo);

    let magnitude = matches!(
        params.text("seqfil"),
        Some(
            "COSY"
                | "cosy"
                | "gCOSY"
                | "gcosy"
                | "gDQCOSY"
                | "gdqcosy"
                | "HOMO2DJ"
                | "homo2dj"
                | "HETERO2DJ"
                | "hetero2dj"
        )
    ) && matches!(array, "" | "d2")
        && phase.is_none_or(|values| values == ["1"]);
    ensure!(
        four_traces || paired || magnitude || whole_echo,
        "2D processing needs paired quadrature, whole-echo, or supported absolute-value traces"
    );
    let phases = if four_traces {
        4
    } else if paired {
        2
    } else {
        1
    };
    let hypercomplex = four_traces || paired || whole_echo;
    ensure!(
        dataset.header.traces_per_block == 1
            && usize::try_from(dataset.header.trace_count()).ok() == increments.checked_mul(phases),
        "Expected {phases} complete trace(s) for every t1 increment"
    );
    ensure!(
        params.text("proc").is_none_or(|mode| mode == "ft"),
        "Only Fourier processing is supported in F2"
    );
    for name in ["ssfilter", "ssfilter1"] {
        ensure!(
            params.text(name) != Some("y") && (!four_traces || !params.is_active(name)),
            "2D processing with {name} enabled is pending"
        );
    }
    let acquired_f2 = dataset.trace(0)?.points.len();
    let n2 = point_count(params, "fn", acquired_f2)?;
    let n1 = point_count(params, "fn1", increments)?;
    ensure!(
        n2 <= MAX_POINTS / n1.max(increments),
        "Requested 2D spectrum exceeds {MAX_POINTS} complex points"
    );
    let f2 = FrequencyAxis::new(acquired, display, false, n2)?;
    let f1 = FrequencyAxis::new(acquired, display, true, n1)?;
    let t2 = TimeDomain::new(
        params,
        "",
        acquired_f2,
        n2,
        f2.sweep,
        true,
        options.direct_dc.unwrap_or_else(|| {
            params
                .text("dc1d")
                .is_some_and(|mode| mode.starts_with('y'))
        }),
    )?;
    let weight2 = weights(
        params,
        "",
        t2.used(),
        f2.sweep,
        options.weighted,
        if dataset.header.status & VNMR_DDR != 0 {
            0.5
        } else {
            1.0
        },
    )?;
    ensure!(
        whole_echo || options.whole_echo_coefficients.is_none(),
        "Four coefficients require a saved phase=0 whole-echo acquisition"
    );
    let whole_echo_coefficients = options
        .whole_echo_coefficients
        .unwrap_or([1.0, 0.0, 0.0, 1.0]);
    ensure!(
        whole_echo_coefficients
            .iter()
            .any(|&coefficient| coefficient != 0.0),
        "Invalid whole-echo processing coefficients"
    );
    let shear = if params.is_active("daslp") {
        params
            .number("daslp")
            .filter(|slope| slope.is_finite())
            .context("Invalid DAS shear slope")?
    } else {
        0.0
    };
    let (coefficients, positive) = if let Some(coefs) = four_trace_coefficients {
        ensure!(
            coefs.iter().all(|value| value.is_finite()),
            "Invalid 2D quadrature coefficients"
        );
        (
            combine_coefficients(&coefs),
            if options.archive_coefficients {
                options.four_trace_wrapper_sign.unwrap_or(false)
            } else {
                options.positive.unwrap_or(false)
            },
        )
    } else {
        let (coefs, positive) = if paired {
            coefficients(params, options)?
        } else if whole_echo {
            ensure!(
                options.coefficients.is_none(),
                "Eight coefficients require paired phase=1,2 quadrature"
            );
            let [rr, ri, ir, ii] = whole_echo_coefficients;
            (
                [rr, ri, 0.0, 0.0, ir, ii, 0.0, 0.0],
                options.positive.unwrap_or(false),
            )
        } else {
            ensure!(
                options.coefficients.is_none(),
                "Absolute-value acquisition has one trace per increment"
            );
            (
                [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                options.positive.unwrap_or(false),
            )
        };
        (combine_coefficients(&coefs), positive)
    };

    let t1 = TimeDomain::new(
        params,
        "1",
        increments,
        n1,
        f1.sweep,
        positive,
        options.indirect_dc,
    )?;
    let prediction = Prediction::f1(params, t1.used(), n1)?;
    let f1_extent = prediction
        .as_ref()
        .map_or(t1.used(), |prediction| prediction.extent(t1.used()));
    let weight1 = weights(params, "1", f1_extent, f1.sweep, options.weighted, 0.5)?;

    let mut fft = FftPlanner::new();
    let fft2 = fft.plan_fft_forward(n2);
    let fft1 = fft.plan_fft_forward(n1);
    let mut scratch2 = vec![Complex32::default(); fft2.get_inplace_scratch_len()];
    let mut rows = vec![[Complex32::default(); 2]; increments * n2];
    for (t1, row) in rows.chunks_exact_mut(n2).enumerate() {
        for (phase, &[c2, c1]) in coefficients[..phases].iter().enumerate() {
            let mut trace = dataset.trace((t1 * phases + phase) as u64)?;
            ensure!(
                trace.points.len() == acquired_f2,
                "Inconsistent F2 trace length"
            );
            let factor = trace.vnmr_fft_scale(params);
            trace
                .points
                .resize(acquired_f2.max(n2), Complex32::default());
            t2.apply(&mut trace.points);
            trace.points.resize(n2, Complex32::default());
            for (sample, weight) in trace.points.iter_mut().zip(&weight2) {
                *sample *= weight * factor;
            }
            fft2.process_with_scratch(&mut trace.points, &mut scratch2);
            trace.points.rotate_left(n2 / 2);
            for (point, channels) in trace.points.iter().zip(row.iter_mut()) {
                channels[0] += point * c2;
                channels[1] += point * c1;
            }
        }
    }

    let mut scratch1 = vec![Complex32::default(); fft1.get_inplace_scratch_len()];
    let mut real = vec![Complex32::default(); n1.max(increments)];
    let mut imag = real.clone();
    let mut points = Vec::with_capacity(n2 * n1);
    for x in 0..n2 {
        for (t1, row) in rows.chunks_exact(n2).enumerate() {
            let [a, b] = row[x];
            if hypercomplex {
                real[t1] = Complex32::new(a.re, b.re);
                imag[t1] = Complex32::new(a.im, b.im);
            } else {
                real[t1] = a;
            }
            if shear != 0.0 {
                // VNMR rotates the F1 interferogram about the middle F2 bin
                // before transforming F1 (ft2d.c, rotate4_center/rotate2_center).
                let increment = if whole_echo { t1 / 2 } else { t1 * phases / 2 };
                let increment = if !hypercomplex { t1 } else { increment };
                let lp = -shear * increment as f64 * n2 as f64 / (n2 - 1) as f64;
                let angle = -lp * (0.5 - x as f64 / (n2 - 1) as f64);
                let phase = Complex32::from_polar(1.0, angle.to_radians() as f32);
                real[t1] *= phase;
                imag[t1] *= phase;
            }
        }
        t1.apply(&mut real);
        if hypercomplex {
            t1.apply(&mut imag);
        }
        if let Some(prediction) = &prediction {
            prediction
                .extend(&mut real)
                .with_context(|| format!("F1 prediction at F2 point {x}, real channel"))?;
            if hypercomplex {
                prediction
                    .extend(&mut imag)
                    .with_context(|| format!("F1 prediction at F2 point {x}, imaginary channel"))?;
            }
        }
        for (t1, &weight) in weight1.iter().enumerate() {
            real[t1] *= weight;
            imag[t1] *= weight;
            if !positive {
                real[t1].im = -real[t1].im;
                imag[t1].im = -imag[t1].im;
            }
        }
        fft1.process_with_scratch(&mut real[..n1], &mut scratch1);
        if hypercomplex {
            fft1.process_with_scratch(&mut imag[..n1], &mut scratch1);
        }
        for y in (n1 / 2..n1).chain(0..n1 / 2) {
            if hypercomplex {
                points.push([
                    Complex32::new(real[y].re, imag[y].re),
                    Complex32::new(real[y].im, imag[y].im),
                ]);
            } else {
                points.push([real[y], Complex32::default()]);
            }
        }
    }
    ensure!(
        points.iter().flatten().all(|point| point.is_finite()),
        "2D transform overflowed"
    );
    Ok(Spectrum {
        f2,
        f1,
        points,
        magnitude,
        phase: [
            phase_correction(params, "rp", "lp", n2),
            phase_correction(params, "rp1", "lp1", n1),
        ],
        plane_axes: None,
    })
}

fn integer(params: &Parameters, name: &str) -> Option<usize> {
    let value = params.number(name)?;
    (value >= 0.0 && value <= MAX_POINTS as f64 && value.fract() == 0.0).then_some(value as usize)
}

fn point_count(params: &Parameters, name: &str, acquired: usize) -> Result<usize> {
    let count = if params.is_active(name) {
        integer(params, name).with_context(|| format!("Invalid {name}"))?
    } else {
        0
    };
    let count = if count == 0 {
        acquired.next_power_of_two()
    } else {
        ensure!(
            count >= 4 && count.is_power_of_two(),
            "{name} must be a power-of-two real point count"
        );
        count / 2
    };
    Ok(count)
}

fn combine_coefficients(values: &[f32]) -> [[Complex32; 2]; 4] {
    let mut coefficients = [[Complex32::default(); 2]; 4];
    let midpoint = values.len() / 2;
    for (column, values) in values.chunks_exact(midpoint).enumerate() {
        for (phase, pair) in values.as_chunks::<2>().0.iter().enumerate() {
            coefficients[phase][column] = Complex32::new(pair[0], -pair[1]);
        }
    }
    coefficients
}

pub(crate) fn parse_coefficient_string(value: &str) -> Result<Vec<f32>> {
    value
        .split_whitespace()
        .map(|token| {
            let coefficient: f32 = token.parse().context("Invalid f1coef value")?;
            ensure!(coefficient.is_finite(), "Invalid f1coef value");
            Ok(coefficient)
        })
        .collect()
}

fn coefficients(params: &Parameters, options: &Options) -> Result<([f32; 8], bool)> {
    let default = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let (coefs, archive) = if let Some(coefs) = options.coefficients {
        (coefs, false)
    } else if options.archive_coefficients
        && let Some(archive) = params
            .text("f1coef")
            .filter(|value| !value.trim().is_empty())
    {
        let values = archive
            .split_whitespace()
            .map(str::parse::<f32>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        (
            values
                .try_into()
                .map_err(|_| anyhow::anyhow!("Expected eight f1coef values"))?,
            true,
        )
    } else {
        (default, false)
    };
    ensure!(
        coefs.iter().all(|value| value.is_finite()) && coefs.iter().any(|value| *value != 0.0),
        "Invalid 2D quadrature coefficients"
    );
    // ft2da's phase-sensitive coefficient route submits ptype unless overridden.
    Ok((coefs, options.positive.unwrap_or(archive)))
}

pub(crate) fn weights(
    params: &Parameters,
    suffix: &str,
    points: usize,
    sweep: f64,
    weighted: bool,
    first_default: f64,
) -> Result<Vec<f32>> {
    let active = |name: &str| {
        let name = format!("{name}{suffix}");
        params
            .is_active(&name)
            .then(|| params.number(&name))
            .flatten()
    };
    let mut weights = vec![1.0; points];
    if weighted {
        if active("sa").is_some()
            || params
                .text(&format!("wtfile{suffix}"))
                .is_some_and(|file| !matches!(file, "" | "noCtScaling"))
        {
            bail!("Sampling-window and external weight files are pending");
        }
        let lb =
            active("lb").unwrap_or_default().clamp(-1.0e6, 1.0e6) / (VNMR_WEIGHT_FACTOR * sweep);
        let gaussian = active("gf").map(|gf| {
            if gf == 0.0 {
                0.1
            } else {
                gf.clamp(-1000.0, 1000.0)
            }
        });
        let center = active("gfs").map_or(0.0, |shift| {
            (sweep * shift.clamp(-1000.0, 1000.0))
                .clamp(0.0, (points - 1) as f64)
                .trunc()
        });
        let additive = active("awc").unwrap_or_default();
        let mut sine = active("sb").map(|duration| {
            let magnitude = duration.abs();
            let width = if magnitude > 1000.0 {
                1000.0
            } else {
                magnitude.max(1.0 / sweep)
            };
            let step = std::f64::consts::FRAC_PI_2 / (sweep * width);
            let phase = -std::f64::consts::FRAC_PI_2
                * active("sbs").unwrap_or_default().clamp(-1000.0, 1000.0)
                / width;
            let angle = if (0.0..std::f64::consts::PI).contains(&phase) {
                phase
            } else {
                0.0
            };
            (step, phase, angle, angle.sin(), duration < 0.0)
        });
        for (i, weight) in weights.iter_mut().enumerate() {
            let i = i as f64;
            let gaussian = gaussian.map_or(1.0, |gf| {
                legacy_weight_exp(-((i - center) / (sweep * gf)).powi(2))
            });
            let bell = sine
                .as_mut()
                .map_or(1.0, |(step, phase, angle, magnitude, square)| {
                    let current = *magnitude;
                    *magnitude = if *phase > 0.0 && *phase < std::f64::consts::PI {
                        *angle += *step;
                        angle.sin().powi(if *square { 2 } else { 1 })
                    } else {
                        0.0
                    };
                    *phase += *step;
                    current
                });
            *weight = ((bell * legacy_weight_exp(-i * lb) + additive) * gaussian).max(0.0) as f32;
        }
        let maximum = weights.iter().copied().fold(0.0_f32, f32::max);
        if maximum > 0.0 {
            for weight in &mut weights {
                *weight /= maximum;
            }
        }
    }
    weights[0] *= active("fpmult").unwrap_or(first_default) as f32;
    Ok(weights)
}

fn phase_correction(params: &Parameters, zero: &str, first: &str, points: usize) -> Vec<Complex32> {
    let zero = params.number(zero).unwrap_or_default();
    let first = params.number(first).unwrap_or_default();
    (0..points)
        .map(|index| {
            let fraction = index as f64 / (points - 1) as f64;
            Complex32::from_polar(1.0, -(zero + first * (1.0 - fraction)).to_radians() as f32)
        })
        .collect()
}

impl Spectrum {
    pub(crate) fn from_reduced_plane(
        plane: crate::three_d::Plane,
        data: &crate::three_d::SelectedPlane,
        reversed: bool,
    ) -> Result<Self> {
        let [first, second, _] = plane.axes();
        let [across, down] = data.dimensions;
        let (x, y, sizes) = if reversed {
            (first, second, [across, down])
        } else {
            (second, first, [down, across])
        };
        let parameters = &data.parameters;
        let f2 = FrequencyAxis::for_plane_axis(parameters, parameters, x, sizes[0])?;
        let f1 = FrequencyAxis::for_plane_axis(parameters, parameters, y, sizes[1])?;
        let mut samples = vec![[Complex32::default(); 2]; across * down];
        for a in 0..across {
            for b in 0..down {
                let index = if reversed {
                    a * down + b
                } else {
                    b * across + a
                };
                samples[index][0].re = data.samples[a * down + b];
            }
        }
        Ok(Self {
            points: samples,
            phase: sizes.map(|size| vec![Complex32::new(1.0, 0.0); size]),
            f2,
            f1,
            magnitude: false,
            plane_axes: Some([x, y]),
        })
    }

    pub(crate) fn axis_names(&self) -> [&'static str; 2] {
        self.plane_axes.map_or(["F2", "F1"], |axes| {
            axes.map(|axis| ["F1", "F2", "F3"][axis])
        })
    }

    pub(crate) fn display_axes(
        &mut self,
        acquired: &Parameters,
        display: &Parameters,
    ) -> Result<bool> {
        let (direct, indirect) = if let Some([x, y]) = self.plane_axes {
            (
                FrequencyAxis::for_plane_axis(acquired, display, x, self.f2.count)?,
                FrequencyAxis::for_plane_axis(acquired, display, y, self.f1.count)?,
            )
        } else {
            (
                FrequencyAxis::new(acquired, display, false, self.f2.count)?,
                FrequencyAxis::new(acquired, display, true, self.f1.count)?,
            )
        };
        let changed = direct != self.f2 || indirect != self.f1;
        self.f2 = direct;
        self.f1 = indirect;
        Ok(changed)
    }

    pub fn is_phase_sensitive(&self) -> bool {
        !self.magnitude
    }

    pub fn rotate(&mut self, degrees: f64) {
        let n1 = self.f1.count;
        let n2 = self.f2.count;
        // VNMR rotate shifts each F2 row by an integer number of points.
        let theta = degrees.to_radians();
        let step =
            (self.f1.sweep / (n1 - 1) as f64) * ((n2 - 1) as f64 / self.f2.sweep) * theta.sin()
                / theta.cos();
        let mut shift = -step * n1 as f64 / 2.0;
        let mut original = vec![[Complex32::default(); 2]; n2];
        for y in 0..n1 {
            let offset = shift.round() as isize;
            if offset != 0 {
                for (column, sample) in self.points.chunks_exact(n1).zip(&mut original) {
                    *sample = column[y];
                }
                for (x, column) in self.points.chunks_exact_mut(n1).enumerate() {
                    column[y] = x
                        .checked_add_signed(-offset)
                        .and_then(|source| original.get(source))
                        .copied()
                        .unwrap_or_default();
                }
            }
            shift += step;
        }
    }

    pub fn fold_j(&mut self) {
        let n1 = self.f1.count;
        for column in self.points.chunks_exact_mut(n1) {
            let (lower, upper) = column.split_at_mut(n1 / 2);
            for (first, second) in lower[1..].iter_mut().zip(upper.iter_mut().rev()) {
                let square = |[even, odd]: [Complex32; 2]| even.norm_sqr() + odd.norm_sqr();
                let a = square(*first);
                let b = square(*second);
                let (larger, ratio) = if a > b {
                    (first, b / a)
                } else if b > a {
                    (second, a / b)
                } else {
                    continue;
                };
                let amplitude = f64::from(ratio).sqrt() as f32;
                for component in larger {
                    *component *= amplitude;
                }
            }
        }
    }

    pub fn remove_spectral_drift(&mut self, along: Dimension, params: &Parameters) {
        let n1 = self.f1.count;
        let n2 = self.f2.count;
        self.phase = [
            phase_correction(params, "rp", "lp", n2),
            phase_correction(params, "rp1", "lp1", n1),
        ];
        let mode = params.text("dmg");
        let phase2 = mode.is_none_or(|mode| mode == "ph");
        let phase1 = params.text("dmg1").map_or(phase2, |mode| mode == "ph1");
        let (length, traces) = match along {
            Dimension::F1 => (n1, n2),
            Dimension::F2 => (n2, n1),
        };
        let coordinates = |trace, point| match along {
            Dimension::F1 => (trace, point),
            Dimension::F2 => (point, trace),
        };
        let phase = &self.phase;
        let rotation = |x: usize, y: usize| {
            [
                if phase2 {
                    phase[0][x]
                } else {
                    Complex32::new(1.0, 0.0)
                },
                if phase1 {
                    phase[1][y]
                } else {
                    Complex32::new(1.0, 0.0)
                },
            ]
        };
        let edge = (1 + 2 * (length / 40)).min(351);
        let mut phased = vec![[Complex32::default(); 2]; length];
        for trace in 0..traces {
            for (point, value) in phased.iter_mut().enumerate() {
                let (x, y) = coordinates(trace, point);
                *value = rotate_quadrature(self.points[x * n1 + y], rotation(x, y));
            }
            let mean = |values: &[[Complex32; 2]]| {
                values.iter().map(|[real, _]| real.re).sum::<f32>() / edge as f32
            };
            let left = mean(&phased[..edge]);
            let right = mean(&phased[length - edge..]);
            // VNMR fits the line through the averages of the two edge bands,
            // then applies the same level and tilt to all quadrature channels.
            let slope = (left - right) / (length - edge) as f32;
            let mut correction = -left - slope * (edge / 2) as f32;
            for (point, mut value) in phased.iter().copied().enumerate() {
                let (x, y) = coordinates(trace, point);
                for channel in &mut value {
                    channel.re += correction;
                    channel.im += correction;
                }
                self.points[x * n1 + y] =
                    rotate_quadrature(value, rotation(x, y).map(|phase| phase.conj()));
                correction += slope;
            }
        }
    }

    pub fn absorbed(&self, x: usize, y: usize) -> f32 {
        let [even, odd] = self.points[x * self.f1.count + y];
        if self.magnitude {
            return even.norm();
        }
        let f2 = self.phase[0][x];
        let f1 = self.phase[1][y];
        (Complex32::new((even * f2).re, (odd * f2).re) * f1).re
    }
}

fn rotate_quadrature([even, odd]: [Complex32; 2], [f2, f1]: [Complex32; 2]) -> [Complex32; 2] {
    let even = even * f2;
    let odd = odd * f2;
    [even * f1.re - odd * f1.im, even * f1.im + odd * f1.re]
}

#[cfg(test)]
pub(crate) fn verify_reference_grid(
    spectrum: &Spectrum,
    reference: &[u8],
    filename: &str,
    tolerance: f64,
) {
    let n1 = spectrum.f1.count;
    let n2 = spectrum.f2.count;
    let (stored, remainder) = reference[88..].as_chunks::<16>();
    assert_eq!(stored.len(), n1 * n2);
    assert!(remainder.is_empty());
    let mut total = 0.0;
    let mut error = 0.0;
    for (index, bytes) in stored.iter().enumerate() {
        let [a, b] = spectrum.points[(index % n2) * n1 + index / n2];
        let expected = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_be_bytes(*bytes));
        for (expected, actual) in expected.zip([a.re, a.im, b.re, b.im]) {
            total += f64::from(expected).powi(2);
            error += f64::from(expected - actual).powi(2);
        }
    }
    let relative = (error / total).sqrt();
    eprintln!(
        "{filename}: relative RMS error {relative:.3e} across {} quadrature points",
        n1 * n2
    );
    assert!(
        relative < tolerance,
        "{filename}: {relative:.3e} >= {tolerance:.3e}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn heteronuclear_display_uses_the_selected_reference_on_either_dimension() {
        let mut acquired = Parameters::default();
        for (name, value) in [
            ("sw", "16000"),
            ("sw1", "12000"),
            ("sfrq", "500"),
            ("dfrq", "125"),
            ("reffrq", "499"),
            ("reffrq1", "124"),
            ("seqfil", "gHSQCAD"),
        ] {
            acquired.set(name, value.into());
        }
        let mut display = Parameters::default();
        for (name, value) in [
            ("axis", "pd"),
            ("scalesw", "2"),
            ("downsamp", "4"),
            ("scalesw1", "0.5"),
            ("rfl", "1500"),
            ("rfp", "150"),
            ("rfl1", "700"),
            ("rfp1", "50"),
        ] {
            display.set(name, value.into());
        }
        let relative = |axis: FrequencyAxis, index, expected: f64| {
            assert!(
                (axis.at(index) - expected).abs() < 1e-10,
                "{} != {expected}",
                axis.at(index)
            );
        };
        relative(
            FrequencyAxis::new(&acquired, &display, false, 128).unwrap(),
            0.0,
            14650.0 / 998.0,
        );
        relative(
            FrequencyAxis::new(&acquired, &display, true, 64).unwrap(),
            32.0,
            5350.0 / 248.0,
        );
        display.set("axis", "pp".into());
        relative(
            FrequencyAxis::new(&acquired, &display, true, 64).unwrap(),
            32.0,
            5350.0 / 998.0,
        );
        display.set("axis", "1k".into());
        assert_eq!(
            FrequencyAxis::new(&acquired, &display, true, 64)
                .unwrap()
                .unit(),
            "kHz"
        );
        relative(
            FrequencyAxis::new(&acquired, &display, false, 128).unwrap(),
            0.0,
            14650.0 / 248.0,
        );
        relative(
            FrequencyAxis::new(&acquired, &display, true, 64).unwrap(),
            32.0,
            2.675,
        );
        display.set_active("scalesw1", false);
        relative(
            FrequencyAxis::new(&acquired, &display, true, 64).unwrap(),
            32.0,
            5.35,
        );
    }

    #[test]
    fn quadrupolar_processing_matches_original_vnmr() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/quadrupolar");
        for (case, paired) in [("mqmas-shear", true), ("stmas-whole", false)] {
            let dataset = Dataset::open(&fixture.join(format!("{case}.fid"))).unwrap();
            let options = Options {
                weighted: true,
                positive: Some(paired),
                ..Options::default()
            };
            let spectrum = transform(&dataset, &dataset.params, &options).unwrap();
            let reference = std::fs::read(fixture.join(format!("{case}.dat"))).unwrap();
            verify_reference_grid(&spectrum, &reference, case, 1e-5);
        }
    }

    #[test]
    fn j_resolved_rotate_and_fold_follow_the_vnmr_grid() {
        let axis = FrequencyAxis {
            count: 4,
            reference: 0.0,
            sweep: 2000.0,
            divisor: 1.0,
            display_scale: 1.0,
            unit: "Hz",
        };
        let mut spectrum = Spectrum {
            f1: axis.clone(),
            f2: axis,
            points: (1..=16)
                .map(|value| [Complex32::new(value as f32, 0.0), Complex32::default()])
                .collect(),
            phase: [Vec::new(), Vec::new()],
            magnitude: true,
            plane_axes: None,
        };
        spectrum.rotate(45.0);
        let rows = (0..4)
            .map(|y| (0..4).map(|x| spectrum.absorbed(x, y)).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                [9.0, 13.0, 0.0, 0.0],
                [6.0, 10.0, 14.0, 0.0],
                [3.0, 7.0, 11.0, 15.0],
                [0.0, 4.0, 8.0, 12.0],
            ]
        );
        spectrum.fold_j();
        for (x, magnitude) in [0.0, 4.0, 8.0, 0.0].into_iter().enumerate() {
            assert!((spectrum.absorbed(x, 1) - magnitude).abs() < 1e-6);
            assert!((spectrum.absorbed(x, 3) - magnitude).abs() < 1e-6);
            assert_eq!(spectrum.absorbed(x, 0), rows[0][x]);
            assert_eq!(spectrum.absorbed(x, 2), rows[2][x]);
        }
    }

    #[test]
    fn azithromycin_reference() {
        verify_azithromycin(false);
    }

    #[test]
    fn azithromycin_saved_forward_lp() {
        verify_azithromycin(true);
    }

    #[test]
    fn azithromycin_backward_and_autoregressive_lp() {
        let archive = "Azithromycin_gHSQCAD_01";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../src/craft/fidlib/Azithromycin/{archive}.fid"));
        let dataset = Dataset::open(&path).unwrap();
        for (mode, direction, method, expected) in [
            (
                "backward",
                "b",
                "lpfft",
                [-0.007982751, -0.0039649736, 0.00014079397, 0.000079073994],
            ),
            (
                "backward-ar",
                "b",
                "lparfft",
                [-0.010541186, -0.0021716903, -0.0047623008, -0.00030108177],
            ),
            (
                "forward-ar",
                "f",
                "lparfft",
                [-0.0079339165, -0.003927526, 0.0001390798, 0.000315798],
            ),
        ] {
            let mut params = dataset.params.clone();
            for (key, value) in [("lpopt1", direction), ("lpalg1", method), ("lpext1", "1")] {
                params.set(key, value.into());
            }
            if direction == "b" {
                for (key, value) in [("strtext1", "1"), ("strtlp1", "2"), ("lpnupts1", "63")] {
                    params.set(key, value.into());
                }
            }
            let spectrum = transform(
                &dataset,
                &params,
                &Options {
                    weighted: true,
                    archive_coefficients: true,
                    ..Options::default()
                },
            )
            .unwrap();
            let [a, b] = spectrum.points[718 * spectrum.f1.count + 689];
            for (actual, expected) in [a.re, a.im, b.re, b.im].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 1.0e-7,
                    "{mode}: {actual} vs VNMR {expected}"
                );
            }
            let tolerance = if method == "lpfft" { 6.0e-4 } else { 1.0e-4 };
            verify_full_grid(
                &spectrum,
                &format!("{archive}-wft2d-lp-{mode}.dat"),
                tolerance,
            );
        }
    }

    fn verify_azithromycin(linear_prediction: bool) {
        for (name, weighted) in [("gHSQCAD", true), ("zTOCSY", false)] {
            let weighted = weighted || linear_prediction;
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                "../src/craft/fidlib/Azithromycin/Azithromycin_{name}_01.fid"
            ));
            let dataset = Dataset::open(&path).unwrap();
            let mut params = dataset.params.clone();
            if !linear_prediction {
                params.set("proc1", "ft".into());
            }
            let spectrum = transform(
                &dataset,
                &params,
                &Options {
                    weighted,
                    archive_coefficients: true,
                    ..Options::default()
                },
            )
            .unwrap();
            assert_eq!([spectrum.f2.count, spectrum.f1.count], [1024, 2048]);
            let (y, reference): (usize, [f64; 4]) = if linear_prediction && name == "gHSQCAD" {
                (
                    689,
                    [-0.0088921152, -0.0043727430, 0.00024500355, 0.000066746463],
                )
            } else if linear_prediction {
                (614, [-2.8265326, -1.0596128, -0.06389967, 0.3053398])
            } else if weighted {
                (
                    689,
                    [-0.0079816831, -0.0039624982, 0.00014835941, 0.000082260805],
                )
            } else {
                (614, [-5.191053, 1.2720414, 0.23301782, 0.33455393])
            };
            let [a, b] = spectrum.points[718 * spectrum.f1.count + y];
            for (actual, expected) in [a.re, a.im, b.re, b.im].into_iter().zip(reference) {
                let tolerance = if linear_prediction {
                    0.000_010 * expected.abs().max(0.008)
                } else {
                    0.000_005 * expected.abs().max(0.001)
                };
                assert!(
                    (f64::from(actual) - expected).abs() < tolerance,
                    "{name}: {actual} vs VNMR {expected}"
                );
            }
            let mode = if linear_prediction {
                "wft2d-lp"
            } else if weighted {
                "wft2d"
            } else {
                "ft2d"
            };
            let tolerance = if linear_prediction && name == "gHSQCAD" {
                5.0e-4
            } else {
                3.0e-6
            };
            verify_full_grid(
                &spectrum,
                &format!("Azithromycin_{name}_01-{mode}.dat"),
                tolerance,
            );
        }
    }

    #[test]
    fn saved_fid_shifts_phase_and_dc_match_openvnmrj() {
        let dataset = Dataset::open(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../src/craft/fidlib/Azithromycin/Azithromycin_gHSQCAD_01.fid"),
        )
        .unwrap();
        for (reference, shifts, options, expected) in [
            (
                "paired-preprocess.dat",
                [3.0, 24.0, 78.25, -5.0, -37.0, 53.75],
                Options {
                    weighted: true,
                    positive: Some(true),
                    archive_coefficients: true,
                    direct_dc: Some(true),
                    indirect_dc: true,
                    ..Default::default()
                },
                [4.1047431e-5, -2.1903970e-5, -4.0906551e-4, 2.7066497e-5],
            ),
            (
                "paired-ntype.dat",
                [-8.0, -13.0, -34.5, 7.0, 27.5, -114.5],
                Options {
                    positive: Some(false),
                    ..Default::default()
                },
                [-1.8134141e-4, 2.8361313e-4, -1.0493959e-4, 2.1456664e-4],
            ),
        ] {
            let mut params = dataset.params.clone();
            params.set("proc1", "ft".into());
            for (name, value) in ["lsfid", "phfid", "lsfrq", "lsfid1", "phfid1", "lsfrq1"]
                .into_iter()
                .zip(shifts)
            {
                params.set(name, value.to_string());
            }
            let spectrum = transform(&dataset, &params, &options).unwrap();
            let [a, b] = spectrum.points[718 * spectrum.f1.count + 689];
            for (actual, expected) in [a.re, a.im, b.re, b.im].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 2e-8,
                    "{reference}: {actual} vs {expected}"
                );
            }
            verify_full_grid(&spectrum, reference, 5e-6);
        }
    }

    #[test]
    fn spectral_drift_along_both_dimensions_matches_openvnmrj() {
        let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../src/craft/fidlib/Azithromycin/Azithromycin_gHSQCAD_01.fid");
        let dataset = Dataset::open(&archive).unwrap();
        let mut params = dataset.params.clone();
        for (name, value) in [
            ("proc1", "ft"),
            ("rp", "-43.3"),
            ("lp", "28.4"),
            ("rp1", "22.1"),
            ("lp1", "-24.5"),
        ] {
            params.set(name, value.into());
        }
        for (axis, reference, expected) in [
            (
                Dimension::F1,
                "spectral-drift-f1.dat",
                [-0.0079592550, -0.0039584758, 0.00017590367, 0.000087200489],
            ),
            (
                Dimension::F2,
                "spectral-drift-f2.dat",
                [-0.0079640470, -0.0039593354, 0.00017001934, 0.000086145185],
            ),
        ] {
            let mut spectrum = transform(
                &dataset,
                &params,
                &Options {
                    weighted: true,
                    archive_coefficients: true,
                    ..Default::default()
                },
            )
            .unwrap();
            spectrum.remove_spectral_drift(axis, &params);
            let [a, b] = spectrum.points[718 * spectrum.f1.count + 689];
            for (actual, expected) in [a.re, a.im, b.re, b.im].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 2e-8,
                    "{reference}: {actual} vs {expected}"
                );
            }
            verify_full_grid(&spectrum, reference, 5e-6);
        }
    }

    fn verify_full_grid(spectrum: &Spectrum, filename: &str, tolerance: f64) {
        let Some(directory) = std::env::var_os("RUSTNMRJ_REFERENCE_2D") else {
            return;
        };
        let reference = std::fs::read(Path::new(&directory).join(filename)).unwrap();
        verify_reference_grid(spectrum, &reference, filename, tolerance);
    }
}
