// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::startup::{OFFSET_TICKS, Startup};
use super::{
    CTSS, Contact, Fifo, Fslg, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling, delay_ticks, observe_phase, ramp, recoupling, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE: [u32; 4] = [3, 3, 0, 0];
const AMPLIFIER: [u32; 2] = [0x0802_9029, 0x0802_8028];

pub(super) enum Settings {
    Sammy {
        observe: SammyWave,
        decouple: SammyWave,
        moist: Option<Moist>,
    },
    Dual {
        observe: Fslg,
        decouple: Fslg,
    },
    Observe {
        observe: Fslg,
        proton_cw: bool,
    },
    Proton {
        decouple: Fslg,
        observe_cw: u32,
        locked: bool,
    },
}

pub(super) struct Moist {
    prelock: Option<(u64, u64, u32)>,
    proton_offset: f64,
    acquisition_offset: f64,
}

impl Moist {
    fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let number = params
                .number(name)
                .with_context(|| format!("Missing 400-MR SAMMY MOIST {name}"))?;
            ensure!(
                (min..=max).contains(&number),
                "400-MR SAMMY MOIST {name} is outside {min}–{max}"
            );
            Ok(number)
        };
        let pulse = |name: &str| -> Result<u64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            let seconds = bounded(name, 0.0, 0.05 / scale)? * scale;
            Ok(delay_ticks(seconds))
        };
        let prelock = if bounded("onHlock", 0.0, 1.0)? > 0.0 {
            Some((
                pulse("pwHlock")?,
                pulse("pwHcomp")?,
                (bounded("aHcomp", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32,
            ))
        } else {
            None
        };
        let proton_offset = bounded("dof", -200_000.0, 200_000.0)?;
        let acquisition_offset = bounded("ofHdec", -50_000.0, 50_000.0)?;
        Ok(Self {
            prelock,
            proton_offset,
            acquisition_offset,
        })
    }

    fn receiver_delay(&self, scan: &Onepul) -> (u64, bool) {
        let retune = self.acquisition_offset != 0.0;
        let delay = scan
            .receiver_delay
            .saturating_sub(if retune { 2 * TICKS_2US } else { 0 });
        let change = retune
            && !matches!(
                scan.decoupling,
                super::AcquisitionDecoupling::PhaseModulated(_)
            );
        (delay, change)
    }

    fn prelock_ticks(&self) -> u64 {
        self.prelock
            .map_or(0, |(lock, compensation, _)| lock + compensation)
    }
}

pub(super) struct SammyWave {
    program: recoupling::Program,
    power: u32,
}

