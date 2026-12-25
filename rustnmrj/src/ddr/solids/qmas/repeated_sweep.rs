// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::super::RTINIT;
use super::super::{
    AcquisitionDecoupling, CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN, TICKS_2US,
    binary_table, cpm::Cpm, decoupling, delay_ticks, observe_phase, table, transfers,
};
use super::{bound, dfs, duration, first_sweep};
use crate::fid::Parameters;
use anyhow::Result;

const COUNT: u32 = 30;
const COUNTER: u32 = 31;
const SETTLE_TICKS: u64 = 16_000;
const PHASES: [u32; 4] = [0, 2, 1, 3];

pub(in super::super) struct RepeatedSweep {
    sweep: dfs::Sweep,
    count: u32,
    recovery: u64,
    sweep_delay: u64,
    alfa: u64,
}

impl RepeatedSweep {
    pub(in super::super) fn read(params: &Parameters) -> Result<Self> {
        let count = if params.is_active("nf") {
            super::super::super::startup::integral(params, "nf", 0, 32767)?.max(1)
        } else {
            1
        };
        let alfa = if params.is_active("alfa") {
            bound(params, "alfa", 2.0, 1000.0)? * 1e-6
        } else {
            6e-6
        };
        Ok(Self {
            sweep: dfs::Sweep::read(params, "dfs")?,
            count,
            recovery: delay_ticks(duration(params, "rof1", 0.0, 0.001)?),
            sweep_delay: delay_ticks(duration(params, "pwXdfs", 0.2e-6, 0.05)?),
            alfa: delay_ticks(alfa),
        })
    }

    pub(in super::super) fn initial_phase(&self) -> (usize, u32) {
        (COUNT as usize, self.count)
    }

    fn intervals(&self) -> [u64; 6] {
        [
            SETTLE_TICKS,
            self.recovery,
            u64::from(self.sweep.width),
            self.sweep_delay,
            SETTLE_TICKS,
            self.recovery,
        ]
    }

    pub(in super::super) fn duration(&self, hard: u64, rd: u64, sampling: u64) -> u64 {
        self.cycle(hard, rd, sampling) * u64::from(self.count)
    }

    fn cycle(&self, hard: u64, rd: u64, sampling: u64) -> u64 {
        self.intervals().into_iter().sum::<u64>() + hard + rd + self.alfa + sampling
    }

