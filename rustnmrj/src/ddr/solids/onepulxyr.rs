// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US, delay_ticks, observe_phase,
    table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct DualPulse {
    pub x_power: u32,
    pub y_width: u64,
    pub y_power: u32,
}

impl DualPulse {
    pub fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            matches!(params.text("Hseq"), Some("tppm" | "spinal")),
            "400-MR onepulxyr supports RF2 TPPM or SPINAL decoupling"
        );
        let y = params.number("pwY90").context("Missing onepulxyr pwY90")?;
        let a = params.number("aY90").context("Missing onepulxyr aY90")?;
        let x_power = params.number("aX90").context("Missing onepulxyr aX90")?;
        ensure!((0.0..=4095.0).contains(&x_power), "Invalid onepulxyr aX90");
        ensure!(
            (0.05..=100.0).contains(&y) && (0.0..=4095.0).contains(&a),
            "Invalid onepulxyr second-observe width or fine power"
        );
        let y_width = delay_ticks(y * 1e-6);
        let x = params.number("pwX90").context("Missing onepulxyr pwX90")?;
        ensure!(
            (0.05..=100.0).contains(&x),
            "Invalid onepulxyr first-observe width"
        );
        let x_width = delay_ticks(x * 1e-6);
        let difference = x_width.abs_diff(y_width);
        ensure!(
            difference == 0 || difference >= 8,
            "400-MR onepulxyr pulse centering requires equal widths or four ticks on each edge"
        );
        Ok(Self {
            x_power: (x_power * (65535.0 / 4095.0)) as u32,
            y_width,
            y_power: (a * (65535.0 / 4095.0)) as u32,
        })
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let phases = [0, 2, 1, 3];
        table(fifo, 2, &phases);
        fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
        table(fifo, 0, &phases);
        if node == "rf1" {
            observe_phase(fifo, 0);
        }
        table(fifo, 1, &phases);
        match node {
            "rf1" => fifo
                .pending
                .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]),
            "rf2" => fifo.pending.push(0x0802_8028),
            "rf3" => {
                observe_phase(fifo, 1);
                fifo.phase(PHASE_ZERO);
                fifo.pending
                    .extend([0x1c00_0000 | self.y_power, 0x0802_9029]);
            }
            _ => {}
        };
        let window = scan.observe_width.max(self.y_width);
        match node {
            "rf1" => scan.probe_trigger(fifo),
            "lock1" => return Ok(()),
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
        match node {
            "rf1" | "rf3" => {
                let (width, phase) = if node == "rf1" {
                    (scan.observe_width, 0)
                } else {
                    (self.y_width, 1)
                };
                fifo.pending.push(0x0803_9039);
                observe_phase(fifo, phase);
                let prefix = (window - width) / 2;
                fifo.delay(prefix);
                fifo.pending.push(0x0800_6006);
                fifo.delay(width);
                fifo.pending.push(0x0800_6000);
                fifo.delay(window - width - prefix);
                fifo.pending.extend([0x1000_0000, 0x1800_ffff, 0x0800_9000]);
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                fifo.delay(window);
                scan.decoupling.emit_dseq_window(
                    fifo,
                    1,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(0x0802_8028);
            }
            "ddr1" | "ddr2" => {
                fifo.delay(window);
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            _ => {
                fifo.delay(window);
                for ticks in scan.acquisition_durations() {
                    fifo.delay(ticks);
                }
            }
        }
        Ok(())
    }
}