impl SammyWave {
    fn read(params: &Parameters, on_proton: bool) -> Result<Self> {
        let suffix = if on_proton { "Hsmyd" } else { "Xsmyo" };
        let bounded = |prefix: &str, min, max| -> Result<f64> {
            let name = format!("{prefix}{suffix}");
            let mut value = params
                .number(&name)
                .with_context(|| format!("Missing 400-MR SAMMY {name}"))?;
            if params.is_pulse(&name) {
                value *= 1e-6;
            }
            ensure!(
                (min..=max).contains(&value),
                "400-MR SAMMY {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let even_steps = |seconds: f64| (seconds / (2.0 * step) + 0.5).floor() as i64 * 2;
        let ninety = even_steps(bounded("pw", 0.4e-6, 100e-6)?);
        let delay1 = (bounded("t1", -100e-6, 100e-6)? / step + 0.5).floor() as i64;
        let delay2 = even_steps(bounded("t2", -100e-6, 100e-6)?);
        let offset = bounded("of", -50_000.0, 50_000.0)?;
        let power = (bounded("a", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32;
        let repeats = bounded("q", 1.0, 10_000.0)?.trunc() as u32;
        let mut segments = Vec::new();
        if on_proton {
            let lock = 7 * ninety / 2 + delay1;
            let gap = 3 * ninety + delay2;
            let widths = [
                lock,
                ninety,
                gap,
                ninety,
                2 * lock,
                ninety,
                gap,
                ninety,
                lock,
            ];
            let phases = [0., 90., 270., 270., 180., 270., 90., 90., 0.];
            for (index, (states, phase)) in widths.into_iter().zip(phases).enumerate() {
                ensure!(states > 0, "400-MR SAMMY proton segment width is too short");
                segments.push(recoupling::Segment {
                    states: states as u32,
                    phase,
                    gate: Some(index != 2 && index != 6),
                });
            }
        } else {
            let width = 6 * ninety + delay1 + delay2 / 2;
            ensure!(width > 0, "400-MR SAMMY observe segment width is too short");
            for (states, phase) in [(width, 0.), (2 * width, 180.), (width, 0.)] {
                segments.push(recoupling::Segment {
                    states: states as u32,
                    phase,
                    gate: None,
                });
            }
        }
        let states = repeats * segments.iter().map(|segment| segment.states).sum::<u32>();
        ensure!(
            states <= 250_000,
            "400-MR SAMMY waveform exceeds the native pattern limit"
        );
        let entries = (0..repeats).flat_map(|_| {
            segments.iter().map(|segment| recoupling::Segment {
                states: segment.states,
                phase: segment.phase,
                gate: segment.gate,
            })
        });
        let program = recoupling::Program::build(entries, offset, &mut 0.0, states);
        Ok(Self { program, power })
    }

    fn record(&self, id: u32) -> Record {
        super::super::pattern::record(id, self.program.words.clone())
    }

    fn start(&self, fifo: &mut Fifo, id: u32, scans: u32) {
        fifo.pending.extend([0x0800_6006, 0x1c00_0000 | self.power]);
        decoupling::start_program(
            fifo,
            id,
            ramp::STEP_TICKS,
            self.program.ticks() as u32,
            self.program.words.len() as u32 / self.program.states,
            scans,
        );
    }
}

pub(super) struct Pisema {
    settings: Arc<Settings>,
    evolution: u64,
    tilt: u64,
}

impl Settings {
    pub(super) fn read(params: &Parameters, name: &str) -> Result<Self> {
        let fslg = |axis| Fslg::read_on(params, axis, "PISEMA");
        let amplitude = |name| {
            let power = params
                .number(name)
                .with_context(|| format!("Missing 400-MR PISEMA {name}"))?;
            ensure!(
                (0.0..=4095.0).contains(&power),
                "400-MR PISEMA {name} is outside 0–4095"
            );
            Ok(power)
        };
        match name {
            "sammy2d" | "sammymstlk2d" => Ok(Self::Sammy {
                observe: SammyWave::read(params, false)?,
                decouple: SammyWave::read(params, true)?,
                moist: (name == "sammymstlk2d")
                    .then(|| Moist::read(params))
                    .transpose()?,
            }),
            "pisematest1" => Ok(Self::Observe {
                observe: fslg("X")?,
                proton_cw: amplitude("aHlock")? > 0.0,
            }),
            "pisematest2" => {
                let power = amplitude("aXlock")?;
                Ok(Self::Proton {
                    decouple: fslg("H")?,
                    observe_cw: (power * (65535.0 / 4095.0)) as u32,
                    locked: power > 0.0,
                })
            }
            _ => Ok(Self::Dual {
                observe: fslg("X")?,
                decouple: fslg("H")?,
            }),
        }
    }

    pub(super) fn tilt_count(&self) -> u64 {
        match self {
            Self::Sammy { .. } => 0,
            Self::Proton { .. } => 2,
            _ => 1,
        }
    }
    pub(super) fn duty_time(&self, maximum: f64, tilt: u64) -> f64 {
        let clock = super::super::CLOCK;
        if let Self::Sammy {
            decouple,
            moist: Some(moist),
            ..
        } = self
        {
            return maximum.max(decouple.program.ticks() as f64 / clock)
                + moist.prelock_ticks() as f64 / clock;
        }
        maximum + (self.tilt_count() * tilt) as f64 / clock
    }
}

impl Pisema {
    pub(super) fn new(settings: Arc<Settings>, evolution: u64, tilt: u64, first: bool) -> Self {
        let evolution = match settings.as_ref() {
            Settings::Sammy {
                decouple,
                moist: Some(_),
                ..
            } => {
                // Legacy getSAMMY leaves telem at zero when reusing the
                // generated shape on later elements of a phase array.
                if first { decouple.program.ticks() } else { 0 }
            }
            _ => evolution,
        };
        Self {
            settings,
            evolution,
            tilt,
        }
    }

    pub(super) fn ticks(&self, scan: &Onepul) -> u64 {
        let moist_ticks = match self.settings.as_ref() {
            Settings::Sammy {
                moist: Some(moist), ..
            } => {
                scan.contact.as_ref().map_or(0, |contact| 2 * contact.ticks) + moist.prelock_ticks()
            }
            _ => 0,
        };
        self.evolution + self.settings.tilt_count() * self.tilt + moist_ticks
    }

    pub(super) fn receiver_ticks(&self, scan: &Onepul) -> u64 {
        match self.settings.as_ref() {
            Settings::Sammy {
                moist: Some(moist), ..
            } => {
                let (delay, change) = moist.receiver_delay(scan);
                delay + OFFSET_TICKS * (1 + u64::from(change))
            }
            _ => scan.receiver_delay,
        }
    }

    pub(super) fn contact_pattern_id(&self) -> u32 {
        1 + u32::from(matches!(self.settings.as_ref(), Settings::Proton { .. }))
    }

    fn after_contact(scan: &Onepul) -> u32 {
        scan.contact_pattern_id()
            + u32::from(scan.contact.as_ref().is_some_and(|cp| cp.ramp.is_some()))
    }

    pub(super) fn acquisition_pattern_id(&self, scan: &Onepul) -> u32 {
        Self::after_contact(scan)
            + match self.settings.as_ref() {
                Settings::Dual { .. } | Settings::Sammy { .. } => 2,
                Settings::Observe { .. } => 1,
                Settings::Proton { .. } => 0,
            }
    }

    pub(super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        let base = Self::after_contact(scan);
        match (self.settings.as_ref(), node) {
            (Settings::Sammy { observe, .. }, "rf1") => Some(observe.record(base + 1)),
            (Settings::Sammy { decouple, .. }, "rf2") => Some(decouple.record(base)),
            (Settings::Dual { observe, .. }, "rf1") => Some(observe.record(base + 1)),
            (Settings::Dual { decouple, .. }, "rf2") => Some(decouple.record(base)),
            (Settings::Observe { observe, .. }, "rf1") => Some(observe.record(base)),
            _ => None,
        }
    }

    pub(super) fn pre_contact_pattern(&self, node: &str) -> Option<Record> {
        match (self.settings.as_ref(), node) {
            (Settings::Proton { decouple, .. }, "rf2") => Some(decouple.record(1)),
            _ => None,
        }
    }

    fn excitation(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        observe_table: u32,
        observe_power: u32,
        tilt_follows: bool,
    ) {
        let receiver = if matches!(self.settings.as_ref(), Settings::Sammy { .. }) {
            5
        } else {
            6
        };
        table(fifo, receiver, &[1, 3, 2, 0]);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        table(fifo, observe_table, &OBSERVE);
        if node == "rf1" {
            observe_phase(fifo, observe_table);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | observe_power, AMPLIFIER[0]]);
                scan.probe_trigger(fifo);
                fifo.delay(contact.proton_width);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, AMPLIFIER[1]]);
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
                if tilt_follows {
                    fifo.pending.push(0x0803_8038);
                }
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.delay(contact.proton_width);
            }
        }
        fifo.flush();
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
        if let Settings::Sammy {
            observe,
            decouple,
            moist: Some(moist),
        } = self.settings.as_ref()
        {
            let startup =
                startup.context("Use 400-MR site settings for SAMMY MOIST carrier validation")?;
            return self.moist_mix(
                scan, contact, fifo, node, startup, observe, decouple, moist, receive,
            );
        }
        if let Settings::Proton {
            decouple,
            observe_cw,
            locked,
        } = self.settings.as_ref()
        {
            self.excitation(scan, contact, fifo, node, 4, *observe_cw, true);
            return self.proton_setup(scan, contact, fifo, node, decouple, *locked, receive);
        }

