// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    Contact, Fifo, Fslg, Onepul, Record, decoupling, delay_ticks, observe_phase, ramp, table,
    transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE_READY: u32 = 0x0803_9039;
const PROTON_READY: u32 = 0x0803_8038;
const PROTON_AMP: u32 = 0x0802_8028;
const RECEIVER: [u32; 16] = [0, 2, 2, 0, 2, 0, 0, 2, 2, 0, 0, 2, 0, 2, 2, 0];
const CARBON: [u32; 32] = [
    1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0,
];

pub(super) struct Settings {
    fslg: Fslg,
    tau: u64,
    proton_width: u64,
    magic_width: u64,
    carbon_width: f64,
    proton_power: u32,
    carbon_power: u32,
}

impl Settings {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR MAS HMQC {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR MAS HMQC {name} is outside {min}–{max}"
            );
            Ok(value)
        };
        let seconds = |name: &str, min, max| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(bounded(name, min / scale, max / scale)? * scale)
        };
        let fine = |name| -> Result<u32> {
            Ok((bounded(name, 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32)
        };
        Ok(Self {
            fslg: Fslg::read_on(params, "H", "MAS HMQC")?,
            tau: delay_ticks(seconds("tHXhmqc", 0.05e-6, 0.5)?),
            proton_width: delay_ticks(seconds("pwHhxhmqc", 0.05e-6, 100e-6)?),
            magic_width: delay_ticks(seconds("pmHhxhmqc", 0.05e-6, 100e-6)?),
            carbon_width: seconds("pwXhxhmqc", 0.05e-6, 100e-6)?,
            proton_power: fine("aHhxhmqc")?,
            carbon_power: fine("aXhxhmqc")?,
        })
    }
}

pub(super) struct MasHmqc {
    settings: Arc<Settings>,
    evolution_half: u64,
    tppi: u32,
    quadrature: u32,
}

impl MasHmqc {
    pub(super) fn new(
        settings: Arc<Settings>,
        evolution: f64,
        increment: u32,
        quadrature: bool,
    ) -> Self {
        let evolution_half = delay_ticks((evolution - settings.carbon_width).max(0.0) / 2.0);
        Self {
            settings,
            evolution_half,
            tppi: 2 * (increment % 2),
            quadrature: u32::from(quadrature),
        }
    }

    pub(super) fn ticks(&self) -> u64 {
        let settings = &self.settings;
        2 * settings.tau
            + 4 * settings.magic_width
            + 2 * settings.proton_width
            + 2 * self.evolution_half
            + delay_ticks(settings.carbon_width)
    }

    fn evolution_id(scan: &Onepul) -> u32 {
        1 + u32::from(
            scan.contact
                .as_ref()
                .is_some_and(|contact| contact.ramp.is_some()),
        )
    }

    pub(super) fn acquisition_id(scan: &Onepul) -> u32 {
        Self::evolution_id(scan) + 1
    }

    pub(super) fn pattern(&self, scan: &Onepul) -> Record {
        self.settings.fslg.record(Self::evolution_id(scan))
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        table(fifo, 13, &RECEIVER.map(|value| (value + self.tppi) % 4));
        fifo.code
            .extend([super::TASSIGN, 13, super::CTSS, super::PHASE_OPH]);
        transfers::excite_contact(scan, fifo, node, contact, 1, [0; 4], [1, 3, 1, 3]);
        fifo.flush();
        transfers::publish(fifo, 2, [0; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);
        if node == "rf1" {
            fifo.pending.push(0x1c00_0000 | self.settings.carbon_power);
        }
        self.begin_fslg(scan, fifo, node, 3, 0);
        self.finish_fslg(scan, fifo, node, self.settings.tau);

        let phase = self.tppi + self.quadrature;
        self.proton_triplet(
            scan,
            fifo,
            node,
            4,
            [3; 4],
            [0, 0, 2, 2].map(|value| (value + phase) % 4),
            [phase % 4; 4],
        );

        self.begin_fslg(scan, fifo, node, 7, (3 + phase) % 4);
        if node != "rf2" && node != "lock1" {
            fifo.delay(self.evolution_half);
        }
        if node == "rf1" {
            fifo.pending.push(OBSERVE_READY);
        }
        fifo.flush();
        table(fifo, 8, &CARBON);
        let carbon = delay_ticks(self.settings.carbon_width);
        match node {
            "rf1" => {
                observe_phase(fifo, 8);
                scan.hard_pulse(fifo, carbon, 0x0800_9000);
                fifo.delay(self.evolution_half);
            }
            "lock1" | "rf2" => {}
            _ => {
                fifo.delay(carbon);
                fifo.delay(self.evolution_half);
            }
        }
        if node == "rf2" {
            self.finish_fslg(scan, fifo, node, 2 * self.evolution_half + carbon);
        }
        self.proton_triplet(
            scan,
            fifo,
            node,
            9,
            [(2 + phase) % 4; 4],
            [2, 2, 2, 2, 0, 0, 0, 0],
            [1; 4],
        );

        self.begin_fslg(scan, fifo, node, 12, 0);
        self.finish_fslg(scan, fifo, node, self.settings.tau);
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                observe_phase(fifo, 2);
                let id = Self::acquisition_id(scan);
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

    fn begin_fslg(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, index: u32, phase: u32) {
        if node == "rf2" {
            fifo.pending.push(PROTON_AMP);
        }
        fifo.flush();
        transfers::publish(fifo, index, [phase; 4]);
        if node == "rf2" {
            observe_phase(fifo, index);
            self.settings
                .fslg
                .start(fifo, Self::evolution_id(scan), scan.scans);
        }
    }

    fn finish_fslg(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, ticks: u64) {
        match node {
            "rf2" => {
                decoupling::stop_program(fifo, Self::evolution_id(scan), ramp::STEP_TICKS, ticks)
            }
            "lock1" => {}
            _ => fifo.delay(ticks),
        }
    }

    fn proton_triplet(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        index: u32,
        first: [u32; 4],
        middle: impl AsRef<[u32]>,
        last: [u32; 4],
    ) {
        if node == "rf2" {
            fifo.pending.push(0x1c00_0000 | self.settings.proton_power);
        }
        let widths = [
            self.settings.magic_width,
            self.settings.proton_width,
            self.settings.magic_width,
        ];
        for (step, (phases, width)) in [first.as_slice(), middle.as_ref(), last.as_slice()]
            .into_iter()
            .zip(widths)
            .enumerate()
        {
            if node == "rf2" {
                fifo.pending.push(PROTON_READY);
            }
            fifo.flush();
            let table_id = index + step as u32;
            if let Ok(phases) = <[u32; 4]>::try_from(phases) {
                transfers::publish(fifo, table_id, phases);
            } else {
                table(fifo, table_id, phases);
            }
            match node {
                "rf2" => {
                    observe_phase(fifo, table_id);
                    scan.hard_pulse(fifo, width, 0x0800_8000);
                }
                "lock1" => {}
                _ => fifo.delay(width),
            }
        }
    }
}
