// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::startup::{OFFSET_TICKS, Startup};
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US, binary_table, delay_ticks,
    observe_phase, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const AMPLIFIER: [u32; 2] = [0x0802_9029, 0x0802_8028];

pub(super) struct Moist {
    prelock: Option<(u64, u64, u32)>,
    proton_offset: f64,
    acquisition_offset: f64,
}

impl Moist {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let bounded = |name: &str, min, max| -> Result<f64> {
            let number = params
                .number(name)
                .with_context(|| format!("Missing 400-MR SAMMY MOIST {name}"))?;
            ensure!(
                (min..=max).contains(&number),
                "400-MR SAMMY MOIST {name} is outside {min}–{max}"
            );
            Ok(number)
        };
        let pulse = |name: &str| -> Result<u64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            let seconds = bounded(name, 0.0, 0.05 / scale)? * scale;
            Ok(delay_ticks(seconds))
        };
        let prelock = if bounded("onHlock", 0.0, 1.0)? > 0.0 {
            Some((
                pulse("pwHlock")?,
                pulse("pwHcomp")?,
                (bounded("aHcomp", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32,
            ))
        } else {
            None
        };
        let proton_offset = bounded("dof", -200_000.0, 200_000.0)?;
        let acquisition_offset = bounded("ofHdec", -50_000.0, 50_000.0)?;
        Ok(Self {
            prelock,
            proton_offset,
            acquisition_offset,
        })
    }

    fn receiver_delay(&self, scan: &Onepul) -> (u64, bool) {
        let retune = self.acquisition_offset != 0.0;
        let delay = scan
            .receiver_delay
            .saturating_sub(if retune { 2 * TICKS_2US } else { 0 });
        let change = retune
            && !matches!(
                scan.decoupling,
                super::AcquisitionDecoupling::PhaseModulated(_)
            );
        (delay, change)
    }

    pub(super) fn prelock_ticks(&self) -> u64 {
        self.prelock
            .map_or(0, |(lock, compensation, _)| lock + compensation)
    }
    pub(super) fn extra_ticks(&self, scan: &Onepul) -> u64 {
        scan.contact.as_ref().map_or(0, |contact| 2 * contact.ticks) + self.prelock_ticks()
    }

    pub(super) fn sampling_delay(&self, scan: &Onepul) -> u64 {
        let (delay, change) = self.receiver_delay(scan);
        delay + OFFSET_TICKS * (1 + u64::from(change))
    }

    pub(super) fn standalone(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup =
            startup.context("Use 400-MR site settings for MOIST CP carrier validation")?;
        self.prepare(scan, contact, fifo, node, true);
        table(fifo, 7, &[2; 4]);
        // The original standalone sequence never stops readout decoupling.
        // End the finite RF window before restoring the programmed carrier.
        self.acquire(scan, fifo, node, startup, 7, receive)
    }

    pub(super) fn prepare(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        standalone: bool,
    ) {
        const EXCITATION: [u32; 4] = [1, 3, 1, 3];
        let (receiver, receiver_phases) = if standalone {
            (8, [0, 2, 0, 2])
        } else {
            (10, EXCITATION)
        };
        table(fifo, receiver, &receiver_phases);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        binary_table(fifo, 3, 4, 0);
        if node == "rf1" {
            observe_phase(fifo, 3);
        }
        table(fifo, 0, &EXCITATION);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, AMPLIFIER[0]]);
                scan.probe_trigger(fifo);
                fifo.delay(contact.proton_width);
                if self.prelock.is_none() {
                    fifo.pending.push(0x0800_6006);
                }
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, AMPLIFIER[1]]);
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
                fifo.pending.extend([AMPLIFIER[1], 0x0800_6006]);
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.delay(contact.proton_width);
            }
        }
        fifo.flush();

        if let Some((lock, compensation, power)) = self.prelock {
            binary_table(fifo, 1, 4, 0);
            if node == "rf2" {
                observe_phase(fifo, 1);
            }
            if node != "lock1" {
                fifo.delay(lock);
            }
            fifo.flush();
            table(fifo, 2, &[3; 4]);
            if node == "rf2" {
                observe_phase(fifo, 2);
                fifo.pending.push(0x1c00_0000 | power);
            }
            if node != "lock1" {
                fifo.delay(compensation);
            }
            if node == "rf1" {
                fifo.pending.push(0x0800_6006);
            }
            fifo.flush();
        }
        binary_table(fifo, 5, 4, 0);
        if node == "rf2" {
            observe_phase(fifo, 5);
            fifo.pending.push(0x1c00_0000 | contact.proton_power);
        }
        if node != "lock1" {
            fifo.delay(contact.ticks);
        }
        match node {
            "rf1" => observe_phase(fifo, 3),
            "rf2" => observe_phase(fifo, 5),
            _ => {}
        }
        if node != "lock1" {
            fifo.delay(contact.ticks);
        }
        fifo.flush();
        table(fifo, 4, &[2; 4]);
        if node == "rf1" {
            observe_phase(fifo, 4);
        }
        table(fifo, 6, &[2; 4]);
        match node {
            "rf1" => {
                fifo.delay(contact.ticks);
                fifo.pending.push(0x0800_6000);
            }
            "rf2" => {
                observe_phase(fifo, 6);
                fifo.delay(contact.ticks);
                fifo.pending.push(0x0800_6000);
                if !standalone {
                    fifo.pending.push(AMPLIFIER[1]);
                }
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
        fifo.flush();
    }

    pub(super) fn acquire(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: &Startup,
        phase: u32,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        // The original subtracts four microseconds even when the programmed
        // decoupler interlock suppresses the carrier change.
        let (delay, change) = self.receiver_delay(scan);
        match node {
            "rf1" => {
                fifo.pending.push(0x0802_f000);
                if change {
                    fifo.delay(OFFSET_TICKS);
                }
                fifo.delay(delay);
                fifo.pending.extend([0x0802_f000, 0x0801_0000]);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
                fifo.pending.push(0x0801_0010);
                fifo.delay(OFFSET_TICKS);
                fifo.pending.push(AMPLIFIER[0]);
            }
            "rf2" => {
                observe_phase(fifo, phase);
                let id = scan.decoupler_pattern_id();
                transfers::start(&scan.decoupling, fifo, id, scan.scans);
                let channel = &startup.channels[1];
                if change {
                    fifo.pending.extend(
                        channel.offset_words(self.proton_offset + self.acquisition_offset)?,
                    );
                }
                transfers::stop(
                    &scan.decoupling,
                    fifo,
                    id,
                    &[delay, scan.acquisition_delay, scan.acquisition],
                );
                fifo.pending
                    .extend(channel.offset_words(self.proton_offset)?);
                fifo.pending.push(AMPLIFIER[1]);
            }
            "lock1" => {}
            _ => {
                if change {
                    fifo.delay(OFFSET_TICKS);
                }
                fifo.delay(delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(scan.acquisition_delay);
                    fifo.delay(scan.acquisition);
                }
                fifo.delay(OFFSET_TICKS);
            }
        }
        Ok(())
    }
}