        self.excitation(scan, contact, fifo, node, 1, scan.observe_power, false);
        table(fifo, 2, &[3; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);
        if let Settings::Sammy {
            observe, decouple, ..
        } = self.settings.as_ref()
        {
            return self.sammy_mix(scan, fifo, node, observe, decouple, receive);
        }
        let observe_diagnostic = matches!(self.settings.as_ref(), Settings::Observe { .. });

        match node {
            "rf1" => {
                if observe_diagnostic {
                    fifo.pending
                        .extend([0x1c00_0000 | scan.observe_power, 0x0800_6006]);
                } else {
                    fifo.pending
                        .extend([0x0800_6006, 0x1c00_0000 | scan.observe_power]);
                }
            }
            "rf2" => {
                if !observe_diagnostic {
                    fifo.pending.push(0x0800_6006);
                }
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, 0x0803_8038]);
            }
            _ => {}
        }
        fifo.flush();
        table(fifo, 3, &[2; 4]);
        match node {
            "rf1" => {
                fifo.delay(self.tilt);
                fifo.pending.push(if observe_diagnostic {
                    0x0800_6000
                } else {
                    0x0800_6006
                });
            }
            "rf2" => {
                observe_phase(fifo, 3);
                scan.hard_pulse(fifo, self.tilt, 0x0800_8000);
                if !observe_diagnostic {
                    fifo.pending.extend([0x0800_6006, AMPLIFIER[1]]);
                }
            }
            "lock1" => {}
            _ => fifo.delay(self.tilt),
        }
        fifo.flush();
        binary_table(fifo, 4, 4, 0b1111);
        let base = Self::after_contact(scan);
        let observe = match self.settings.as_ref() {
            Settings::Dual { observe, decouple } => {
                if node == "rf2" {
                    observe_phase(fifo, 4);
                    decouple.start(fifo, base, scan.scans);
                }
                (observe, base + 1)
            }
            Settings::Observe { observe, proton_cw } => {
                if node == "rf2" {
                    observe_phase(fifo, 4);
                    if *proton_cw {
                        // The original gate keeps the proton tilt amplitude.
                        fifo.pending.push(0x0800_6006);
                        fifo.flush();
                    }
                }
                (observe, base)
            }
            _ => unreachable!("handled by a dedicated phase sequence"),
        };
        if node == "rf1" {
            fifo.pending.push(AMPLIFIER[0]);
            fifo.flush();
        }
        table(fifo, 5, &OBSERVE);
        match node {
            "rf1" => {
                observe_phase(fifo, 5);
                observe.0.start(fifo, observe.1, scan.scans);
                decoupling::stop_on_channel(
                    fifo,
                    observe.1,
                    ramp::STEP_TICKS,
                    self.evolution,
                    [0x0803_f03f, 0x0800_f000, AMPLIFIER[0]],
                );
                scan.observe_acquire(fifo);
            }
            "rf2" => match self.settings.as_ref() {
                Settings::Dual { .. } => {
                    decoupling::stop_program(fifo, base, ramp::STEP_TICKS, self.evolution);
                }
                Settings::Observe { proton_cw, .. } => {
                    fifo.delay(self.evolution);
                    if *proton_cw {
                        fifo.pending.push(0x0800_6000);
                    }
                }
                _ => unreachable!("handled by a dedicated phase sequence"),
            },
            "lock1" => {}
            _ => fifo.delay(self.evolution),
        }
        self.acquire(scan, fifo, node, receive)
    }

    fn moist_mix(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        startup: &Startup,
        observe: &SammyWave,
        decouple: &SammyWave,
        moist: &Moist,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        const EXCITATION: [u32; 4] = [1, 3, 1, 3];
        const LOCK: [u32; 4] = [0, 2, 0, 2];
        table(fifo, 10, &EXCITATION);
        fifo.code.extend([TASSIGN, 10, CTSS, PHASE_OPH]);
        binary_table(fifo, 3, 4, 0);
        if node == "rf1" {
            observe_phase(fifo, 3);
        }
        table(fifo, 0, &EXCITATION);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, AMPLIFIER[0]]);
                scan.probe_trigger(fifo);
                fifo.delay(contact.proton_width);
                if moist.prelock.is_none() {
                    fifo.pending.push(0x0800_6006);
                }
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, AMPLIFIER[1]]);
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
                fifo.pending.extend([AMPLIFIER[1], 0x0800_6006]);
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.delay(contact.proton_width);
            }
        }
        fifo.flush();

        if let Some((lock, compensation, power)) = moist.prelock {
            binary_table(fifo, 1, 4, 0);
            if node == "rf2" {
                observe_phase(fifo, 1);
            }
            if node != "lock1" {
                fifo.delay(lock);
            }
            fifo.flush();
            table(fifo, 2, &[3; 4]);
            if node == "rf2" {
                observe_phase(fifo, 2);
                fifo.pending.push(0x1c00_0000 | power);
            }
            if node != "lock1" {
                fifo.delay(compensation);
            }
            if node == "rf1" {
                fifo.pending.push(0x0800_6006);
            }
            fifo.flush();
        }
        binary_table(fifo, 5, 4, 0);
        if node == "rf2" {
            observe_phase(fifo, 5);
            fifo.pending.push(0x1c00_0000 | contact.proton_power);
        }
        if node != "lock1" {
            fifo.delay(contact.ticks);
        }
        match node {
            "rf1" => observe_phase(fifo, 3),
            "rf2" => observe_phase(fifo, 5),
            _ => {}
        }
        if node != "lock1" {
            fifo.delay(contact.ticks);
        }
        fifo.flush();
        table(fifo, 4, &[2; 4]);
        if node == "rf1" {
            observe_phase(fifo, 4);
        }
        table(fifo, 6, &[2; 4]);
        match node {
            "rf1" => {
                fifo.delay(contact.ticks);
                fifo.pending.push(0x0800_6000);
            }
            "rf2" => {
                observe_phase(fifo, 6);
                fifo.delay(contact.ticks);
                fifo.pending.extend([0x0800_6000, AMPLIFIER[1]]);
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
        fifo.flush();

        table(fifo, 7, &LOCK);
        if node == "rf2" {
            observe_phase(fifo, 7);
            decouple.start(fifo, 1, scan.scans);
        }
        if node == "rf1" {
            fifo.pending.push(AMPLIFIER[0]);
            fifo.flush();
        }
        table(fifo, 8, &LOCK);
        match node {
            "rf1" => {
                observe_phase(fifo, 8);
                observe.start(fifo, 2, scan.scans);
                decoupling::stop_on_channel(
                    fifo,
                    2,
                    ramp::STEP_TICKS,
                    self.evolution,
                    [0x0803_f03f, 0x0800_f000, AMPLIFIER[0]],
                );
            }
            "rf2" => decoupling::stop_program(fifo, 1, ramp::STEP_TICKS, self.evolution),
            "lock1" => {}
            _ => fifo.delay(self.evolution),
        }
        fifo.flush();
        binary_table(fifo, 9, 4, 0);
        self.moist_acquire(scan, fifo, node, startup, moist, receive)
    }

    fn moist_acquire(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: &Startup,
        moist: &Moist,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        // The original subtracts four microseconds even when the programmed
        // decoupler interlock suppresses the carrier change.
        let (delay, change) = moist.receiver_delay(scan);
        match node {
            "rf1" => {
                fifo.pending.push(0x0802_f000);
                if change {
                    fifo.delay(OFFSET_TICKS);
                }
                fifo.delay(delay);
                fifo.pending.extend([0x0802_f000, 0x0801_0000]);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
                fifo.pending.push(0x0801_0010);
                fifo.delay(OFFSET_TICKS);
                fifo.pending.push(AMPLIFIER[0]);
            }
            "rf2" => {
                observe_phase(fifo, 9);
                let id = scan.decoupler_pattern_id();
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                let channel = &startup.channels[1];
                if change {
                    fifo.pending.extend(
                        channel.offset_words(moist.proton_offset + moist.acquisition_offset)?,
                    );
                }
                transfers::stop(
                    &scan.decoupling,
                    fifo,
                    id,
                    &[delay, scan.acquisition_delay, scan.acquisition],
                );
                fifo.pending
                    .extend(channel.offset_words(moist.proton_offset)?);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => {}
            _ => {
                if change {
                    fifo.delay(OFFSET_TICKS);
                }
                fifo.delay(delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                }
                fifo.delay(OFFSET_TICKS);
            }
        }
        Ok(())
    }

    fn sammy_mix(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        observe: &SammyWave,
        decouple: &SammyWave,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        if node == "rf2" {
            fifo.pending.push(AMPLIFIER[1]);
        }
        fifo.flush();
        let base = Self::after_contact(scan);
        binary_table(fifo, 3, 4, 0b1111);
        if node == "rf2" {
            observe_phase(fifo, 3);
            decouple.start(fifo, base, scan.scans);
        }
        if node == "rf1" {
            fifo.pending.push(AMPLIFIER[0]);
            fifo.flush();
        }
        table(fifo, 4, &OBSERVE);
        match node {
            "rf1" => {
                observe_phase(fifo, 4);
                observe.start(fifo, base + 1, scan.scans);
                decoupling::stop_on_channel(
                    fifo,
                    base + 1,
                    ramp::STEP_TICKS,
                    self.evolution,
                    [0x0803_f03f, 0x0800_f000, AMPLIFIER[0]],
                );
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                decoupling::stop_program(fifo, base, ramp::STEP_TICKS, self.evolution);
            }
            "lock1" => {}
            _ => fifo.delay(self.evolution),
        }
        self.acquire(scan, fifo, node, receive)
    }

    fn proton_setup(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        decouple: &Fslg,
        locked: bool,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 1, &[2; 4]);
        match node {
            "rf1" => {
                fifo.delay(self.tilt);
                if locked {
                    fifo.pending.push(0x0800_6006);
                }
            }
            "rf2" => {
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, self.tilt, 0x0800_8000);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => {}
            _ => fifo.delay(self.tilt),
        }
        fifo.flush();

        binary_table(fifo, 2, 4, 0b1111);
        match node {
            "rf1" => {
                fifo.delay(self.evolution);
                if locked {
                    fifo.pending.push(0x0800_6000);
                }
                fifo.pending.push(0x1c00_0000 | scan.observe_power);
            }
            "rf2" => {
                observe_phase(fifo, 2);
                decouple.start(fifo, 1, scan.scans);
                decoupling::stop_program(fifo, 1, ramp::STEP_TICKS, self.evolution);
                fifo.pending.push(0x0803_8038);
            }
            "lock1" => {}
            _ => fifo.delay(self.evolution),
        }
        fifo.flush();

        binary_table(fifo, 3, 4, 0);
        match node {
            "rf2" => {
                observe_phase(fifo, 3);
                scan.hard_pulse(fifo, self.tilt, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(self.tilt),
        }
        fifo.flush();
        table(fifo, 5, &[3; 4]);
        scan.contact_window(fifo, node, contact, [4, 5]);
        if node == "rf1" {
            scan.observe_acquire(fifo);
        }
        self.acquire(scan, fifo, node, receive)
    }

    fn acquire(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        match node {
            "rf1" | "lock1" => {}
            "rf2" => {
                let id = scan.decoupler_pattern_id();
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                transfers::stop(
                    &scan.decoupling,
                    fifo,
                    id,
                    &[
                        scan.receiver_delay,
                        scan.acquisition_delay,
                        scan.acquisition,
                    ],
                );
                fifo.pending.push(AMPLIFIER[1]);
            }
            _ => {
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
