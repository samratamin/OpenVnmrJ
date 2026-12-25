// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    Contact, Fifo, Fslg, Onepul, Record, decoupling, delay_ticks, mas_hmqc, observe_phase, ramp,
    table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE_AMP: u32 = 0x0802_9029;
const PROTON_AMP: u32 = 0x0802_8028;
const RECEIVER: [u32; 8] = [0, 2, 2, 0, 2, 0, 0, 2];
const PHASES: [&[u32]; 15] = [
    &[1, 3, 1, 3],
    &[0; 4],
    &[0; 4],
    &[0; 4],
    &[1; 4],
    &[1; 4],
    &[3; 4],
    &[1, 1, 3, 3],
    &[0, 0, 0, 0, 2, 2, 2, 2],
    &[1; 4],
    &[0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 2, 2, 2, 2, 2],
    &[3; 4],
    &[0; 4],
    &[1; 4],
    &[1; 4],
];

pub(super) struct Settings {
    fslg: Fslg,
    tau: f64,
    proton_90: f64,
    proton_180: f64,
    carbon_90: f64,
    carbon_180: f64,
    magic: f64,
    proton_power: u32,
    carbon_power: u32,
    refocus: bool,
}

impl Settings {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR MAS HSQC {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR MAS HSQC {name}={value} is outside {min}–{max}"
            );
            Ok(value)
        };
        let seconds = |name, min, max| {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok::<_, anyhow::Error>(bounded(name, min / scale, max / scale)? * scale)
        };
        let fine = |name| -> Result<u32> {
            Ok((bounded(name, 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32)
        };
        let flag = bounded("flag", -1.0e7, 1.0e7)?;
        Ok(Self {
            fslg: Fslg::read_on(params, "H", "MAS HSQC")?,
            tau: seconds("tHXhsqc", 0.0, 0.5)?,
            proton_90: seconds("pw1Hhxhsqc", 0.05e-6, 100e-6)?,
            proton_180: seconds("pw2Hhxhsqc", 0.05e-6, 100e-6)?,
            carbon_90: seconds("pw1Xhxhsqc", 0.05e-6, 100e-6)?,
            carbon_180: seconds("pw2Xhxhsqc", 0.05e-6, 100e-6)?,
            magic: seconds("pmHhxhsqc", 0.0, 100e-6)?,
            proton_power: fine("aHhxhsqc")?,
            carbon_power: fine("aXhxhsqc")?,
            refocus: flag == 0.0,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Alignment {
    CarbonLeads,
    BetweenTilts,
    ProtonLeads,
}

#[derive(Clone, Copy)]
struct Pair {
    alignment: Alignment,
    first_pad: f64,
    shared_width: f64,
}

impl Pair {
    fn centered(carbon: f64, proton: f64) -> Self {
        Self {
            alignment: if carbon > proton {
                Alignment::CarbonLeads
            } else {
                Alignment::ProtonLeads
            },
            first_pad: center_pad((carbon - proton).abs() / 2.0),
            shared_width: carbon.min(proton),
        }
    }

    fn ticks(&self) -> u64 {
        2 * delay_ticks(self.first_pad) + delay_ticks(self.shared_width)
    }
}

fn center_pad(seconds: f64) -> f64 {
    let rounded = (seconds / 0.0125e-6 + 0.5).floor() * 0.0125e-6;
    if rounded < 0.05e-6 { 0.0 } else { rounded }
}

fn shorten(delay: &mut f64, pad: f64) -> bool {
    *delay = (*delay - pad).max(0.0);
    *delay == 0.0
}

pub(super) struct MasHsqc {
    settings: Arc<Settings>,
    tau: [f64; 4],
    evolution: [f64; 2],
    pair_180: Pair,
    pair_90: Pair,
    composite: Pair,
    tppi: u32,
    quadrature: bool,
}

impl MasHsqc {
    pub(super) fn new(
        settings: Arc<Settings>,
        evolution: f64,
        increment: u32,
        quadrature: bool,
    ) -> Self {
        let mut tau = [settings.tau; 4];
        let mut evolution = [(evolution - settings.carbon_180).max(0.0) / 2.0; 2];
        let proton = settings.proton_90;
        let carbon = settings.carbon_90;
        let tilt = settings.magic;
        let composite_difference = carbon - proton - 2.0 * tilt;
        let composite = if composite_difference > 0.0 {
            let mut pad = center_pad(composite_difference / 2.0);
            if shorten(&mut tau[1], pad) {
                pad = 0.0;
            }
            if shorten(&mut evolution[0], pad) {
                pad = 0.0;
            }
            Pair {
                alignment: Alignment::CarbonLeads,
                first_pad: pad,
                shared_width: proton,
            }
        } else {
            let mut pair = Pair::centered(carbon, proton);
            if carbon > proton {
                pair.alignment = Alignment::BetweenTilts;
            }
            pair
        };
        let mut pair_180 = Pair::centered(settings.carbon_180, settings.proton_180);
        if pair_180.alignment == Alignment::CarbonLeads {
            for delay in &mut tau {
                shorten(delay, pair_180.first_pad);
            }
            if tau.contains(&0.0) {
                pair_180.first_pad = 0.0;
            }
        }
        let mut pair_90 = Pair::centered(carbon, proton);
        if pair_90.alignment == Alignment::CarbonLeads {
            if shorten(&mut tau[2], pair_90.first_pad) {
                pair_90.first_pad = 0.0;
            }
            if shorten(&mut evolution[1], pair_90.first_pad) {
                pair_90.first_pad = 0.0;
            }
        }

        Self {
            settings,
            tau,
            evolution,
            pair_180,
            pair_90,
            composite,
            tppi: 2 * (increment % 2),
            quadrature,
        }
    }

    pub(super) fn ticks(&self) -> u64 {
        let magic = self.settings.magic;
        let composite = if self.composite.alignment == Alignment::BetweenTilts {
            2 * delay_ticks(magic - self.composite.first_pad) + self.composite.ticks()
        } else {
            2 * delay_ticks(magic) + self.composite.ticks()
        };
        self.tau.into_iter().map(delay_ticks).sum::<u64>()
            + self.evolution.into_iter().map(delay_ticks).sum::<u64>()
            + 2 * self.pair_180.ticks()
            + self.pair_90.ticks()
            + composite
            + delay_ticks(self.settings.carbon_180)
    }

    pub(super) fn pattern(&self, scan: &Onepul) -> Record {
        self.settings.fslg.record(mas_hmqc::evolution_id(scan))
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 15, &RECEIVER.map(|value| (value + self.tppi) % 4));
        fifo.code
            .extend([super::TASSIGN, 15, super::CTSS, super::PHASE_OPH]);
        transfers::excite_contact(scan, fifo, node, contact, 1, [0; 4], [1, 3, 1, 3]);
        fifo.flush();
        transfers::publish(fifo, 2, [0; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);

        let mut pulse = Timeline {
            sequence: self,
            scan,
            fifo,
            node,
            published: 0,
            fslg_ticks: None,
        };
        pulse.begin_fslg();
        pulse.power("rf1", self.settings.carbon_power);
        pulse.phase("rf1", 5);
        pulse.delay(self.tau[0]);
        pulse.pair(self.pair_180, 4);
        pulse.phase("rf1", 8);
        pulse.delay(self.tau[1]);
        pulse.composite();
        pulse.phase("rf1", 10);
        pulse.delay(self.evolution[0]);
        pulse.refocus();
        pulse.phase("rf1", 12);
        pulse.delay(self.evolution[1]);
        pulse.pair(self.pair_90, 11);
        pulse.phase("rf1", 14);
        pulse.delay(self.tau[2]);
        pulse.pair(self.pair_180, 13);
        pulse.delay(self.tau[3]);
        pulse.stop_fslg();
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                observe_phase(fifo, 2);
                let id = mas_hmqc::MasHmqc::acquisition_id(scan);
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                transfers::stop(
                    &scan.decoupling,
                    fifo,
                    id,
                    &[
                        scan.receiver_delay,
                        scan.acquisition_delay,
                        scan.acquisition,
                    ],
                );
                fifo.pending.push(PROTON_AMP);
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.receiver_delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                }
            }
        }
        Ok(())
    }
}

struct Timeline<'a> {
    sequence: &'a MasHsqc,
    scan: &'a Onepul,
    fifo: &'a mut Fifo,
    node: &'a str,
    published: u16,
    fslg_ticks: Option<u64>,
}

