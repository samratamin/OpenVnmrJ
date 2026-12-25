// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Direct carbon inversion (twopul) or proton inversion before CP (tancpht1).
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US, binary_table,
    observe_phase, saturation::Saturation, table,
};

pub(super) struct Inversion {
    pub delay: u64,
    pub preparation: Preparation,
    pub power: u32,
}

pub(super) enum Preparation {
    Pulse(u64),
    Saturation(Saturation),
}

impl Preparation {
    pub fn ticks(&self) -> u64 {
        match self {
            Self::Pulse(width) => *width,
            Self::Saturation(saturation) => saturation.ticks(),
        }
    }
}

impl Inversion {
    pub fn prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, contact: Option<&Contact>) {
        let receiver = if contact.is_some() { 4 } else { 2 };
        table(fifo, receiver, &[0, 2, 1, 3]);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        if contact.is_some() {
            binary_table(fifo, 2, 4, 0b1100);
            if node == "rf1" {
                observe_phase(fifo, 2);
            }
        }
        binary_table(fifo, 0, 4, 0);
        let active = if contact.is_some() { "rf2" } else { "rf1" };
        let (blank, gate, amplifier) = if contact.is_some() {
            (0x0800_8000, 0x0803_8038, 0x0802_8028)
        } else {
            (0x0800_9000, 0x0803_9039, 0x0802_9029)
        };
        if node == active {
            observe_phase(fifo, 0);
            fifo.pending.extend([0x1c00_0000 | self.power, amplifier]);
        } else if node == "rf1" {
            fifo.pending
                .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
        } else if node == "rf2" {
            fifo.phase(PHASE_ZERO);
            fifo.pending.push(0x0802_8028);
        }
        match node {
            "rf1" => scan.probe_trigger(fifo),
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
        if node == active {
            match &self.preparation {
                Preparation::Pulse(width) => {
                    fifo.pending.push(gate);
                    observe_phase(fifo, 0);
                    scan.hard_pulse(fifo, *width, blank);
                }
                Preparation::Saturation(saturation) => {
                    saturation.play(fifo, self.power, scan.scans)
                }
            }
        } else if node != "lock1" {
            fifo.delay(self.preparation.ticks());
        }
        fifo.flush();
        let phases = if contact.is_some() {
            [0, 2, 0, 2]
        } else {
            [0, 2, 1, 3]
        };
        table(fifo, 1, &phases);
        let (power, width) = contact.map_or((scan.observe_power, scan.observe_width), |cp| {
            (cp.excitation_power, cp.proton_width)
        });
        if node == active {
            observe_phase(fifo, 1);
            fifo.pending.push(0x1c00_0000 | power);
            fifo.delay(self.delay);
            fifo.pending.push(gate);
            observe_phase(fifo, 1);
            scan.hard_pulse(fifo, width, blank);
        } else if node != "lock1" {
            fifo.delay(self.delay);
            fifo.delay(width);
        }
        if contact.is_some() {
            fifo.flush();
            binary_table(fifo, 3, 4, 0b1111);
        }
    }
}
