// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::startup::Startup;
use super::{
    AcquisitionDecoupling, CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN,
    TICKS_2US, binary_table, cpm, delay_ticks, observe_phase, qmas, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::fmt::Write;

#[path = "pboxpulse/r2inv.rs"]
mod r2inv;
pub(super) use r2inv::RotationalResonance;
#[path = "pboxpulse/pboxonepul.rs"]
mod pboxonepul;
pub(in super::super) use pboxonepul::PboxOnepul;

#[path = "pboxpulse/fsredor.rs"]
mod fsredor;
pub(super) use fsredor::FrequencySelective;

#[path = "pboxpulse/jmasxy.rs"]
mod jmasxy;
pub(super) use jmasxy::{JmasXy, Settings as JmasXySettings};

const STEPSIZE: f64 = 0.2e-6;
const ATTENUATOR_TICKS: u64 = 4;
const ATTENUATOR_SETTLE: u64 = 240;
const SHAPE_UNBLANK: u64 = 160;
const RECOVERY_DELAY: u64 = 16_000;
const AMPLIFIER: [u32; 2] = [0x0802_9029, 0x0802_8028];
const OBSERVE_READY: u32 = 0x0803_9039;
const OBSERVE_BLANK: u32 = 0x0802_f000;
const OBSERVE_POST: u32 = 0x0800_9000;
const PHASE_CYCLE: [u32; 4] = [0, 2, 1, 3];

struct CalibratedShape {
    words: Vec<u32>,
    state: u32,
    width: u64,
    fine: u32,
    coarse: f64,
    nominal: f64,
}

struct Rsnob {
    nominal: f64,
    width: f64,
    offset: f64,
    phase: f64,
    fine: f64,
    coarse: f64,
}

impl Rsnob {
    fn parameter(
        params: &Parameters,
        suffix: &str,
        field: &str,
        min: f64,
        max: f64,
    ) -> Result<f64> {
        Self::group_parameter(params, &format!("X{suffix}"), field, min, max)
    }

    fn group_parameter(
        params: &Parameters,
        group: &str,
        field: &str,
        min: f64,
        max: f64,
    ) -> Result<f64> {
        let name = format!("{field}{group}");
        let value = params
            .number(&name)
            .with_context(|| format!("Missing 400-MR shaped pulse {name}"))?;
        ensure!(
            (min..=max).contains(&value),
            "400-MR shaped pulse {name} is outside {min}–{max}"
        );
        Ok(value)
    }

    fn offset_phase(params: &Parameters, suffix: &str) -> Result<[f64; 2]> {
        let bounded = |field, min, max| Self::parameter(params, suffix, field, min, max);
        Ok([
            rounded_hundredth(bounded("of", -50_000.0, 50_000.0)?),
            rounded_hundredth(bounded("ph", -360.0, 360.0)?),
        ])
    }

    fn modulation(params: &Parameters, suffix: &str) -> Result<[f64; 2]> {
        Self::group_modulation(params, &format!("X{suffix}"))
    }

    fn group_modulation(params: &Parameters, group: &str) -> Result<[f64; 2]> {
        ensure!(
            params.text(&format!("wv{group}")) == Some("rsnob"),
            "400-MR shaped pulse currently generates the r-SNOB waveform"
        );
        let status = Self::group_parameter(params, group, "st", 0.0, 1.0)?;
        ensure!(
            rounded_hundredth(status) == 0.5,
            "400-MR r-SNOB requires the saved refocusing status of 0.5"
        );
        let bounded = |field, min, max| Self::group_parameter(params, group, field, min, max);
        Ok([
            rounded_hundredth(bounded("of", -50_000.0, 50_000.0)?),
            rounded_hundredth(bounded("ph", -360.0, 360.0)?),
        ])
    }

    fn read(params: &Parameters, suffix: &str) -> Result<Self> {
        Self::read_group(params, &format!("X{suffix}"))
    }

    fn read_group(params: &Parameters, group: &str) -> Result<Self> {
        let bounded = |field, min, max| Self::group_parameter(params, group, field, min, max);
        let [offset, phase] = Self::group_modulation(params, group)?;
        let scale = if params.is_pulse(&format!("pw{group}")) {
            1e-6
        } else {
            1.0
        };
        let nominal = bounded("pw", 10e-6 / scale, 0.05 / scale)? * scale;
        Ok(Self {
            nominal,
            width: rounded_width(nominal),
            offset,
            phase,
            fine: bounded("a", 0.01, 4095.0)?,
            coarse: bounded("db", -16.0, 63.0)?,
        })
    }
}

impl CalibratedShape {
    fn read(params: &Parameters, suffix: &str) -> Result<Self> {
        let spec = Rsnob::read(params, suffix)?;
        saved_rate(params)?;
        let text = rsnob(spec.width, spec.offset, spec.phase);
        Self::generated(&text, spec.nominal, spec.coarse, spec.fine)
    }

    fn generated(text: &str, nominal: f64, coarse: f64, fine: f64) -> Result<Self> {
        let (state, width, words) = super::super::pattern::generated_rf("r-SNOB", text, nominal)?;
        Ok(Self {
            words,
            state,
            width,
            fine: (fine * (65535.0 / 4095.0)) as u32,
            coarse,
            nominal,
        })
    }

    fn ticks(&self) -> u64 {
        ATTENUATOR_TICKS + ATTENUATOR_SETTLE + SHAPE_UNBLANK + self.width
    }

    fn settle(&self, fifo: &mut Fifo, coarse: u32) {
        fifo.pending
            .extend([OBSERVE_BLANK, coarse, 0x1c00_0000 | self.fine]);
    }

    fn play(&self, fifo: &mut Fifo, id: u32, phase: u32, rotor: [u64; 2]) {
        observe_phase(fifo, phase);
        fifo.delay(ATTENUATOR_SETTLE);
        fifo.pending.push(AMPLIFIER[0]);
        fifo.delay(rotor[0]);
        fifo.delay(SHAPE_UNBLANK);
        fifo.pending.push(OBSERVE_READY);
        observe_phase(fifo, phase);
        fifo.pending.extend([0x0800_6006, 0x0400_0000 | self.state]);
        fifo.flush();
        fifo.code.extend([0xacd0_0008, id]);
        fifo.pending
            .extend([0x0800_6000, 0x1000_0000, 0x1800_ffff, OBSERVE_POST]);
        fifo.delay(rotor[1]);
        fifo.pending.push(AMPLIFIER[0]);
    }

    fn intervals(&self, rotor: [u64; 2]) -> [u64; 6] {
        [
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
            rotor[0],
            SHAPE_UNBLANK,
            self.width,
            rotor[1],
        ]
    }

    fn record(&self, id: u32) -> Record {
        super::super::pattern::record(id, self.words.clone())
    }
}

fn saved_rate(params: &Parameters) -> Result<f64> {
    let rate = params
        .number("srate")
        .context("Missing 400-MR shaped-pulse spin rate")?;
    ensure!(
        (500.0..=80_000.0).contains(&rate),
        "400-MR shaped-pulse spin rate must be 500–80,000 Hz"
    );
    Ok(rate)
}

pub(super) struct ShapedOnepul {
    pulse: CalibratedShape,
    excite_coarse: f64,
}

impl ShapedOnepul {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        Ok(Self {
            pulse: CalibratedShape::read(params, "shp1")?,
            excite_coarse: params.number("tpwr").context("Missing 400-MR tpwr")?,
        })
    }

    fn pattern_id(scan: &Onepul) -> u32 {
        1 + u32::from(matches!(
            scan.decoupling,
            AcquisitionDecoupling::PhaseModulated(_)
        ))
    }

    pub(super) fn pattern(&self, scan: &Onepul) -> Record {
        self.pulse.record(Self::pattern_id(scan))
    }

    pub(super) fn ticks(&self) -> u64 {
        self.pulse.ticks() + ATTENUATOR_TICKS + RECOVERY_DELAY
    }

    pub(super) fn duty_ticks(&self, decoupling_enabled: bool) -> u64 {
        if decoupling_enabled {
            self.ticks()
        } else {
            self.pulse.width
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup =
            startup.context("Use 400-MR site settings for shaped pulse power validation")?;
        let waveform_power = startup.channels[0].coarse_word(self.pulse.coarse)?;
        let excite_power = startup.channels[0].coarse_word(self.excite_coarse)?;
        table(fifo, 2, &PHASE_CYCLE);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        binary_table(fifo, 0, 4, 0);
        let setup = self.pulse.intervals([0, 0]);
        let recovery = [ATTENUATOR_TICKS, RECOVERY_DELAY, scan.observe_width];
        let sampling = [
            scan.receiver_delay,
            scan.acquisition_delay,
            scan.acquisition,
        ];
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | self.pulse.fine, AMPLIFIER[0]]);
                scan.probe_trigger(fifo);
                self.pulse.settle(fifo, waveform_power);
                self.pulse.play(fifo, Self::pattern_id(scan), 0, [0, 0]);
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                observe_phase(fifo, 1);
                fifo.pending
                    .extend([excite_power, 0x1c00_0000 | scan.observe_power]);
                fifo.delay(RECOVERY_DELAY);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, scan.observe_width, OBSERVE_POST);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(AMPLIFIER[1]);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                    fifo.delay(ticks);
                }
                transfers::start(&scan.decoupling, fifo, 1, scan.scans);
                let programmed =
                    matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_));
                if !programmed {
                    for ticks in setup {
                        fifo.delay(ticks);
                    }
                }
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                let mut delays = Vec::from(recovery);
                delays.extend(sampling);
                if programmed {
                    delays.extend(setup);
                }
                transfers::stop(&scan.decoupling, fifo, 1, &delays);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => table(fifo, 1, &PHASE_CYCLE),
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US].into_iter().chain(setup) {
                    fifo.delay(ticks);
                }
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                for ticks in recovery {
                    fifo.delay(ticks);
                }
                fifo.delay(scan.receiver_delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                }
            }
        }
        Ok(())
    }
}

