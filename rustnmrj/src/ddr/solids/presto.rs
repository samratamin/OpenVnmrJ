// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN, TICKS_2US,
    cpm::Cpm,
    decoupling, delay_ticks, observe_phase, ramp,
    recoupling::{Program, Segment, states},
    transfers::{publish, start, stop},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) const NAMES: &[&str] = &["presto1cp", "presto2cp", "presto3cp"];

pub(super) struct Presto {
    patterns: Vec<Program>,
    blocks: Vec<Vec<Step>>,
    acquisition_prefix: Option<Vec<Step>>,
    phase_tables: &'static [[u32; 4]],
    observe_table: u32,
    observe_power: u32,
    proton_power: u32,
}

enum Step {
    Delay(u64),
    Pulse { ticks: u64, table: u32 },
}

impl Step {
    fn ticks(&self) -> u64 {
        match *self {
            Self::Delay(ticks) | Self::Pulse { ticks, .. } => ticks,
        }
    }
}

const FIRST: [[u32; 4]; 5] = [[0, 2, 0, 2], [1; 4], [1, 1, 2, 2], [0; 4], [0, 2, 1, 3]];
const SECOND: [[u32; 4]; 6] = [
    [0, 2, 0, 2],
    [1; 4],
    [1, 1, 2, 2],
    [0; 4],
    [0; 4],
    [0, 2, 1, 3],
];
const THIRD: [[u32; 4]; 8] = [
    [0, 2, 0, 2],
    [2, 0, 2, 0],
    [1; 4],
    [3; 4],
    [1, 1, 3, 3],
    [0; 4],
    [0; 4],
    [0, 2, 2, 0],
];

