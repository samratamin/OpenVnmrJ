// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US,
    binary_table, cpm::Cpm, delay_ticks, observe_phase, qmas, ramp, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct Inept {
    pub x_power: u32,
    y_power: u32,
    preparation: Preparation,
    widths: [[f64; 2]; 2],
    gaps: [u64; 4],
    refocused: bool,
    mixing: Option<u32>,
}

enum Preparation {
    Direct { power: u32, width: u64 },
    Polarized { contact: Contact, y_power: u32 },
}

impl Preparation {
    fn ticks(&self) -> u64 {
        match self {
            Self::Direct { width, .. } => *width,
            Self::Polarized { contact, .. } => contact.proton_width + contact.ticks,
        }
    }
}

impl Inept {
    pub fn read(params: &Parameters) -> Result<Self> {
        let number = |name: &str, minimum: f64, maximum: f64| -> Result<f64> {
            let raw = params
                .number(name)
                .with_context(|| format!("Missing INEPT {name}"))?;
            ensure!(
                (minimum..=maximum).contains(&raw),
                "INEPT {name} is outside {minimum}–{maximum}"
            );
            Ok(raw)
        };
        let seconds = |name, minimum: f64, maximum: f64| {
            if params.is_pulse(name) {
                number(name, minimum * 1e6, maximum * 1e6).map(|value| value * 1e-6)
            } else {
                number(name, minimum, maximum)
            }
        };
        let fine =
            |name| number(name, 0.0, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
        let widths = [
            [
                seconds("pw1Yyxinept", 0.05e-6, 100e-6)?,
                seconds("pw1Xyxinept", 0.05e-6, 100e-6)?,
            ],
            [
                seconds("pw2Yyxinept", 0.05e-6, 100e-6)?,
                seconds("pw2Xyxinept", 0.05e-6, 100e-6)?,
            ],
        ];
        let first = widths[0][0].max(widths[0][1]) / 2.0;
        let second = widths[1][0].max(widths[1][1]) / 2.0;
        let t1 = seconds("t1YXinept", 0.0, 0.1)?;
        let t2 = seconds("t2YXinept", 0.0, 0.1)?;
        let refocused = matches!(
            params.text("seqfil"),
            Some("ineptxyrefonepul" | "ineptxyreftancp")
        );
        let preparation = if matches!(
            params.text("seqfil"),
            Some("ineptxytancp" | "ineptxyreftancp")
        ) {
            ensure!(
                params.text("shHY") == Some("c")
                    && params.text("chHY") == Some("fr")
                    && params.number("ofHY") == Some(0.0),
                "400-MR INEPT contact requires a constant on-carrier HY contact"
            );
            let duration = seconds("tHY", 0.2e-6, 0.05)?;
            let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
            Preparation::Polarized {
                contact: Contact {
                    proton_width: delay_ticks(seconds("pwH90", 0.05e-6, 100e-6)?),
                    excitation_power: fine("aH90")?,
                    proton_power: fine("aHhy")?,
                    ticks: delay_ticks((duration / step + 0.5).floor() * step),
                    ramp: None,
                },
                y_power: fine("aYhy")?,
            }
        } else {
            Preparation::Direct {
                power: fine("aY90")?,
                width: delay_ticks(seconds("pwY90", 0.05e-6, 100e-6)?),
            }
        };
        let gaps = [
            t1 - first,
            t1 - first - first - second,
            t2 - first - second,
            t2 - first - second - first,
        ];
        ensure!(
            gaps[..if refocused { 4 } else { 2 }]
                .iter()
                .all(|gap| *gap >= 0.0),
            "INEPT pulses overlap their saved transfer delays"
        );
        ensure!(
            ["Hseq", "Hmixseq"]
                .into_iter()
                .all(|name| matches!(params.text(name), Some("tppm" | "spinal"))),
            "400-MR INEPT requires TPPM or SPINAL decoupling settings"
        );
        let mixing = match qmas::decoupling_on(params, "Hmix")? {
            AcquisitionDecoupling::Cpm(Cpm::Off) => None,
            AcquisitionDecoupling::Cpm(Cpm::Cw(amplitude)) => Some(amplitude),
            _ => anyhow::bail!(
                "400-MR INEPT mixing currently requires CW or zero-amplitude decoupling"
            ),
        };
        Ok(Self {
            x_power: fine("aXyxinept")?,
            y_power: fine("aYyxinept")?,
            preparation,
            widths,
            gaps: gaps.map(|gap| delay_ticks(gap.max(0.0))),
            refocused,
            mixing,
        })
    }

    fn pair_ticks(widths: [f64; 2], channel: usize) -> u64 {
        let center = delay_ticks(widths[0].min(widths[1]));
        let half = delay_ticks((widths[0] - widths[1]).abs() / 2.0);
        center
            + if widths[channel] >= widths[1 - channel] {
                2 * half
            } else {
                0
            }
    }

    fn widths_on(&self, channel: usize) -> u64 {
        let first = Self::pair_ticks(self.widths[0], channel);
        let second = Self::pair_ticks(self.widths[1], channel);
        first * u64::from(1 + u32::from(self.refocused)) + second
    }

    fn mixing_ticks(&self) -> u64 {
        let mut total = match self.preparation {
            Preparation::Direct { width, .. } => width,
            Preparation::Polarized { .. } => 0,
        };
        for index in 0..if self.refocused { 3 } else { 2 } {
            let widths = self.widths[index % 2];
            total +=
                self.gaps[index] + Self::pair_ticks(widths, 0).max(Self::pair_ticks(widths, 1));
        }
        total + if self.refocused { self.gaps[3] } else { 0 }
    }

    pub fn ticks(&self) -> u64 {
        self.mixing_ticks()
            + match self.preparation {
                Preparation::Polarized { .. } => self.preparation.ticks(),
                Preparation::Direct { .. } => 0,
            }
    }

    pub fn duty(&self, readout_on: bool) -> u64 {
        let count = if self.refocused { 2 } else { 1 };
        let pulses = self
            .widths
            .iter()
            .map(|&widths| {
                Self::pair_ticks(widths, 0)
                    .max(Self::pair_ticks(widths, 1))
                    .max(delay_ticks(widths[0].max(widths[1])))
            })
            .sum::<u64>();
        let gaps = if readout_on {
            self.gaps[..if self.refocused { 4 } else { 2 }].iter().sum()
        } else {
            0
        };
        let original = self.preparation.ticks() + count * pulses + gaps;
        original.max(if self.mixing.is_some() {
            self.ticks()
        } else {
            0
        })
    }

    pub fn power(&self, readout: (u32, u64)) -> [(u32, u64); 3] {
        let (prep_h, prep_y) = match &self.preparation {
            Preparation::Direct { power, width } => ((0, 0), (*power, *width)),
            Preparation::Polarized { contact, y_power } => (
                (
                    contact.excitation_power.max(contact.proton_power),
                    contact.proton_width + contact.ticks,
                ),
                (*y_power, contact.ticks),
            ),
        };
        let mixing = self
            .mixing
            .map_or((0, 0), |power| (power, self.mixing_ticks()));
        [
            (self.x_power, self.widths_on(1)),
            (
                readout.0.max(mixing.0).max(prep_h.0),
                readout.1 + mixing.1 + prep_h.1,
            ),
            (self.y_power.max(prep_y.0), prep_y.1 + self.widths_on(0)),
        ]
    }

    pub fn mixes(&self) -> bool {
        self.mixing.is_some() || matches!(self.preparation, Preparation::Polarized { .. })
    }

    pub fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let polarized = matches!(self.preparation, Preparation::Polarized { .. });
        let shift = if polarized { 2 } else { 0 };
        let receiver = shift + if self.refocused { 7 } else { 5 };
        table(fifo, receiver, &[0, 0, 2, 2, 1, 1, 3, 3]);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        let x_first = shift + 2;
        table(fifo, x_first, &[0, 2, 0, 2]);
        if node == "rf1" {
            observe_phase(fifo, x_first);
        }
        self.prepare(scan, fifo, node);
        fifo.flush();
        let first = [shift + 1, x_first];
        table(fifo, first[0], &[0, 2, 0, 2]);
        Self::channel_phase(fifo, node, first);
        match node {
            "rf1" => fifo
                .pending
                .extend([0x1c00_0000 | self.x_power, 0x0802_9029]),
            "rf3" => fifo
                .pending
                .extend([0x1c00_0000 | self.y_power, 0x0802_8028]),
            _ => {}
        }
        self.pair(fifo, node, 0, first);
        fifo.flush();
        let second = [shift + 3, shift + 4];
        table(fifo, second[0], &[1, 1, 3, 3]);
        if node == "rf3" {
            observe_phase(fifo, second[0]);
        }
        table(
            fifo,
            second[1],
            &[0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3],
        );
        if node == "rf1" {
            observe_phase(fifo, second[1]);
        }
        self.pair(fifo, node, 1, second);
        if self.refocused {
            fifo.flush();
            let third = [shift + 5, shift + 6];
            table(fifo, third[0], &[0, 2, 0, 2, 1, 3, 1, 3]);
            if node == "rf3" {
                observe_phase(fifo, third[0]);
            }
            table(fifo, third[1], &[0, 2, 0, 2]);
            if node == "rf1" {
                observe_phase(fifo, third[1]);
            }
            self.pair(fifo, node, 2, third);
            if node != "lock1" {
                fifo.delay(self.gaps[3]);
            }
        }
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                if self.mixing.is_some() {
                    fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                }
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

    fn prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let (width, pulse_node) = match &self.preparation {
            Preparation::Direct { power, width } => {
                if node == "rf2" {
                    fifo.phase(PHASE_ZERO);
                }
                table(fifo, 0, &[0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 2, 2, 2, 2, 2]);
                if node == "rf3" {
                    observe_phase(fifo, 0);
                    fifo.pending.push(0x1c00_0000 | power);
                }
                (*width, "rf3")
            }
            Preparation::Polarized { contact, y_power } => {
                table(fifo, 0, &[1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 3, 3, 3, 3, 3, 3]);
                if node == "rf2" {
                    observe_phase(fifo, 0);
                }
                table(fifo, 2, &[3; 4]);
                if node == "rf3" {
                    observe_phase(fifo, 2);
                    fifo.pending.push(0x1c00_0000 | y_power);
                } else if node == "rf2" {
                    fifo.pending.push(0x1c00_0000 | contact.excitation_power);
                }
                (contact.proton_width, "rf2")
            }
        };
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | self.x_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
            }
            "lock1" => {}
            _ => {
                if matches!(node, "rf2" | "rf3") {
                    fifo.pending.push(0x0802_8028);
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }

        if matches!(self.preparation, Preparation::Direct { .. }) {
            self.start_mixing(fifo, node);
        }
        if node == pulse_node {
            fifo.pending.push(0x0803_8038);
            observe_phase(fifo, 0);
            scan.hard_pulse(fifo, width, 0x0800_8000);
        } else if node != "lock1" {
            fifo.delay(width);
        }

        if let Preparation::Polarized { contact, y_power } = &self.preparation {
            fifo.flush();
            binary_table(fifo, 1, 4, 0);
            match node {
                "rf2" => {
                    observe_phase(fifo, 1);
                    Self::contact(scan, fifo, contact, 1, contact.proton_power);
                    fifo.phase(PHASE_ZERO);
                }
                "rf3" => Self::contact(scan, fifo, contact, 2, *y_power),
                "lock1" => {}
                _ => fifo.delay(contact.ticks),
            }
            self.start_mixing(fifo, node);
        }
    }

