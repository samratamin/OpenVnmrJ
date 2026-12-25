// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack exsy2d: States phase cycling and two programmed decoupling windows.
use super::{CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US, observe_phase, table};

pub(super) struct Exsy {
    pub evolution: u64,
    pub mixing: u64,
    pub proton_mix_power: Option<u32>,
    pub quadrature: bool,
}

const FIRST: [u32; 16] = [0, 2, 0, 2, 0, 2, 0, 2, 1, 3, 1, 3, 1, 3, 1, 3];
const SECOND: [u32; 32] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3,
];
const THIRD: [u32; 16] = [0, 0, 1, 1, 2, 2, 3, 3, 1, 1, 2, 2, 3, 3, 0, 0];
const RECEIVER: [u32; 32] = [
    2, 0, 3, 1, 0, 2, 1, 3, 3, 1, 0, 2, 1, 3, 2, 0, 0, 2, 1, 3, 2, 0, 3, 1, 1, 3, 2, 0, 3, 1, 0, 2,
];

impl Exsy {
    pub(super) fn emit(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        table(fifo, 3, &RECEIVER);
        fifo.code.extend([TASSIGN, 3, CTSS, PHASE_OPH]);
        table(
            fifo,
            0,
            &FIRST.map(|phase| (phase + u32::from(self.quadrature)) % 4),
        );
        match node {
            "rf1" => self.observe(scan, fifo),
            "rf2" => self.decouple(scan, fifo),
            "lock1" => {
                table(fifo, 1, &SECOND);
                table(fifo, 2, &THIRD);
            }
            _ => self.passive(scan, fifo, node == "ddr1"),
        }
    }

    fn observe(&self, scan: &Onepul, fifo: &mut Fifo) {
        observe_phase(fifo, 0);
        fifo.pending
            .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
        scan.probe_trigger(fifo);
        self.pulse(scan, fifo, 0);
        fifo.delay(self.evolution);
        fifo.flush();
        table(fifo, 1, &SECOND);
        observe_phase(fifo, 1);
        self.pulse(scan, fifo, 1);
        fifo.delay(self.mixing);
        fifo.flush();
        table(fifo, 2, &THIRD);
        observe_phase(fifo, 2);
        self.pulse(scan, fifo, 2);
        scan.observe_acquire(fifo);
    }

    fn pulse(&self, scan: &Onepul, fifo: &mut Fifo, table: u32) {
        fifo.pending.push(0x0803_9039);
        observe_phase(fifo, table);
        scan.hard_pulse(fifo, scan.observe_width, 0x0800_9000);
    }

    fn decouple(&self, scan: &Onepul, fifo: &mut Fifo) {
        fifo.phase(PHASE_ZERO);
        fifo.pending.push(0x0802_8028);
        for ticks in [scan.d1, TICKS_2US, TICKS_2US, scan.observe_width] {
            fifo.delay(ticks);
        }
        scan.start_decoupling(fifo);
        table(fifo, 1, &SECOND);
        scan.stop_decoupling(fifo, self.evolution);
        if let Some(power) = self.proton_mix_power {
            fifo.pending.extend([0x1c00_0000 | power, 0x0800_6006]);
        }
        fifo.delay(scan.observe_width);
        fifo.delay(self.mixing);
        if self.proton_mix_power.is_some() {
            fifo.pending.push(0x0800_6000);
        }
        scan.start_decoupling(fifo);
        table(fifo, 2, &THIRD);
        scan.stop_decoupling(
            fifo,
            scan.observe_width + scan.receiver_delay + scan.acquisition_delay + scan.acquisition,
        );
        fifo.pending.push(0x0802_8028);
    }

    fn passive(&self, scan: &Onepul, fifo: &mut Fifo, receiver: bool) {
        for ticks in [
            scan.d1,
            TICKS_2US,
            TICKS_2US,
            scan.observe_width,
            self.evolution,
        ] {
            fifo.delay(ticks);
        }
        fifo.flush();
        table(fifo, 1, &SECOND);
        fifo.delay(scan.observe_width);
        fifo.delay(self.mixing);
        fifo.flush();
        table(fifo, 2, &THIRD);
        fifo.delay(scan.observe_width);
        fifo.delay(scan.receiver_delay);
        if !receiver {
            fifo.delay(scan.acquisition_delay);
            fifo.delay(scan.acquisition);
        }
    }
}
