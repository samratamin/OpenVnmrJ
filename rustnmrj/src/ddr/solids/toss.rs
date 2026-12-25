// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// TOSS4 sideband suppression with the saved rotor period and pulse widths.
use super::{
    CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US, binary_table, delay_ticks,
    observe_phase, table,
};
use anyhow::{Result, ensure};

const PHASE: u32 = 59;
const STEP: u32 = 58;
const INDEX: u32 = 57;
const STEP_TABLE: u32 = 10;
const CT: u32 = 2;

pub(super) struct Toss {
    gaps: [u64; 5],
    width: u64,
    power: u32,
}

impl Toss {
    pub fn new(rate: f64, width: f64, power: u32) -> Result<Self> {
        let period = 1.0 / rate;
        let gaps = [
            0.1226 * period - width / 2.0 - 0.5e-6,
            0.0773 * period - width,
            0.2236 * period - width,
            1.0433 * period - width,
            0.774 * period - width / 2.0,
        ];
        ensure!(
            gaps.iter().all(|&gap| gap >= 0.0),
            "400-MR TOSS4 pwXtoss overlaps the next pulse at the saved srate"
        );
        Ok(Self {
            gaps: gaps.map(delay_ticks),
            width: delay_ticks(width),
            power,
        })
    }

    pub fn ticks(&self) -> u64 {
        4 * self.width + self.gaps.iter().sum::<u64>()
    }

    pub fn initialize(&self, fifo: &mut Fifo) {
        for register in [PHASE, STEP, INDEX] {
            fifo.code.extend([0xacd0_0065, 20, PHASE_ZERO, register]);
        }
        fifo.code.extend([0xacd0_0067, 0, INDEX]);
    }

    pub fn direct(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        table(fifo, 3, &[0, 2, 1, 3]);
        fifo.code.extend([TASSIGN, 3, CTSS, PHASE_OPH]);
        table(fifo, 1, &[0, 2, 1, 3]);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        binary_table(fifo, 0, 4, 0);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
                fifo.pending.push(0x0803_9039);
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, scan.observe_width, 0x0800_9000);
            }
            "lock1" => {}
            _ => {
                if node == "rf2" {
                    observe_phase(fifo, 0);
                    fifo.pending.push(0x0802_8028);
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.delay(scan.observe_width);
            }
        }
    }

    pub fn play(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let contact = scan.contact.is_some();
        if contact {
            fifo.flush();
            binary_table(fifo, 3, 4, 0b1111);
            if node == "rf2" {
                observe_phase(fifo, 3);
            }
        }
        if node == "rf2" {
            scan.start_decoupling(fifo);
        } else {
            fifo.flush();
        }
        let phase_table = if contact {
            binary_table(fifo, 4, 4, 0b1100);
            4
        } else {
            table(fifo, 2, &[1, 3, 2, 0]);
            2
        };
        fifo.code.extend([TASSIGN, phase_table, CT, PHASE]);
        if node == "rf1" {
            fifo.pending.extend([0x1c00_0000 | self.power, 0x0802_9029]);
            fifo.flush();
        }
        binary_table(fifo, STEP_TABLE, 4, 0b1010);
        for &gap in &self.gaps[..4] {
            fifo.flush();
            fifo.code.extend([
                TASSIGN,
                STEP_TABLE,
                INDEX,
                STEP,
                0xacd0_0064,
                2,
                INDEX,
                0xacd0_0066,
                30,
                PHASE,
                STEP,
                STEP,
            ]);
            match node {
                "rf1" => {
                    fifo.phase(STEP);
                    fifo.delay(gap);
                    fifo.pending.push(0x0800_6006);
                    fifo.delay(self.width);
                    fifo.pending.push(0x0800_6000);
                }
                "lock1" | "rf2" => {}
                _ => {
                    fifo.delay(gap);
                    fifo.delay(self.width);
                }
            }
        }
        if !matches!(node, "lock1" | "rf2") {
            fifo.delay(self.gaps[4]);
        }
    }
}