    pub(in super::super) fn active(
        &self,
        decoupling: &AcquisitionDecoupling,
        hard: u64,
        rd: u64,
        sampling: u64,
    ) -> u64 {
        if matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off)) {
            (u64::from(self.sweep.width) + hard) * u64::from(self.count)
        } else {
            self.duration(hard, rd, sampling)
        }
    }

    pub(in super::super) fn pattern(&self, scan: &Onepul) -> Record {
        self.sweep.record(first_sweep(scan))
    }

    pub(in super::super) fn emit(
        &self,
        scan: &Onepul,
        node: &str,
        receiver: &super::super::super::startup::Receiver,
        index: u32,
    ) -> Vec<u32> {
        let mut fifo = Fifo::default();
        if node == "rf1" {
            fifo.pending.push(0x0802_9029);
            fifo.flush();
        }
        table(&mut fifo, 2, &PHASES);
        fifo.code
            .extend([TASSIGN, 2, CTSS, PHASE_OPH, RTINIT, self.count, COUNT]);
        table(&mut fifo, 1, &PHASES);
        match node {
            "rf1" => {
                observe_phase(&mut fifo, 1);
                fifo.pending
                    .extend([0x1c00_0000 | self.sweep.power, 0x0802_9029]);
                scan.probe_trigger(&mut fifo);
                fifo.pending.extend([0x0801_9019, 0x0802_9029]);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(0x0802_8028);
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                transfers::start(&scan.decoupling, &mut fifo, 1, scan.scans);
            }
            "lock1" => {}
            _ => {
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                if node == "ddr1" {
                    fifo.pending.push(0x0800_8000);
                }
            }
        }
        fifo.flush();

        let start = fifo.code.len();
        fifo.code.extend([0xacd0_0082, COUNT, COUNTER, 0]);
        let programmed =
            node == "rf2" && matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_));
        let passive = !matches!(node, "rf1" | "lock1") && !programmed;
        let [settle, recovery, sweep, gap, _, _] = self.intervals();
        if node == "rf1" {
            fifo.pending
                .extend([0x1c00_0000 | self.sweep.power, 0x0802_9029]);
        }
        if node == "rf1" || passive {
            fifo.delay(settle);
            fifo.delay(recovery);
        }
        if node == "rf1" {
            fifo.pending.push(0x0802_9029);
        }
        fifo.flush();
        binary_table(&mut fifo, 0, 4, 15);
        match node {
            "rf1" => {
                observe_phase(&mut fifo, 0);
                self.play(scan, &mut fifo);
                fifo.delay(gap);
                fifo.pending.push(0x1c00_0000 | scan.observe_power);
                fifo.delay(settle);
                fifo.delay(recovery);
                fifo.pending.push(0x0803_9039);
                observe_phase(&mut fifo, 1);
                scan.hard_pulse(&mut fifo, scan.observe_width, 0x0800_9000);
                fifo.pending.push(0x0802_f000);
                fifo.delay(scan.receiver_delay);
                fifo.pending.extend([0x0802_f000, 0x0801_0000]);
                fifo.delay(self.alfa + scan.acquisition);
            }
            _ if passive => {
                for ticks in [
                    sweep,
                    gap,
                    settle,
                    recovery,
                    scan.observe_width,
                    scan.receiver_delay,
                ] {
                    fifo.delay(ticks);
                }
                if node == "ddr1" {
                    receiver.begin(&mut fifo, index, self.alfa);
                    receiver.explicit_segment(&mut fifo, scan.acquisition, true);
                } else {
                    fifo.delay(self.alfa + scan.acquisition);
                }
            }
            _ => {}
        }
        fifo.flush();
        if node != "lock1" {
            fifo.code[start + 3] = (fifo.code.len() - start - 1) as u32;
        }
        let cycle = self.cycle(scan.observe_width, scan.receiver_delay, scan.acquisition);
        if programmed {
            fifo.code
                .extend([0xacd0_0084, (cycle >> 32) as u32, cycle as u32]);
        }
        fifo.code.extend([0xacd0_0083, 0, COUNTER]);
        match node {
            "rf1" => fifo
                .pending
                .extend([0x0802_9029, 0x0802_f000, 0x0801_0000, 0x0801_0010]),
            "rf2" => {
                let ticks = [cycle];
                transfers::stop(
                    &scan.decoupling,
                    &mut fifo,
                    1,
                    if programmed { &ticks } else { &[] },
                );
                fifo.pending.push(0x0802_8028);
            }
            "ddr1" => receiver.end(&mut fifo),
            _ => {}
        }
        fifo.flush();
        fifo.code
    }

    fn play(&self, scan: &Onepul, fifo: &mut Fifo) {
        let id = first_sweep(scan);
        let sweep = &self.sweep;
        let step = dfs::STATE_TICKS;
        fifo.pending
            .extend([0x0800_6006, 0x1c00_0000 | sweep.power]);
        decoupling::start_program(
            fifo,
            id,
            step,
            sweep.width,
            sweep.words.len() as u32 / (sweep.width / step),
            scan.scans,
        );
        fifo.pending.extend([0x0803_f03f, 0x0400_0000 | step]);
        fifo.flush();
        fifo.code
            .extend([super::super::DECPROGOFF, id, 2, 0, sweep.width, 1, 0]);
        fifo.pending
            .extend([0x0800_f000, 0x1800_ffff, 0x0800_6000, 0x0802_9029]);
    }
}
