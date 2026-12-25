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

impl CalibratedShape {
    fn read(params: &Parameters, suffix: &str) -> Result<Self> {
        let field = |stem: &str| format!("{stem}X{suffix}");
        let bounded = |stem: &str, min, max| -> Result<f64> {
            let name = field(stem);
            let value = params
                .number(&name)
                .with_context(|| format!("Missing 400-MR shaped one-pulse {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR shaped one-pulse {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        ensure!(
            params.text(&field("wv")) == Some("rsnob"),
            "400-MR shaped one-pulse currently generates the r-SNOB waveform"
        );
        let scale = if params.is_pulse(&field("pw")) {
            1e-6
        } else {
            1.0
        };
        let nominal = bounded("pw", 10e-6 / scale, 0.05 / scale)? * scale;
        let legacy_width = (nominal * 1e7).round_ties_even() / 1e7;
        let offset = rounded_hundredth(bounded("of", -50_000.0, 50_000.0)?);
        let phase = rounded_hundredth(bounded("ph", -360.0, 360.0)?);
        ensure!(
            rounded_hundredth(bounded("st", 0.0, 1.0)?) == 0.5,
            "400-MR r-SNOB requires the saved refocusing status of 0.5"
        );
        saved_rate(params)?;
        let text = rsnob(legacy_width, offset, phase);
        let (state, width, words) = super::super::pattern::generated_rf("r-SNOB", &text, nominal)?;
        Ok(Self {
            words,
            state,
            width,
            fine: (bounded("a", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32,
            coarse: bounded("db", -16.0, 63.0)?,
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

fn rounded_hundredth(value: f64) -> f64 {
    (100.0 * value).round_ties_even() / 100.0
}

fn rsnob(width: f64, offset: f64, initial_phase: f64) -> String {
    // r-SNOB coefficients from OpenVnmrJ's common/wavelib/refocusing/rsnob.
    const COEFFICIENTS: [f64; 5] = [0.5, -1.1472, 0.5572, -0.0829, 0.0525];
    let states = (width / STEPSIZE + 0.5).floor() as usize;
    let last = (states - 1) as f64;
    let amplitudes: Vec<_> = (0..states)
        .map(|index| {
            let angle = std::f64::consts::TAU * index as f64 / last;
            COEFFICIENTS
                .iter()
                .enumerate()
                .map(|(harmonic, coefficient)| coefficient * (harmonic as f64 * angle).cos())
                .sum::<f64>()
        })
        .collect();
    let maximum = amplitudes
        .iter()
        .map(|value| value.abs())
        .fold(0.0, f64::max);
    let step = 360.0 * offset * STEPSIZE;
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
        let period = super::delay_ticks(1.0 / saved_rate(params)?) as f64 / super::super::CLOCK;
        let mut periods = ((pulse.nominal + 4.95e-6) / period) as u32;
        periods += periods % 2;
        let mut half = 0.5 * (f64::from(periods) * period - pulse.nominal - 5e-6);
        if half < 0.0 {
            half += period;
        }
        let rotor = [
            super::delay_ticks((half - 2.5e-6).max(0.0)),
            super::delay_ticks(half + 2.5e-6),
        ];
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