    fn contact(scan: &Onepul, fifo: &mut Fifo, contact: &Contact, phase: u32, power: u32) {
        fifo.pending.push(0x0802_8028);
        observe_phase(fifo, phase);
        scan.contact_pulse(fifo, contact, power, false);
        fifo.pending.extend([0x0800_6000, 0x0802_8028]);
    }

    fn start_mixing(&self, fifo: &mut Fifo, node: &str) {
        if node == "rf2"
            && let Some(power) = self.mixing
        {
            fifo.pending
                .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
        }
    }

    fn channel_phase(fifo: &mut Fifo, node: &str, phases: [u32; 2]) {
        match node {
            "rf1" => observe_phase(fifo, phases[1]),
            "rf3" => observe_phase(fifo, phases[0]),
            _ => {}
        }
    }

    fn pair(&self, fifo: &mut Fifo, node: &str, index: usize, phases: [u32; 2]) {
        if node == "lock1" {
            return;
        }
        fifo.delay(self.gaps[index]);
        let [y, x] = self.widths[index % 2];
        let y_first = y > x;
        // The stock solids helper assigns the first phase to the wider gate,
        // and selects X first for an exact tie.
        let first = if y_first { "rf3" } else { "rf1" };
        let second = if y_first { "rf1" } else { "rf3" };
        let half = delay_ticks((y - x).abs() / 2.0);
        let center = delay_ticks(y.min(x));
        if matches!(node, "rf1" | "rf3") {
            fifo.pending.push(if node == "rf1" {
                0x0802_9029
            } else {
                0x0802_8028
            });
            observe_phase(fifo, phases[usize::from(node == second)]);
        }
        if node == first {
            fifo.pending.push(0x0800_6006);
        }
        fifo.delay(half);
        if node == second {
            fifo.pending.push(0x0800_6006);
        }
        fifo.delay(center);
        if node == second {
            fifo.pending.push(0x0800_6000);
        }
        fifo.delay(half);
        if node == first {
            fifo.pending.push(0x0800_6000);
        }
    }
}
