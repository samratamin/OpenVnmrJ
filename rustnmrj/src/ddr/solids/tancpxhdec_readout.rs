// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::super::startup::Receiver;
use super::super::{
    AcquisitionDecoupling, Fifo, Onepul, cpm::Cpm, cpmg::Train, delay_ticks, table, transfers,
};
use super::super::{CTSS, TASSIGN};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const OBSERVE_GATE: u32 = 0x0803_9039;
const OBSERVE_BLANK: u32 = 0x0802_f000;
const ECHO_PHASES: [u32; 8] = [0, 2, 1, 3, 2, 0, 3, 1];

struct Pulse {
    ticks: u64,
    power: u32,
}

pub(super) struct Readout {
    flipback: Option<Pulse>,
    echo: Option<Pulse>,
    echo_delays: [u64; 2],
    train: Option<Train>,
}

impl Readout {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let seconds = |name: &str, max: f64| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR tancpxhdeccpmg {name}"))?;
            let value = if params.is_pulse(name) {
                value * 1e-6
            } else {
                value
            };
            ensure!(
                (0.0..=max).contains(&value),
                "400-MR tancpxhdeccpmg {name} is outside its timing range"
            );
            Ok(value)
        };
        let pulse = |width: f64, power: &str| -> Result<Option<Pulse>> {
            let value = params
                .number(power)
                .with_context(|| format!("Missing 400-MR tancpxhdeccpmg {power}"))?;
            ensure!(
                (0.0..=4095.0).contains(&value),
                "400-MR tancpxhdeccpmg {power} is outside 0–4095"
            );
            let ticks = delay_ticks(width);
            ensure!(
                value == 0.0 || ticks >= 4,
                "400-MR tancpxhdeccpmg enabled pulse is shorter than a controller delay"
            );
            Ok((value > 0.0).then_some(Pulse {
                ticks,
                power: (value * (65535.0 / 4095.0)) as u32,
            }))
        };
        let echo_width = seconds("pwXecho", 100e-6)?;
        let first = (seconds("t1Xecho", 1.0)? - echo_width / 2.0).max(0.0);
        let second = (seconds("t2Xecho", 1.0)? - echo_width / 2.0 - seconds("rd", 1e-3)?).max(0.0);
        let train = match params.text("onXcpmg") {
            Some("n") => None,
            Some("y") => Some(Train::read(params, seconds("ad", 1e-3)?)?),
            _ => anyhow::bail!("400-MR tancpxhdeccpmg onXcpmg must be y or n"),
        };
        Ok(Self {
            flipback: pulse(seconds("pwXflip", 100e-6)?, "aXflip")?,
            echo: pulse(echo_width, "aXecho")?,
            echo_delays: [first, second].map(delay_ticks),
            train,
        })
    }

    pub(super) fn initial_phase(&self) -> Option<(usize, u32)> {
        self.train.as_ref().map(Train::initial_phase)
    }

    pub(super) fn initialize(&self, fifo: &mut Fifo) {
        if let Some(train) = &self.train {
            train.initialize_loop(fifo);
        }
    }

    fn preparation_ticks(&self) -> u64 {
        self.flipback.as_ref().map_or(0, |pulse| pulse.ticks)
            + self.echo.as_ref().map_or(0, |pulse| {
                pulse.ticks + self.echo_delays.iter().sum::<u64>()
            })
    }

    pub(super) fn extra_ticks(&self, scan: &Onepul) -> u64 {
        self.preparation_ticks()
            + self.train.as_ref().map_or(0, |train| {
                train
                    .acquisition_ticks()
                    .saturating_sub(scan.acquisition + scan.receiver_delay + scan.acquisition_delay)
            })
    }

    pub(super) fn extra_duty(&self, decoupling: &AcquisitionDecoupling) -> u64 {
        let decoupled = !matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off));
        if decoupled {
            self.preparation_ticks()
        } else {
            self.flipback.as_ref().map_or(0, |pulse| pulse.ticks)
                + self.echo.as_ref().map_or(0, |pulse| pulse.ticks)
                + self.train.as_ref().map_or(0, Train::active_ticks)
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receiver: &Receiver,
        element: u32,
        id: u32,
    ) {
        if node == "rf2" {
            transfers::start(&scan.decoupling, fifo, id, scan.scans);
        }
        let programmed = matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_));
        let timed = !(node == "lock1" || node == "rf2" && programmed);
        if let Some(pulse) = &self.flipback {
            fifo.flush();
            table(fifo, 5, &[1, 1, 2, 2]);
            self.pulse(scan, fifo, node, [5, CTSS], pulse, 0, timed);
        }
        if let Some(pulse) = &self.echo {
            fifo.flush();
            table(fifo, 3, &ECHO_PHASES);
            // getelem changes the echo table index from ctss to ct for
            // subsequent array elements in the original PSG.
            let index = if self.train.is_some() && element > 1 {
                2
            } else {
                CTSS
            };
            self.pulse(
                scan,
                fifo,
                node,
                [3, index],
                pulse,
                self.echo_delays[0],
                timed,
            );
            if timed {
                fifo.delay(self.echo_delays[1]);
            }
        }

        let lead = self
            .train
            .as_ref()
            .map_or(scan.receiver_delay, Train::acquisition_lead);
        match node {
            "rf1" => {
                fifo.pending.push(OBSERVE_BLANK);
                fifo.delay(lead);
                fifo.pending.extend([OBSERVE_BLANK, 0x0801_0000]);
                fifo.delay(scan.acquisition_delay);
            }
            "ddr1" => {
                fifo.delay(lead);
                receiver.begin(fifo, element, scan.acquisition_delay);
            }
            _ if timed => {
                fifo.delay(lead);
                fifo.delay(scan.acquisition_delay);
            }
            _ => {}
        }
        if let Some(train) = &self.train {
            fifo.flush();
            if self.echo.is_none() {
                table(fifo, 3, &ECHO_PHASES);
            }
            train.emit_detection(fifo, node, receiver, 3, programmed);
        } else if node == "ddr1" {
            receiver.explicit_segment(fifo, scan.acquisition, true);
        } else if timed {
            fifo.delay(scan.acquisition);
        }
        match node {
            "rf1" => fifo.pending.push(0x0801_0010),
            "rf2" => {
                let duration = self.preparation_ticks()
                    + self.train.as_ref().map_or(
                        lead + scan.acquisition_delay + scan.acquisition,
                        Train::programmed_ticks,
                    );
                let programmed_delays = [duration];
                let durations: &[u64] = if programmed { &programmed_delays } else { &[] };
                transfers::stop(&scan.decoupling, fifo, id, durations);
            }
            "ddr1" => receiver.end(fifo),
            _ => {}
        }
    }

    fn pulse(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        [phase, index]: [u32; 2],
        pulse: &Pulse,
        delay: u64,
        timed: bool,
    ) {
        if node == "rf1" {
            readout_phase(fifo, phase, index);
            fifo.pending.push(0x1c00_0000 | pulse.power);
            fifo.delay(delay);
            fifo.pending.push(OBSERVE_GATE);
            readout_phase(fifo, phase, index);
            scan.hard_pulse(fifo, pulse.ticks, 0x0800_9000);
        } else if timed {
            fifo.delay(delay);
            fifo.delay(pulse.ticks);
        }
    }
}

fn readout_phase(fifo: &mut Fifo, table: u32, index: u32) {
    fifo.flush();
    fifo.code.extend([TASSIGN, table, index, 74]);
    fifo.phase(74);
}
