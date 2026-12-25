// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// CPMG timing follows nvpsg/solidobjects.h and the Solidspack sequences credited to D. Rice and A. Lipton.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack windowed CPMG detection. The receiver keeps one FID open while
// RF1 is blanked for sampling and unblanked for the refocusing pulses.
use super::super::{RTINIT, startup::Receiver};
use super::{AcquisitionDecoupling, Record, cpm::Cpm, pboxpulse};
use super::{CTSS, Fifo, Onepul, PHASE_OPH, TASSIGN, TICKS_2US, delay_ticks, observe_phase, table};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const CT: u32 = 2;
const RTOP: u32 = 0xacd0_0065;
const ASSIGN: u32 = 20;
const ZERO: u32 = 26;
const LOOP: u32 = 0xacd0_0082;
const END_LOOP: u32 = 0xacd0_0083;
const DEC_LOOP_TIME: u32 = 0xacd0_0084;
const ADC_PERIOD: f64 = 2.0e-7;

#[path = "cpmg/phases.rs"]
mod phases;

const DIRECT_PHASES: [&[u32]; 5] = [
    &[0; 4],
    &[2, 3, 0, 1],
    &[1, 0, 3, 2, 3, 2, 0, 1],
    &[1, 0, 3, 2, 3, 2, 1, 0, 3, 2, 1, 0, 1, 0, 3, 2],
    &[0, 1, 2, 3],
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Preparation {
    Direct,
    CrossPolarization,
    TangentEcho,
}

impl Preparation {
    fn tables(self) -> &'static [&'static [u32]] {
        match self {
            Self::Direct => &DIRECT_PHASES,
            Self::CrossPolarization => &phases::CP,
            Self::TangentEcho => &phases::TANCPECHO,
        }
    }

    fn emit_table(self, fifo: &mut Fifo, index: u32) {
        let phases = self.tables()[index as usize];
        if phases.iter().all(|&phase| phase <= 1) {
            let bits = phases.iter().enumerate().map(|(i, v)| v << i).sum();
            super::binary_table(fifo, index, phases.len() as u32, bits);
        } else {
            table(fifo, index, phases);
        }
    }
}

pub(super) const PARAMETERS: &[&str] = &[
    "aXcpmg", "pwXcpmg", "r1Xcpmg", "r2Xcpmg", "r3Xcpmg", "edXcpmg", "tauXcpmg",
];

struct Registers {
    count: u32,
    counter: u32,
    phase: u32,
}

struct Refocusing {
    state: u32,
    width: u64,
    words: Vec<u32>,
}

pub(super) struct Train {
    registers: Registers,
    preparation: Preparation,
    repeats: u32,
    recovery: [u64; 2],
    duration: u64,
    windows: [u64; 2],
    gaps: [u64; 2],
    echo_delays: [u64; 2],
    echo_width: u64,
    echo_power: u32,
    power: u32,
    pre_pulse: u64,
    shaped: Option<Refocusing>,
    receiver_recovery: u64,
    ad: u64,
}

