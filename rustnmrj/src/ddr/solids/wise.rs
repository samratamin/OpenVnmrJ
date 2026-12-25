// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Proton wideline evolution and mixing before the carbon CP readout.
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US, binary_table, observe_phase, table,
};

pub(super) struct Wise {
    pub evolution: u64,
    pub mixing: u64,
    pub quadrature: bool,
}

impl Wise {
    pub(super) fn prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, contact: &Contact) {
        table(fifo, 5, &[0, 2, 1, 3]);
        fifo.code.extend([TASSIGN, 5, CTSS, PHASE_OPH]);
        binary_table(fifo, 3, 4, 0b1100);
        if node == "rf1" {
            observe_phase(fifo, 3);
        }
        let excite = [0, 2, 2, 0, 3, 1, 1, 3, 2, 0, 0, 2, 1, 3, 3, 1];
        table(
            fifo,
            0,
            &excite.map(|phase| (phase + u32::from(self.quadrature)) % 4),
        );
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
        for (index, phases, after) in [
            (0, &[][..], self.evolution),
            (
                1,
                &[0, 0, 0, 0, 3, 3, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1][..],
                self.mixing,
            ),
            (2, &[0, 0, 2, 2][..], 0),
        ] {
            if node == "rf2" {
                fifo.pending.push(0x0803_8038);
            }
            if index != 0 {
                fifo.flush();
                table(fifo, index, phases);
            }
            match node {
                "rf2" => {
                    observe_phase(fifo, index);
                    scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
                    if index == 0 {
                        fifo.pending.push(0x0802_8028);
                    }
                }
                "lock1" => continue,
                _ => fifo.delay(contact.proton_width),
            }
            fifo.delay(after);
        }
        fifo.flush();
        binary_table(fifo, 4, 4, 0b1111);
    }
}
