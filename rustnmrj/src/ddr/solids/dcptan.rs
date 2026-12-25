// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US, binary_table, delay_ticks,
    observe_phase, ramp, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct DoubleContact {
    pub duty_seconds: f64,
    pub h_width: u64,
    pub y_width: u64,
    pub h_excitation: u32,
    pub y_excitation: u32,
    pub hy_ticks: u64,
    pub yx_ticks: u64,
    pub h_hy: u32,
    pub y_hy: u32,
    pub x_yx: u32,
    pub h_yx: u32,
    pub y_yx: u32,
}

impl DoubleContact {
    pub fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            matches!(params.text("Hseq"), Some("tppm" | "spinal")),
            "400-MR dcptan supports RF2 TPPM or SPINAL decoupling"
        );
        for (shape, offset, channel) in [("shHY", "ofHY", "chHY"), ("shYX", "ofYX", "chYX")] {
            ensure!(
                params.text(shape) == Some("c")
                    && params.number(offset) == Some(0.0)
                    && params.text(channel) == Some("fr"),
                "400-MR dcptan requires constant on-carrier HY and YX contacts"
            );
        }
        let fine = |name| -> Result<u32> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing dcptan {name}"))?;
            ensure!(
                (0.0..=4095.0).contains(&value),
                "Invalid dcptan fine power {name}"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        let duration = |name, minimum, maximum| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing dcptan {name}"))?;
            let seconds = if params.is_pulse(name) {
                value * 1e-6
            } else {
                value
            };
            ensure!(
                (minimum..=maximum).contains(&seconds),
                "Invalid dcptan timing {name}"
            );
            Ok(seconds)
        };
        let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let contact = |seconds: f64| delay_ticks((seconds / step + 0.5_f64).floor() * step);
        let h = duration("pwH90", 0.05e-6, 100e-6)?;
        let y = duration("pwY90", 0.05e-6, 100e-6)?;
        let hy = duration("tHY", 0.2e-6, 0.05)?;
        let yx = duration("tYX", 0.2e-6, 0.05)?;
        let x = duration("pwX90", 0.0, 100e-6)?;
        let h_width = delay_ticks(h);
        let y_width = delay_ticks(y);
        let hy_ticks = contact(hy);
        let yx_ticks = contact(yx);
        let actual_seconds = (h_width + y_width + hy_ticks + yx_ticks) as f64 / super::super::CLOCK;
        Ok(Self {
            duty_seconds: (h + y + hy + yx).max(actual_seconds) + 2.0 * x,
            h_width,
            y_width,
            h_excitation: fine("aH90")?,
            y_excitation: fine("aY90")?,
            hy_ticks,
            yx_ticks,
            h_hy: fine("aHhy")?,
            y_hy: fine("aYhy")?,
            x_yx: fine("aXyx")?,
            h_yx: fine("aHyx")?,
            y_yx: fine("aYyx")?,
        })
    }

    pub fn preparation_ticks(&self) -> u64 {
        self.h_width + self.y_width + self.hy_ticks + self.yx_ticks
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let unblank = if node == "rf1" {
            0x0802_9029
        } else {
            0x0802_8028
        };
        table(fifo, 7, &[0, 2, 1, 3, 2, 0, 3, 1]);
        fifo.code.extend([TASSIGN, 7, CTSS, PHASE_OPH]);
        table(fifo, 6, &[0, 0, 1, 1, 2, 2, 3, 3]);
        if node == "rf1" {
            observe_phase(fifo, 6);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        if node == "rf2" {
            observe_phase(fifo, 0);
        }
        binary_table(fifo, 2, 4, 0b1111);
        let fine = match node {
            "rf1" => Some(scan.observe_power),
            "rf2" => Some(self.h_excitation),
            "rf3" => {
                observe_phase(fifo, 2);
                Some(self.y_excitation)
            }
            _ => None,
        };
        if let Some(fine) = fine {
            fifo.pending.extend([0x1c00_0000 | fine, unblank]);
        }
        match node {
            "rf1" => scan.probe_trigger(fifo),
            "lock1" => {}
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                    fifo.delay(ticks);
                }
            }
        }
        self.excite(scan, fifo, node, "rf3", self.y_width, 2);
        fifo.flush();
        binary_table(fifo, 3, 4, 0b1111);
        if node == "rf3" {
            observe_phase(fifo, 3);
            fifo.pending.push(0x1c00_0000 | self.y_yx);
        }
        self.excite(scan, fifo, node, "rf2", self.h_width, 0);
        fifo.flush();
        binary_table(fifo, 1, 4, 0b1111);
        match node {
            "rf2" => {
                observe_phase(fifo, 1);
                self.contact(scan, fifo, (self.hy_ticks, self.h_hy, 1, false));
            }
            "rf3" => self.contact(scan, fifo, (self.hy_ticks, self.y_hy, 3, false)),
            "lock1" => {}
            _ => fifo.delay(self.hy_ticks),
        }
        fifo.flush();
        binary_table(fifo, 4, 4, 0b1111);
        if node == "rf2" {
            observe_phase(fifo, 4);
        }
        binary_table(fifo, 5, 4, 0b1111);
        match node {
            "rf1" => self.contact(scan, fifo, (self.yx_ticks, scan.observe_power, 6, true)),
            "rf2" => {
                fifo.pending
                    .extend([0x1c00_0000 | self.h_yx, unblank, 0x0800_6006]);
                fifo.delay(self.yx_ticks);
                observe_phase(fifo, 1);
                fifo.pending.push(0x0800_6000);
            }
            "rf3" => {
                observe_phase(fifo, 5);
                self.contact(scan, fifo, (self.yx_ticks, self.y_yx, 5, false));
                fifo.pending.push(0x0802_e000);
            }
            "lock1" => {}
            _ => fifo.delay(self.yx_ticks),
        }

        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                scan.decoupling.emit_dseq_window(
                    fifo,
                    1,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(unblank);
            }
            "rf3" => {
                fifo.pending.push(0x0802_e000);
                for ticks in scan.acquisition_durations() {
                    fifo.delay(ticks);
                }
                fifo.pending.push(unblank);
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

    pub(super) fn excite(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        transmitter: &str,
        width: u64,
        phase: u32,
    ) {
        if node == transmitter {
            fifo.pending.push(0x0803_8038);
            observe_phase(fifo, phase);
            scan.hard_pulse(fifo, width, 0x0800_8000);
        } else if node != "lock1" {
            fifo.delay(width);
        }
    }

    pub(super) fn contact(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        (ticks, power, phase, observe): (u64, u32, u32, bool),
    ) {
        let contact = Contact {
            proton_width: 0,
            excitation_power: 0,
            proton_power: power,
            ticks,
            ramp: None,
        };
        let unblank = if observe { 0x0802_9029 } else { 0x0802_8028 };
        fifo.pending.push(unblank);
        observe_phase(fifo, phase);
        scan.contact_pulse(fifo, &contact, power, observe);
        fifo.pending.extend([0x0800_6000, unblank]);
    }
}
