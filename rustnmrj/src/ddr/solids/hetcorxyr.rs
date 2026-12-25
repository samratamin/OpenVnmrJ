// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, PhasePulse, Record, TASSIGN, TICKS_2US,
    binary_table,
    coherent_train::{Method, Train, Wave},
    decoupling, delay_ticks, observe_phase, ramp, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const OBSERVE_READY: u32 = 0x0802_9029;
const PROTON_READY: u32 = 0x0802_8028;
pub(super) const ACQUISITION_PATTERN: u32 = 4;

pub(super) struct Settings {
    pulses: [SequencePulse; 3],
    half_evolution: u64,
    x_refocusing: u64,
    x_after: u32,
    x_power: u32,
    y_power: u32,
    h_tilt: u64,
    h_tilt_power: u32,
    contact: Contact,
    reported_duty: f64,
}

struct SequencePulse {
    waveform: Wave,
    power: u32,
}

impl SequencePulse {
    fn shape(width: f64, offset: f64, power: u32, phase: &mut f64) -> Result<Self> {
        let pulse = PhasePulse::new(width, offset, *phase, 0.0)?;
        *phase = pulse.ending_phase();
        let (step, states, words) = pulse.into_waveform();
        Ok(Self {
            waveform: Wave {
                step,
                states,
                words,
            },
            power,
        })
    }

    fn ticks(&self) -> u64 {
        self.waveform.ticks()
    }

    fn emit(&self, fifo: &mut Fifo, scans: u32, id: u32, phase: u32) {
        let wave = &self.waveform;
        observe_phase(fifo, phase);
        fifo.pending.extend([0x0800_6006, 0x1c00_0000 | self.power]);
        decoupling::start_program(
            fifo,
            id,
            wave.step,
            wave.step * wave.states,
            wave.words.len() as u32 / wave.states,
            scans,
        );
        decoupling::stop_on_channel(
            fifo,
            id,
            wave.step,
            self.ticks(),
            [0x0803_f03f, 0x0800_f000, OBSERVE_READY],
        );
    }
}