fn rounded_width(seconds: f64) -> f64 {
    (seconds * 1e7).round_ties_even() / 1e7
}

pub(super) fn cpmg_refocusing(params: &Parameters, width: f64) -> Result<(u32, u64, Vec<u32>)> {
    saved_rate(params)?;
    ensure!(
        width >= 0.4e-6,
        "400-MR shaped CPMG refocusing requires at least two waveform states"
    );
    let nominal = rounded_width(width);
    let waveform = match params.text("wvXshp1") {
        Some("rsnob") => {
            let [offset, phase] = Rsnob::modulation(params, "shp1")?;
            rsnob(nominal, offset, phase)
        }
        Some("wurst180" | "wurst2i") => {
            let [offset, phase] = Rsnob::offset_phase(params, "shp1")?;
            let status = rounded_hundredth(Rsnob::parameter(params, "shp1", "st", 0.0, 1.0)?);
            let mode = if params.text("wvXshp1") == Some("wurst180") {
                Wurst::Linear
            } else {
                Wurst::CosineSquared
            };
            wurst(nominal, offset, phase, status, mode)?
        }
        wave => anyhow::bail!(
            "400-MR shaped CPMG needs rsnob, wurst180, or wurst2i (saved wvXshp1={wave:?})"
        ),
    };
    super::super::pattern::generated_rf("shaped CPMG", &waveform, width)
}