impl Train {
    pub(super) fn read(params: &Parameters, ad: f64) -> Result<Self> {
        let preparation = match params.text("seqfil") {
            Some("cpcpmg1d") => Preparation::CrossPolarization,
            Some("tancpechocpmg1d") => Preparation::TangentEcho,
            _ => Preparation::Direct,
        };
        let seconds = |name, low, high| {
            let unit = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            bounded(params, name, low / unit, high / unit).map(|value| unit * value)
        };
        let period = seconds("tauXcpmg", 1e-6, 0.1)?;
        let r1 = seconds("r1Xcpmg", 0.05e-6, 1e-3)?;
        let r2 = seconds("r2Xcpmg", 0.05e-6, 1e-3)?;
        let r3 = seconds("r3Xcpmg", 0.0, 1e-3)?;
        let edge = seconds("edXcpmg", -0.1, 0.1)?;
        let pulse = seconds("pwXcpmg", 0.05e-6, 100e-6)?;
        let first = period / 2.0 + edge - r1 - pulse / 2.0;
        let repeated = period - r1 - r2 - r3 - pulse;
        // NVPSG subtracts ad before r3 and pw. Preserve this order at ADC dwell boundaries.
        let windows = [first, period - r1 - r2 - ad - r3 - pulse].map(|time| {
            // getcpmg quantizes each segment at the DDR's 5 MHz ADC dwell.
            ((1.0 / ADC_PERIOD) * time).trunc() * ADC_PERIOD
        });
        ensure!(
            windows.into_iter().all(|window| window >= 1e-6),
            "400-MR CPMG tau leaves less than 1 µs for a receiver window"
        );
        let np = bounded(params, "np", 2.0, 8_388_608.0)?;
        let sw = bounded(params, "sw", 1_000.0, 50_000.0)?;
        let cycles = (np / (period * 2.0 * sw)).trunc();
        ensure!(
            (1.0..=32_768.0).contains(&cycles),
            "400-MR CPMG needs 1–32768 echo windows"
        );
        let echo = seconds("pwXecho", 0.05e-6, 100e-6)?;
        let excitation = if preparation == Preparation::TangentEcho {
            0.0
        } else {
            seconds("pwX90", 0.05e-6, 100e-6)?
        };
        let shaped = (params.text("seqfil") == Some("qcpmgsh1d"))
            .then(|| {
                pboxpulse::cpmg_refocusing(params, pulse).map(|(state, width, words)| Refocusing {
                    state,
                    width,
                    words,
                })
            })
            .transpose()?;
        let receiver_recovery = if shaped.is_some() {
            delay_ticks(seconds("rof3", 0.05e-6, 5e-6)?)
        } else {
            TICKS_2US
        };
        let before = (seconds("t1Xecho", 0.0, 1.0)? - echo / 2.0 - excitation / 2.0).max(0.0);
        let after = (seconds("t2Xecho", 0.0, 1.0)? - echo / 2.0 - r1 - edge - ad).max(0.0);
        let registers = if params.text("seqfil") == Some("tancpxhdeccpmg") {
            Registers {
                count: 39,
                counter: 38,
                phase: 37,
            }
        } else {
            Registers {
                count: 59,
                counter: 58,
                phase: 57,
            }
        };
        Ok(Self {
            registers,
            preparation,
            repeats: cycles as u32 - 1,
            recovery: [r1, r2].map(delay_ticks),
            duration: shaped
                .as_ref()
                .map_or_else(|| delay_ticks(pulse), |shape| shape.width),
            windows: windows.map(delay_ticks),
            gaps: [first - windows[0], repeated - windows[1]].map(delay_ticks),
            echo_delays: [before, after].map(delay_ticks),
            echo_width: delay_ticks(echo),
            echo_power: amplitude(params, "aXecho")?,
            power: amplitude(params, "aXcpmg")?,
            pre_pulse: if preparation == Preparation::CrossPolarization {
                0
            } else {
                delay_ticks(seconds("rof1", 0.0, 1e-3)?)
            },
            shaped,
            receiver_recovery,
            ad: delay_ticks(ad),
        })
    }

    pub(super) fn initial_phase(&self) -> (usize, u32) {
        (self.registers.count as usize, self.repeats)
    }

    pub(super) fn ticks(&self) -> u64 {
        self.pre_pulse
            + self.echo_delays.iter().sum::<u64>()
            + self.echo_width
            + self.recovery[0]
            + self.ad
            + self.extra_adc_delay()
            + self.windows[0]
            + self.gaps[0]
            + self.cycle_ticks() * u64::from(self.repeats)
    }

    pub(super) fn observe_ticks(&self) -> u64 {
        self.echo_width + self.duration * u64::from(self.repeats)
    }

    fn extra_adc_delay(&self) -> u64 {
        if self.preparation == Preparation::TangentEcho {
            self.ad
        } else {
            0
        }
    }

