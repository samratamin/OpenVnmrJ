// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Contact, Fifo, Fslg, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling, delay_ticks, observe_phase, ramp, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const AMP_OBSERVE: u32 = 0x0802_9029;
const AMP_PROTON: u32 = 0x0802_8028;
const RF_ON: u32 = 0x0800_6006;
const RF_OFF: u32 = 0x0800_6000;

pub(super) struct MasApt {
    spinlock: Fslg,
    power: [u32; 2],
    tau: u64,
    center: u64,
    padding: u64,
    reverse: bool,
}

impl MasApt {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let numeric = |name: &str| {
            params
                .number(name)
                .with_context(|| format!("Missing 400-MR MAS APT {name}"))
        };
        let seconds = |name: &str, min, max| -> Result<f64> {
            let mut value = numeric(name)?;
            if params.is_pulse(name) {
                value *= 1e-6;
            }
            ensure!(
                (min..=max).contains(&value),
                "400-MR MAS APT {name} is outside {min}–{max} s"
            );
            Ok(value)
        };
        let power = |name: &str| -> Result<u32> {
            let value = numeric(name)?;
            ensure!(
                (0.01..=4095.0).contains(&value),
                "400-MR MAS APT {name} is outside 0–4095"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        let carbon = seconds("pwXhxaptf", 0.05e-6, 100e-6)?;
        let proton = seconds("pwHhxaptf", 0.05e-6, 100e-6)?;
        let reverse = carbon < proton;
        let mut padding = delay_ticks((carbon - proton).abs() / 2.0);
        let tau = seconds("tHXaptf", 0.0, 0.05)?;
        let tau = if reverse {
            tau
        } else {
            let shorter = (tau - padding as f64 * ramp::TICK).max(0.0);
            if shorter == 0.0 {
                padding = 0;
            }
            shorter
        };
        Ok(Self {
            spinlock: Fslg::read_on(params, "H", "MAS APT")?,
            power: [power("aXhxaptf")?, power("aHhxaptf")?],
            tau: delay_ticks(tau),
            center: delay_ticks(carbon.min(proton)),
            padding,
            reverse,
        })
    }

    pub(super) fn pattern_id(scan: &Onepul) -> u32 {
        scan.contact_pattern_id()
            + u32::from(scan.contact.as_ref().is_some_and(|cp| cp.ramp.is_some()))
    }

    pub(super) fn pattern(&self, scan: &Onepul) -> Record {
        self.spinlock.record(Self::pattern_id(scan))
    }

    pub(super) fn ticks(&self) -> u64 {
        2 * (self.tau + self.padding) + self.center
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let pattern = Self::pattern_id(scan);
        table(fifo, 7, &[0, 2, 2, 0]);
        fifo.code.extend([TASSIGN, 7, CTSS, PHASE_OPH]);
        binary_table(fifo, 1, 4, 0);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        table(fifo, 0, &[1, 3, 1, 3]);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, AMP_OBSERVE]);
                scan.probe_trigger(fifo);
                fifo.delay(contact.proton_width);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, AMP_PROTON]);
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
        binary_table(fifo, 2, 4, 0);
        scan.contact_window(fifo, node, contact, [1, 2]);
        if node == "rf1" {
            fifo.pending.push(0x1c00_0000 | self.power[0]);
        }
        fifo.flush();
        table(fifo, 5, &[1, 1, 2, 2, 3, 3, 0, 0]);
        match node {
            "rf1" => observe_phase(fifo, 5),
            "rf2" => {
                fifo.pending.push(AMP_PROTON);
                fifo.flush();
            }
            _ => {}
        }

        binary_table(fifo, 3, 4, 0);
        self.evolve(scan, fifo, node, pattern, 3, false);
        fifo.flush();

        binary_table(fifo, 4, 4, 0b1111);
        if node == "rf2" {
            observe_phase(fifo, 4);
            fifo.pending.extend([0x1c00_0000 | self.power[1], RF_ON]);
        }
        if self.reverse && node != "lock1" {
            fifo.delay(self.padding);
            if node == "rf1" {
                fifo.pending.push(RF_ON);
            }
        }
        if node != "lock1" {
            fifo.delay(self.center);
        }
        if self.reverse && node != "lock1" {
            if node == "rf1" {
                fifo.pending.push(RF_OFF);
            }
            fifo.delay(self.padding);
        }
        if node == "rf2" {
            fifo.pending.extend([RF_OFF, AMP_PROTON]);
        }
        fifo.flush();

        binary_table(fifo, 6, 4, 0);
        self.evolve(scan, fifo, node, pattern, 6, true);
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                observe_phase(fifo, 2);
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
                fifo.pending.push(AMP_PROTON);
            }
            "lock1" => {}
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

    fn evolve(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        pattern: u32,
        phase: u32,
        second: bool,
    ) {
        let padding = if self.reverse { 0 } else { self.padding };
        match node {
            "rf2" => {
                observe_phase(fifo, phase);
                self.spinlock.start(fifo, pattern, scan.scans);
                decoupling::stop_program(fifo, pattern, ramp::STEP_TICKS, self.tau + padding);
            }
            "lock1" => {}
            _ if self.reverse => fifo.delay(self.tau),
            _ if second => {
                fifo.delay(padding);
                if node == "rf1" {
                    fifo.pending.push(RF_OFF);
                }
                fifo.delay(self.tau);
            }
            _ => {
                fifo.delay(self.tau);
                if node == "rf1" {
                    fifo.pending.push(RF_ON);
                }
                fifo.delay(padding);
            }
        }
    }
}
