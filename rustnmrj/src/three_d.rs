// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use anyhow::{Context, Result, bail, ensure};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    fmt::Write as _,
    io::{BufWriter, Write},
    path::Path,
};

use crate::fid::{Dataset, Parameters};

mod plane;
pub(crate) use plane::{Plane, SelectedPlane, extract_planes, select_plane};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndirectOrder {
    T1T2,
    T2T1,
}

impl IndirectOrder {
    pub(crate) fn from_experiment(params: &Parameters, requested: Option<&str>) -> Result<Self> {
        match (requested, params.text("array").unwrap_or_default()) {
            (Some("t1t2"), _) | (None, "phase,phase2" | "phase2" | "") => Ok(Self::T1T2),
            (Some("t2t1"), _) | (None, "phase2,phase" | "phase") => Ok(Self::T2T1),
            (Some(order), _) => bail!("Unknown 3D array order {order:?}"),
            (None, array) => bail!("Specify t1t2 or t2t1 for saved array {array:?}"),
        }
    }
}

pub(crate) struct Coefficients {
    // Each row pairs multipliers for real and imaginary direct-frequency
    // values. The four rows are interleaved as required by combinef3.
    rows: [Vec<[f64; 2]>; 4],
    precision: usize,
}

impl Coefficients {
    pub(crate) fn from_experiment(params: &Parameters, order: IndirectOrder) -> Result<Self> {
        // Each original axis has equal real- and imaginary-quadrature
        // lists, each with one complex multiplier per phase setting.
        let read_axis = |name| -> Result<(Vec<[f64; 2]>, bool)> {
            let source = params
                .text(name)
                .with_context(|| format!("Missing {name}"))?;
            let tokens: Vec<_> = source.split_whitespace().collect();
            ensure!(
                (4..=512).contains(&tokens.len()) && tokens.len().is_multiple_of(4),
                "Expected two quadrature halves in {name}"
            );
            let precision = tokens.iter().any(|value| value.len() > 2);
            let mut values = Vec::with_capacity(tokens.len());
            for token in tokens {
                let value: f64 = token
                    .parse()
                    .with_context(|| format!("Invalid {name} coefficient"))?;
                ensure!(value.is_finite(), "Invalid {name} coefficient");
                let value: f64 = format!("{value:.4}")
                    .parse()
                    .context("Round VNMR coefficient")?;
                values.push(value);
            }
            let half = values.len() / 2;
            for value in &mut values[half..] {
                *value = -*value;
            }
            Ok((values.as_chunks::<2>().0.to_vec(), precision))
        };

        let (f1, fine1) = read_axis("f1coef")?;
        let (f2, fine2) = read_axis("f2coef")?;
        let phases = [f1.len() / 2, f2.len() / 2];
        let count = phases[0] * phases[1];
        ensure!(
            count <= 32_767,
            "The 3D coefficient array exceeds the FID block limit"
        );
        let rows: [Vec<[f64; 2]>; 4] = std::array::from_fn(|quadrature| {
            (0..count)
                .map(|element| {
                    let (t1, t2) = match order {
                        IndirectOrder::T1T2 => (element / phases[1], element % phases[1]),
                        IndirectOrder::T2T1 => (element % phases[0], element / phases[0]),
                    };
                    let a = f1[t1 + (quadrature % 2) * phases[0]];
                    let b = f2[t2 + (quadrature / 2) * phases[1]];
                    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
                })
                .collect()
        });
        ensure!(
            rows.iter()
                .flatten()
                .flatten()
                .all(|value| (*value as f32).is_finite()),
            "3D coefficient exceeds the original float table range"
        );
        Ok(Self {
            rows,
            precision: if fine1 || fine2 { 4 } else { 0 },
        })
    }

    pub(crate) fn text(&self) -> String {
        let mut output = String::new();
        let mut tokens_in_group = 0;
        let mut column = 0;
        let precision = self.precision;
        let tokens_per_group = 2 * self.rows[0].len();
        for value in self.rows.iter().flatten().flatten().copied() {
            if column > 0 {
                output.push(' ');
            }
            let value = if precision == 0 && value == 0.0 {
                0.0
            } else {
                value
            };
            let rounded = vnmr_number(value);
            write!(output, "{rounded:.precision$}").expect("write to String");
            column += 1;
            if column == 8 {
                output.push('\n');
                column = 0;
                tokens_in_group += 8;
                if tokens_per_group > 8 && tokens_in_group >= tokens_per_group {
                    output.push('\n');
                    tokens_in_group = 0;
                }
            }
        }
        let identity = if precision == 0 {
            "1 0 0 0 0 0 1 0\n"
        } else {
            "1.0000 0.0000 0.0000 0.0000 0.0000 0.0000 1.0000 0.0000\n"
        };
        output.push_str(identity);
        output
    }

