// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Contact, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US,
    binary_table, cpm::Cpm, delay_ticks, observe_phase, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct Trapdor {
    first: u64,
    second: u64,
    pub evolution: u64,
    pub recovery: u64,
    pub proton_fine: u32,
    pub third_fine: u32,
}

impl Trapdor {
    pub fn read(params: &Parameters) -> Result<Self> {
        let time = |name: &str, minimum: f64, maximum: f64| -> Result<u64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing trapdorycpx {name}"))?;
            let seconds = if params.is_pulse(name) {
                value * 1e-6
            } else {
                value
            };
            ensure!(
                (minimum..=maximum).contains(&seconds),
                "Invalid trapdorycpx {name}={value}"
            );
            Ok(delay_ticks(seconds))
        };
        let fine = |name: &str| -> Result<u32> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing trapdorycpx {name}"))?;
            ensure!(
                (0.0..=4095.0).contains(&value),
                "Invalid trapdorycpx fine power {name}={value}"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        Ok(Self {
            first: time("pw1Hhytrap", 0.05e-6, 100e-6)?,
            second: time("pw2Hhytrap", 0.05e-6, 100e-6)?,
            evolution: time("t1HYtrap", 0.05e-6, 0.1)?,
            recovery: time("t2HYtrap", 0.0, 0.1)?,
            proton_fine: fine("aHhytrap")?,
            third_fine: fine("aYhytrap")?,
        })
    }

    pub fn duty_ticks(&self) -> u64 {
        self.proton_ticks() + self.evolution
    }

    pub fn proton_ticks(&self) -> u64 {
        self.first + self.second
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 5, &[0, 2, 1, 3]);
        fifo.code.extend([TASSIGN, 5, CTSS, PHASE_OPH]);
        binary_table(fifo, 3, 4, 0b1100);
        if node == "rf1" {
            observe_phase(fifo, 3);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        if node == "rf2" {
            observe_phase(fifo, 0);
        }
        binary_table(fifo, 1, 4, 0);
        match node {
            "rf1" => fifo
                .pending
                .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]),
            "rf2" => fifo
                .pending
                .extend([0x1c00_0000 | self.proton_fine, 0x0802_8028]),
            "rf3" => {
                observe_phase(fifo, 1);
                fifo.pending
                    .extend([0x1c00_0000 | self.third_fine, 0x0802_8028]);
            }
            _ => {}
        }
        match node {
            "rf1" => scan.probe_trigger(fifo),
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
        self.proton_pulse(scan, fifo, node, self.first, 0);
        fifo.flush();
        binary_table(fifo, 2, 4, 0);
        match node {
            "rf2" => {
                observe_phase(fifo, 2);
                fifo.pending.push(0x0802_8028);
                fifo.delay(self.evolution);
            }
            "rf3" => {
                fifo.pending.push(0x0800_6006);
                fifo.delay(self.evolution);
                fifo.pending.push(0x0800_6000);
            }
            "lock1" => {}
            _ => fifo.delay(self.evolution),
        }
        self.proton_pulse(scan, fifo, node, self.second, 2);
        fifo.flush();
        binary_table(fifo, 4, 4, 0b1111);
        if node == "rf2" {
            observe_phase(fifo, 4);
            fifo.pending.push(0x0802_8028);
            observe_phase(fifo, 4);
            fifo.pending.push(0x1c00_0000 | contact.proton_power);
        }
        if node != "lock1" {
            fifo.delay(self.recovery);
        }
        match node {
            "rf1" | "rf2" => {
                let observe = node == "rf1";
                let (table, power, unblank) = if observe {
                    (3, scan.observe_power, 0x0802_9029)
                } else {
                    (4, contact.proton_power, 0x0802_8028)
                };
                fifo.pending.push(unblank);
                observe_phase(fifo, table);
                scan.contact_pulse(fifo, contact, power, observe);
                fifo.pending.extend([0x0800_6000, unblank]);
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                if let AcquisitionDecoupling::Cpm(mode) = &scan.decoupling {
                    if let Cpm::Cw(power) = mode {
                        fifo.pending
                            .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | *power]);
                    }
                    fifo.delay(scan.receiver_delay);
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                    if matches!(mode, Cpm::Cw(_)) {
                        fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                    }
                    fifo.pending.push(0x0802_8028);
                } else {
                    scan.program_decoupler(fifo);
                }
            }
            "ddr1" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            "lock1" => {}
            _ => {
                if node == "rf3" {
                    fifo.pending.push(0x0802_e000);
                }
                fifo.delay(scan.receiver_delay);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
                if node == "rf3" {
                    fifo.pending.push(0x0802_8028);
                }
            }
        }
        Ok(())
    }

    fn proton_pulse(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, ticks: u64, table: u32) {
        match node {
            "rf2" => {
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, table);
                scan.hard_pulse(fifo, ticks, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(ticks),
        }
    }
}
