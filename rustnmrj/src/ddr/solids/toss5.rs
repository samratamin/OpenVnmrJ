// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// TOSS5 and its cogwheel phase cycle from solidspack/tancpxtoss5.c.
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, RT_TABLE, TASSIGN, TICKS_2US, binary_table,
    delay_ticks, observe_phase, table,
};
use anyhow::{Result, ensure};

const PHASE: u32 = 59;
const STEP: u32 = 58;
const INDEX: u32 = 57;
const STEP_TABLE: u32 = 10;
const CT: u32 = 2;
const FINE_REGISTER: u32 = 75;
const FINE_PHASE: u32 = 0xacd0_012f;
const STEPS_PER_TURN: f64 = 65536.0;

pub(super) struct Toss5 {
    gaps: [u64; 6],
    width: u64,
    power: u32,
}

impl Toss5 {
    pub fn new(rate: f64, width: f64, power: u32) -> Result<Self> {
        let period = 1.0 / rate;
        let gaps = [
            0.2029 * period - width / 2.0,
            0.1229 * period - width,
            0.1742 * period - width,
            0.1742 * period - width,
            0.1229 * period - width,
            0.2029 * period - width / 2.0,
        ];
        ensure!(
            gaps.iter().all(|&gap| gap >= 0.0),
            "400-MR TOSS5 pwXtoss overlaps the next pulse at the saved srate"
        );
        Ok(Self {
            gaps: gaps.map(delay_ticks),
            width: delay_ticks(width),
            power,
        })
    }

    pub fn ticks(&self) -> u64 {
        5 * self.width + self.gaps.iter().sum::<u64>()
    }

    pub(super) fn prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, contact: &Contact) {
        for register in [PHASE, STEP, INDEX] {
            fifo.code.extend([0xacd0_0065, 20, PHASE_ZERO, register]);
        }
        fifo.code.extend([0xacd0_0067, 0, INDEX]);
        let receiver: [u32; 44] = std::array::from_fn(|index| [0, 2, 1, 3][index / 11]);
        table(fifo, 6, &receiver);
        fifo.code.extend([TASSIGN, 6, CTSS, PHASE_OPH]);
        table(
            fifo,
            1,
            &[0, 3724, 7447, 2979, 6703, 2234, 5958, 1489, 5213, 745, 4468],
        );
        if node == "rf1" {
            fine_phase(fifo, 1);
        }
        contact_phase_table(fifo, 2);
        if node == "rf1" {
            observe_phase(fifo, 2);
        }
        let excite: [u32; 22] = std::array::from_fn(|index| if index < 11 { 0 } else { 2 });
        table(fifo, 0, &excite);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
                fifo.delay(contact.proton_width);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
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
        binary_table(fifo, 3, 4, 15);
    }

    pub(super) fn play(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        fifo.flush();
        binary_table(fifo, 4, 4, 15);
        if node == "rf2" {
            observe_phase(fifo, 4);
            scan.start_decoupling(fifo);
        }
        contact_phase_table(fifo, 5);
        fifo.code.extend([TASSIGN, 5, CT, PHASE]);
        if node == "rf1" {
            fifo.pending.extend([0x1c00_0000 | self.power, 0x0802_9029]);
            fifo.flush();
        }
        binary_table(fifo, STEP_TABLE, 5, 0);
        for (index, &gap) in self.gaps[..5].iter().enumerate() {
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
            let phase_table = if index % 2 == 0 { 9 } else { 8 };
            if index < 2 {
                let step = if index == 0 { -5.0 } else { -6.0 };
                let phases: [u32; 11] = std::array::from_fn(|i| {
                    (step * i as f64 * STEPS_PER_TURN / 11.0)
                        .round()
                        .rem_euclid(STEPS_PER_TURN) as u32
                });
                table(fifo, phase_table, &phases);
            }
            match node {
                "rf1" => {
                    fine_phase(fifo, phase_table);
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
            fifo.delay(self.gaps[5]);
        }
    }
}

fn fine_phase(fifo: &mut Fifo, index: u32) {
    fifo.code.extend([
        TASSIGN,
        index,
        CTSS,
        FINE_REGISTER,
        FINE_PHASE,
        32768,
        FINE_REGISTER,
    ]);
}

fn contact_phase_table(fifo: &mut Fifo, index: u32) {
    // The firmware packs the first 22 zero phases and the remaining 22 one phases.
    fifo.code.extend([
        RT_TABLE,
        0x4000_0000 | index,
        44,
        0,
        1,
        0,
        1,
        9,
        0xffc0_0000,
        0x0fff,
    ]);
}