    // The original transform reads the saved decimal table as float.
    fn numeric_rows(&self) -> Result<[Vec<[f32; 2]>; 4]> {
        let mut rows = std::array::from_fn(|_| Vec::new());
        for (row, source) in rows.iter_mut().zip(&self.rows) {
            for weights in source {
                let mut pair = [0.0; 2];
                for (output, &weight) in pair.iter_mut().zip(weights) {
                    let value = vnmr_number(weight);
                    let value = if self.precision == 0 && value == 0.0 {
                        0.0
                    } else {
                        value
                    };
                    *output = format!("{value:.precision$}", precision = self.precision)
                        .parse()
                        .context("Read 3D coefficient precision")?;
                }
                row.push(pair);
            }
        }
        Ok(rows)
    }
}

fn accumulate_direct(
    weights: &[Vec<[f32; 2]>; 4],
    phase: usize,
    spectrum: &[Complex32],
    output: &mut [[f32; 4]],
) {
    for (row, weights) in weights.iter().enumerate() {
        let [real, imaginary] = weights[phase];
        for (point, direct) in output.iter_mut().zip(spectrum) {
            point[row] += real * direct.re;
            point[row] += imaginary * direct.im;
        }
    }
}

fn vnmr_number(value: f64) -> f64 {
    // MAGICAL stringifies numeric arguments to write with realString
    // (13 significant figures) before applying the selected file format.
    format!("{value:.12e}")
        .parse()
        .expect("finite 3D coefficient")
}

