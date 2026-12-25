// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, binary_table,
    cpm::Cpm, delay_ticks, observe_phase, qmas, redor::Redor, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const COUNT: u32 = 37;
const COUNTER: u32 = 38;
const PHASE_REGISTER: u32 = 31;

pub(super) struct Symmetric {
    pub x_power: u32,
    pub y_power: u32,
    pub x_width: u64,
    pub y_width: u64,
    pub mixing: Option<u32>,
    pub count: i32,
    pub y_active: bool,
    y_edge: u64,
    y_spacing: u64,
    x_spacing: u64,
    original_duty: f64,
}

impl Symmetric {
    pub fn read(params: &Parameters) -> Result<Self> {
        let number = |name: &str, minimum: f64, maximum: f64| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing REDOR2 {name}"))?;
            ensure!(
                (minimum..=maximum).contains(&value),
                "REDOR2 {name} is outside {minimum}–{maximum}"
            );
            Ok(value)
        };
        let width = |name| {
            if params.is_pulse(name) {
                number(name, 0.05, 100.0).map(|microseconds| microseconds * 1e-6)
            } else {
                number(name, 0.05e-6, 100.0e-6)
            }
        };
        let fine =
            |name| number(name, 0.0, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
        let count = number("nYxy8", 0.0, 32_767.0)? as i32 / 2 * 2;
        let y_active = match number("onYxy8", 1.0, 2.0)? {
            1.0 => false,
            2.0 => true,
            _ => anyhow::bail!("REDOR2 onYxy8 must be 1 or 2"),
        };
        let period = 1.0 / number("srate", 100.0, 100_000.0)?;
        let x = width("pwX180")?;
        let y = width("pwYxy8")?;
        let y_spacing = period / 2.0 - y;
        // Preserve the original operation order before rounding to 12.5 ns ticks.
        let x_spacing = period / 2.0 - y / 2.0 - x / 2.0;
        ensure!(
            y_spacing >= 0.0 && x_spacing >= 0.0,
            "REDOR2 pulses overlap at the saved rotor rate"
        );
        ensure!(
            ["Hseq", "Hmixseq"]
                .into_iter()
                .all(|name| matches!(params.text(name), Some("tppm" | "spinal"))),
            "400-MR REDOR2 requires TPPM or SPINAL decoupling settings"
        );
        let mixing = match qmas::decoupling_on(params, "Hmix")? {
            AcquisitionDecoupling::Cpm(Cpm::Off) => None,
            AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => Some(power),
            _ => anyhow::bail!(
                "400-MR REDOR2 mixing currently requires CW or zero-amplitude decoupling"
            ),
        };
        let periods = f64::from(count);
        let original_mixing = if mixing.is_some() {
            2.0 * periods * (period - 2.0 * y) + period - x
        } else {
            0.0
        };
        Ok(Self {
            x_power: fine("aX180")?,
            y_power: fine("aYxy8")?,
            x_width: delay_ticks(x),
            y_width: delay_ticks(y),
            mixing,
            count: count - 1,
            y_active,
            y_edge: delay_ticks(y / 2.0),
            y_spacing: delay_ticks(y_spacing),
            x_spacing: delay_ticks(x_spacing),
            original_duty: 4.0 * periods * y + x + original_mixing,
        })
    }

    pub fn initial_phase(&self) -> (usize, u32) {
        (COUNT as usize, self.count as u32)
    }

    pub fn ticks(&self) -> u64 {
        if self.count < 0 {
            return 0;
        }
        2 * self.y_edge
            + 2 * self.x_spacing
            + self.x_width
            + 2 * self.count as u64 * (self.y_width + self.y_spacing)
    }