enum Wurst {
    Linear,
    CosineSquared,
}

fn wurst(width: f64, offset: f64, phase: f64, status: f64, mode: Wurst) -> Result<String> {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    let count = shape_states(width);
    let last = (count - 1) as f64;
    let indices = (0..count).map(|index| 1.0 - 2.0 * index as f64 / last);
    let power = match mode {
        Wurst::Linear => 40,
        Wurst::CosineSquared => 2,
    };
    // WURST parameters and phase formulas follow the OpenVnmrJ Pbox wave library.
    let amplitude = |position: f64| 1.0 - (FRAC_PI_2 * position).sin().powi(power);
    let peak = indices.clone().map(amplitude).fold(0.0, f64::max);
    ensure!(peak > 0.0, "400-MR WURST needs at least one nonzero sample");
    let bandwidth = match mode {
        Wurst::Linear => {
            let threshold = indices
                .clone()
                .position(|point| amplitude(point) >= 0.5)
                .context("400-MR WURST lacks a half-power point")?;
            40.0 / (0.5 - threshold as f64 / count as f64)
        }
        Wurst::CosineSquared => 20.0,
    };
    let pivot = if status < 0.5 { 1.0 } else { 0.5 };
    let shift = 360.0 * offset * STEPSIZE;
    let samples = indices.enumerate().map(|(index, position)| {
        let intrinsic = match mode {
            Wurst::Linear => -0.125 * TAU * bandwidth * position * position,
            Wurst::CosineSquared => {
                -bandwidth
                    * (17.0 + 24.0 * FRAC_PI_2.powi(2) * position * position
                        - 16.0 * (PI * position).cos()
                        - (TAU * position).cos())
                    / (24.0 * PI)
            }
        };
        let value = amplitude(position);
        let angle = if value == 0.0 {
            0.0
        } else {
            intrinsic.to_degrees() + phase + (index as f64 + 0.5 - count as f64 * pivot) * shift
        };
        (
            (1000.0 * angle).round_ties_even().rem_euclid(360_000.0) as u32,
            (1_024_000.0 * value / peak).round_ties_even() as u32,
        )
    });
    Ok(render_samples(samples))
}

pub(super) fn gaussian_inversion(width: f64, offset: f64) -> Result<(u32, u64, Vec<u32>)> {
    let nominal = rounded_width(width);
    let offset = (10.0 * offset).round_ties_even() / 10.0;
    let (states, step) = default_wave_grid(nominal, offset, 100.0, 100.0);
    let last = (states - 1) as f64;
    let positions = (0..states).map(|index| 1.0 - 2.0 * index as f64 / last);
    // gaus180 uses 1% truncation and its default inversion phase pivot.
    let amplitude = |position: f64| (0.01_f64.ln() * position * position).exp();
    let peak = positions.clone().map(amplitude).fold(0.0, f64::max);
    let shift = 360.0 * offset * step;
    let text = render_samples(positions.enumerate().map(|(index, value)| {
        let phase = (index as f64 + 0.5 - states as f64) * shift;
        (
            (1000.0 * phase).round_ties_even().rem_euclid(360_000.0) as u32,
            (1_024_000.0 * amplitude(value) / peak).round_ties_even() as u32,
        )
    }));
    super::super::pattern::generated_rf("gaus180", &text, width)
}

fn default_wave_grid(
    width: f64,
    offset: f64,
    default_states: f64,
    minimum_states: f64,
) -> (usize, f64) {
    const RESOLUTION: f64 = 0.05e-6;
    let minimum = (width * 360.0 * offset.abs() / 30.0).round() + minimum_states;
    let step = (width / default_states.max(minimum) / RESOLUTION).round() * RESOLUTION;
    let step = step.max(STEPSIZE);
    ((width / step).round() as usize, step)
}

fn rounded_hundredth(value: f64) -> f64 {
    (100.0 * value).round_ties_even() / 100.0
}

pub(crate) struct PboxRsnob {
    pub width: f64,
    pub offset: f64,
    pub phase: f64,
}

impl PboxRsnob {
    pub(in super::super) fn waveform(&self) -> String {
        rsnob(
            rounded_width(self.width),
            rounded_hundredth(self.offset),
            rounded_hundredth(self.phase),
        )
    }
}

