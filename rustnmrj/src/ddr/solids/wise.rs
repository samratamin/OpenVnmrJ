// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Proton wideline evolution and mixing before the carbon CP readout.
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling::Decoupler, observe_phase, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const OBSERVE_PATTERN: u32 = 1;

pub(super) enum ObserveDecoupling {
    Off,
    Cw(u32),
    Program(Decoupler),
}

impl ObserveDecoupling {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let mode = params.text("Xseq").context("Missing WISE Xseq")?;
        ensure!(
            matches!(mode, "tppm" | "spinal"),
            "400-MR wiselgcp2d Xseq must be tppm or spinal"
        );
        let read = |prefix: &str, limit: f64, min: f64| -> Result<f64> {
            let name = format!("{prefix}X{mode}");
            let value = params
                .number(&name)
                .with_context(|| format!("Missing WISE {name}"))?;
            ensure!(
                (min..=limit).contains(&value),
                "400-MR WISE {name}={value} is outside {min}–{limit}"
            );
            Ok(value)
        };
        let power = read("a", 4095.0, 0.0)?;
        if power == 0.0 {
            return Ok(Self::Off);
        }
        let angle = read("ph", 360.0, 0.0)?;
        let pulse_units = params.is_pulse(&format!("pwX{mode}"));
        let cw_width = if pulse_units { 0.5 } else { 0.5e-6 };
        let width = read("pw", 200.0 * cw_width, 0.0)?;
        if angle == 0.0 || width <= cw_width {
            return Ok(Self::Cw((power * (65535.0 / 4095.0)) as u32));
        }
        Ok(Self::Program(Decoupler::read(params, "X")?))
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self, Self::Off)
    }

    fn play(&self, fifo: &mut Fifo, ticks: u64, scans: u32) {
        match self {
            Self::Off => fifo.delay(ticks),
            Self::Cw(power) => {
                fifo.pending
                    .extend([0x0802_9029, 0x0800_6006, 0x1c00_0000 | power]);
                fifo.delay(ticks);
                fifo.pending.extend([0x0800_6000, 0x0802_9029]);
            }
            Self::Program(decoupler) => {
                decoupler.observe_window(fifo, OBSERVE_PATTERN, scans, ticks)
            }
        }
    }
}

pub(super) struct LeeGoldburg {
    pub tilt: u64,
    pub decoupling: ObserveDecoupling,
}

pub(super) struct Wise {
    pub evolution: u64,
    pub mixing: u64,
    pub quadrature: bool,
    pub lg: Option<LeeGoldburg>,
}

impl Wise {
    pub(super) fn contact_tables(&self) -> [u32; 2] {
        [3, 4].map(|index| index + u32::from(self.lg.is_some()))
    }

    pub(super) fn pattern(&self) -> Option<Record> {
        match self.lg.as_ref().map(|lg| &lg.decoupling) {
            Some(ObserveDecoupling::Program(decoupler)) => Some(decoupler.record(OBSERVE_PATTERN)),
            _ => None,
        }
    }

    pub(super) fn has_program(&self) -> bool {
        self.lg
            .as_ref()
            .is_some_and(|lg| matches!(lg.decoupling, ObserveDecoupling::Program(_)))
    }

    pub(super) fn prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, contact: &Contact) {
        let [observe, proton] = self.contact_tables();
        let receiver = proton + 1;
        table(fifo, receiver, &[0, 2, 1, 3]);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        binary_table(fifo, observe, 4, 0b1100);
        if node == "rf1" {
            observe_phase(fifo, observe);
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
        let tilt = self.lg.as_ref().map_or(0, |lg| lg.tilt);
        for (index, phases, width, after) in [
            (0, &[][..], contact.proton_width, self.evolution),
            (
                1,
                &[0, 0, 0, 0, 3, 3, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1][..],
                contact.proton_width,
                self.mixing,
            ),
            (2, &[0, 0, 2, 2][..], contact.proton_width, 0),
            (3, &[2, 2, 2, 2][..], tilt, 0),
        ] {
            if width == 0 {
                continue;
            }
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
                    scan.hard_pulse(fifo, width, 0x0800_8000);
                    if index == 0 {
                        fifo.pending.push(0x0802_8028);
                    }
                }
                "lock1" => continue,
                _ => fifo.delay(width),
            }
            if index == 0
                && node == "rf1"
                && let Some(lg) = &self.lg
            {
                lg.decoupling.play(fifo, after, scan.scans);
            } else {
                fifo.delay(after);
            }
        }
        fifo.flush();
        binary_table(fifo, proton, 4, 0b1111);
    }
}
