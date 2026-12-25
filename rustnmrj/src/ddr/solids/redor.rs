// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US,
    binary_table, cpm::Cpm, delay_ticks, observe_phase, qmas, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const COUNT: u32 = 37;
const COUNTER: u32 = 38;
const X_PHASE: u32 = 31;
const Y_PHASE: u32 = 32;

pub(super) struct Redor {
    pub cycles: u32,
    pub y_active: bool,
    pub x_power: u32,
    pub y_power: u32,
    pub x_width: u64,
    pub y_width: u64,
    pub mixing_power: Option<u32>,
    prefix: u64,
    before_y: u64,
    before_x: u64,
    suffix: u64,
    original_duty: f64,
}

impl Redor {
    pub fn read(params: &Parameters) -> Result<Self> {
        let number = |name: &str, low: f64, high: f64| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing REDOR {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "REDOR {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let fine =
            |name| number(name, 0.0, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
        let count = number("nXYxy8", 0.0, 32_767.0)?;
        ensure!(count.fract() == 0.0, "REDOR nXYxy8 must be integral");
        let y_active = match number("onYxyxy8", 1.0, 2.0)? {
            1.0 => false,
            2.0 => true,
            _ => anyhow::bail!("REDOR onYxyxy8 must be 1 or 2"),
        };
        let width = |name| {
            if params.is_pulse(name) {
                number(name, 0.05, 100.0).map(|microseconds| microseconds * 1e-6)
            } else {
                number(name, 0.05e-6, 100.0e-6)
            }
        };
        let x = width("pwXxyxy8")?;
        let y = width("pwYxyxy8")?;
        let period = 1.0 / number("srate", 100.0, 100_000.0)?;
        let fraction = number("fXYxy8", 0.0, 1.0)?;
        let between_y = (1.0 - fraction) * period - (x + y) / 2.0;
        let between_x = fraction * period - (x + y) / 2.0;
        ensure!(
            between_x >= 0.0 && between_y >= 0.0,
            "REDOR pulses overlap at the saved rotor rate and fraction"
        );
        ensure!(
            ["Hseq", "Hmixseq"]
                .into_iter()
                .all(|name| matches!(params.text(name), Some("tppm" | "spinal"))),
            "400-MR REDOR requires TPPM or SPINAL decoupling settings"
        );
        let mixing_power = match qmas::decoupling_on(params, "Hmix")? {
            AcquisitionDecoupling::Cpm(Cpm::Off) => None,
            AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => Some(power),
            _ => anyhow::bail!(
                "400-MR REDOR mixing currently requires CW or zero-amplitude decoupling"
            ),
        };
        Ok(Self {
            cycles: count as u32,
            y_active,
            x_power: fine("aXxyxy8")?,
            y_power: fine("aYxyxy8")?,
            x_width: delay_ticks(x),
            y_width: delay_ticks(y),
            mixing_power,
            prefix: delay_ticks(x / 2.0),
            before_y: delay_ticks(between_y),
            before_x: delay_ticks(between_x),
            suffix: delay_ticks(period - x / 2.0),
            original_duty: count
                * (x + y
                    + if mixing_power.is_some() {
                        period - x - y
                    } else {
                        0.0
                    }),
        })
    }

    pub fn initial_phase(&self) -> (usize, u32) {
        (COUNT as usize, self.cycles)
    }

    pub fn ticks(&self) -> u64 {
        if self.cycles == 0 {
            return 0;
        }
        self.prefix
            + u64::from(self.cycles) * (self.before_y + self.y_width + self.before_x + self.x_width)
            + self.suffix
    }

    pub fn duty(&self) -> f64 {
        let active = if self.mixing_power.is_some() {
            self.ticks()
        } else {
            u64::from(self.cycles) * (self.x_width + self.y_width)
        };
        self.original_duty.max(active as f64 / super::super::CLOCK)
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let cp = scan.contact.is_some();
        let mut phases = if cp {
            vec![0, 2, 1, 3, 2, 0, 3, 1]
        } else {
            vec![0, 2, 1, 3]
        };
        let correction = match self.cycles % 8 {
            1 | 7 => [0, 0, 2, 2],
            2 | 6 => [2; 4],
            3 | 5 => [2, 2, 0, 0],
            _ => [0; 4],
        };
        for (index, phase) in phases.iter_mut().enumerate() {
            *phase = (*phase + correction[index % 4]) % 4;
        }
        let receiver_table = if cp { 6 } else { 4 };
        fifo.code.extend([super::super::RTINIT, self.cycles, COUNT]);
        table(fifo, receiver_table, &phases);
        fifo.code.extend([TASSIGN, receiver_table, CTSS, PHASE_OPH]);
        if let Some(contact) = &scan.contact {
            Self::prepare_contact(
                scan,
                fifo,
                node,
                contact,
                &[0, 0, 1, 1, 2, 2, 3, 3],
                &[1, 3, 1, 3],
            );
        } else {
            table(fifo, 0, &[1, 3, 2, 0]);
            if node == "rf1" {
                observe_phase(fifo, 0);
            } else if node == "rf2" {
                fifo.phase(PHASE_ZERO);
            }
            Self::begin(scan, fifo, node, None);
            Self::pulse(scan, fifo, node, "rf1", scan.observe_width, 0);
        }
        if self.cycles != 0 {
            self.train(scan, fifo, node, cp);
        }
        Self::acquire(scan, fifo, node, receive)
    }

    pub(super) fn acquire(
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                scan.decoupling.emit_dseq_window(
                    fifo,
                    1,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(0x0802_8028);
            }
            "rf3" => {
                fifo.pending.push(0x0802_e000);
                for ticks in scan.acquisition_durations() {
                    fifo.delay(ticks);
                }
                fifo.pending.push(0x0802_8028);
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

    pub(super) fn begin(scan: &Onepul, fifo: &mut Fifo, node: &str, contact: Option<&Contact>) {
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
            }
            "lock1" => {}
            _ => {
                if let Some(contact) = contact.filter(|_| node == "rf2") {
                    fifo.pending.push(0x1c00_0000 | contact.excitation_power);
                }
                if matches!(node, "rf2" | "rf3") {
                    fifo.pending.push(0x0802_8028);
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
    }

    pub(super) fn prepare_contact(
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        contact: &Contact,
        x: &[u32],
        h: &[u32],
    ) {
        table(fifo, 1, x);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        table(fifo, 0, h);
        if node == "rf2" {
            observe_phase(fifo, 0);
        }
        Self::begin(scan, fifo, node, Some(contact));
        Self::pulse(scan, fifo, node, "rf2", contact.proton_width, 0);
        fifo.flush();
        binary_table(fifo, 2, 4, 0);
        if node == "rf2" {
            observe_phase(fifo, 2);
        }
        match node {
            "rf1" | "rf2" => {
                let observe = node == "rf1";
                let (gate, phase, power) = if observe {
                    (0x0802_9029, 1, scan.observe_power)
                } else {
                    (0x0802_8028, 2, contact.proton_power)
                };
                fifo.pending.push(gate);
                observe_phase(fifo, phase);
                scan.contact_pulse(fifo, contact, power, observe);
                fifo.pending.extend([0x0800_6000, gate]);
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
    }

    pub(super) fn pulse(
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        transmitter: &str,
        width: u64,
        phase: u32,
    ) {
        if node == transmitter {
            let observe = node == "rf1";
            fifo.pending
                .push(if observe { 0x0803_9039 } else { 0x0803_8038 });
            observe_phase(fifo, phase);
            scan.hard_pulse(fifo, width, if observe { 0x0800_9000 } else { 0x0800_8000 });
        } else if node != "lock1" {
            fifo.delay(width);
        }
    }

    fn train(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, cp: bool) {
        if node == "rf2"
            && let Some(power) = self.mixing_power
        {
            fifo.pending
                .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
        }
        if node != "lock1" {
            fifo.delay(self.prefix);
        }
        if let Some(power) = match node {
            "rf1" => Some(self.x_power),
            "rf3" => Some(self.y_power),
            _ => None,
        } {
            fifo.pending.push(0x1c00_0000 | power);
        }
        fifo.flush();
        if cp {
            fifo.code.extend([0xacd0_0065, 20, PHASE_ZERO, 30]);
        } else {
            fifo.code.extend([0xacd0_0066, 31, 30, 30, 30]);
        }
        let loop_start = fifo.code.len();
        let repeats = !cp || self.cycles > 1;
        if repeats {
            fifo.code.extend([0xacd0_0082, COUNT, COUNTER, 0]);
        }
        let (xy, x, y) = if cp { (5, 3, 4) } else { (3, 1, 2) };
        binary_table(fifo, xy, 8, 0x5a);
        fifo.code.extend([TASSIGN, xy, 30, 33, 0xacd0_0064, 2, 30]);
        binary_table(fifo, x, 4, 0);
        fifo.code.extend([TASSIGN, x, 2, X_PHASE]);
        binary_table(fifo, y, 4, 0);
        fifo.code.extend([
            TASSIGN,
            y,
            2,
            Y_PHASE,
            0xacd0_0066,
            30,
            33,
            X_PHASE,
            X_PHASE,
            0xacd0_0066,
            30,
            33,
            Y_PHASE,
            Y_PHASE,
        ]);
        match node {
            "rf1" => fifo.phase(X_PHASE),
            "rf3" => fifo.phase(Y_PHASE),
            _ => {}
        }
        if node != "lock1" {
            fifo.delay(self.before_y);
        }
        if node == "rf3" && self.y_active {
            fifo.pending.push(0x0803_8038);
            fifo.flush();
            fifo.phase(Y_PHASE);
            scan.hard_pulse(fifo, self.y_width, 0x0800_8000);
        } else if node != "lock1" {
            fifo.delay(self.y_width);
        }
        if node != "lock1" {
            fifo.delay(self.before_x);
        }
        if node == "rf1" {
            fifo.pending.push(0x0803_9039);
            fifo.flush();
            fifo.phase(X_PHASE);
            scan.hard_pulse(fifo, self.x_width, 0x0800_9000);
        } else if node != "lock1" {
            fifo.delay(self.x_width);
        }
        if repeats {
            fifo.flush();
            if node != "lock1" {
                fifo.code[loop_start + 3] = (fifo.code.len() - loop_start - 1) as u32;
            }
            fifo.code.extend([0xacd0_0083, 0, COUNTER]);
        }
        if node != "lock1" {
            fifo.delay(self.suffix);
        }
        if node == "rf2" && self.mixing_power.is_some() {
            fifo.pending.extend([0x0800_6000, 0x0802_8028]);
        }
    }
}
