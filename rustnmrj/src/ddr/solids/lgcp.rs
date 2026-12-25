// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Lee–Goldburg contact and optional proton tilt from D. Rice's lgcp.
use super::{Contact, Onepul, TASSIGN, TICKS_2US, binary_table, observe_phase, table};
use super::{Fifo, PHASE_OPH};
use anyhow::Result;

pub(super) fn emit(
    scan: &Onepul,
    contact: &Contact,
    tilt: u64,
    fifo: &mut Fifo,
    node: &str,
    receive: impl FnOnce(&mut Fifo) -> Result<()>,
) -> Result<()> {
    table(fifo, 4, &[0, 1, 2, 3]);
    fifo.code.extend([TASSIGN, 4, super::CTSS, PHASE_OPH]);
    binary_table(fifo, 2, 4, 0b1010);
    if node == "rf1" {
        observe_phase(fifo, 2);
    }
    binary_table(fifo, 0, 4, 0b1111);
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
            proton_pulse(scan, fifo, 0, contact.proton_width);
            fifo.pending.push(0x0802_8028);
        }
        "lock1" => {}
        _ => {
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            fifo.delay(contact.proton_width);
        }
    }
    if tilt != 0 {
        if node == "rf2" {
            fifo.pending.push(0x0803_8038);
        }
        fifo.flush();
        table(fifo, 1, &[1, 1, 3, 3]);
        match node {
            "rf2" => {
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, tilt, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(tilt),
        }
    }
    fifo.flush();
    table(fifo, 3, &[0, 0, 2, 2]);
    scan.finish_contact(fifo, node, contact, [2, 3], receive)
}

fn proton_pulse(scan: &Onepul, fifo: &mut Fifo, phase: u32, width: u64) {
    fifo.pending.push(0x0803_8038);
    observe_phase(fifo, phase);
    scan.hard_pulse(fifo, width, 0x0800_8000);
}