fn rsnob_amplitudes(states: usize) -> Vec<f64> {
    // r-SNOB coefficients from OpenVnmrJ's common/wavelib/refocusing/rsnob.
    const COEFFICIENTS: [f64; 5] = [0.5, -1.1472, 0.5572, -0.0829, 0.0525];
    let last = (states - 1) as f64;
    (0..states)
        .map(|index| {
            let angle = std::f64::consts::TAU * index as f64 / last;
            COEFFICIENTS
                .iter()
                .enumerate()
                .map(|(harmonic, coefficient)| coefficient * (harmonic as f64 * angle).cos())
                .sum::<f64>()
        })
        .collect()
}

fn rsnob(width: f64, offset: f64, initial_phase: f64) -> String {
    rsnob_wave(shape_states(width), STEPSIZE, offset, initial_phase)
}

fn shape_states(width: f64) -> usize {
    (width / STEPSIZE + 0.5).floor() as usize
}

fn rsnob_wave(states: usize, step_seconds: f64, offset: f64, initial_phase: f64) -> String {
    let amplitudes = rsnob_amplitudes(states);
    let last = (amplitudes.len() - 1) as f64;

    let maximum = amplitudes
        .iter()
        .map(|value| value.abs())
        .fold(0.0, f64::max);
    let step = 360.0 * offset * step_seconds;
    let samples = amplitudes
        .into_iter()
        .enumerate()
        .map(|(index, amplitude)| {
            let sign = if amplitude < 0.0 { 180.0 } else { 0.0 };
            let phase =
                (sign + initial_phase + (index as f64 - last / 2.0) * step).rem_euclid(360.0);
            let amplitude = 1024.0 * amplitude.abs() / maximum;
            (
                (1000.0 * phase).round_ties_even() as u32,
                (1000.0 * amplitude).round_ties_even() as u32,
            )
        });
    render_samples(samples)
}

fn render_samples(samples: impl IntoIterator<Item = (u32, u32)>) -> String {
    let mut text = String::new();
    let mut previous = None;
    let mut repeats = 0;
    let emit = |text: &mut String, (phase, amplitude): (u32, u32), repeats| {
        let phase = f64::from(phase) / 1000.0;
        let amplitude = f64::from(amplitude.saturating_sub(1000)) / 1000.0;
        writeln!(text, "{phase:.3} {amplitude:.3} {repeats}").unwrap();
    };
    for sample in samples {
        if let Some(prior) = previous
            && (prior != sample || repeats == 255)
        {
            emit(&mut text, prior, repeats);
            repeats = 0;
        }
        previous = Some(sample);
        repeats += 1;
    }
    if let Some(last) = previous {
        emit(&mut text, last, repeats);
    }
    text
}

pub(super) struct ShapedTwoPul {
    pulses: [CalibratedShape; 2],
    gap: u64,
}

impl ShapedTwoPul {
    pub(super) fn read(params: &Parameters, gap: f64) -> Result<Self> {
        ensure!(
            (0.0..=600.0).contains(&gap),
            "400-MR shaped-pulse separation is outside 0–600 seconds"
        );
        Ok(Self {
            pulses: [
                CalibratedShape::read(params, "shp1")?,
                CalibratedShape::read(params, "shp2")?,
            ],
            gap: delay_ticks((gap - 5e-6).max(0.0)),
        })
    }

    pub(super) fn patterns(&self, scan: &Onepul) -> [Record; 2] {
        let id = ShapedOnepul::pattern_id(scan);
        [self.pulses[0].record(id), self.pulses[1].record(id + 1)]
    }

    pub(super) fn ticks(&self) -> u64 {
        self.pulses.iter().map(CalibratedShape::ticks).sum::<u64>() + self.gap
    }

    pub(super) fn duty_ticks(&self, decoupling_enabled: bool) -> u64 {
        if decoupling_enabled {
            self.ticks()
        } else {
            self.pulses.iter().map(|pulse| pulse.width).sum()
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup =
            startup.context("Use 400-MR site settings for shaped pulse power validation")?;
        let coarse = [
            startup.channels[0].coarse_word(self.pulses[0].coarse)?,
            startup.channels[0].coarse_word(self.pulses[1].coarse)?,
        ];
        table(fifo, 2, &PHASE_CYCLE);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        binary_table(fifo, 0, 4, 0);
        let first = self.pulses[0].intervals([0, 0]);
        let second = self.pulses[1].intervals([0, 0]);
        let id = ShapedOnepul::pattern_id(scan);
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | self.pulses[0].fine, AMPLIFIER[0]]);
                scan.probe_trigger(fifo);
                self.pulses[0].settle(fifo, coarse[0]);
                self.pulses[0].play(fifo, id, 0, [0, 0]);
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                observe_phase(fifo, 1);
                fifo.pending.push(0x1c00_0000 | self.pulses[1].fine);
                fifo.delay(self.gap);
                self.pulses[1].settle(fifo, coarse[1]);
                self.pulses[1].play(fifo, id + 1, 1, [0, 0]);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(AMPLIFIER[1]);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                    fifo.delay(ticks);
                }
                transfers::start(&scan.decoupling, fifo, 1, scan.scans);
                let programmed = programmed(&scan.decoupling);
                if !programmed {
                    for ticks in first {
                        fifo.delay(ticks);
                    }
                }
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                let delays = first
                    .into_iter()
                    .filter(|_| programmed)
                    .chain([self.gap])
                    .chain(second)
                    .chain(receive_delays(scan))
                    .collect::<Vec<_>>();
                transfers::stop(&scan.decoupling, fifo, 1, &delays);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => table(fifo, 1, &PHASE_CYCLE),
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US].into_iter().chain(first) {
                    fifo.delay(ticks);
                }
                fifo.flush();
                table(fifo, 1, &PHASE_CYCLE);
                fifo.delay(self.gap);
                for ticks in second {
                    fifo.delay(ticks);
                }
                receive_other(scan, fifo, node, receive)?;
            }
        }
        Ok(())
    }
}

