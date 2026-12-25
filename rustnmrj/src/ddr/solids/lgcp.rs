// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Lee–Goldburg contact and optional proton tilt from D. Rice's lgcp.
use super::{
    Contact, Onepul, Record, TASSIGN, TICKS_2US, binary_table, decoupling, observe_phase, ramp,
    table,
};
use super::{Fifo, PHASE_OPH};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

pub(super) fn emit(
    scan: &Onepul,
    contact: &Contact,
    tilt: u64,
    fifo: &mut Fifo,
    node: &str,
    receive: impl FnOnce(&mut Fifo) -> Result<()>,
) -> Result<()> {
    prepare(
        scan,
        fifo,
        node,
        [scan.observe_power, contact.excitation_power],
        contact.proton_width,
        tilt,
    );
    fifo.flush();
    table(fifo, 3, &[0, 0, 2, 2]);
    scan.finish_contact(fifo, node, contact, [2, 3], receive)
}

fn prepare(
    scan: &Onepul,
    fifo: &mut Fifo,
    node: &str,
    [observe, proton]: [u32; 2],
    proton_width: u64,
    tilt: u64,
) {
    table(fifo, 4, &[0, 1, 2, 3]);
    fifo.code.extend([TASSIGN, 4, super::CTSS, PHASE_OPH]);
    binary_table(fifo, 2, 4, 0b1010);
    if node == "rf1" {
        observe_phase(fifo, 2);
    }
    binary_table(fifo, 0, 4, 0b1111);
    match node {
        "rf1" => {
            fifo.pending.extend([0x1c00_0000 | observe, 0x0802_9029]);
            scan.probe_trigger(fifo);
            fifo.delay(proton_width);
        }
        "rf2" => {
            observe_phase(fifo, 0);
            fifo.pending.extend([0x1c00_0000 | proton, 0x0802_8028]);
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            proton_pulse(scan, fifo, 0, proton_width);
            fifo.pending.push(0x0802_8028);
        }
        "lock1" => {}
        _ => {
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            fifo.delay(proton_width);
        }
    }
    if tilt != 0 {
        if node == "rf2" {
            fifo.pending.push(0x0803_8038);
        }
        fifo.flush();
        table(fifo, 1, &[1, 1, 3, 3]);
        match node {
            "rf2" => {
                observe_phase(fifo, 1);
                scan.hard_pulse(fifo, tilt, 0x0800_8000);
            }
            "lock1" => {}
            _ => fifo.delay(tilt),
        }
    }
}

fn proton_pulse(scan: &Onepul, fifo: &mut Fifo, phase: u32, width: u64) {
    fifo.pending.push(0x0803_8038);
    observe_phase(fifo, phase);
    scan.hard_pulse(fifo, width, 0x0800_8000);
}

// Two independent offset carriers play for the saved contact-time increment.
// The original compiler generates each repeating phase pattern to cover all F1 delays.
pub(super) struct Evolution {
    pub excitation: u32,
    pub proton_width: u64,
    pub tilt: u64,
    pub contact: u64,
    pub program: Arc<[OffsetPattern; 2]>,
}

impl Evolution {
    pub(super) fn ticks(&self) -> u64 {
        self.proton_width + self.tilt + self.contact
    }

