// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Inversion recovery after CP in solidspack/psglib/tancpxt1.c.
use super::{Fifo, Onepul, observe_phase, table};

pub(super) struct Relaxation {
    pub delay: u64,
    pub width: u64,
    pub power: u32,
}

impl Relaxation {
    pub(super) fn emit(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, contact_table: u32) {
        for (index, phases) in [
            (3, &[3, 3, 1, 1, 0, 0, 2, 2][..]),
            (4, &[2, 2, 0, 0, 3, 3, 1, 1][..]),
        ] {
            if node == "rf1" {
                if index == 3 {
                    fifo.pending.push(0x1c00_0000 | self.power);
                }
                fifo.pending.push(0x0803_9039);
            }
            fifo.flush();
            table(fifo, index, phases);
            match node {
                "rf1" => {
                    observe_phase(fifo, index);
                    scan.hard_pulse(fifo, self.width, 0x0800_9000);
                    if index == 3 {
                        observe_phase(fifo, contact_table);
                        fifo.pending.push(0x0802_9029);
                    }
                }
                "lock1" => continue,
                _ => fifo.delay(self.width),
            }
            if index == 3 {
                fifo.delay(self.delay);
            }
        }
    }
}
