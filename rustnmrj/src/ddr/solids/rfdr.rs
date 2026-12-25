// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, Contact, Fifo, Onepul, Record, decoupling, delay_ticks, observe_phase,
    ramp,
    recoupling::{Program, Segment, states},
    super2d::eight_phase_contact,
    transfers::{publish, read_mixing, start, stop},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const FINITE: [(u32, u32); 9] = [
    (0, 1),
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 2),
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 1),
];
const THIRD: [(u32, u32); 23] = [
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 2),
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 3),
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 2),
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 3),
    (0, 1),
    (1, 2),
    (1, 1),
    (0, 2),
    (0, 1),
    (1, 2),
    (1, 1),
];
pub(super) const NAMES: &[&str] = &["tancp1dfprfdr", "tancp1dptrfdr"];

pub(super) struct Rfdr {
    initial: Option<Block>,
    finite: Block,
    mixing: AcquisitionDecoupling,
}

struct Block {
    waveform: Program,
    power: u32,
    duration: u64,
}

impl Rfdr {
    pub(super) fn read(params: &Parameters, constant: bool) -> Result<Self> {
        let number = |key: &str, min, max| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing RFDR {key}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR RFDR {key} is outside {min}–{max}"
            );
            Ok(value)
        };
        let time = |key: &str, min, max| {
            if params.is_pulse(key) {
                number(key, min * 1e6, max * 1e6).map(|value| value * 1e-6)
            } else {
                number(key, min, max)
            }
        };
        let fp = time("pwXfprfdr", 0.2e-6, 1e-3)?;
        let pt = if constant {
            time("pwXptrfdr", 0.2e-6, 1e-3)?
        } else {
            fp
        };
        let period = if constant { 36.0 * pt } else { 12.0 * fp };
        let rounded = |value: f64| (value / period + 0.5 + 1e-14).floor() * period;
        let mixing_time = rounded(time("tXmix", 0.0, 1.0)?);
        let total = if constant {
            rounded(time("tXtotal", 0.0, 1.0)?)
        } else {
            mixing_time
        };
        ensure!(
            total >= mixing_time,
            "400-MR constant-time RFDR tXtotal is shorter than tXmix"
        );

        let mut phase = 0.0;
        let mut block = |suffix: &str, width, duration, timings: &[(u32, u32)], first_on| {
            let power = number(&format!("aX{suffix}"), 0.01, 4095.0)?;
            let offset = number(&format!("ofX{suffix}"), -50_000.0, 50_000.0)?;
            let cycles = number(&format!("qX{suffix}"), 1.0, 32_767.0)?;
            ensure!(
                cycles.fract() == 0.0,
                "400-MR RFDR repeat count must be an integer"
            );
            let width = states(width);
            let total_states = u64::from(width)
                * u64::from(timings.iter().map(|&(_, ticks)| ticks).sum::<u32>())
                * cycles as u64;
            ensure!(
                total_states <= 250_000,
                "400-MR RFDR exceeds 250,000 waveform states"
            );
            let segments = timings
                .iter()
                .enumerate()
                .map(|(index, &(phase, multiple))| Segment {
                    phase: f64::from(phase) * 90.0,
                    states: width * multiple,
                    gate: Some(first_on == (index % 2 == 0)),
                })
                .cycle()
                .take(timings.len() * cycles as usize);
            Ok::<_, anyhow::Error>(Block {
                waveform: Program::build(segments, offset, &mut phase, total_states as u32),
                power: (power * (65535.0 / 4095.0)) as u32,
                duration: delay_ticks(duration),
            })
        };
        let initial = constant
            .then(|| block("ptrfdr", pt, total - mixing_time, &THIRD, true))
            .transpose()?;
        let finite = block("fprfdr", fp, mixing_time, &FINITE, false)?;
        Ok(Self {
            initial,
            finite,
            mixing: read_mixing(params, number, time)?,
        })
    }

    pub(super) fn ticks(&self) -> u64 {
        self.finite.duration + self.initial.as_ref().map_or(0, |block| block.duration)
    }

    fn has_mixing_pattern(&self) -> bool {
        matches!(self.mixing, AcquisitionDecoupling::PhaseModulated(_))
    }

    pub(super) fn acquisition_id(&self, base: u32) -> u32 {
        base + u32::from(self.has_mixing_pattern()) + u32::from(self.initial.is_some()) + 1
    }

    pub(super) fn patterns(&self, node: &str, base: u32, records: &mut Vec<Record>) {
        match node {
            "rf2" => {
                if let AcquisitionDecoupling::PhaseModulated(decoupling) = &self.mixing {
                    records.push(decoupling.record(base));
                }
            }
            "rf1" => {
                let acquisition = self.acquisition_id(base);
                if let Some(block) = &self.initial {
                    records.push(super::super::pattern::record(
                        acquisition - 2,
                        block.waveform.words.clone(),
                    ));
                }
                records.push(super::super::pattern::record(
                    acquisition - 1,
                    self.finite.waveform.words.clone(),
                ));
            }
            _ => {}
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let receiver_phases: &[u32] = if self.initial.is_some() {
            &[0, 2, 1, 3]
        } else {
            &[0, 2, 1, 3, 2, 0, 3, 1]
        };
        eight_phase_contact(
            scan,
            contact,
            fifo,
            node,
            [if self.initial.is_some() { 5 } else { 4 }, 2, 1],
            receiver_phases,
        );
        let acquisition = scan.decoupler_pattern_id();
        if node == "rf2" {
            start(
                &self.mixing,
                fifo,
                scan.contact_pattern_id() + u32::from(contact.ramp.is_some()),
                scan.scans,
            );
        }
        if let Some(block) = &self.initial {
            if node == "rf1" {
                fifo.pending.push(0x0802_9029);
            }
            fifo.flush();
            publish(fifo, 3, [0; 4]);
            block.emit(
                scan,
                fifo,
                node,
                acquisition - 2,
                Some(3),
                self.has_mixing_pattern(),
            );
        }
        self.finite.emit(
            scan,
            fifo,
            node,
            acquisition - 1,
            None,
            self.has_mixing_pattern(),
        );
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                let base = scan.contact_pattern_id() + u32::from(contact.ramp.is_some());
                let intervals = [
                    self.initial.as_ref().map_or(0, |block| block.duration),
                    self.finite.duration,
                ];
                if self.has_mixing_pattern() {
                    stop(&self.mixing, fifo, base, &intervals);
                } else if matches!(
                    self.mixing,
                    AcquisitionDecoupling::Cpm(super::cpm::Cpm::Cw(_))
                ) {
                    stop(&self.mixing, fifo, base, &[]);
                }
                start(&scan.decoupling, fifo, acquisition, scan.scans);
                stop(
                    &scan.decoupling,
                    fifo,
                    acquisition,
                    &[
                        scan.receiver_delay,
                        scan.acquisition_delay,
                        scan.acquisition,
                    ],
                );
                fifo.pending.push(0x0802_8028);
            }
            "lock1" => {}
            "ddr1" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            _ => {
                fifo.delay(scan.receiver_delay);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
            }
        }
        Ok(())
    }
}

impl Block {
    fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        id: u32,
        phase: Option<u32>,
        async_mix: bool,
    ) {
        match node {
            "rf1" => {
                if let Some(table_id) = phase {
                    observe_phase(fifo, table_id);
                    fifo.pending.push(0x0800_6006);
                } else {
                    fifo.pending.push(0x0802_9029);
                }
                fifo.pending.push(0x1c00_0000 | self.power);
                decoupling::start_program(
                    fifo,
                    id,
                    ramp::STEP_TICKS,
                    self.waveform.ticks() as u32,
                    self.waveform.words.len() as u32 / self.waveform.states,
                    scan.scans,
                );
                decoupling::stop_on_channel(
                    fifo,
                    id,
                    ramp::STEP_TICKS,
                    self.duration,
                    [0x0803_f03f, 0x0800_f000, 0x0802_9029],
                );
            }
            "lock1" => {}
            "rf2" if async_mix => {}
            _ => fifo.delay(self.duration),
        }
    }
}