    pub(super) fn pattern(&self, node: &str) -> Option<Record> {
        let channel = match node {
            "rf1" => 0,
            "rf2" => 1,
            _ => return None,
        };
        Some(super::super::pattern::record(
            channel as u32 + 1,
            self.program[channel].words.clone(),
        ))
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        prepare(
            scan,
            fifo,
            node,
            [self.program[0].power, self.excitation],
            self.proton_width,
            self.tilt,
        );
        if node == "rf1" {
            fifo.pending.push(0x0802_9029);
            observe_phase(fifo, 2);
            self.program[0].start(fifo, 1, scan.scans);
        } else if node == "rf2" {
            fifo.pending.push(0x0802_8028);
        }
        fifo.flush();
        table(fifo, 3, &[0, 0, 2, 2]);
        match node {
            "rf1" => {
                decoupling::stop_on_channel(
                    fifo,
                    1,
                    ramp::STEP_TICKS,
                    self.contact,
                    [0x0803_f03f, 0x0800_f000, 0x0802_9029],
                );
                scan.observe_acquire(fifo);
            }
            "rf2" => {
                observe_phase(fifo, 3);
                self.program[1].start(fifo, 2, scan.scans);
                decoupling::stop_program(fifo, 2, ramp::STEP_TICKS, self.contact);
                scan.program_decoupler(fifo);
            }
            "lock1" => {}
            "ddr1" => {
                fifo.delay(self.contact);
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            _ => {
                fifo.delay(self.contact);
                fifo.delay(scan.receiver_delay);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
            }
        }
        Ok(())
    }
}

pub(in super::super) struct OffsetPattern {
    power: u32,
    states: u32,
    words: Vec<u32>,
}

pub(in super::super) fn programs(
    params: &Parameters,
    maximum: f64,
) -> Result<Option<Arc<[OffsetPattern; 2]>>> {
    if params.text("seqfil") != Some("lgcp2d") {
        return Ok(None);
    }
    let bounded = |name: &str, minimum: f64, maximum: f64| -> Result<f64> {
        let value = params
            .number(name)
            .with_context(|| format!("Missing 400-MR lgcp2d {name}"))?;
        ensure!(
            (minimum..=maximum).contains(&value),
            "400-MR lgcp2d {name}={value} is outside {minimum}–{maximum}"
        );
        Ok(value)
    };
    let period = maximum + 1.0 / bounded("sw1", 1.0, 10_000_000.0)?;
    ensure!(
        period <= 0.05,
        "400-MR lgcp2d contact waveform is limited to 50 ms"
    );
    let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
    let states = (period / step + 0.5).floor() as u32;
    ensure!(
        states != 0
            && u64::from(states) * u64::from(ramp::STEP_TICKS) >= super::delay_ticks(maximum),
        "400-MR lgcp2d waveform is shorter than the saved contact"
    );
    let channel = |power, offset| -> Result<OffsetPattern> {
        let power = (bounded(power, 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32;
        Ok(OffsetPattern::new(
            power,
            bounded(offset, -200_000.0, 200_000.0)?,
            states,
        ))
    };
    Ok(Some(Arc::new([
        channel("aXlg", "ofXlg")?,
        channel("aHlg", "ofHlg")?,
    ])))
}

impl OffsetPattern {
    fn new(power: u32, offset: f64, states: u32) -> Self {
        let mut words = Vec::new();
        if offset.abs() <= 1.0 {
            words.push(0x9000_0000);
            let mut repeat = states - 1;
            while repeat > 0 {
                let count = repeat.min(255);
                words.push(0x9200_0000 | count << 16);
                repeat -= count;
            }
        } else {
            let increment = 360.0 * offset * ramp::TICK;
            let mut start = 0.0;
            let mut phase = 0.0;
            let mut repeats = 0;
            for index in 1..=states {
                let mut delta = 0.0;
                for _ in 0..ramp::STEP_TICKS {
                    delta += increment;
                }
                phase += delta;
                repeats += 1;
                if (phase - start).abs() < 360.0 / 8192.0 && repeats < 5 && index != states {
                    continue;
                }
                let midpoint = (start + phase) / 2.0;
                words.push(decoupling::phase_word_precise(midpoint));
                if repeats > 1 {
                    words.push(0x9200_0000 | (repeats - 1) << 16);
                }
                start = phase;
                repeats = 0;
            }
        }
        Self {
            power,
            states,
            words,
        }
    }

    fn start(&self, fifo: &mut Fifo, id: u32, scans: u32) {
        fifo.pending.extend([0x0800_6006, 0x1c00_0000 | self.power]);
        decoupling::start_program(
            fifo,
            id,
            ramp::STEP_TICKS,
            self.states * ramp::STEP_TICKS,
            self.words.len() as u32 / self.states,
            scans,
        );
    }
}