    fn cycle_ticks(&self) -> u64 {
        self.recovery.iter().sum::<u64>()
            + self.duration
            + self.receiver_recovery
            + self.gaps[1]
            + self.windows[1]
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        node: &str,
        receiver: &Receiver,
        element: u32,
    ) -> Vec<u32> {
        let mut fifo = Fifo::default();
        let direct = self.preparation == Preparation::Direct;
        let receiver_table = if direct { 4 } else { 5 };
        let echo_table = receiver_table - 2;
        let cpmg_table = receiver_table - 1;
        let observe = node == "rf1";
        let decouple = node == "rf2";
        let receive = node == "ddr1";
        let decoupling_program =
            matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_));
        let programmed = decouple && decoupling_program;
        if observe {
            fifo.pending.push(0x0802_9029);
            fifo.flush();
        }
        self.initialize_loop(&mut fifo);
        self.preparation.emit_table(&mut fifo, receiver_table);
        fifo.code.extend([TASSIGN, receiver_table, CTSS, PHASE_OPH]);
        if direct {
            fifo.code.extend([RTINIT, 0, 30]);
        }
        self.preparation.emit_table(&mut fifo, 1);
        if observe {
            observe_phase(&mut fifo, 1);
        }
        self.preparation.emit_table(&mut fifo, 0);
        if decouple {
            observe_phase(&mut fifo, 0);
        }
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(&mut fifo);
            }
            "lock1" => {}
            _ => {
                if decouple {
                    if let Some(contact) = &scan.contact {
                        fifo.pending.push(0x1c00_0000 | contact.excitation_power);
                    }
                    fifo.pending.push(0x0802_8028);
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
        let timed = node != "lock1" && !programmed;
        if direct && decouple {
            self.start_decoupling(scan, &mut fifo);
        }
        if direct || self.preparation == Preparation::TangentEcho {
            if observe {
                fifo.pending.extend([0x0801_9019, 0x0802_9029]);
            }
            if receive {
                fifo.pending.push(0x0800_8000);
            }
            if node != "lock1" && (!programmed || !direct) {
                fifo.delay(self.pre_pulse);
            }
        }
        if let Some(contact) = &scan.contact {
            self.cross_polarize(scan, &mut fifo, node, contact);
            if decouple {
                if self.preparation == Preparation::CrossPolarization {
                    fifo.phase(super::PHASE_ZERO);
                }
                self.start_decoupling(scan, &mut fifo);
            }
        } else {
            Self::pulse(scan, &mut fifo, 1, scan.observe_width, observe, timed);
        }
        fifo.flush();
        self.preparation.emit_table(&mut fifo, echo_table);
        if observe {
            observe_phase(&mut fifo, echo_table);
            fifo.pending.push(0x1c00_0000 | self.echo_power);
        }
        if timed {
            fifo.delay(self.echo_delays[0]);
        }
        Self::pulse(scan, &mut fifo, echo_table, self.echo_width, observe, timed);
        if timed {
            fifo.delay(self.echo_delays[1]);
        }
        if self.preparation != Preparation::CrossPolarization {
            fifo.flush();
            self.preparation.emit_table(&mut fifo, cpmg_table);
            if observe {
                observe_phase(&mut fifo, cpmg_table);
            }
        }
        if observe {
            fifo.pending.push(0x0802_f000);
        }
        if timed {
            fifo.delay(self.recovery[0]);
        }
        if receive {
            receiver.begin(&mut fifo, element, self.ad);
        } else if timed {
            if observe {
                fifo.pending.extend([0x0802_f000, 0x0801_0000]);
            }
            fifo.delay(self.ad);
        }
        if timed {
            fifo.delay(self.extra_adc_delay());
        }
        fifo.flush();
        if self.preparation == Preparation::CrossPolarization {
            self.preparation.emit_table(&mut fifo, cpmg_table);
        }
        self.emit_detection(&mut fifo, node, receiver, cpmg_table, decoupling_program);

        if observe {
            fifo.pending.extend([0x0801_0010, 0x0802_9029]);
        } else if receive {
            receiver.end(&mut fifo);
        } else if programmed {
            // The decoupling controller accounts for repeats with DEC_LOOP_TIME.
            // The stop record carries the emitted first iteration's duration.
            scan.stop_decoupling(
                &mut fifo,
                self.ticks() + scan.observe_width + self.cycle_ticks()
                    - self.cycle_ticks() * u64::from(self.repeats)
                    - if direct { 0 } else { self.pre_pulse },
            );
            fifo.pending.push(0x0802_8028);
        } else if decouple {
            if matches!(scan.decoupling, AcquisitionDecoupling::Cpm(Cpm::Cw(_))) {
                fifo.pending.extend([0x0800_6000, 0x0802_8028]);
            }
            fifo.pending.push(0x0802_8028);
        }
        fifo.flush();
        fifo.code
    }

    fn start_decoupling(&self, scan: &Onepul, fifo: &mut Fifo) {
        match scan.decoupling {
            AcquisitionDecoupling::PhaseModulated(_) => scan.start_decoupling(fifo),
            AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => {
                fifo.pending
                    .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
            }
            _ => {}
        }
    }

    fn cross_polarize(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, contact: &super::Contact) {
        match node {
            "rf2" => {
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(contact.proton_width),
        }
        fifo.flush();
        self.preparation.emit_table(fifo, 2);
        match node {
            "rf1" => {
                fifo.pending.push(0x0802_9029);
                observe_phase(fifo, 1);
                scan.contact_pulse(fifo, contact, scan.observe_power, true);
                fifo.pending.extend([0x0800_6000, 0x0802_9029]);
            }
            "rf2" => {
                observe_phase(fifo, 2);
                fifo.pending.push(0x0802_8028);
                observe_phase(fifo, 2);
                scan.contact_pulse(fifo, contact, contact.proton_power, false);
                fifo.pending.extend([0x0800_6000, 0x0802_8028]);
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
    }

    fn pulse(scan: &Onepul, fifo: &mut Fifo, phase: u32, width: u64, observe: bool, timed: bool) {
        if observe {
            fifo.pending.push(0x0803_9039);
            observe_phase(fifo, phase);
            scan.hard_pulse(fifo, width, 0x0800_9000);
        } else if timed {
            fifo.delay(width);
        }
    }

    pub(super) fn initialize_loop(&self, fifo: &mut Fifo) {
        let Registers {
            count,
            counter,
            phase,
        } = self.registers;
        fifo.code.extend([
            RTOP,
            ASSIGN,
            ZERO,
            count,
            RTOP,
            ASSIGN,
            ZERO,
            counter,
            RTINIT,
            self.repeats,
            count,
            RTOP,
            ASSIGN,
            ZERO,
            phase,
        ]);
    }

    pub(super) fn emit_detection(
        &self,
        fifo: &mut Fifo,
        node: &str,
        receiver: &Receiver,
        phase_table: u32,
        decoupling_program: bool,
    ) {
        let observe = node == "rf1";
        let receive = node == "ddr1";
        let timed = !(node == "lock1" || node == "rf2" && decoupling_program);
        fifo.code
            .extend([TASSIGN, phase_table, CT, self.registers.phase]);
        if observe {
            fifo.phase(self.registers.phase);
            fifo.pending.push(0x1c00_0000 | self.power);
        }
        if receive {
            receiver.explicit_segment(fifo, self.windows[0], true);
        } else if timed {
            fifo.delay(self.windows[0]);
        }
        if timed {
            fifo.delay(self.gaps[0]);
        }

        self.emit_loop(fifo, node, receiver, decoupling_program, timed);
    }

    pub(super) fn acquisition_lead(&self) -> u64 {
        self.recovery[0]
    }

    pub(super) fn acquisition_ticks(&self) -> u64 {
        self.recovery[0]
            + self.ad
            + self.windows[0]
            + self.gaps[0]
            + self.cycle_ticks() * u64::from(self.repeats)
    }

    pub(super) fn programmed_ticks(&self) -> u64 {
        self.recovery[0] + self.ad + self.windows[0] + self.gaps[0] + self.cycle_ticks()
    }

    pub(super) fn active_ticks(&self) -> u64 {
        self.duration * u64::from(self.repeats)
    }

    fn shape_id(programmed: bool) -> u32 {
        1 + u32::from(programmed)
    }

    pub(super) fn pattern(&self, scan: &Onepul) -> Option<Record> {
        let waveform = self.shaped.as_ref()?;
        let id = Self::shape_id(matches!(
            scan.decoupling,
            AcquisitionDecoupling::PhaseModulated(_)
        ));
        Some(super::super::pattern::record(id, waveform.words.clone()))
    }

    fn emit_loop(
        &self,
        fifo: &mut Fifo,
        node: &str,
        receiver: &Receiver,
        decoupling_program: bool,
        timed: bool,
    ) {
        fifo.flush();
        let start = fifo.code.len();
        fifo.code
            .extend([LOOP, self.registers.count, self.registers.counter, 0]);
        if timed {
            match node {
                "rf1" => fifo.pending.extend([0x0801_9019, 0x0802_9029, 0x0802_9029]),
                "ddr1" => fifo.pending.push(0x0800_8000),
                _ => {}
            }
            if node == "rf1" {
                fifo.phase(self.registers.phase);
            }
            fifo.delay(self.recovery[0]);
            if node == "rf1" {
                if let Some(shape) = &self.shaped {
                    fifo.pending.push(0x0803_9039);
                    fifo.flush();
                    fifo.code.extend([TASSIGN, 3, CT, 74]);
                    fifo.phase(74);
                    fifo.pending
                        .extend([0x0800_6006, 0x0400_0000 | shape.state]);
                    fifo.flush();
                    // RF1 remains timed while RF2 runs the programmed decoupler.
                    fifo.code
                        .extend([0xacd0_0008, Self::shape_id(decoupling_program)]);
                    fifo.pending
                        .extend([0x0800_6000, 0x1000_0000, 0x1800_ffff, 0x0800_9000]);
                } else {
                    fifo.pending.push(0x0800_6006);
                    fifo.delay(self.duration);
                    fifo.pending.push(0x0800_6000);
                }
            } else {
                fifo.delay(self.duration);
            }
            fifo.delay(self.recovery[1]);
            if node == "rf1" {
                fifo.pending.extend([0x0802_f000, 0x0801_9000]);
            }
            fifo.delay(self.receiver_recovery);
            if node == "ddr1" {
                fifo.pending.push(0x0800_8008);
            }
            fifo.delay(self.gaps[1]);
            if node == "ddr1" {
                receiver.explicit_segment(fifo, self.windows[1], false);
            } else {
                fifo.delay(self.windows[1]);
            }
        }
        fifo.flush();
        let length = fifo.code.len() - start - 1;
        if node == "rf2" && decoupling_program {
            let ticks = self.cycle_ticks();
            fifo.code
                .extend([DEC_LOOP_TIME, (ticks >> 32) as u32, ticks as u32]);
        }
        if node != "lock1" || self.repeats == 0 {
            // A zero-count loop needs the lock offset to reach ENDNVLOOP.
            fifo.code[start + 3] = length as u32;
        }
        fifo.code.extend([END_LOOP, 0, self.registers.counter]);
    }
}

fn amplitude(params: &Parameters, name: &str) -> Result<u32> {
    Ok((bounded(params, name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32)
}

fn bounded(params: &Parameters, name: &str, low: f64, high: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing 400-MR CPMG parameter {name}"))?;
    ensure!(
        (low..=high).contains(&value),
        "400-MR CPMG {name}={value} is outside {low}–{high}"
    );
    Ok(value)
}
