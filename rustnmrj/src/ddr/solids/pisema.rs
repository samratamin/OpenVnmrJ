// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Contact, Fifo, Fslg, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling, observe_phase, ramp, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE: [u32; 4] = [3, 3, 0, 0];
const AMPLIFIER: [u32; 2] = [0x0802_9029, 0x0802_8028];

pub(super) enum Settings {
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
        1 + u64::from(matches!(self, Self::Proton { .. }))
    }
}

impl Pisema {
    pub(super) fn new(settings: Arc<Settings>, evolution: u64, tilt: u64) -> Self {
        Self {
            settings,
            evolution,
            tilt,
        }
    }

    pub(super) fn ticks(&self) -> u64 {
        self.evolution + self.settings.tilt_count() * self.tilt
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
                Settings::Dual { .. } => 2,
                Settings::Observe { .. } => 1,
                Settings::Proton { .. } => 0,
            }
    }

    pub(super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        let base = Self::after_contact(scan);
        match (self.settings.as_ref(), node) {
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
        table(fifo, 6, &[1, 3, 2, 0]);
        fifo.code.extend([TASSIGN, 6, CTSS, PHASE_OPH]);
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
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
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
            Settings::Proton { .. } => unreachable!("handled before cross-polarization"),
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
                Settings::Proton { .. } => unreachable!("handled before cross-polarization"),
            },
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