pub(crate) fn make_coefficient_file(
    params: &Parameters,
    requested: Option<&str>,
    output: &std::path::Path,
) -> Result<()> {
    use std::io::Write;
    let order = IndirectOrder::from_experiment(params, requested)?;
    let coefficients = Coefficients::from_experiment(params, order)?;
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(coefficients.text().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(output)
        .with_context(|| format!("Save 3D coefficients to {}", output.display()))?;
    Ok(())
}

// The complete layout is F2, F1, F3, then four hypercomplex lanes.
pub(crate) struct Volume {
    pub(crate) sizes: [usize; 3],
    phases: [[f64; 2]; 3],
    points: Vec<[f32; 4]>,
    rows: [Vec<[f32; 2]>; 4],
    raw_blocks: usize,
    raw_direct_bytes: usize,
    raw_dp_flag: usize,
}

#[derive(Clone, Copy)]
struct TransformPlan {
    acquired: [usize; 3],
    sizes: [usize; 3],
    phases: [[f64; 2]; 3],
    time_dc: [bool; 3],
    spectral_dc: [bool; 3],
    ntype: [bool; 2],
}

impl TransformPlan {
    fn from_dataset(dataset: &Dataset, current: &Parameters, phases: usize) -> Result<Self> {
        let header = &dataset.header;
        ensure!(
            !header.is_spectrum() && header.headers_per_block == 1,
            "3D Fourier processing requires raw VNMR FIDs with one block header"
        );
        let acquisition = &dataset.params;
        let direct = valid_count((header.elements / 2) as f64, "direct FID length")?;
        let [n1, n2, n3] = [
            count(acquisition, "dimension1", "ni")?,
            count(acquisition, "dimension2", "ni2")?,
            if let Some(dimension) = acquisition.number("dimension3") {
                valid_count(dimension, "dimension3")?
            } else {
                direct
            },
        ];
        ensure!(
            n3 == direct && header.elements.is_multiple_of(2),
            "Saved 3D FID length differs from the file header"
        );
        ensure!(
            acquisition.number("arraydim") == Some(header.blocks as f64)
                && acquisition.number("nf").unwrap_or(1.0) == header.traces_per_block as f64
                && header.trace_count() == (n1 * n2 * phases) as u64,
            "3D phase count, FID count and saved dimensions disagree"
        );
        ensure!(
            current.text("pmode") == Some("full"),
            "3D Fourier processing requires full hypercomplex mode"
        );
        for flag in ["ptspec3d", "dcrmv"] {
            ensure!(
                !current
                    .text(flag)
                    .is_some_and(|mode| mode.contains(['y', 'Y'])),
                "3D processing option {flag} is pending"
            );
        }
        let mut sizes = [0; 3];
        let mut phases = [[0.0; 2]; 3];
        for (axis, (suffix, acquired)) in ["1", "2", ""].into_iter().zip([n1, n2, n3]).enumerate() {
            let fn_name = format!("fn{suffix}");
            let method = format!("proc{suffix}");
            let display = format!("dmg{suffix}");
            ensure!(
                current.text(&method).is_none_or(|value| value == "ft"),
                "3D processing requires {method}='ft'"
            );
            ensure!(
                current.text(&display).or_else(|| current.text("dmg")) == Some("ph"),
                "3D processing option {display} requires phased display"
            );
            for (value, parameter) in phases[axis].iter_mut().zip(["rp", "lp"]) {
                let key = format!("{parameter}{suffix}");
                if current.values(&key).is_some() {
                    *value = current
                        .number(&key)
                        .filter(|value| (*value as f32).is_finite())
                        .with_context(|| format!("Invalid saved 3D phase {key}"))?;
                }
            }
            for parameter in ["lsfid", "phfid", "lsfrq"] {
                let key = format!("{parameter}{suffix}");
                ensure!(
                    current.number(&key).unwrap_or_default() == 0.0,
                    "3D processing option {key} is pending"
                );
            }
            for parameter in ["sa", "ssfilter"] {
                let key = format!("{parameter}{suffix}");
                ensure!(
                    !current.is_active(&key),
                    "3D processing option {key} is pending"
                );
            }
            let weighting = format!("wtfile{suffix}");
            ensure!(
                current.text(&weighting).is_none_or(str::is_empty),
                "3D processing option {weighting} is pending"
            );
            let size = if current.is_active(&fn_name) {
                let value = current
                    .number(&fn_name)
                    .with_context(|| format!("Invalid {fn_name}"))?;
                ensure!(
                    (32.0..=4096.0).contains(&value)
                        && value.fract() == 0.0
                        && (value as usize).is_power_of_two(),
                    "{fn_name} must be a power of two from 32 to 4096"
                );
                value as usize / 2
            } else {
                acquired.next_power_of_two()
            };
            ensure!(
                (16..=2048).contains(&size),
                "3D processing needs an active {fn_name} for this dataset"
            );
            ensure!(
                size >= acquired,
                "3D processing currently requires zero filling or the full length in {fn_name}"
            );
            sizes[axis] = size;
        }
        ensure!(
            sizes.iter().product::<usize>() <= 8 * 1024 * 1024,
            "Requested 3D processing exceeds 8 million hypercomplex points"
        );
        let read_dc = |name| {
            let flags = current.text(name).unwrap_or_default().as_bytes();
            [1, 2, 0].map(|dimension| matches!(flags.get(dimension), Some(b'y' | b'Y')))
        };
        let time_dc = read_dc("fiddc3d");
        let spectral_dc = read_dc("specdc3d");
        ensure!(
            time_dc
                .into_iter()
                .zip([n1, n2, n3])
                .all(|(active, points)| !active || points >= 16),
            "3D time-domain DC correction needs at least 16 acquired complex points on each active axis"
        );
        let mut modes = current.text("ntype3d").unwrap_or_default().chars();
        let mut ntype = [false; 2];
        for value in &mut ntype {
            *value = matches!(modes.next(), Some('y' | 'Y'));
        }
        Ok(Self {
            acquired: [n1, n2, n3],
            sizes,
            phases,
            time_dc,
            spectral_dc,
            ntype,
        })
    }
}

fn baseline(length: usize, sample: impl Fn(usize) -> f32) -> [f32; 2] {
    const MAX_SPEC_DCPTS: usize = 351;
    let edge = (1 + 2 * (length / 40)).min(MAX_SPEC_DCPTS);
    let spacing = length - edge;
    let average = |start| (start..start + edge).map(&sample).sum::<f32>() / edge as f32;
    let left = average(0);
    let right = average(spacing);
    let tilt = (left - right) / spacing as f32;
    [-left - tilt * (edge / 2) as f32, tilt]
}

pub(crate) fn phase_parameter(name: &str) -> bool {
    matches!(name.strip_suffix(['1', '2']).unwrap_or(name), "rp" | "lp")
}

fn phase_vector(points: usize, [zero, first]: [f64; 2]) -> Option<Vec<Complex32>> {
    if zero.abs() <= 0.005 && first.abs() <= 0.005 {
        return None;
    }
    Some(
        (0..points)
            .map(|point| {
                let fraction = point as f64 / (points - 1) as f64;
                let (sin, cos) = (zero + first * (1.0 - fraction)).to_radians().sin_cos();
                Complex32::new(cos as f32, -sin as f32)
            })
            .collect(),
    )
}

fn apply_phase(data: &mut [Complex32], phase: Option<&[Complex32]>) {
    if let Some(phase) = phase {
        for (value, &rotation) in data.iter_mut().zip(phase) {
            *value *= rotation;
        }
    }
}

pub(crate) fn apodization_parameter(name: &str) -> bool {
    let base = name.strip_suffix(['1', '2']).unwrap_or(name);
    matches!(
        base,
        "lb" | "sb" | "sbs" | "gf" | "gfs" | "awc" | "fpmult" | "wtfile" | "sa" | "sas"
    )
}

fn apodization(
    dataset: &Dataset,
    current: &Parameters,
    sizes: [usize; 3],
) -> Result<[Vec<f32>; 3]> {
    const S_DDR: u16 = 0x0080;
    let default_direct = if dataset.header.status & S_DDR != 0 {
        0.5
    } else {
        1.0
    };
    let mut windows = std::array::from_fn(|_| Vec::new());
    for (axis, (suffix, first)) in [("1", 0.5), ("2", 0.5), ("", default_direct)]
        .into_iter()
        .enumerate()
    {
        let weight = ["lb", "sb", "gf"]
            .into_iter()
            .any(|name| current.is_active(&format!("{name}{suffix}")));
        if !weight {
            windows[axis] = vec![1.0; sizes[axis]];
            continue;
        }
        let sweep_name = format!("sw{suffix}");
        let sweep = dataset
            .params
            .number(&sweep_name)
            .filter(|value| value.is_finite() && *value > 0.0)
            .with_context(|| format!("3D apodization requires positive {sweep_name}"))?;
        for name in ["lb", "sb", "sbs", "gf", "gfs", "awc", "fpmult"] {
            let name = format!("{name}{suffix}");
            ensure!(
                !current.is_active(&name) || current.number(&name).is_some_and(f64::is_finite),
                "Invalid saved 3D apodization parameter {name}"
            );
        }
        // set3dproc creates its window at the Fourier length and ft3d applies
        // the portion belonging to the acquired data before zero-filled FFT.
        let values = crate::two_d::weights(current, suffix, sizes[axis], sweep, true, first)?;
        ensure!(
            values.iter().all(|value| value.is_finite()),
            "Invalid 3D weight in {sweep_name}"
        );
        windows[axis] = values;
    }
    Ok(windows)
}

fn count(params: &Parameters, dimension: &str, fallback: &str) -> Result<usize> {
    let value = params
        .number(dimension)
        .or_else(|| params.number(fallback))
        .with_context(|| format!("Missing saved 3D dimension {dimension}"))?;
    valid_count(value, dimension)
}

fn valid_count(value: f64, dimension: &str) -> Result<usize> {
    ensure!(
        (8.0..=4096.0).contains(&value) && value.fract() == 0.0,
        "Invalid saved 3D dimension {dimension}"
    );
    Ok(value as usize)
}

impl Volume {
    pub(crate) fn transform(
        dataset: &Dataset,
        processing: &Parameters,
        requested: Option<&str>,
    ) -> Result<Self> {
        Self::transform_stages(dataset, processing, requested, &mut |_| {})
    }

    pub(crate) fn save_data(&self, destination: &Path, reduced: bool) -> Result<()> {
        let directory = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        let mut writer = BufWriter::new(file.as_file_mut());
        self.write_data(&mut writer, reduced)?;
        writer.flush()?;
        drop(writer);
        file.as_file().sync_all()?;
        file.persist_noclobber(destination)
            .with_context(|| format!("Save 3D data to {}", destination.display()))?;
        Ok(())
    }

    pub(crate) fn save_desktop(
        &self,
        destination: &Path,
        acquired: &[u8],
        current: &[u8],
    ) -> Result<std::path::PathBuf> {
        use crate::{fid, magic::Value};
        use std::collections::BTreeMap;
        let volume =
            fid::overlay_archive_records(&[], acquired, |_, group| matches!(group, 1 | 2 | 5))?;
        let volume = fid::overlay_archive_records(&volume, current, |name, group| {
            fid::processing_group(group)
                || apodization_parameter(name)
                || phase_parameter(name)
                || matches!(name, "fiddc3d" | "specdc3d")
        })?;
        let sizes = ["fn1", "fn2", "fn"].into_iter().zip(self.sizes);
        let edits = sizes
            .map(|(name, points)| (name.to_owned(), Value::Real((points * 2) as f64)))
            .collect::<BTreeMap<_, _>>();
        let sidecar = fid::edit_archive_parameters(volume, &edits, &BTreeMap::new(), false)?;

        std::fs::create_dir_all(destination)?;
        let data = destination.join("data");
        let staging = tempfile::Builder::new()
            .prefix(".vnmr-3d-data-")
            .tempdir_in(destination)?;
        self.save_data(&staging.path().join("data1"), true)?;
        let info = staging.path().join("info");
        std::fs::create_dir(&info)?;
        let mut procpar = std::fs::File::create(info.join("procpar3d"))?;
        procpar.write_all(&sidecar)?;
        procpar.sync_all()?;
        crate::archive::publish(staging.path(), &data, false)
            .with_context(|| format!("Publish VNMR 3D volume to {}", data.display()))?;
        Ok(data.join("data1"))
    }

    fn write_data(&self, output: &mut impl Write, reduced: bool) -> Result<()> {
        const FILE_VERSION: u16 = 0x101;
        const FULL_3D_SPECTRUM: u16 = 0x7bb;
        const REDUCED_3D_SPECTRUM: u16 = 0x78b;
        const PHASED_THREE_AXES: u32 = 0x901;
        const INFO_FORMAT_VERSION: u32 = 32;
        const HEADER_BYTES: usize = 104;
        const INTERFEROGRAM_COEFFICIENTS: [f32; 8] = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let [n1, n2, n3] = self.sizes;
        let lanes = if reduced { 1 } else { 4 };
        let points_per_trace = lanes * n3;
        let trace_bytes = points_per_trace * size_of::<f32>();
        let mut header = Vec::new();
        let push_size = |out: &mut Vec<u8>, value: usize| {
            out.extend_from_slice(&(value as u32).to_le_bytes());
        };
        for size in [n2, n1, points_per_trace, 4, trace_bytes, n1 * trace_bytes] {
            push_size(&mut header, size);
        }
        header.extend_from_slice(&FILE_VERSION.to_le_bytes());
        let status = if reduced {
            REDUCED_3D_SPECTRUM
        } else {
            FULL_3D_SPECTRUM
        };
        header.extend_from_slice(&status.to_le_bytes());
        for size in [0, n3, self.raw_direct_bytes, self.raw_dp_flag] {
            push_size(&mut header, size);
        }
        for axis in [2, 0, 1] {
            for phase in self.phases[axis] {
                header.extend_from_slice(&(phase as f32).to_le_bytes());
            }
        }
        let last_column = (0..n1).map(|f1| self.points[((n2 - 1) * n1 + f1) * n3 + n3 - 1]);
        let mut maximum = 0.0_f32;
        let mut minimum = 1.0e6_f32;
        // FT3D retains extrema from the last F1 column processed.
        for component in last_column
            .flat_map(|point| point.into_iter().take(lanes))
            .map(f32::abs)
        {
            if component > maximum {
                maximum = component;
            } else if component < minimum {
                minimum = component;
            }
        }
        header.extend_from_slice(&maximum.to_le_bytes());
        header.extend_from_slice(&minimum.to_le_bytes());
        let coefficient_bytes = (self.rows[0].len() + 1) * 8 * size_of::<f32>();
        for value in [
            PHASED_THREE_AXES as usize,
            INFO_FORMAT_VERSION as usize,
            coefficient_bytes,
            self.raw_blocks - 1,
            1,
            HEADER_BYTES + coefficient_bytes,
        ] {
            push_size(&mut header, value);
        }
        for coefficient in self
            .rows
            .iter()
            .flatten()
            .flatten()
            .copied()
            .chain(INTERFEROGRAM_COEFFICIENTS)
        {
            header.extend_from_slice(&coefficient.to_le_bytes());
        }
        header.resize(HEADER_BYTES + coefficient_bytes, 0);
        output.write_all(&header)?;
        for point in self.points.iter().flat_map(|point| &point[..lanes]) {
            output.write_all(&point.to_le_bytes())?;
        }
        Ok(())
    }

    fn transform_stages(
        dataset: &Dataset,
        processing: &Parameters,
        requested: Option<&str>,
        save_stage: &mut impl FnMut(&[[f32; 4]]),
    ) -> Result<Self> {
        let order = IndirectOrder::from_experiment(&dataset.params, requested)?;
        let rows = Coefficients::from_experiment(processing, order)?.numeric_rows()?;
        let phases = rows[0].len();
        ensure!(
            phases <= 64,
            "Dense 3D processing supports up to 64 phase FIDs per increment"
        );
        let plan = TransformPlan::from_dataset(dataset, processing, phases)?;
        let [n1, n2, n3] = plan.sizes;
        let windows = apodization(dataset, processing, plan.sizes)?;
        let phase_vectors = std::array::from_fn::<_, 3, _>(|axis| {
            phase_vector(plan.sizes[axis], plan.phases[axis])
        });
        let mut planner = FftPlanner::new();
        let f3 = planner.plan_fft_forward(n3);
        let mut scratch = vec![Complex32::default(); f3.get_inplace_scratch_len()];
        let mut points = vec![[0.0; 4]; n2 * n1 * n3];
        for t2 in 0..n2.min(plan.acquired[1]) {
            for t1 in 0..n1.min(plan.acquired[0]) {
                let first = (t2 * plan.acquired[0] + t1) * phases;
                let start = (t2 * n1 + t1) * n3;
                let combined = &mut points[start..start + n3];
                for phase in 0..phases {
                    let mut trace = dataset.trace((first + phase) as u64)?;
                    ensure!(
                        trace.transients > 0,
                        "3D FID {} has zero completed transients",
                        first + phase + 1
                    );
                    ensure!(
                        trace.acquired_lp.is_finite() && trace.acquired_lp.abs() <= 0.005,
                        "3D acquired first-order phase correction is pending"
                    );
                    let normalization =
                        2_f32.powi(i32::from(trace.scale.max(0))) / trace.transients as f32;
                    for sample in &mut trace.points {
                        *sample *= normalization;
                    }
                    if plan.time_dc[2] {
                        let count = trace.points.len() / 16;
                        let offset = trace
                            .points
                            .iter()
                            .copied()
                            .rev()
                            .take(count)
                            .sum::<Complex32>()
                            / count as f32;
                        for sample in &mut trace.points {
                            *sample -= offset;
                        }
                    }
                    for (sample, &weight) in trace.points.iter_mut().zip(&windows[2]) {
                        *sample *= weight;
                    }
                    trace.points.resize(n3, Complex32::default());
                    fft_centered(&mut trace.points, &f3, &mut scratch);
                    for sample in &mut trace.points {
                        *sample *= 5.0e-7;
                    }
                    apply_phase(&mut trace.points, phase_vectors[2].as_deref());
                    if plan.spectral_dc[2] {
                        let [mut offset, tilt] = baseline(n3, |index| trace.points[index].re);
                        for sample in &mut trace.points {
                            *sample += Complex32::new(offset, offset);
                            offset += tilt;
                        }
                    }
                    accumulate_direct(&rows, phase, &trace.points, combined);
                }
            }
        }
        save_stage(&points);
        for (axis, (lines, length, stride)) in
            [(n1, n2, n1 * n3), (n2, n1, n3)].into_iter().enumerate()
        {
            let fft = planner.plan_fft_forward(length);
            let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
            let mut trace = vec![Complex32::default(); length];
            let active_pairs = [0, 1].map(|first| {
                rows[first]
                    .iter()
                    .chain(&rows[first + 2])
                    .flatten()
                    .any(|value| value.abs() > 0.0005)
            });
            for line in 0..lines {
                for f3 in 0..n3 {
                    let start = if axis == 0 {
                        line * n3 + f3
                    } else {
                        line * n1 * n3 + f3
                    };
                    if plan.time_dc[1 - axis] {
                        let acquired = plan.acquired[1 - axis];
                        let count = acquired / 16;
                        let mut offsets = [0.0; 4];
                        for index in (acquired - count..acquired).rev() {
                            for (offset, sample) in
                                offsets.iter_mut().zip(points[start + index * stride])
                            {
                                *offset += sample;
                            }
                        }
                        offsets = offsets.map(|offset| offset / count as f32);
                        for point in points[start..].iter_mut().step_by(stride).take(acquired) {
                            for (sample, offset) in point.iter_mut().zip(offsets) {
                                *sample -= offset;
                            }
                        }
                    }
                    for (lane, active) in active_pairs.into_iter().enumerate() {
                        if axis == 0 && !active {
                            continue;
                        }
                        let negate = plan.ntype[1 - axis];
                        let column = points[start..].iter_mut().step_by(stride).take(length);
                        for ((point, sample), &weight) in
                            column.zip(&mut trace).zip(&windows[1 - axis])
                        {
                            if negate && lane == 1 {
                                point[1] = -point[1];
                            }
                            let imag = if negate && lane == 0 {
                                -point[2]
                            } else {
                                point[lane + 2]
                            };
                            *sample = Complex32::new(point[lane], imag) * weight;
                        }
                        fft_centered(&mut trace, &fft, &mut scratch);
                        apply_phase(&mut trace, phase_vectors[1 - axis].as_deref());
                        for (point, sample) in
                            points[start..].iter_mut().step_by(stride).zip(&trace)
                        {
                            point[lane] = sample.re;
                            point[lane + 2] = sample.im;
                        }
                    }
                    if plan.spectral_dc[1 - axis] {
                        let [mut offset, tilt] =
                            baseline(length, |index| points[start + index * stride][0]);
                        for point in points[start..].iter_mut().step_by(stride).take(length) {
                            for sample in point {
                                *sample += offset;
                            }
                            offset += tilt;
                        }
                    }
                    if axis == 0 {
                        for point in points[start..].iter_mut().step_by(stride).take(length) {
                            // The trailing identity row of make3dcoef interleaves the
                            // F2 real/imaginary pairs into the F1 interferogram.
                            point.swap(1, 2);
                        }
                    }
                }
            }
            save_stage(&points);
        }
        ensure!(
            points.iter().flatten().all(|point| point.is_finite()),
            "3D Fourier processing produced an invalid sample"
        );
        Ok(Self {
            sizes: plan.sizes,
            phases: plan.phases,
            points,
            rows,
            raw_blocks: dataset.header.trace_count() as usize,
            raw_direct_bytes: dataset.header.trace_bytes as usize,
            // S_32 is a status bit, distinct from the raw sample byte width.
            raw_dp_flag: usize::from(dataset.header.status & 4),
        })
    }
}

fn fft_centered(
    samples: &mut [Complex32],
    fft: &std::sync::Arc<dyn Fft<f32>>,
    scratch: &mut [Complex32],
) {
    fft.process_with_scratch(samples, scratch);
    samples.rotate_left(samples.len() / 2);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn input(weighted: bool) -> Parameters {
        let (f1, f2) = if weighted {
            (
                "0.25 -0.5 0.125 0.75 -0.4 0.3 0.2 -0.1",
                "-0.2 0.7 -0.1 0.35 0.75 0.2 0.1 -0.6",
            )
        } else {
            ("1 0 0 0 0 0 -1 0", "1 0 0 0 0 0 -1 0")
        };
        let mut params = Parameters::default();
        params.set("f1coef", f1.into());
        params.set("f2coef", f2.into());
        params
    }

    #[test]
    fn coefficient_files_match_original_macro_in_both_orders() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let tmp = tempfile::tempdir().unwrap();
        for (name, weighted) in [("states", false), ("weighted", true)] {
            let params = input(weighted);
            for order in ["t1t2", "t2t1"] {
                let output = tmp.path().join("coef");
                make_coefficient_file(&params, Some(order), &output).unwrap();
                let actual = fs::read_to_string(output).unwrap();
                let original =
                    fs::read_to_string(fixtures.join(format!("{name}-{order}.coef"))).unwrap();
                assert_eq!(actual, original, "{name} {order}");
            }
        }
    }

    #[test]
    fn dense_fourier_stages_match_the_original_controller_archive_order() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let dataset = Dataset::open(&base.join("dense.fid")).unwrap();
        for (name, current, order) in [
            ("states", dataset.params.clone(), "t1t2"),
            (
                "weighted",
                Parameters::open(&base.join("dense-weighted.procpar")).unwrap(),
                "t2t1",
            ),
        ] {
            let mut stage = ["f3", "f2", "f1"].into_iter();
            let volume = Volume::transform_stages(&dataset, &current, Some(order), &mut |points| {
                let dim = stage.next().unwrap();
                let file = fs::read(base.join(format!("dense-{name}-{dim}.data"))).unwrap();
                let mut data = original_data(&file);
                assert!(data.len() <= points.len() * 4);
                data.resize(points.len() * 4, 0.0);
                let error = relative_rms(points.as_flattened(), &data);
                eprintln!(
                    "{name} {dim} relative RMS {error:.4e} across {} values",
                    data.len()
                );
                assert!(
                    error < 1.0e-5,
                    "{name} {dim} relative RMS {error:e}, first Rust {:?}, original {:?}",
                    points[0],
                    &data[..4]
                );
            })
            .unwrap();
            assert!(stage.next().is_none());
            assert_eq!(volume.sizes, [16, 32, 32]);
            let output = tempfile::tempdir().unwrap();
            let target = output.path().join("data1");
            volume.save_data(&target, false).unwrap();
            assert!(volume.save_data(&target, false).is_err());
            let written = fs::read(target).unwrap();
            let original = fs::read(base.join(format!("dense-{name}-f1.data"))).unwrap();
            assert_eq!(written[..68], original[..68]);
            assert_eq!(written[76..260], original[76..260]);
            let samples = original_data(&written);
            assert_eq!(samples, volume.points.as_flattened());
            let reduced = output.path().join("reduced");
            volume.save_data(&reduced, true).unwrap();
            let written = fs::read(reduced).unwrap();
            let original = fs::read(base.join(format!("dense-{name}-reduced.data"))).unwrap();
            assert_eq!(written[..68], original[..68]);
            assert_eq!(written[76..260], original[76..260]);
            let samples = original_data(&written);
            let original = original_data(&original);
            assert_eq!(samples.len(), original.len());
            let error = relative_rms(&samples, &original);
            eprintln!(
                "{name} reduced relative RMS {error:.4e} across {} values",
                samples.len()
            );
            assert!(error < 1.0e-5);
        }
    }

    #[test]
    fn dense_apodization_matches_original_grids_in_all_three_dimensions() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let dataset = Dataset::open(&base.join("dense.fid")).unwrap();
        for (case, order) in [
            ("apodized-states", "t1t2"),
            ("apodized-coefficients", "t2t1"),
            ("apodized-limits", "t1t2"),
        ] {
            let current = Parameters::open(&base.join(format!("{case}.procpar"))).unwrap();
            let mut stage = ["f3", "f2", "f1"].into_iter();
            Volume::transform_stages(&dataset, &current, Some(order), &mut |points| {
                let dim = stage.next().unwrap();
                let file = fs::read(base.join(format!("{case}-{dim}.data"))).unwrap();
                let mut original = original_data(&file);
                assert!(original.len() <= points.len() * 4);
                original.resize(points.len() * 4, 0.0);
                let error = relative_rms(points.as_flattened(), &original);
                eprintln!(
                    "{case} {dim} relative RMS {error:.4e} across {} values",
                    original.len()
                );
                assert!(error < 1e-5, "{case} {dim}: relative RMS {error:e}");
            })
            .unwrap();
            assert!(stage.next().is_none());
        }
    }

    #[test]
    fn saved_three_axis_phase_matches_original_grids_and_header() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let dataset = Dataset::open(&base.join("dense.fid")).unwrap();
        for (case, order) in [("phased-states", "t1t2"), ("phased-coefficients", "t2t1")] {
            let current = Parameters::open(&base.join(format!("{case}.procpar"))).unwrap();
            let mut stage = ["f3", "f2", "f1"].into_iter();
            let volume = Volume::transform_stages(&dataset, &current, Some(order), &mut |points| {
                let dim = stage.next().unwrap();
                let file = fs::read(base.join(format!("{case}-{dim}.data"))).unwrap();
                let mut original = original_data(&file);
                assert!(original.len() <= points.len() * 4);
                original.resize(points.len() * 4, 0.0);
                let error = relative_rms(points.as_flattened(), &original);
                eprintln!(
                    "{case} {dim} relative RMS {error:.4e} across {} values",
                    original.len()
                );
                assert!(error < 1e-5, "{case} {dim}: relative RMS {error:e}");
            })
            .unwrap();
            assert!(stage.next().is_none());
            let mut written = Vec::new();
            volume.write_data(&mut written, false).unwrap();
            let original = fs::read(base.join(format!("{case}-f1.data"))).unwrap();
            assert_eq!(written[44..68], original[44..68], "{case} phase metadata");
        }
    }

    #[test]
    fn three_axis_time_and_frequency_dc_match_original_grids() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let dataset = Dataset::open(&base.join("dc.fid")).unwrap();
        for (case, order, current) in [
            ("dc-states", "t1t2", dataset.params.clone()),
            (
                "dc-coefficients",
                "t2t1",
                Parameters::open(&base.join("dc-coefficients.procpar")).unwrap(),
            ),
            (
                "dc-mixed",
                "t1t2",
                Parameters::open(&base.join("dc-mixed.procpar")).unwrap(),
            ),
        ] {
            let mut stage = ["f3", "f2", "f1"].into_iter();
            Volume::transform_stages(&dataset, &current, Some(order), &mut |points| {
                let dim = stage.next().unwrap();
                let file = fs::read(base.join(format!("{case}-{dim}.data"))).unwrap();
                let mut original = original_data(&file);
                assert!(original.len() <= points.len() * 4);
                original.resize(points.len() * 4, 0.0);
                let error = relative_rms(points.as_flattened(), &original);
                eprintln!(
                    "{case} {dim} relative RMS {error:.4e} across {} values",
                    original.len()
                );
                assert!(error < 1e-5, "{case} {dim}: relative RMS {error:e}");
            })
            .unwrap();
            assert!(stage.next().is_none());
        }
        let short = Dataset::open(&base.join("dense.fid")).unwrap();
        let mut params = short.params.clone();
        params.set("fiddc3d", "nyn".into());
        let error = Volume::transform(&short, &params, None).err().unwrap();
        assert!(format!("{error:#}").contains("at least 16 acquired complex points"));
    }

    fn relative_rms(actual: &[f32], expected: &[f32]) -> f64 {
        let [error, power] =
            actual
                .iter()
                .zip(expected)
                .fold([0.0, 0.0], |[error, power], (&native, &original)| {
                    [
                        error + f64::from(native - original).powi(2),
                        power + f64::from(original).powi(2),
                    ]
                });
        (error / power).sqrt()
    }

    fn original_data(bytes: &[u8]) -> Vec<f32> {
        let offset = u32::from_le_bytes(bytes[96..100].try_into().unwrap()) as usize;
        bytes[offset..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&point| f32::from_le_bytes(point))
            .collect()
    }

    #[test]
    fn verifies_short_raw_fids_and_rejects_unverified_truncation() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let source = Dataset::open(&base.join("dense-short.fid")).unwrap();
        let volume = Volume::transform(&source, &source.params, None).unwrap();
        let mut bytes = Vec::new();
        volume.write_data(&mut bytes, false).unwrap();
        let original = fs::read(base.join("dense-short-full.data")).unwrap();
        assert_eq!(bytes[..68], original[..68]);
        let samples = original_data(&bytes);
        let expected = original_data(&original);
        assert_eq!(samples.len(), expected.len());
        let error = relative_rms(&samples, &expected);
        eprintln!(
            "16-bit full relative RMS {error:.4e} across {} values",
            samples.len()
        );
        assert!(error < 1.0e-5);
        let mut processing = source.params.clone();
        processing.set("fn", "32".into());
        let error = Volume::transform(&source, &processing, None).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("requires zero filling or the full length")
        );
    }

    #[test]
    fn rejects_coefficient_products_outside_the_original_float_range() {
        let mut params = input(true);
        params.set("f1coef", "1e21 0 1e21 0 1e21 0 1e21 0".into());
        params.set("f2coef", "1e21 0 1e21 0 1e21 0 1e21 0".into());
        let error = Coefficients::from_experiment(&params, IndirectOrder::T1T2)
            .err()
            .unwrap();
        assert!(error.to_string().contains("float table range"));
    }

    #[test]
    fn direct_spectra_combine_like_original_3d_processing() {
        let spectra: Vec<Vec<Complex32>> = (1..=4)
            .map(|fid| {
                (0..3)
                    .map(|point| {
                        Complex32::new(
                            2.25 * fid as f32 + point as f32,
                            -0.75 * fid as f32 + 2.0 * point as f32,
                        )
                    })
                    .collect()
            })
            .collect::<Vec<_>>();
        let coefficients =
            Coefficients::from_experiment(&input(true), IndirectOrder::T1T2).unwrap();
        let mut actual = vec![[0.0; 4]; 3];
        let rows = coefficients.numeric_rows().unwrap();
        for (phase, spectrum) in spectra.iter().enumerate() {
            accumulate_direct(&rows, phase, spectrum, &mut actual);
        }
        let original = include_str!("../tests/fixtures/three-d/weighted-combine.dat")
            .split_whitespace()
            .map(|point| point.parse::<f32>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(actual.len() * 4, original.len());
        for (&actual, &original) in actual.as_flattened().iter().zip(&original) {
            assert!((actual - original).abs() <= 6e-7, "{actual} != {original}");
        }
    }
}
