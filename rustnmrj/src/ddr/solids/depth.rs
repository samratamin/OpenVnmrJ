// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Direct-polarization DEPTH filter from solidspack onepuldpth.
use super::{CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US, observe_phase, table};

pub(super) struct Depth {
    pub width: u64,
    pub power: u32,
}

const EXCITE: [u32; 16] = [0, 2, 3, 1, 2, 0, 1, 3, 0, 2, 3, 1, 2, 0, 1, 3];
const FIRST: [u32; 16] = [0, 2, 3, 1, 3, 1, 2, 0, 2, 0, 1, 3, 1, 3, 0, 2];
const SECOND: [u32; 16] = [0, 3, 1, 0, 3, 0, 0, 1, 0, 3, 1, 0, 3, 0, 0, 1];
const RECEIVER: [u32; 16] = [0, 0, 3, 3, 2, 2, 1, 1, 0, 0, 3, 3, 2, 2, 1, 1];

impl Depth {
    pub(super) fn emit(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        table(fifo, 3, &RECEIVER);
        fifo.code.extend([TASSIGN, 3, CTSS, PHASE_OPH]);
        table(fifo, 0, &EXCITE);
        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
                fifo.pending.push(0x0803_9039);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, scan.observe_width, 0x0800_9000);
                fifo.pending.push(0x1c00_0000 | self.power);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(0x0802_8028);
            }
            _ => {}
        }
        if node != "lock1" && node != "rf1" {
            for ticks in [scan.d1, TICKS_2US, TICKS_2US, scan.observe_width] {
                fifo.delay(ticks);
            }
        }
        if self.width > 0 {
            for (index, phases) in [(1, &FIRST), (2, &SECOND)] {
                if node == "rf1" {
                    fifo.pending.push(0x0803_9039);
                }
                fifo.flush();
                table(fifo, index, phases);
                match node {
                    "rf1" => {
                        observe_phase(fifo, index);
                        scan.hard_pulse(fifo, self.width, 0x0800_9000);
                    }
                    "lock1" => {}
                    _ => fifo.delay(self.width),
                }
            }
        }
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => scan.program_decoupler(fifo),
            "lock1" => {}
            _ => {
                fifo.delay(scan.receiver_delay);
                if node != "ddr1" {
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                }
            }
        }
    }
}