fn receive_delays(scan: &Onepul) -> [u64; 3] {
    [
        scan.receiver_delay,
        scan.acquisition_delay,
        scan.acquisition,
    ]
}

fn receive_other(
    scan: &Onepul,
    fifo: &mut Fifo,
    node: &str,
    receive: impl FnOnce(&mut Fifo) -> Result<()>,
) -> Result<()> {
    fifo.delay(scan.receiver_delay);
    if node == "ddr1" {
        fifo.flush();
        receive(fifo)?;
    } else {
        fifo.delay(scan.acquisition_delay);
        fifo.delay(scan.acquisition);
    }
    Ok(())
}

fn programmed(decoupling: &AcquisitionDecoupling) -> bool {
    matches!(decoupling, AcquisitionDecoupling::PhaseModulated(_))
}

fn rotor_half(width: f64, rate: f64) -> f64 {
    let period = delay_ticks(1.0 / rate) as f64 / super::super::CLOCK;
    let mut periods = ((width + 4.95e-6) / period) as u32;
    periods += periods % 2;
    let half = 0.5 * (f64::from(periods) * period - width - 5e-6);
    if half < 0.0 { half + period } else { half }
}

fn rotor_delays(half: f64) -> [u64; 2] {
    [
        delay_ticks((half - 2.5e-6).max(0.0)),
        delay_ticks(half + 2.5e-6),
    ]
}

pub(super) struct Refocused {
    pulse: CalibratedShape,
    rotor: [u64; 2],
    tau: [u64; 2],
    mix: AcquisitionDecoupling,
    initial_coarse: f64,
}