impl Presto {
    pub(super) fn read(
        params: &Parameters,
        name: &str,
        decoupling: &AcquisitionDecoupling,
    ) -> Result<Self> {
        let number = |key: &str, low, high| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing PRESTO {key}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR PRESTO {key} is outside {low}–{high}"
            );
            Ok(value)
        };
        let time = |key: &str, low, high| {
            if params.is_pulse(key) {
                number(key, low * 1e6, high * 1e6).map(|value| value * 1e-6)
            } else {
                number(key, low, high)
            }
        };
        let amplitude =
            |key: &str| number(key, 0.01, 4095.0).map(|level| (level * (65535.0 / 4095.0)) as u32);
        let index = match name {
            "presto1cp" => 1,
            "presto2cp" => 2,
            _ => 3,
        };
        ensure!(
            index != 2
                || matches!(
                    decoupling,
                    AcquisitionDecoupling::Cpm(Cpm::Off | Cpm::Cw(_))
                ),
            "400-MR PRESTO2 requires CW or disabled acquisition decoupling because its original sequence starts decoupling twice"
        );
        let width = |prefix| time(&format!("pw{prefix}Xhxpto{index}"), 0.1e-6, 100e-6);
        let period = |order| time(&format!("t{order}HXpto{index}"), 0.0, 1.0);
        let first_width = if index == 1 { width("")? } else { width("1")? };
        let first_half = first_width / 2.0;
        let second_width = if index == 1 { 0.0 } else { width("2")? };
        let second_half = second_width / 2.0;
        let delay = |seconds: f64| {
            ensure!(
                seconds >= 0.0,
                "400-MR PRESTO pulse widths exceed the saved transfer interval"
            );
            Ok::<_, anyhow::Error>(Step::Delay(delay_ticks(seconds)))
        };
        let pulse = |seconds, table| Step::Pulse {
            ticks: delay_ticks(seconds),
            table,
        };
        let first = period(1)?;
        let second = period(2)?;
        let (blocks, phase_tables, observe_table, acquisition_prefix): (_, &[_], _, _) =
            if index == 3 {
                (
                    vec![
                        vec![delay(first / 2.0 - second_half)?, pulse(second_half, 5)],
                        vec![
                            pulse(second_half, 5),
                            delay(first / 2.0 - second_half - first_half)?,
                            pulse(first_half, 4),
                        ],
                        vec![
                            pulse(first_half, 4),
                            delay(second / 2.0 - second_half - first_half)?,
                            pulse(second_half, 5),
                        ],
                        vec![pulse(second_half, 5), delay(second / 2.0 - second_half)?],
                    ],
                    &THIRD,
                    4,
                    None,
                )
            } else {
                let blocks = vec![
                    vec![delay(first - first_half)?, pulse(first_half, 2)],
                    vec![
                        pulse(first_half, 2),
                        delay(second - first_half - second_half)?,
                    ],
                ];
                if index == 2 {
                    (
                        blocks,
                        &SECOND,
                        2,
                        Some(vec![
                            pulse(second_width, 3),
                            delay(period(3)? - second_half)?,
                        ]),
                    )
                } else {
                    (blocks, &FIRST, 2, None)
                }
            };

        let width = states(time("pwHr18", 0.4e-6, 200e-6)? / 2.0);
        let cycles = number("qHr18", 1.0, 32_767.0)?;
        ensure!(
            cycles.fract() == 0.0,
            "400-MR PRESTO R18 repeat count must be an integer"
        );
        let states = u64::from(width) * cycles as u64;
        ensure!(
            states <= 250_000,
            "400-MR PRESTO R18 waveform exceeds 250,000 states"
        );
        let offset = number("ofHr18", -50_000.0, 50_000.0)?;
        let mut continuation = 0.0;
        let waveform = |shift, phase: &mut f64| {
            let segments = [50.0, 310.0]
                .iter()
                .cycle()
                .skip(shift)
                .take(cycles as usize)
                .map(|&phase| Segment {
                    phase,
                    states: width,
                    gate: None,
                });
            Program::build(segments, offset, phase, states as u32)
        };
        let first_pattern = waveform(0, &mut continuation);
        let mut patterns = vec![first_pattern];
        patterns.extend((1..blocks.len()).map(|_| {
            let mut phase = continuation;
            waveform(cycles as usize % 2, &mut phase)
        }));
        Ok(Self {
            patterns,
            blocks,
            acquisition_prefix,
            phase_tables,
            observe_table,
            observe_power: amplitude(&format!("aXhxpto{index}"))?,
            proton_power: amplitude("aHr18")?,
        })
    }

    pub(super) fn ticks(&self) -> u64 {
        self.blocks
            .iter()
            .flatten()
            .chain(self.acquisition_prefix.iter().flatten())
            .map(Step::ticks)
            .sum()
    }

    pub(super) fn acquisition_id(&self) -> u32 {
        self.patterns.len() as u32 + 1
    }

    pub(super) fn records(&self, records: &mut Vec<Record>) {
        for (index, pattern) in self.patterns.iter().enumerate() {
            records.push(super::super::pattern::record(
                index as u32 + 1,
                pattern.words.clone(),
            ));
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let receiver = self.phase_tables.len() as u32 - 1;
        let mut written = 0_u32;
        self.table(fifo, receiver, &mut written);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        self.table(fifo, self.observe_table, &mut written);
        if node == "rf1" {
            observe_phase(fifo, self.observe_table);
        }
        self.table(fifo, 0, &mut written);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | self.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
            }
            "lock1" => {}
            _ => {
                if node == "rf2" {
                    observe_phase(fifo, 0);
                    fifo.pending
                        .extend([0x1c00_0000 | self.proton_power, 0x0802_8028]);
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }
        for (index, (waveform, block)) in self.patterns.iter().zip(&self.blocks).enumerate() {
            let phase = index as u32;
            if node == "rf2" {
                fifo.pending.push(0x0802_8028);
            }
            self.table(fifo, phase, &mut written);
            if node == "rf2" {
                observe_phase(fifo, phase);
                fifo.pending
                    .extend([0x0800_6006, 0x1c00_0000 | self.proton_power]);
                decoupling::start_program(
                    fifo,
                    phase + 1,
                    ramp::STEP_TICKS,
                    waveform.ticks() as u32,
                    waveform.words.len() as u32 / waveform.states,
                    scan.scans,
                );
            }
            self.steps(scan, fifo, node, block, &mut written, node == "rf2");
            if node == "rf2" {
                decoupling::stop_program(
                    fifo,
                    phase + 1,
                    ramp::STEP_TICKS,
                    block.iter().map(Step::ticks).sum(),
                );
            }
        }
        let id = self.acquisition_id();
        if let Some(prefix) = &self.acquisition_prefix {
            if node == "rf2" {
                fifo.phase(PHASE_ZERO);
                start(&scan.decoupling, fifo, id, scan.scans);
            }
            self.steps(scan, fifo, node, prefix, &mut written, false);
            if node == "rf2" {
                fifo.phase(PHASE_ZERO);
            }
        } else {
            let decouple = receiver - 1;
            self.table(fifo, decouple, &mut written);
            if node == "rf2" {
                observe_phase(fifo, decouple);
            }
        }
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                start(&scan.decoupling, fifo, id, scan.scans);
                stop(
                    &scan.decoupling,
                    fifo,
                    id,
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

    fn table(&self, fifo: &mut Fifo, id: u32, written: &mut u32) {
        let mask = 1 << id;
        if *written & mask == 0 {
            fifo.flush();
            publish(fifo, id, self.phase_tables[id as usize]);
            *written |= mask;
        }
    }

    fn steps(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        steps: &[Step],
        written: &mut u32,
        asynchronous: bool,
    ) {
        for step in steps {
            if let Step::Pulse { ticks, table } = *step {
                if node == "rf1" {
                    fifo.pending.push(0x0803_9039);
                }
                self.table(fifo, table, written);
                if node == "rf1" {
                    observe_phase(fifo, table);
                    scan.hard_pulse(fifo, ticks, 0x0800_9000);
                    continue;
                }
            }
            if !asynchronous && node != "lock1" {
                fifo.delay(step.ticks());
            }
        }
    }
}
