// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US,
    binary_table, cpm::Cpm, delay_ticks, observe_phase, ramp, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct Decor {
    pub excitation_ticks: u64,
    pub excitation_power: u32,
    pub contact_ticks: u64,
    pub contact_power: u32,
    pub evolution: u64,
    second_phase: bool,
}

impl Decor {
    pub fn read(params: &Parameters, evolution: f64, second_phase: bool) -> Result<Self> {
        ensure!(
            params.text("shYX") == Some("c")
                && params.text("chYX") == Some("fr")
                && params.number("ofYX") == Some(0.0),
            "400-MR decorcptan2d requires a constant on-carrier RF3 to RF1 contact"
        );
        let duration = |name, minimum, maximum| -> Result<f64> {
            let saved = params
                .number(name)
                .with_context(|| format!("Missing decorcptan2d {name}"))?;
            let seconds = if params.is_pulse(name) {
                saved * 1e-6
            } else {
                saved
            };
            ensure!(
                (minimum..=maximum).contains(&seconds),
                "Invalid decorcptan2d {name}"
            );
            Ok(seconds)
        };
        let fine = |name| -> Result<u32> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing decorcptan2d {name}"))?;
            ensure!(
                (0.0..=4095.0).contains(&value),
                "Invalid decorcptan2d fine power {name}"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let contact = duration("tYX", 0.2e-6, 0.05)?;
        Ok(Self {
            excitation_ticks: delay_ticks(duration("pwY90", 0.05e-6, 100e-6)?),
            excitation_power: fine("aY90")?,
            contact_ticks: delay_ticks((contact / step + 0.5).floor() * step),
            contact_power: fine("aYyx")?,
            evolution: delay_ticks(evolution),
            second_phase,
        })
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 3, &[0, 2, 0, 2]);
        fifo.code.extend([TASSIGN, 3, CTSS, PHASE_OPH]);
        binary_table(fifo, 2, 4, 0);
        if node == "rf1" {
            observe_phase(fifo, 2);
        } else if node == "rf2" {
            fifo.phase(PHASE_ZERO);
        }
        binary_table(fifo, 0, 4, 0);
        match node {
            "rf1" => fifo
                .pending
                .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]),
            "rf2" => fifo.pending.push(0x0802_8028),
            "rf3" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | self.excitation_power, 0x0802_8028]);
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
        match node {
            "rf3" => {
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, self.excitation_ticks, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(self.excitation_ticks),
        }

        let programmed_h =
            node == "rf2" && matches!(&scan.decoupling, AcquisitionDecoupling::PhaseModulated(_));
        if node == "rf2" {
            match &scan.decoupling {
                AcquisitionDecoupling::PhaseModulated(decoupler) => {
                    decoupler.start(fifo, 1, scan.scans)
                }
                AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => {
                    fifo.pending
                        .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power])
                }
                _ => {}
            }
        }
        if node != "lock1" && !programmed_h {
            fifo.delay(self.evolution);
        }
        fifo.flush();
        let contact_phases = if self.second_phase {
            [2, 0, 2, 0]
        } else {
            [1, 3, 1, 3]
        };
        table(fifo, 1, &contact_phases);
        if node == "rf3" {
            observe_phase(fifo, 1);
            fifo.pending.push(0x0802_8028);
        }

        let contact = Contact {
            proton_width: 0,
            excitation_power: self.excitation_power,
            proton_power: self.contact_power,
            ticks: self.contact_ticks,
            ramp: None,
        };
        match node {
            "rf1" | "rf3" => {
                let observe = node == "rf1";
                let (table, power, unblank) = if observe {
                    (2, scan.observe_power, 0x0802_9029)
                } else {
                    (1, self.contact_power, 0x0802_8028)
                };
                fifo.pending.push(unblank);
                observe_phase(fifo, table);
                scan.contact_pulse(fifo, &contact, power, observe);
                fifo.pending.extend([0x0800_6000, unblank]);
            }
            "lock1" => {}
            _ if !programmed_h => fifo.delay(self.contact_ticks),
            _ => {}
        }

        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                let durations = scan.acquisition_durations();
                if let AcquisitionDecoupling::PhaseModulated(decoupler) = &scan.decoupling {
                    decoupler.stop(
                        fifo,
                        1,
                        self.evolution + self.contact_ticks + durations.iter().sum::<u64>(),
                    );
                } else {
                    for ticks in durations {
                        fifo.delay(ticks);
                    }
                    if matches!(&scan.decoupling, AcquisitionDecoupling::Cpm(Cpm::Cw(_))) {
                        fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                    }
                }
                fifo.pending.push(0x0802_8028);
            }
            "rf3" => {
                scan.third_readout(fifo);
                fifo.pending.push(0x0802_8028);
            }
            "ddr1" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            "lock1" => {}
            _ => {
                for ticks in scan.acquisition_durations() {
                    fifo.delay(ticks);
                }
            }
        }
        Ok(())
    }
}