impl Refocused {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let pulse = CalibratedShape::read(params, "shp1")?;
        let half = rotor_half(pulse.nominal, saved_rate(params)?);
        let rotor = rotor_delays(half);
        let tau = |name: &str| -> Result<u64> {
            let mut value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR shaped refocusing {name}"))?;
            if params.is_pulse(name) {
                value *= 1e-6;
            }
            ensure!(
                (0.0..=0.05).contains(&value),
                "400-MR shaped refocusing {name} is outside 0–50 ms"
            );
            Ok(delay_ticks(value))
        };
        Ok(Self {
            pulse,
            rotor,
            tau: [tau("tau1")?, tau("tau2")?],
            mix: qmas::decoupling_on(params, "Hmix")?,
            initial_coarse: params.number("tpwr").context("Missing 400-MR tpwr")?,
        })
    }

    fn mix_id(scan: &Onepul) -> u32 {
        1 + u32::from(
            scan.contact
                .as_ref()
                .is_some_and(|contact| contact.ramp.is_some()),
        )
    }

    fn pulse_id(&self, scan: &Onepul) -> u32 {
        Self::mix_id(scan) + u32::from(programmed(&self.mix))
    }

    pub(super) fn acquisition_id(&self, scan: &Onepul) -> u32 {
        self.pulse_id(scan) + 1
    }

    pub(super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        match (&self.mix, node) {
            (_, "rf1") => Some(self.pulse.record(self.pulse_id(scan))),
            (AcquisitionDecoupling::PhaseModulated(program), "rf2") => {
                Some(program.record(Self::mix_id(scan)))
            }
            _ => None,
        }
    }

    pub(super) fn ticks(&self) -> u64 {
        ATTENUATOR_TICKS + self.pulse.ticks() + self.tau.into_iter().chain(self.rotor).sum::<u64>()
    }

    pub(super) fn mixing_rf(&self) -> bool {
        !matches!(self.mix, AcquisitionDecoupling::Cpm(cpm::Cpm::Off))
    }

    pub(super) fn duty_ticks(&self) -> u64 {
        if self.mixing_rf() {
            self.ticks()
        } else {
            self.pulse.width
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup =
            startup.context("Use 400-MR site settings for shaped refocusing power validation")?;
        let initial_power = startup.channels[0].coarse_word(self.initial_coarse)?;
        let shaped_power = startup.channels[0].coarse_word(self.pulse.coarse)?;
        let shape_phase = if let Some(contact) = &scan.contact {
            self.contact_prepare(scan, contact, fifo, node, initial_power);
            3
        } else {
            self.hard_prepare(scan, fifo, node, initial_power);
            1
        };
        let setup = self.pulse.intervals(self.rotor);
        match node {
            "rf1" => {
                fifo.delay(self.tau[0]);
                self.pulse.settle(fifo, shaped_power);
                fifo.flush();
                binary_table(fifo, shape_phase, 8, 204);
                self.pulse
                    .play(fifo, self.pulse_id(scan), shape_phase, self.rotor);
                fifo.delay(self.tau[1]);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                let id = Self::mix_id(scan);
                transfers::start(&self.mix, fifo, id, scan.scans);
                let program = programmed(&self.mix);
                if !program {
                    fifo.delay(self.tau[0]);
                    fifo.delay(ATTENUATOR_TICKS);
                }
                fifo.flush();
                binary_table(fifo, shape_phase, 8, 204);
                let delays = if program {
                    Vec::from([self.tau[0]])
                        .into_iter()
                        .chain(setup)
                        .chain([self.tau[1]])
                        .collect::<Vec<_>>()
                } else {
                    setup[1..]
                        .iter()
                        .copied()
                        .chain([self.tau[1]])
                        .collect::<Vec<_>>()
                };
                transfers::stop(&self.mix, fifo, id, &delays);
                let id = self.acquisition_id(scan);
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                transfers::stop(&scan.decoupling, fifo, id, &receive_delays(scan));
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => {
                fifo.flush();
                binary_table(fifo, shape_phase, 8, 204);
            }
            _ => {
                fifo.delay(self.tau[0]);
                fifo.delay(ATTENUATOR_TICKS);
                fifo.flush();
                binary_table(fifo, shape_phase, 8, 204);
                for ticks in setup[1..].iter().copied().chain([self.tau[1]]) {
                    fifo.delay(ticks);
                }
                receive_other(scan, fifo, node, receive)?;
            }
        }
        Ok(())
    }

    fn hard_prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, initial_power: u32) {
        table(fifo, 2, &[0, 1, 2, 3, 2, 3, 0, 1]);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        table(fifo, 0, &[0, 3, 0, 3, 2, 1, 2, 1]);
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending.extend([
                    initial_power,
                    0x1c00_0000 | scan.observe_power,
                    AMPLIFIER[0],
                ]);
                scan.probe_trigger(fifo);
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, scan.observe_width, OBSERVE_POST);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.delay(ATTENUATOR_TICKS);
                fifo.pending.push(AMPLIFIER[1]);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, scan.observe_width] {
                    fifo.delay(ticks);
                }
            }
            "lock1" => {}
            _ => {
                for ticks in [
                    ATTENUATOR_TICKS,
                    scan.d1,
                    TICKS_2US,
                    TICKS_2US,
                    scan.observe_width,
                ] {
                    fifo.delay(ticks);
                }
            }
        }
    }

    fn contact_prepare(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        initial_power: u32,
    ) {
        table(fifo, 4, &[0, 1, 2, 3, 2, 3, 0, 1]);
        fifo.code.extend([TASSIGN, 4, CTSS, PHASE_OPH]);
        table(fifo, 1, &[0, 3, 0, 3, 2, 1, 2, 1]);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        table(fifo, 0, &[2; 8]);
        match node {
            "rf1" => {
                fifo.pending.extend([
                    initial_power,
                    0x1c00_0000 | scan.observe_power,
                    AMPLIFIER[0],
                ]);
                scan.probe_trigger(fifo);
                fifo.delay(contact.proton_width);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.delay(ATTENUATOR_TICKS);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, AMPLIFIER[1]]);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                    fifo.delay(ticks);
                }
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
            }
            "lock1" => {}
            _ => {
                for ticks in [
                    ATTENUATOR_TICKS,
                    scan.d1,
                    TICKS_2US,
                    TICKS_2US,
                    contact.proton_width,
                ] {
                    fifo.delay(ticks);
                }
            }
        }
        fifo.flush();
        binary_table(fifo, 2, 8, 255);
        scan.contact_window(fifo, node, contact, [1, 2]);
    }
}

// Dual-band r-SNOB refocusing for the stock constant-time J-MAS sequence.
fn combined_rsnob(specs: [Rsnob; 2]) -> Result<CalibratedShape> {
    let coarse = specs[0].coarse.max(specs[1].coarse);
    let nominal = specs[0].nominal.max(specs[1].nominal);
    // OpenVnmrJ roundamp clips combined Pbox fine power to 1023 before rounding.
    let fine = specs
        .iter()
        .map(|spec| spec.fine * (2.303 * (spec.coarse - coarse) / 20.0).exp())
        .sum::<f64>()
        .min(1023.0)
        .round();
    let amplitudes = specs
        .each_ref()
        .map(|spec| rsnob_amplitudes(shape_states(spec.width)));
    let maximum = amplitudes
        .each_ref()
        .map(|samples| samples.iter().map(|value| value.abs()).fold(0.0, f64::max));
    let fields = amplitudes.each_ref().map(|samples| {
        let peak = samples.iter().map(|value| value.abs()).fold(0.0, f64::max);
        rounded_hundredth(0.5 * peak / (STEPSIZE * samples.iter().sum::<f64>()))
    });
    let total = amplitudes[0].len().max(amplitudes[1].len());
    let weights = [0, 1].map(|i| {
        let fraction = specs[i].fine / (specs[0].fine + specs[1].fine);
        let field_fraction = fields[i] / (fields[0] + fields[1]);
        let flip = rounded_hundredth(180.0 * fraction / field_fraction);
        (fields[i] * flip / 180.0) / maximum[i]
    });
    let mut samples = vec![[0.0_f64; 2]; total];
    for (i, values) in amplitudes.into_iter().enumerate() {
        let skip = (total - values.len() + 1) / 2;
        let step = 360.0 * specs[i].offset * STEPSIZE;
        let center = (total - 1) as f64 / 2.0;
        for (index, value) in values.into_iter().enumerate() {
            let index = index + skip;
            let angle = (specs[i].phase + (index as f64 - center) * step).to_radians();
            let (sin, cos) = angle.sin_cos();
            let amplitude = value * weights[i];
            samples[index][0] += amplitude * cos;
            samples[index][1] += amplitude * sin;
        }
    }
    let samples: Vec<_> = samples
        .into_iter()
        .map(|[real, imaginary]| {
            (
                imaginary.atan2(real).to_degrees().rem_euclid(360.0),
                real.hypot(imaginary),
            )
        })
        .collect();
    let peak = samples
        .iter()
        .map(|&(_, magnitude)| magnitude)
        .fold(0.0, f64::max);
    ensure!(
        peak > 0.0,
        "400-MR dual-band r-SNOB waveform cancels to zero"
    );
    let text = render_samples(samples.into_iter().map(|(phase, amplitude)| {
        (
            (1000.0 * phase).round_ties_even() as u32,
            (1_024_000.0 * amplitude / peak).round_ties_even() as u32,
        )
    }));
    CalibratedShape::generated(&text, nominal, coarse, fine)
}

