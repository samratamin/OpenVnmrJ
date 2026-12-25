// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{AcquisitionDecoupling, Fifo, Onepul, cpm::Cpm, delay_ticks, observe_phase, table};
use anyhow::{Result, ensure};

pub(super) struct InterruptedRefocusing {
    before: u64,
    gap: u64,
    pulse: u64,
    after: u64,
    power: u32,
}

impl InterruptedRefocusing {
    pub(super) fn new(rate: f64, pulse: f64, gap: f64, power: u32) -> Result<Self> {
        let after = rate.recip() - pulse / 2.0;
        let before = after - gap;
        ensure!(
            before >= 0.05e-6,
            "400-MR interrupted refocusing pulse and decoupler gap must fit one rotor period"
        );
        Ok(Self {
            before: delay_ticks(before),
            gap: delay_ticks(gap),
            pulse: delay_ticks(pulse),
            after: delay_ticks(after),
            power,
        })
    }

    pub(super) fn ticks(&self) -> u64 {
        self.before + self.gap + self.pulse + self.after
    }

    pub(super) fn duty(&self, decoupling: &AcquisitionDecoupling) -> [f64; 2] {
        let rf = if matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off)) {
            self.pulse
        } else {
            self.ticks() - self.gap
        };
        [rf, self.ticks() - rf].map(|ticks| ticks as f64 / super::super::CLOCK)
    }

    pub(super) fn play(
        &self,
        sequence: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        if node == "rf2" {
            match &sequence.decoupling {
                AcquisitionDecoupling::PhaseModulated(program) => {
                    program.start(fifo, sequence.decoupler_pattern_id(), sequence.scans);
                }
                AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => {
                    fifo.pending
                        .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
                }
                _ => {}
            }
        }
        fifo.flush();
        table(fifo, 3, &[1, 3, 2, 0]);
        match node {
            "rf1" => {
                observe_phase(fifo, 3);
                fifo.pending.extend([0x1c00_0000 | self.power, 0x0802_9029]);
                fifo.delay(self.before);
                fifo.delay(self.gap);
                fifo.pending.push(0x0800_6006);
                fifo.delay(self.pulse);
                fifo.pending.push(0x0800_6000);
                fifo.delay(self.after);
                sequence.observe_acquire(fifo);
            }
            "rf2" => {
                let [rd, ad, at] = [
                    sequence.receiver_delay,
                    sequence.acquisition_delay,
                    sequence.acquisition,
                ];
                match &sequence.decoupling {
                    AcquisitionDecoupling::PhaseModulated(program) => {
                        let id = sequence.decoupler_pattern_id();
                        program.interrupt(fifo, id, sequence.scans, self.before, self.gap);
                        program.stop(fifo, id, self.pulse + self.after + rd + ad + at);
                    }
                    AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => {
                        fifo.delay(self.before);
                        fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                        fifo.delay(self.gap);
                        fifo.pending
                            .extend([0x0802_8028, 0x1c00_0000 | power, 0x0800_6006]);
                        for ticks in [self.pulse, self.after, rd, ad, at] {
                            fifo.delay(ticks);
                        }
                        fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                    }
                    AcquisitionDecoupling::Cpm(Cpm::Off) => {
                        for ticks in [self.before, self.gap, self.pulse, self.after, rd, ad, at] {
                            fifo.delay(ticks);
                        }
                    }
                    _ => unreachable!("checked interrupted refocusing decoupler"),
                }
                fifo.pending.push(0x0802_8028);
            }
            "lock1" => {}
            _ => {
                for ticks in [
                    self.before,
                    self.gap,
                    self.pulse,
                    self.after,
                    sequence.receiver_delay,
                ] {
                    fifo.delay(ticks);
                }
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(sequence.acquisition_delay);
                    fifo.delay(sequence.acquisition);
                }
            }
        }
        Ok(())
    }
}
