// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Contact, Fifo, Fslg, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling, observe_phase, ramp, table, transfers,
};
use crate::fid::Parameters;
use anyhow::Result;
use std::sync::Arc;

const OBSERVE: [u32; 4] = [3, 3, 0, 0];
const AMPLIFIER: [u32; 2] = [0x0802_9029, 0x0802_8028];

pub(super) struct Settings {
    observe: Fslg,
    decouple: Fslg,
}

pub(super) struct Pisema {
    settings: Arc<Settings>,
    evolution: u64,
    tilt: u64,
}

impl Settings {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        Ok(Self {
            observe: Fslg::read_on(params, "X", "PISEMA")?,
            decouple: Fslg::read_on(params, "H", "PISEMA")?,
        })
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
        self.evolution + self.tilt
    }

    pub(super) fn pattern_base(&self, scan: &Onepul) -> u32 {
        scan.contact_pattern_id()
            + u32::from(scan.contact.as_ref().is_some_and(|cp| cp.ramp.is_some()))
    }

    pub(super) fn pattern(&self, scan: &Onepul, node: &str) -> Option<Record> {
        let base = self.pattern_base(scan);
        match node {
            "rf1" => Some(self.settings.observe.record(base + 1)),
            "rf2" => Some(self.settings.decouple.record(base)),
            _ => None,
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let base = self.pattern_base(scan);
        table(fifo, 6, &[1, 3, 2, 0]);
        fifo.code.extend([TASSIGN, 6, CTSS, PHASE_OPH]);
        table(fifo, 1, &OBSERVE);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, AMPLIFIER[0]]);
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
        table(fifo, 2, &[3; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);

        match node {
            "rf1" => fifo
                .pending
                .extend([0x0800_6006, 0x1c00_0000 | scan.observe_power]),
            "rf2" => fifo.pending.extend([
                0x0800_6006,
                0x1c00_0000 | contact.excitation_power,
                0x0803_8038,
            ]),
            _ => {}
        }
        fifo.flush();
        table(fifo, 3, &[2; 4]);
        match node {
            "rf1" => {
                fifo.delay(self.tilt);
                fifo.pending.push(0x0800_6006);
            }
            "rf2" => {
                observe_phase(fifo, 3);
                scan.hard_pulse(fifo, self.tilt, 0x0800_8000);
                fifo.pending.extend([0x0800_6006, AMPLIFIER[1]]);
            }
            "lock1" => {}
            _ => fifo.delay(self.tilt),
        }
        fifo.flush();
        binary_table(fifo, 4, 4, 0b1111);
        if node == "rf2" {
            observe_phase(fifo, 4);
            self.settings.decouple.start(fifo, base, scan.scans);
        }
        if node == "rf1" {
            fifo.pending.push(AMPLIFIER[0]);
            fifo.flush();
        }
        table(fifo, 5, &OBSERVE);
        match node {
            "rf1" => {
                observe_phase(fifo, 5);
                self.settings.observe.start(fifo, base + 1, scan.scans);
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
            "lock1" => {}
            _ => {
                fifo.delay(self.evolution);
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