pub(super) struct JmasSettings {
    pulse: CalibratedShape,
    rotor: [u64; 2],
    half: f64,
    mixing: AcquisitionDecoupling,
    initial_coarse: f64,
    tau: [f64; 2],
    zero_filter: f64,
    width: f64,
    power: u32,
}

impl JmasSettings {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let pulse = combined_rsnob([Rsnob::read(params, "shca")?, Rsnob::read(params, "shco")?])?;
        let rotor_half = rotor_half(pulse.nominal, saved_rate(params)?);
        let half = (pulse.nominal + 2.0 * (rotor_half + 2.5e-6)) / 2.0;
        let bounded = |name: &str, min, max| -> Result<f64> {
            let number = params
                .number(name)
                .with_context(|| format!("Missing 400-MR shaped J-MAS {name}"))?;
            ensure!(
                (min..=max).contains(&number),
                "400-MR shaped J-MAS {name} is outside {min}–{max}"
            );
            Ok(number)
        };
        let seconds = |name: &str, min, max| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(bounded(name, min / scale, max / scale)? * scale)
        };
        let tau = [seconds("taua", 0.0, 1.0)?, seconds("taub", 0.0, 1.0)?];
        let points = bounded("ni", 1.0, 8192.0)?;
        let sw = bounded("sw1", 1.0, 10_000_000.0)?;
        ensure!(
            tau[0] >= points / (2.0 * sw) + half,
            "400-MR shaped J-MAS ni exceeds the saved first refocusing delay"
        );
        let width = seconds("pwX90", 0.05e-6, 100e-6)?;
        Ok(Self {
            pulse,
            rotor: rotor_delays(rotor_half),
            half,
            mixing: qmas::decoupling_on(params, "Hmix")?,
            initial_coarse: bounded("tpwr", -16.0, 63.0)?,
            tau,
            zero_filter: seconds("tZF", width, 1.0)? - width,
            width,
            power: (bounded("aX90", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32,
        })
    }
}

pub(super) struct Jmas {
    settings: std::sync::Arc<JmasSettings>,
    intervals: [u64; 5],
    quadrature: bool,
}

impl Jmas {
    pub(super) fn new(
        settings: std::sync::Arc<JmasSettings>,
        evolution: f64,
        quadrature: bool,
    ) -> Result<Self> {
        let JmasSettings {
            tau,
            half,
            width,
            zero_filter,
            ..
        } = *settings;
        let half_evolution = evolution / 2.0;
        let delays = [
            tau[0] - half_evolution - half,
            tau[0] + half_evolution - half - width - 3e-6,
            tau[1] - half - width,
            tau[1] - half - width / 2.0 - 3e-6,
            zero_filter,
        ];
        ensure!(
            delays.iter().all(|&delay| delay >= 0.0),
            "400-MR shaped J-MAS refocusing delay is shorter than the saved RF pulses"
        );
        Ok(Self {
            settings,
            intervals: delays.map(delay_ticks),
            quadrature,
        })
    }

    fn width(&self) -> u64 {
        delay_ticks(self.settings.width)
    }

    fn shaped_window(&self) -> [u64; 8] {
        let [aux, attenuator, before, unblank, pulse, after] =
            self.settings.pulse.intervals(self.settings.rotor);
        [
            aux,
            attenuator,
            before,
            unblank,
            pulse,
            after,
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
        ]
    }

    fn mixing_ticks(&self) -> u64 {
        self.intervals[..4].iter().sum::<u64>()
            + 2 * self.shaped_window().into_iter().sum::<u64>()
            + 3 * self.width()
    }

    pub(super) fn ticks(&self) -> u64 {
        self.mixing_ticks() + self.intervals[4] + self.width()
    }

