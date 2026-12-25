// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US, binary_table, delay_ticks,
    observe_phase, ramp, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct PairedContact {
    pub x_power: u32,
    y_power: u32,
    contact: Contact,
    pub duty_seconds: f64,
}

impl PairedContact {
    pub fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            params.text("shHX") == Some("c")
                && params.text("chHX") == Some("fr")
                && params.text("shYramp") == Some("c")
                && params.number("dYramp") == Some(0.0)
                && params.number("ofHX") == Some(0.0)
                && params.number("ofYramp") == Some(0.0),
            "400-MR tancpxyr requires constant on-carrier HX and Y contacts with zero Y ramp width"
        );
        ensure!(
            matches!(params.text("Hseq"), Some("tppm" | "spinal")),
            "400-MR tancpxyr supports RF2 TPPM or SPINAL decoupling"
        );
        let fine = |name| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing tancpxyr {name}"))?;
            ensure!(
                (0.0..=4095.0).contains(&value),
                "Invalid tancpxyr fine power {name}"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        let seconds = |name, minimum, maximum| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing tancpxyr {name}"))?;
            let value = if params.is_pulse(name) {
                value * 1e-6
            } else {
                value
            };
            ensure!(
                (minimum..=maximum).contains(&value),
                "Invalid tancpxyr timing {name}"
            );
            Ok(value)
        };
        let h: f64 = seconds("pwH90", 0.05e-6, 100e-6)?;
        let duration: f64 = seconds("tHX", 0.2e-6, 0.05)?;
        let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let contact = Contact {
            proton_width: delay_ticks(h),
            excitation_power: fine("aH90")?,
            proton_power: fine("aHhx")?,
            ticks: delay_ticks((duration / step + 0.5).floor() * step),
            ramp: None,
        };
        Ok(Self {
            x_power: fine("aXhx")?,
            y_power: fine("aYramp")?,
            duty_seconds: (h + duration)
                .max((contact.proton_width + contact.ticks) as f64 / super::super::CLOCK),
            contact,
        })
    }

    pub fn ticks(&self) -> u64 {
        self.contact.proton_width + self.contact.ticks
    }

    pub fn power(&self, readout: (u32, u64)) -> [(u32, u64); 3] {
        [
            (self.x_power, self.contact.ticks),
            (
                self.contact
                    .excitation_power
                    .max(self.contact.proton_power)
                    .max(readout.0),
                self.ticks() + readout.1,
            ),
            (self.y_power, self.contact.ticks),
        ]
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 4, &[0, 2, 1, 3]);
        fifo.code.extend([TASSIGN, 4, CTSS, PHASE_OPH]);
        binary_table(fifo, 1, 4, 0b1100);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        binary_table(fifo, 2, 4, 0b1100);
        if node == "rf3" {
            observe_phase(fifo, 2);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | self.x_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
            }
            "lock1" => {}
            _ => {
                match node {
                    "rf3" => {
                        observe_phase(fifo, 0);
                        fifo.pending
                            .extend([0x1c00_0000 | self.y_power, 0x0802_9029]);
                    }
                    "rf2" => fifo
                        .pending
                        .extend([0x1c00_0000 | self.contact.excitation_power, 0x0802_8028]),
                    _ => {}
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }

        match node {
            "rf2" => {
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, self.contact.proton_width, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(self.contact.proton_width),
        }
        fifo.flush();
        binary_table(fifo, 3, 4, 0b1111);
        if node == "rf2" {
            observe_phase(fifo, 3);
        }

        match node {
            "rf1" | "rf2" | "rf3" => {
                let (gate, table, power) = match node {
                    "rf1" => (0x0802_9029, 1, self.x_power),
                    "rf2" => (0x0802_8028, 3, self.contact.proton_power),
                    _ => (0x0802_9029, 2, self.y_power),
                };
                fifo.pending.push(gate);
                observe_phase(fifo, table);
                scan.contact_pulse(fifo, &self.contact, power, node != "rf2");
                fifo.pending.extend([0x0800_6000, gate]);
            }
            "lock1" => {}
            _ => fifo.delay(self.contact.ticks),
        }

        match node {
            "rf1" | "rf3" => scan.observe_acquire(fifo),
            "rf2" => {
                scan.decoupling.emit_dseq_window(
                    fifo,
                    1,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(0x0802_8028);
            }
            "ddr1" | "ddr2" => {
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