    pub fn duty(&self) -> f64 {
        let actual = if self.mixing.is_some() {
            self.ticks()
        } else if self.count >= 0 {
            self.x_width + 2 * self.count as u64 * self.y_width
        } else {
            0
        };
        self.original_duty.max(actual as f64 / super::super::CLOCK)
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let cp = scan.contact.is_some();
        let mut receiver = if cp { [2, 3, 0, 1] } else { [0, 1, 2, 3] };
        if self.count < 0 {
            receiver = receiver.map(|phase| (phase + 2) % 4);
        }
        let receiver_table = if cp { 6 } else { 4 };
        fifo.code
            .extend([super::super::RTINIT, self.count as u32, COUNT]);
        table(fifo, receiver_table, &receiver);
        fifo.code.extend([TASSIGN, receiver_table, CTSS, PHASE_OPH]);

        if let Some(contact) = &scan.contact {
            Redor::prepare_contact(scan, fifo, node, contact, &[3, 0, 3, 0], &[1, 1, 3, 3]);
        } else {
            table(fifo, 0, &[0, 1, 2, 3]);
            if node == "rf1" {
                observe_phase(fifo, 0);
            } else if node == "rf2" {
                fifo.phase(PHASE_ZERO);
            }
            Redor::begin(scan, fifo, node, None);
            Redor::pulse(scan, fifo, node, "rf1", scan.observe_width, 0);
        }

        if node == "rf1" {
            fifo.pending.push(0x1c00_0000 | self.x_power);
        }
        fifo.flush();
        let x180 = if cp { 5 } else { 3 };
        if cp {
            binary_table(fifo, x180, 4, 0b1010);
        } else {
            table(fifo, x180, &[0, 1, 2, 3]);
        }
        if node == "rf1" {
            observe_phase(fifo, x180);
        }
        if self.count >= 0 {
            self.train(scan, fifo, node, cp, x180);
        }
        Redor::acquire(scan, fifo, node, receive)
    }

    fn train(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, cp: bool, x_phase: u32) {
        if node == "rf2"
            && let Some(power) = self.mixing
        {
            fifo.pending
                .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
        }
        if node != "lock1" {
            fifo.delay(self.y_edge);
        }
        if node == "rf3" {
            fifo.pending.push(0x1c00_0000 | self.y_power);
        }
        fifo.flush();
        fifo.code.extend([0xacd0_0066, PHASE_REGISTER, 30, 30, 30]);
        self.wing(scan, fifo, node, cp, false);
        if node != "lock1" {
            fifo.delay(self.x_spacing);
        }
        Redor::pulse(scan, fifo, node, "rf1", self.x_width, x_phase);
        if node == "rf3" && !cp {
            fifo.pending.push(0x1c00_0000 | self.y_power);
        }
        if node != "lock1" {
            fifo.delay(self.x_spacing);
        }
        if node == "rf3" && cp {
            fifo.pending.push(0x1c00_0000 | self.y_power);
        }
        self.wing(scan, fifo, node, cp, true);
        if node != "lock1" {
            fifo.delay(self.y_edge);
        }
        if node == "rf2" && self.mixing.is_some() {
            fifo.pending.extend([0x0800_6000, 0x0802_8028]);
        }
    }

    fn wing(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, cp: bool, second: bool) {
        let repeats = self.count > 1;
        if repeats {
            fifo.flush();
        }
        let loop_start = fifo.code.len();
        if repeats {
            fifo.code.extend([0xacd0_0082, COUNT, COUNTER, 0]);
        }
        if second {
            self.y_pulse(scan, fifo, node);
            fifo.flush();
        }
        let (xy, correction) = if cp { (3, 4) } else { (1, 2) };
        if !second {
            binary_table(fifo, xy, 8, 0x5a);
        }
        fifo.code.extend([TASSIGN, xy, 30, 33, 0xacd0_0064, 2, 30]);
        if !second {
            binary_table(fifo, correction, 4, 0);
        }
        fifo.code.extend([
            TASSIGN,
            correction,
            2,
            PHASE_REGISTER,
            0xacd0_0066,
            30,
            33,
            PHASE_REGISTER,
            PHASE_REGISTER,
        ]);
        if node == "rf3" {
            fifo.phase(PHASE_REGISTER);
        }
        if node != "lock1" {
            fifo.delay(self.y_spacing);
        }
        if !second {
            self.y_pulse(scan, fifo, node);
        }
        if repeats {
            fifo.flush();
            if node != "lock1" {
                fifo.code[loop_start + 3] = (fifo.code.len() - loop_start - 1) as u32;
            }
            fifo.code.extend([0xacd0_0083, 0, COUNTER]);
        }
    }

    fn y_pulse(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        if node == "rf3" && self.y_active {
            fifo.pending.push(0x0803_8038);
            fifo.flush();
            fifo.phase(PHASE_REGISTER);
            scan.hard_pulse(fifo, self.y_width, 0x0800_8000);
        } else if node != "lock1" {
            fifo.delay(self.y_width);
        }
    }
}
