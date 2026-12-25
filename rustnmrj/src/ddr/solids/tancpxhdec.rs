// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, Contact, Fifo, Onepul, PHASE_ZERO, Record, cpm::Cpm, delay_ticks,
    homoecho::HomoProgram, observe_phase, qmas, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
#[path = "tancpxhdec_readout.rs"]
mod readout;
use super::super::startup::Receiver;
use readout::Readout;

const OBSERVE_AMP: u32 = 0x0802_9029;
const PROTON_AMP: u32 = 0x0802_8028;

enum Evolution {
    Carbon(AcquisitionDecoupling),
    Inversion {
        width: u64,
        power: u32,
        homonuclear: Option<HomoProgram>,
        short: u64,
        short_power: u32,
    },
}

pub(super) struct Settings {
    evolution: Evolution,
    threshold: f64,
    begins_with_program: bool,
    uses_program: bool,
    constant_time: bool,
    readout: Option<Readout>,
}

impl Settings {
    pub(super) fn read(params: &Parameters, maximum: f64) -> Result<Self> {
        let number = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR tancpxhdec {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR tancpxhdec {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        let seconds = |name: &str, min, max| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(number(name, min / scale, max / scale)? * scale)
        };
        let fine =
            |name| -> Result<u32> { Ok((number(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32) };
        let (evolution, threshold, program) = if params.text("Xseq") == Some("pipulse") {
            let width = seconds("pwX180", 0.05e-6, 100e-6)?;
            let homonuclear = HomoProgram::read(params)?;
            let program = homonuclear.is_some();
            let short = if program {
                delay_ticks(seconds("pwHshort3", 0.0, 100e-6)?)
            } else {
                0
            };
            (
                Evolution::Inversion {
                    width: delay_ticks(width),
                    power: fine("aX180")?,
                    homonuclear,
                    short,
                    short_power: if short > 0 { fine("aHhdec3")? } else { 0 },
                },
                width,
                program,
            )
        } else {
            let threshold = match params.text("Hseq") {
                Some("tppm") => seconds("pwXtppm", 0.0, 100e-6)?,
                Some("spinal") => seconds("pwXspinal", 0.0, 100e-6)?,
                _ => 0.0,
            };
            let decoupling = qmas::decoupling_on(params, "X")?;
            let program = matches!(decoupling, AcquisitionDecoupling::PhaseModulated(_));
            (Evolution::Carbon(decoupling), threshold, program)
        };
        Ok(Self {
            evolution,
            threshold,
            begins_with_program: program && number("d2", 0.0, 10.0)? >= threshold,
            uses_program: program && maximum >= threshold,
            constant_time: number("sw1", 1.0, 10_000_000.0)? > 1000.0,
            readout: (params.text("seqfil") == Some("tancpxhdeccpmg"))
                .then(|| Readout::read(params))
                .transpose()?,
        })
    }
}

pub(super) struct HeteronuclearDecoupling {
    settings: Arc<Settings>,
    active: bool,
    evolution: u64,
    half: u64,
    balance: u64,
    phase: u32,
}

impl HeteronuclearDecoupling {
    pub(super) fn new(
        settings: Arc<Settings>,
        evolution: f64,
        maximum: f64,
        increment: u32,
        quadrature: bool,
    ) -> Self {
        let active = evolution >= settings.threshold;
        let half = match settings.evolution {
            Evolution::Inversion { width, .. } if active => {
                delay_ticks((evolution - width as f64 / super::super::CLOCK) / 2.0)
            }
            _ => 0,
        };
        let balance = if settings.constant_time {
            delay_ticks((maximum - evolution).max(0.0))
        } else {
            0
        };
        Self {
            settings,
            active,
            evolution: delay_ticks(evolution),
            half,
            balance,
            phase: u32::from(quadrature) + 2 * (increment % 2),
        }
    }

    fn evolution_ticks(&self) -> u64 {
        match self.settings.evolution {
            Evolution::Inversion { width, .. } if self.active => 2 * self.half + width,
            _ => self.evolution,
        }
    }

    fn short_ticks(&self) -> u64 {
        match &self.settings.evolution {
            Evolution::Inversion { short, .. } => *short,
            _ => 0,
        }
    }

    pub(super) fn ticks(&self, scan: &Onepul) -> u64 {
        self.evolution_ticks()
            + 2 * self.short_ticks()
            + self.balance
            + self
                .settings
                .readout
                .as_ref()
                .map_or(0, |readout| readout.extra_ticks(scan))
    }

    pub(super) fn duty_time(&self, acquisition: &AcquisitionDecoupling) -> f64 {
        let ticks = match &self.settings.evolution {
            Evolution::Carbon(decoupling)
                if self.active && !matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off)) =>
            {
                self.evolution_ticks() + self.balance
            }
            Evolution::Inversion {
                homonuclear, width, ..
            } => {
                2 * self.short_ticks()
                    + if !self.active {
                        0
                    } else if homonuclear.is_some() {
                        self.evolution_ticks()
                    } else {
                        *width
                    }
            }
            _ => 0,
        };
        let extra = self
            .settings
            .readout
            .as_ref()
            .map_or(0, |readout| readout.extra_duty(acquisition));
        (ticks + extra) as f64 / super::super::CLOCK
    }

    fn ramp_count(scan: &Onepul) -> u32 {
        u32::from(
            scan.contact
                .as_ref()
                .is_some_and(|contact| contact.ramp.is_some()),
        )
    }

    pub(super) fn contact_id(&self) -> u32 {
        1 + u32::from(self.settings.begins_with_program)
    }

    pub(super) fn acquisition_id(&self, scan: &Onepul) -> u32 {
        self.contact_id() + Self::ramp_count(scan)
    }

    fn evolution_id(&self, scan: &Onepul) -> u32 {
        if self.settings.begins_with_program {
            1
        } else {
            self.acquisition_id(scan)
                + u32::from(matches!(
                    scan.decoupling,
                    AcquisitionDecoupling::PhaseModulated(_)
                ))
        }
    }

    pub(super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        if !self.settings.uses_program {
            return None;
        }
        let id = self.evolution_id(scan);
        match (&self.settings.evolution, node) {
            (Evolution::Carbon(AcquisitionDecoupling::PhaseModulated(program)), "rf1") => {
                Some(program.record(id))
            }
            (
                Evolution::Inversion {
                    homonuclear: Some(program),
                    ..
                },
                "rf2",
            ) => Some(program.record(id)),
            _ => None,
        }
    }

    pub(super) fn initial_phase(&self) -> Option<(usize, u32)> {
        self.settings.readout.as_ref()?.initial_phase()
    }

    pub(super) fn instructions(
        &self,
        scan: &Onepul,
        contact: &Contact,
        node: &str,
        receiver: &Receiver,
        element: u32,
    ) -> Vec<u32> {
        let mut fifo = Fifo::default();
        if node == "rf1" {
            fifo.pending.push(OBSERVE_AMP);
            fifo.flush();
        }
        let readout = self.settings.readout.as_ref();
        let receiver_table = if readout.is_some() { 4 } else { 3 };
        if let Some(readout) = readout {
            readout.initialize(&mut fifo);
        }
        self.evolve(scan, contact, &mut fifo, node, receiver_table);
        self.cross_polarize(scan, contact, &mut fifo, node);

        let id = self.acquisition_id(scan);
        if let Some(readout) = readout {
            readout.emit(scan, &mut fifo, node, receiver, element, id);
        } else {
            match node {
                "rf1" => scan.observe_sampling(&mut fifo),
                "rf2" => {
                    fifo.delay(scan.receiver_delay);
                    transfers::start(&scan.decoupling, &mut fifo, id, scan.scans);
                    transfers::stop(
                        &scan.decoupling,
                        &mut fifo,
                        id,
                        &[scan.acquisition_delay, scan.acquisition],
                    );
                }
                "ddr1" => {
                    fifo.delay(scan.receiver_delay);
                    receiver.sample(&mut fifo, element, scan.acquisition_delay, true);
                }
                "lock1" => {}
                _ => {
                    for ticks in [
                        scan.receiver_delay,
                        scan.acquisition_delay,
                        scan.acquisition,
                    ] {
                        fifo.delay(ticks);
                    }
                }
            }
        }
        if let Evolution::Carbon(decoupling) = &self.settings.evolution {
            self.carbon_window(&mut fifo, scan, node, decoupling, self.balance);
        } else if node != "lock1" {
            fifo.delay(self.balance);
        }
        match node {
            "rf1" => fifo.pending.push(OBSERVE_AMP),
            "rf2" => fifo.pending.push(PROTON_AMP),
            _ => {}
        }
        fifo.flush();
        fifo.code
    }

    fn evolve(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receiver_table: u32,
    ) {
        let array = [0, 2, 0, 2].map(|phase| (phase + self.phase) % 4);
        transfers::prepare_contact(
            scan,
            fifo,
            node,
            contact,
            [receiver_table, 1],
            [[0, 2, 1, 3], [0, 0, 1, 1], array],
        );
        fifo.flush();
        transfers::publish(fifo, 2, [1; 4]);
        if node == "rf2" {
            observe_phase(fifo, 2);
        }
        match &self.settings.evolution {
            Evolution::Carbon(decoupling) => {
                if node == "rf2" {
                    observe_phase(fifo, 2);
                    fifo.pending.push(0x1c00_0000 | contact.proton_power);
                }
                self.carbon_window(fifo, scan, node, decoupling, self.evolution);
            }
            Evolution::Inversion {
                width,
                power,
                homonuclear,
                short,
                short_power,
            } => {
                let short = (*short, *short_power);
                self.short_pulse(scan, fifo, node, short, PHASE_ZERO + 3);
                if self.active {
                    match node {
                        "rf1" => {
                            fifo.pending.push(0x1c00_0000 | power);
                            fifo.delay(self.half);
                            fifo.pending.push(0x0803_9039);
                            fifo.phase(PHASE_ZERO);
                            scan.hard_pulse(fifo, *width, 0x0800_9000);
                            observe_phase(fifo, 1);
                            fifo.pending
                                .extend([0x1c00_0000 | scan.observe_power, OBSERVE_AMP]);
                            fifo.delay(self.half);
                        }
                        "rf2" if homonuclear.is_some() => {
                            let program = homonuclear.as_ref().unwrap();
                            let id = self.evolution_id(scan);
                            fifo.pending.push(PROTON_AMP);
                            fifo.phase(PHASE_ZERO);
                            program.start(fifo, id, scan.scans);
                            program.finish(fifo, id, self.evolution_ticks());
                        }
                        "lock1" => {}
                        _ => {
                            for ticks in [self.half, *width, self.half] {
                                fifo.delay(ticks);
                            }
                        }
                    }
                } else {
                    if node == "rf1" {
                        observe_phase(fifo, 1);
                        fifo.pending.push(0x1c00_0000 | scan.observe_power);
                    }
                    if node != "lock1" {
                        fifo.delay(self.evolution);
                    }
                }
                self.short_pulse(scan, fifo, node, short, PHASE_ZERO + 1);
            }
        }
    }

    fn cross_polarize(&self, scan: &Onepul, contact: &Contact, fifo: &mut Fifo, node: &str) {
        match node {
            "rf1" => {
                fifo.pending.push(OBSERVE_AMP);
                observe_phase(fifo, 1);
                scan.contact_pulse(fifo, contact, scan.observe_power, true);
                fifo.pending.extend([0x0800_6000, OBSERVE_AMP]);
            }
            "rf2" => {
                fifo.pending.push(PROTON_AMP);
                observe_phase(fifo, 2);
                scan.contact_pulse(fifo, contact, contact.proton_power, false);
                fifo.pending.extend([0x0800_6000, PROTON_AMP]);
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
    }

    fn carbon_window(
        &self,
        fifo: &mut Fifo,
        scan: &Onepul,
        node: &str,
        decoupling: &AcquisitionDecoupling,
        ticks: u64,
    ) {
        match (node, decoupling) {
            ("lock1", _) => {}
            ("rf1", AcquisitionDecoupling::PhaseModulated(program)) if self.active => {
                program.observe_window(fifo, self.evolution_id(scan), scan.scans, ticks);
            }
            ("rf1", AcquisitionDecoupling::Cpm(Cpm::Cw(power))) if self.active => {
                fifo.pending
                    .extend([OBSERVE_AMP, 0x0800_6006, 0x1c00_0000 | power]);
                fifo.delay(ticks);
                fifo.pending.extend([0x0800_6000, OBSERVE_AMP]);
            }
            _ => fifo.delay(ticks),
        }
    }

    fn short_pulse(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        (width, power): (u64, u32),
        phase: u32,
    ) {
        if width == 0 {
            return;
        }
        match node {
            "rf2" => {
                fifo.pending.extend([0x1c00_0000 | power, 0x0803_8038]);
                fifo.phase(phase);
                scan.hard_pulse(fifo, width, 0x0800_8000);
                fifo.pending.push(PROTON_AMP);
            }
            "lock1" => {}
            _ => fifo.delay(width),
        }
    }
}