impl Settings {
    pub(super) fn read(params: &Parameters, maximum: f64) -> Result<Self> {
        let number = |name: &str, min, max| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing paired HETCOR {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR paired HETCOR {name}={value} is outside {min}–{max}"
            );
            Ok::<_, anyhow::Error>(value)
        };
        let seconds = |name: &str, min, max| {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok::<_, anyhow::Error>(number(name, min / scale, max / scale)? * scale)
        };
        let power = |name: &str| {
            Ok::<_, anyhow::Error>((number(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32)
        };
        ensure!(
            params.text("shHX") == Some("c")
                && params.text("chHX") == Some("fr")
                && params.number("ofHX") == Some(0.0)
                && params.text("shYramp") == Some("c")
                && params.number("ofYramp") == Some(0.0)
                && params.number("dYramp") == Some(0.0)
                && matches!(params.text("Hseq"), Some("tppm" | "spinal")),
            "400-MR paired HETCOR requires constant on-carrier HX and Y contacts and TPPM or SPINAL readout"
        );
        let h_tilt = seconds("pwHtilt", 0.2e-6, 100e-6)?;
        let h_tilt_power = power("aHtilt")?;
        let h_width = seconds("pwH90", 0.05e-6, 100e-6)?;
        let tilt_offset = number("ofHtilt", -50_000.0, 50_000.0)?;
        let refocusing = seconds("pwX180", 0.05e-6, 100e-6)?;
        let contact = seconds("tHX", 0.2e-6, 0.05)?;
        let start = number("d2", 0.0, 600.0)?;
        let mut phase = 0.0;
        let prepare = SequencePulse::shape(h_tilt, tilt_offset, h_tilt_power, &mut phase)?;
        let train = Train::read(params, Method::Fslg, "H")?;
        // Legacy update_mpseq and update_shape use a single cached pattern.
        let evolution = train
            .build(train.repeats_for(start), 0, &mut phase)?
            .context("400-MR paired HETCOR has no FSLG events at the first d2 increment")?;
        let half = (evolution.ticks() as f64 / super::super::CLOCK - refocusing) / 2.0;
        let half_evolution = delay_ticks(half.max(0.0));
        let x_refocusing = delay_ticks(refocusing);
        ensure!(
            2 * half_evolution + x_refocusing == evolution.ticks(),
            "400-MR paired HETCOR cannot center the X refocusing pulse on the FSLG grid"
        );
        let restore = SequencePulse::shape(h_tilt, tilt_offset, h_tilt_power, &mut phase)?;
        let tilt_ticks = prepare.ticks() + restore.ticks();
        let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let contact_ticks = delay_ticks((contact / step + 0.5).floor() * step);
        let realized = (tilt_ticks
            + evolution.ticks()
            + delay_ticks(h_width)
            + delay_ticks(h_tilt)
            + contact_ticks) as f64
            / super::super::CLOCK;
        let reported =
            tilt_ticks as f64 / super::super::CLOCK + maximum + h_width + h_tilt + contact;
        Ok(Self {
            pulses: [
                prepare,
                SequencePulse {
                    waveform: evolution,
                    power: train.power,
                },
                restore,
            ],
            half_evolution,
            x_refocusing,
            x_after: power("aX90")?,
            x_power: power("aXhx")?,
            y_power: power("aYramp")?,
            h_tilt: delay_ticks(h_tilt),
            h_tilt_power,
            contact: Contact {
                proton_width: delay_ticks(h_width),
                excitation_power: power("aH90")?,
                proton_power: power("aHhx")?,
                ticks: contact_ticks,
                ramp: None,
            },
            reported_duty: reported.max(realized),
        })
    }
}

pub(super) struct PairedHetcor {
    settings: Arc<Settings>,
    phase_shift: u32,
    receiver_shift: u32,
}

impl PairedHetcor {
    pub(super) fn new(settings: Arc<Settings>, increment: u32, second_phase: bool) -> Self {
        let receiver_shift = 2 * (increment % 2);
        Self {
            settings,
            phase_shift: (receiver_shift + 3 * u32::from(second_phase)) % 4,
            receiver_shift,
        }
    }

    pub(super) fn duty(&self) -> f64 {
        self.settings.reported_duty
    }

    pub(super) fn ticks(&self) -> u64 {
        let s = &self.settings;
        s.pulses.iter().map(SequencePulse::ticks).sum::<u64>()
            + s.contact.proton_width
            + s.h_tilt
            + s.contact.ticks
    }

    pub(super) fn power(&self, readout: (u32, u64)) -> [(u32, u64); 3] {
        let s = &self.settings;
        [
            (s.x_power.max(s.x_after), s.contact.ticks + s.x_refocusing),
            (
                s.h_tilt_power
                    .max(s.contact.excitation_power)
                    .max(s.contact.proton_power)
                    .max(readout.0),
                s.contact.proton_width + s.h_tilt + s.contact.ticks + readout.1,
            ),
            (
                s.pulses
                    .iter()
                    .map(|pulse| pulse.power)
                    .fold(s.y_power, u32::max),
                s.pulses.iter().map(SequencePulse::ticks).sum::<u64>() + s.contact.ticks,
            ),
        ]
    }