impl Timeline<'_> {
    fn delay(&mut self, seconds: f64) {
        let ticks = delay_ticks(seconds);
        if let Some(current) = &mut self.fslg_ticks {
            *current += ticks;
        } else if self.node != "lock1" {
            self.fifo.delay(ticks);
        }
    }

    fn phase(&mut self, channel: &str, index: u32) {
        let mask = 1 << index;
        if self.published & mask == 0 {
            self.published |= mask;
            self.fifo.flush();
            let phases = PHASES[index as usize];
            if let Ok(phases) = <[u32; 4]>::try_from(phases) {
                let shift = if index == 11 {
                    self.sequence.tppi + 3 * u32::from(self.sequence.quadrature)
                } else {
                    0
                };
                transfers::publish(self.fifo, index, phases.map(|value| (value + shift) % 4));
            } else {
                table(self.fifo, index, phases);
            }
        }
        if self.node == channel {
            observe_phase(self.fifo, index);
        }
    }

    fn power(&mut self, channel: &str, fine: u32) {
        self.word(channel, 0x1c00_0000 | fine);
    }

    fn gate(&mut self, channel: &str, active: bool) {
        self.word(channel, if active { 0x0800_6006 } else { 0x0800_6000 });
    }

    fn word(&mut self, channel: &str, word: u32) {
        if self.node == channel {
            self.fifo.pending.push(word);
        }
    }

    fn begin_fslg(&mut self) {
        self.word("rf2", PROTON_AMP);
        self.phase("rf2", 3);
        if self.node == "rf2" {
            self.fslg_ticks = Some(0);
            self.sequence.settings.fslg.start(
                self.fifo,
                mas_hmqc::evolution_id(self.scan),
                self.scan.scans,
            );
        }
    }

    fn stop_fslg(&mut self) {
        if let Some(ticks) = self.fslg_ticks.take() {
            decoupling::stop_program(
                self.fifo,
                mas_hmqc::evolution_id(self.scan),
                ramp::STEP_TICKS,
                ticks,
            );
        }
    }

    fn start_proton_pulse(&mut self, phase: u32) {
        self.stop_fslg();
        self.phase("rf2", phase);
        self.power("rf2", self.sequence.settings.proton_power);
        self.gate("rf2", true);
    }

    fn finish_proton_pulse(&mut self) {
        self.gate("rf2", false);
        self.begin_fslg();
    }

    fn pair(&mut self, pair: Pair, proton_phase: u32) {
        if pair.alignment == Alignment::CarbonLeads {
            self.gate("rf1", true);
            self.delay(pair.first_pad);
            self.start_proton_pulse(proton_phase);
            self.delay(pair.shared_width);
            self.finish_proton_pulse();
            self.delay(pair.first_pad);
            self.gate("rf1", false);
        } else {
            self.start_proton_pulse(proton_phase);
            self.delay(pair.first_pad);
            self.gate("rf1", true);
            self.delay(pair.shared_width);
            self.gate("rf1", false);
            self.delay(pair.first_pad);
            self.finish_proton_pulse();
        }
    }

    fn composite(&mut self) {
        let pair = self.sequence.composite;
        let magic = self.sequence.settings.magic;
        let pad = pair.first_pad;
        match pair.alignment {
            Alignment::CarbonLeads => {
                self.gate("rf1", true);
                self.delay(pad);
                self.start_proton_pulse(6);
                self.delay(magic);
                self.phase("rf2", 7);
                self.delay(pair.shared_width);
                self.phase("rf2", 9);
                self.delay(magic);
                self.finish_proton_pulse();
                self.delay(pad);
                self.gate("rf1", false);
            }
            Alignment::BetweenTilts => {
                self.start_proton_pulse(6);
                self.delay(magic - pad);
                self.gate("rf1", true);
                self.delay(pad);
                self.phase("rf2", 7);
                self.delay(pair.shared_width);
                self.phase("rf2", 9);
                self.delay(pad);
                self.gate("rf1", false);
                self.delay(magic - pad);
                self.finish_proton_pulse();
            }
            Alignment::ProtonLeads => {
                self.start_proton_pulse(6);
                self.delay(magic);
                self.phase("rf2", 7);
                self.delay(pad);
                self.gate("rf1", true);
                self.delay(pair.shared_width);
                self.gate("rf1", false);
                self.delay(pad);
                self.phase("rf2", 9);
                self.delay(magic);
                self.finish_proton_pulse();
            }
        }
    }

    fn refocus(&mut self) {
        let seconds = self.sequence.settings.carbon_180;
        if self.node == "rf1" && self.sequence.settings.refocus {
            self.fifo.pending.push(0x0803_9039);
            self.phase("rf1", 10);
            self.scan
                .hard_pulse(self.fifo, delay_ticks(seconds), 0x0800_9000);
        } else {
            self.delay(seconds);
        }
        self.word("rf1", OBSERVE_AMP);
    }
}
