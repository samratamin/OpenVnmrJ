// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US, binary_table, dcptan::DoubleContact,
    delay_ticks, observe_phase, table,
};
use crate::ddr::acquisition::timing::indirect_volume::VolumeElement;
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE_ON: u32 = 0x0803_9039;
const OBSERVE_OFF: u32 = 0x0800_9000;
const OBSERVE_READY: u32 = 0x0802_9029;
const DECOUPLER_READY: u32 = 0x0802_8028;
const DECOUPLER_BLANK: u32 = 0x0802_e000;

pub(super) struct Rad {
    pub(super) contact: DoubleContact,
    observe_mix_power: u32,
    proton_mix_power: u32,
    observe_mix_width: u64,
    mix: Mixing,
    evolution: [u64; 2],
    requested_evolution: f64,
    second_phase: [bool; 2],
    inverted: bool,
}

enum Mixing {
    Rad(u64),
    Spc5 {
        programs: Arc<super::VolumePrograms>,
        filter: u64,
    },
}

impl Rad {
    pub(super) fn read(
        params: &Parameters,
        element: VolumeElement,
        programs: Option<Arc<super::VolumePrograms>>,
    ) -> Result<Self> {
        let contact = DoubleContact::read(params)?;
        let bounded = |name, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing RAD {name}"))?;
            ensure!((min..=max).contains(&value), "Invalid RAD {name}");
            Ok(value)
        };
        let seconds = |name, min, max| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(bounded(name, min / scale, max / scale)? * scale)
        };
        let fine =
            |name| -> Result<u32> { Ok((bounded(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32) };
        let x_width = seconds("pwX90", 0.05e-6, 100e-6)?;
        let mix = if let Some(programs) = programs {
            let filter = delay_ticks(seconds("tZF", 0.0, 1.0)?);
            Mixing::Spc5 { programs, filter }
        } else {
            let rotor = 1.0 / bounded("srate", 500.0, 100_000.0)?;
            let period = (rotor / 125e-9 + 0.5).floor() * 125e-9;
            let mix = seconds("tXmix", 0.0, 0.1)?;
            let free = ((mix / period + 0.5).floor() * period - x_width).max(0.0);
            Mixing::Rad(delay_ticks(free))
        };
        let inverted = params.text("seqfil") == Some("dcp2tan3drad");
        let order = if inverted { [0, 1] } else { [1, 0] };
        Ok(Self {
            contact,
            observe_mix_power: fine("aX90")?,
            proton_mix_power: fine("aHmix")?,
            observe_mix_width: delay_ticks(x_width),
            mix,
            evolution: order.map(|index| delay_ticks(element.delays[index])),
            requested_evolution: element.delays.iter().sum(),
            second_phase: order.map(|index| element.second_phase[index]),
            inverted,
        })
    }

    pub(super) fn elapsed(&self) -> u64 {
        self.contact.preparation_ticks()
            + self.evolution.iter().sum::<u64>()
            + self.mix_ticks()
            + match self.mix {
                Mixing::Rad(_) => 0,
                Mixing::Spc5 { filter, .. } => 2 * filter,
            }
    }

    fn mix_ticks(&self) -> u64 {
        let powered = match &self.mix {
            Mixing::Rad(free) => *free,
            Mixing::Spc5 { programs, .. } => programs.first.ticks() + programs.second.ticks(),
        };
        2 * self.observe_mix_width + powered
    }

    pub(super) fn patterns(&self, scan: &Onepul, records: &mut Vec<super::Record>) {
        if let Mixing::Spc5 { programs, .. } = &self.mix {
            let first = self.first_spc5_id(scan);
            for (offset, program) in [&programs.first, &programs.second].into_iter().enumerate() {
                records.push(super::super::pattern::record(
                    first + offset as u32,
                    program.words.clone(),
                ));
            }
        }
    }

    fn first_spc5_id(&self, scan: &Onepul) -> u32 {
        1 + u32::from(matches!(
            scan.decoupling,
            super::AcquisitionDecoupling::PhaseModulated(_)
        ))
    }

    pub(super) fn duty(&self, decoupling: bool) -> (f64, f64) {
        let evolution = self.evolution.iter().sum::<u64>() as f64 / super::super::CLOCK;
        let fixed =
            (self.contact.preparation_ticks() + self.mix_ticks()) as f64 / super::super::CLOCK;
        let stock = self.contact.duty_seconds
            + (self.mix_ticks() - 2 * self.observe_mix_width) as f64 / super::super::CLOCK;
        let preparation = fixed.max(stock);
        if decoupling {
            (preparation + evolution.max(self.requested_evolution), 0.0)
        } else {
            (preparation, evolution.min(self.requested_evolution))
        }
    }

    pub(super) fn power(&self, readout: (u32, u64), dseq_on: bool) -> [(u32, u64); 3] {
        let contact = &self.contact;
        let decoupled_evolution = if dseq_on {
            self.evolution.iter().sum()
        } else {
            0
        };
        let (observe_power, observe_time) = match &self.mix {
            Mixing::Rad(_) => (self.observe_mix_power, 2 * self.observe_mix_width),
            Mixing::Spc5 { programs, .. } => {
                (self.observe_mix_power.max(programs.power), self.mix_ticks())
            }
        };
        [
            (
                contact.x_yx.max(observe_power),
                contact.yx_ticks + observe_time,
            ),
            (
                contact
                    .h_excitation
                    .max(contact.h_hy)
                    .max(contact.h_yx)
                    .max(self.proton_mix_power)
                    .max(readout.0),
                contact.h_width
                    + contact.hy_ticks
                    + contact.yx_ticks
                    + self.mix_ticks()
                    + match self.mix {
                        Mixing::Rad(_) => 0,
                        Mixing::Spc5 { filter, .. } => 2 * filter,
                    }
                    + decoupled_evolution
                    + readout.1,
            ),
            (
                contact.y_excitation.max(contact.y_hy).max(contact.y_yx),
                contact.y_width + contact.hy_ticks + contact.yx_ticks,
            ),
        ]
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let contact = &self.contact;
        let observe = node == "rf1";
        let h = node == "rf2";
        let y = node == "rf3";
        let timed = node != "lock1";
        let (receiver, x_yx, mix_a, mix_b): (&[u32], &[u32], &[u32], &[u32]) = if self.inverted {
            (
                &[0, 2, 1, 3, 2, 0, 3, 1],
                &[0, 0, 1, 1, 2, 2, 3, 3],
                &[1, 1, 2, 2, 3, 3, 0, 0],
                &[3, 3, 0, 0, 1, 1, 2, 2],
            )
        } else {
            (&[0, 2, 3, 1], &[0, 0, 1, 1], &[3, 3, 2, 2], &[1, 1, 2, 2])
        };
        table(fifo, 9, receiver);
        fifo.code.extend([TASSIGN, 9, CTSS, PHASE_OPH]);
        let shift = u32::from(self.second_phase[1]);
        if self.inverted {
            let phases = x_yx
                .iter()
                .map(|phase| (phase + shift) % 4)
                .collect::<Vec<_>>();
            table(fifo, 6, &phases);
        } else {
            super::transfers::publish(
                fifo,
                6,
                std::array::from_fn(|index| (x_yx[index] + shift) % 4),
            );
        }
        if observe {
            observe_phase(fifo, 6);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        if h {
            observe_phase(fifo, 0);
        }
        binary_table(fifo, 2, 4, 0b1111);
        if y {
            observe_phase(fifo, 2);
        }
        let prepare = match node {
            "rf1" => Some((contact.x_yx, OBSERVE_READY)),
            "rf2" => Some((contact.h_excitation, DECOUPLER_READY)),
            "rf3" => Some((contact.y_excitation, DECOUPLER_READY)),
            _ => None,
        };
        if let Some((power, ready)) = prepare {
            fifo.pending.extend([0x1c00_0000 | power, ready]);
        }
        if observe {
            scan.probe_trigger(fifo);
        } else if timed {
            for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                fifo.delay(ticks);
            }
        }
        contact.excite(scan, fifo, node, "rf3", contact.y_width, 2);
        fifo.flush();
        if self.second_phase[0] {
            table(fifo, 3, &[2; 4]);
        } else {
            binary_table(fifo, 3, 4, 0b1111);
        }
        if y {
            observe_phase(fifo, 3);
            fifo.pending.push(0x1c00_0000 | contact.y_yx);
        }
        contact.excite(scan, fifo, node, "rf2", contact.h_width, 0);
        fifo.flush();
        binary_table(fifo, 1, 4, 0b1111);
        if h {
            observe_phase(fifo, 1);
            contact.contact(scan, fifo, (contact.hy_ticks, contact.h_hy, 1, false));
        } else if y {
            contact.contact(scan, fifo, (contact.hy_ticks, contact.y_hy, 3, false));
        } else if timed {
            fifo.delay(contact.hy_ticks);
        }
        self.evolve(scan, fifo, node, self.evolution[0]);

        fifo.flush();
        binary_table(fifo, 4, 4, 0b1111);
        if h {
            observe_phase(fifo, 4);
        }
        binary_table(fifo, 5, 4, 0b1111);
        if observe {
            contact.contact(scan, fifo, (contact.yx_ticks, contact.x_yx, 6, true));
        } else if h {
            fifo.pending
                .extend([0x1c00_0000 | contact.h_yx, DECOUPLER_READY, 0x0800_6006]);
            fifo.delay(contact.yx_ticks);
            observe_phase(fifo, 1);
            fifo.pending.push(0x0800_6000);
        } else if y {
            observe_phase(fifo, 5);
            contact.contact(scan, fifo, (contact.yx_ticks, contact.y_yx, 5, false));
        } else if timed {
            fifo.delay(contact.yx_ticks);
        }

        if matches!(self.mix, Mixing::Rad(_)) {
            fifo.flush();
            table(fifo, 7, mix_a);
            if observe {
                observe_phase(fifo, 7);
            }
        }
        if observe {
            fifo.pending.push(0x1c00_0000 | self.observe_mix_power);
        }
        self.evolve(scan, fifo, node, self.evolution[1]);
        match &self.mix {
            Mixing::Rad(free) => {
                let width = self.observe_mix_width;
                if h {
                    fifo.pending.extend([
                        0x1c00_0000 | self.proton_mix_power,
                        DECOUPLER_READY,
                        0x0800_6006,
                    ]);
                }
                if observe {
                    fifo.pending.push(OBSERVE_ON);
                    observe_phase(fifo, 7);
                    scan.hard_pulse(fifo, width, OBSERVE_OFF);
                } else if timed {
                    fifo.delay(width);
                }
                fifo.flush();
                table(fifo, 8, mix_b);
                if observe {
                    observe_phase(fifo, 8);
                    fifo.pending.push(OBSERVE_READY);
                }
                if timed {
                    fifo.delay(*free);
                }
                if observe {
                    fifo.pending.push(OBSERVE_ON);
                    observe_phase(fifo, 8);
                    scan.hard_pulse(fifo, width, OBSERVE_OFF);
                } else if timed {
                    fifo.delay(width);
                }
                if h {
                    fifo.pending.push(0x0800_6000);
                }
            }
            Mixing::Spc5 { programs, filter } => {
                self.spc5(scan, fifo, node, [mix_a, mix_b], *filter, programs);
            }
        }

        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                scan.decoupling.emit_dseq_window(
                    fifo,
                    1,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(DECOUPLER_READY);
            }
            "rf3" => {
                fifo.pending.push(DECOUPLER_BLANK);
                for ticks in scan.acquisition_durations() {
                    fifo.delay(ticks);
                }
                fifo.pending.push(DECOUPLER_READY);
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

    fn spc5(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        [first, second]: [&[u32]; 2],
        filter: u64,
        programs: &super::VolumePrograms,
    ) {
        let observe = node == "rf1";
        let timed = node != "lock1";
        if observe {
            fifo.pending.push(OBSERVE_ON);
        }
        fifo.flush();
        table(fifo, 7, first);
        if observe {
            observe_phase(fifo, 7);
            scan.hard_pulse(fifo, self.observe_mix_width, OBSERVE_OFF);
            fifo.pending.push(0x1c00_0000 | programs.power);
            self.fine_phase(fifo, 30);
            observe_phase(fifo, 7);
        } else if timed {
            fifo.delay(self.observe_mix_width);
        }
        if timed {
            fifo.delay(filter);
        }
        if node == "rf2" {
            fifo.pending
                .extend([0x1c00_0000 | self.proton_mix_power, 0x0800_6006]);
        }
        let pattern = self.first_spc5_id(scan);
        for (index, program) in [&programs.first, &programs.second].into_iter().enumerate() {
            if index != 0 {
                if observe {
                    self.fine_phase(fifo, 31);
                }
                fifo.flush();
                table(fifo, 8, second);
                if observe {
                    observe_phase(fifo, 8);
                }
            }
            if observe {
                fifo.pending.push(OBSERVE_READY);
                observe_phase(fifo, 7 + index as u32);
                fifo.pending
                    .extend([0x0800_6006, 0x1c00_0000 | programs.power]);
                program.play(scan, fifo, pattern + index as u32, program.ticks());
            } else if timed {
                fifo.delay(program.ticks());
            }
        }
        if node == "rf2" {
            fifo.pending.push(0x0800_6000);
        }
        if observe {
            fifo.pending.push(0x1c00_0000 | self.observe_mix_power);
            self.fine_phase(fifo, 26);
            observe_phase(fifo, 8);
            fifo.delay(filter);
            fifo.pending.push(OBSERVE_ON);
            observe_phase(fifo, 8);
            scan.hard_pulse(fifo, self.observe_mix_width, OBSERVE_OFF);
        } else if timed {
            fifo.delay(filter);
            fifo.delay(self.observe_mix_width);
        }
    }

    fn fine_phase(&self, fifo: &mut Fifo, register: u32) {
        fifo.flush();
        fifo.code.extend([0xacd0_012f, 0, register]);
    }

    fn evolve(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, ticks: u64) {
        if node == "rf2" {
            scan.decoupling
                .emit_dseq_window(fifo, 1, scan.scans, &[ticks]);
        } else if node != "lock1" {
            fifo.delay(ticks);
        }
    }
}