    pub(super) fn records(&self) -> impl Iterator<Item = Record> + '_ {
        self.settings
            .pulses
            .iter()
            .enumerate()
            .map(|(index, pulse)| {
                super::super::pattern::record(index as u32 + 1, pulse.waveform.words.clone())
            })
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let s = &self.settings;
        let (x, h, y) = (node == "rf1", node == "rf2", node == "rf3");
        let timed = node != "lock1";
        table(
            fifo,
            8,
            &[0, 1, 2, 3].map(|phase| (phase + self.receiver_shift) % 4),
        );
        fifo.code.extend([TASSIGN, 8, CTSS, PHASE_OPH]);
        binary_table(fifo, 5, 4, 0b1010);
        if x {
            observe_phase(fifo, 5);
        }
        binary_table(fifo, 6, 4, 0b1010);
        if y {
            observe_phase(fifo, 6);
        }
        binary_table(fifo, 0, 4, 0b1111);
        if h {
            observe_phase(fifo, 0);
        }
        if x {
            fifo.pending
                .extend([0x1c00_0000 | s.x_power, OBSERVE_READY]);
            scan.probe_trigger(fifo);
        } else if timed {
            if h {
                fifo.pending
                    .extend([0x1c00_0000 | s.h_tilt_power, PROTON_READY]);
            }
            if y {
                fifo.pending
                    .extend([0x1c00_0000 | s.y_power, OBSERVE_READY]);
            }
            for delay in [scan.d1, TICKS_2US, TICKS_2US] {
                fifo.delay(delay);
            }
        }
        if y {
            fifo.pending.push(OBSERVE_READY);
            s.pulses[0].emit(fifo, scan.scans, 1, 0);
            fifo.pending.push(OBSERVE_READY);
        } else if timed {
            fifo.delay(s.pulses[0].ticks());
        }
        fifo.flush();
        binary_table(fifo, 1, 4, 0);
        if y {
            s.pulses[1].emit(fifo, scan.scans, 2, 1);
            fifo.pending.push(OBSERVE_READY);
        } else if timed {
            fifo.delay(s.half_evolution);
            if x {
                fifo.pending.push(0x0803_9039);
                fifo.phase(PHASE_ZERO);
                scan.hard_pulse(fifo, s.x_refocusing, 0x0800_9000);
                fifo.pending.push(0x1c00_0000 | s.x_after);
                observe_phase(fifo, 5);
            } else {
                fifo.delay(s.x_refocusing);
            }
            fifo.delay(s.half_evolution);
        }
        fifo.flush();
        table(fifo, 2, &[3; 4]);
        if y {
            s.pulses[2].emit(fifo, scan.scans, 3, 2);
        } else if timed {
            fifo.delay(s.pulses[2].ticks());
        }
        if h {
            fifo.pending
                .extend([0x1c00_0000 | s.contact.excitation_power, 0x0803_8038]);
        }
        fifo.flush();
        binary_table(fifo, 3, 4, 0b1111);
        if h {
            observe_phase(fifo, 3);
            scan.hard_pulse(fifo, s.contact.proton_width, 0x0800_8000);
            fifo.pending
                .extend([0x1c00_0000 | s.h_tilt_power, 0x0803_8038]);
        } else if timed {
            fifo.delay(s.contact.proton_width);
        }
        fifo.flush();
        table(
            fifo,
            4,
            &[1, 1, 3, 3].map(|phase| (phase + self.phase_shift) % 4),
        );
        if h {
            observe_phase(fifo, 4);
            scan.hard_pulse(fifo, s.h_tilt, 0x0800_8000);
        } else if timed {
            fifo.delay(s.h_tilt);
        }
        fifo.flush();
        table(
            fifo,
            7,
            &[0, 0, 2, 2].map(|phase| (phase + self.phase_shift) % 4),
        );
        match node {
            "rf1" | "rf2" | "rf3" => {
                let (phase, fine, gate) = if x {
                    (5, s.x_power, OBSERVE_READY)
                } else if h {
                    observe_phase(fifo, 7);
                    (7, s.contact.proton_power, PROTON_READY)
                } else {
                    (6, s.y_power, OBSERVE_READY)
                };
                fifo.pending.push(gate);
                observe_phase(fifo, phase);
                scan.contact_pulse(fifo, &s.contact, fine, !h);
                fifo.pending.extend([0x0800_6000, gate]);
            }
            "lock1" => {}
            _ => fifo.delay(s.contact.ticks),
        }
        match node {
            "rf1" | "rf3" => scan.observe_acquire(fifo),
            "rf2" => {
                scan.decoupling.emit_dseq_window(
                    fifo,
                    ACQUISITION_PATTERN,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(PROTON_READY);
            }
            "ddr1" | "ddr2" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            "lock1" => {}
            _ => {
                for delay in scan.acquisition_durations() {
                    fifo.delay(delay);
                }
            }
        }
        Ok(())
    }
}