    pub(super) fn duty_time(&self, decoupling: &AcquisitionDecoupling) -> f64 {
        let active = if matches!(
            self.settings.mixing,
            AcquisitionDecoupling::Cpm(cpm::Cpm::Off)
        ) {
            2 * self.settings.pulse.width + 3 * self.width()
        } else {
            self.mixing_ticks()
        };
        let filter = if matches!(decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off)) {
            0
        } else {
            self.intervals[4]
        };
        (active + filter + self.width()) as f64 / super::super::CLOCK
    }

    fn pulse_id(&self, scan: &Onepul) -> u32 {
        Refocused::mix_id(scan) + u32::from(programmed(&self.settings.mixing))
    }

    pub(super) fn acquisition_id(&self, scan: &Onepul) -> u32 {
        self.pulse_id(scan) + 1
    }

    pub(super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        match (&self.settings.mixing, node) {
            (_, "rf1") => Some(self.settings.pulse.record(self.pulse_id(scan))),
            (AcquisitionDecoupling::PhaseModulated(program), "rf2") => {
                Some(program.record(Refocused::mix_id(scan)))
            }
            _ => None,
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup =
            startup.context("Use 400-MR site settings for shaped J-MAS power validation")?;
        let initial = startup.channels[0].coarse_word(self.settings.initial_coarse)?;
        let shaped = startup.channels[0].coarse_word(self.settings.pulse.coarse)?;
        transfers::prepare_contact(
            scan,
            fifo,
            node,
            contact,
            [9, 1],
            [
                [0, 0, 2, 2],
                [if self.quadrature { 3 } else { 0 }; 4],
                [1, 1, 3, 3],
            ],
        );
        fifo.flush();
        table(fifo, 2, &[0, 2, 0, 2]);
        scan.contact_window(fifo, node, contact, [1, 2]);
        let mix = &self.settings.mixing;
        let mix_id = Refocused::mix_id(scan);
        if node == "rf2" {
            fifo.phase(PHASE_ZERO);
            transfers::start(mix, fifo, mix_id, scan.scans);
        }
        let timed = !matches!(node, "rf1" | "lock1") && (node != "rf2" || !programmed(mix));
        let phases = [[0, 2, 0, 2], [1, 3, 1, 3], [0; 4], [2; 4], [0; 4]];
        let waits = [
            self.intervals[0],
            self.intervals[1],
            0,
            self.intervals[2],
            self.intervals[3],
        ];
        for (index, (phases, wait)) in phases.into_iter().zip(waits).enumerate() {
            let phase = index as u32 + 3;
            let shape = matches!(phase, 3 | 6);
            if node == "rf1" && phase == 5 {
                fifo.pending.push(OBSERVE_READY);
            }
            fifo.flush();
            transfers::publish(fifo, phase, phases);
            if node == "rf1" {
                if shape {
                    self.refocus(scan, fifo, phase, wait, shaped, initial);
                } else {
                    observe_phase(fifo, phase);
                    if phase != 5 {
                        fifo.pending.push(0x1c00_0000 | self.settings.power);
                        if phase == 7 {
                            fifo.pending.push(AMPLIFIER[0]);
                        }
                        fifo.delay(wait);
                    }
                    self.hard_pulse(scan, fifo, phase);
                }
            } else if timed {
                fifo.delay(wait);
                if shape {
                    for ticks in self.shaped_window() {
                        fifo.delay(ticks);
                    }
                } else {
                    fifo.delay(self.width());
                }
            }
        }
        fifo.flush();
        table(fifo, 8, &[2; 4]);
        let filter = self.intervals[4];
        match node {
            "rf1" => {
                observe_phase(fifo, 8);
                fifo.pending.push(AMPLIFIER[0]);
                fifo.delay(filter);
                self.hard_pulse(scan, fifo, 8);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                let mixing_ticks = [self.mixing_ticks()];
                let delays: &[u64] = if programmed(mix) { &mixing_ticks } else { &[] };
                transfers::stop(mix, fifo, mix_id, delays);
                let id = self.acquisition_id(scan);
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                let mut delays = Vec::from([filter, self.width()]);
                delays.extend(receive_delays(scan));
                transfers::stop(&scan.decoupling, fifo, id, &delays);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => {}
            _ => {
                fifo.delay(filter);
                fifo.delay(self.width());
                receive_other(scan, fifo, node, receive)?;
            }
        }
        Ok(())
    }

    fn refocus(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        phase: u32,
        wait: u64,
        shaped: u32,
        initial: u32,
    ) {
        let pulse = &self.settings.pulse;
        observe_phase(fifo, phase);
        fifo.pending.push(0x1c00_0000 | pulse.fine);
        if phase == 6 {
            fifo.pending.push(AMPLIFIER[0]);
        }
        fifo.delay(wait);
        pulse.settle(fifo, shaped);
        pulse.play(fifo, self.pulse_id(scan), phase, self.settings.rotor);
        fifo.pending.extend([OBSERVE_BLANK, initial]);
        fifo.delay(ATTENUATOR_SETTLE);
        fifo.pending.push(AMPLIFIER[0]);
        if phase == 3 {
            fifo.pending.push(AMPLIFIER[0]);
        }
    }

    fn hard_pulse(&self, scan: &Onepul, fifo: &mut Fifo, phase: u32) {
        if phase != 5 {
            fifo.pending.push(OBSERVE_READY);
            observe_phase(fifo, phase);
        }
        scan.hard_pulse(fifo, self.width(), OBSERVE_POST);
    }
}
