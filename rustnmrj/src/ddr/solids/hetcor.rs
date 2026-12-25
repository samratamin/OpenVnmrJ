// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack hetcortancp2d: proton FSLG evolution, followed by H-to-X CP.
use super::{
    CTSS, Contact, Fifo, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling::{start_program, stop_program},
    observe_phase, ramp, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

pub(super) const PATTERN: u32 = 1;
const PHASE_RESOLUTION: f64 = 360.0 / 65536.0;
// VARDDS phase-change threshold and maximum segment length in MPchopper.
const MIN_PHASE_CHANGE: f64 = 360.0 / 8192.0;
const MAX_STEPS: u32 = 5;

pub(in crate::ddr::acquisition::timing) struct Fslg {
    power: u32,
    cycle: u32,
    words_per_state: u32,
    words: Vec<u32>,
}

pub(super) struct Hetcor {
    pub(super) evolution: u64,
    pub(super) tilt: u64,
    pub(super) quadrature: bool,
    pub(super) refocused: Option<Refocused>,
    pub(super) fslg: Arc<Fslg>,
}

pub(super) struct Refocused {
    pub(super) half: u64,
    pub(super) carbon_pulse: u64,
    pub(super) tppi: u32,
}

impl Fslg {
    pub(in crate::ddr::acquisition::timing) fn read(params: &Parameters) -> Result<Self> {
        Self::read_on(params, "H", "HETCOR")
    }

    pub(in crate::ddr::acquisition::timing) fn read_on(
        params: &Parameters,
        axis: &str,
        sequence: &str,
    ) -> Result<Self> {
        Self::read_with_suffix(params, &format!("{axis}fslg"), sequence)
    }

    pub(super) fn read_with_suffix(
        params: &Parameters,
        suffix: &str,
        sequence: &str,
    ) -> Result<Self> {
        let bounded = |name: &str, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR {sequence} {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR {sequence} {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let width_name = format!("pw{suffix}");
        let width = if params.is_pulse(&width_name) {
            bounded(&width_name, 0.2, 100.0)? * 1e-6
        } else {
            bounded(&width_name, 0.2e-6, 100e-6)?
        };
        let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
        let pulse_steps = (width / step + 0.5).floor() as u32;
        let pairs = bounded(&format!("n{suffix}"), 1.0, 128.0)?;
        ensure!(
            pairs.fract() == 0.0,
            "400-MR {sequence} n{suffix} must be a whole number"
        );
        let center = bounded(&format!("of{suffix}"), -50_000.0, 50_000.0)?;
        let deviation = bounded(&format!("ofd{suffix}"), -50_000.0, 50_000.0)?;
        let power = bounded(&format!("a{suffix}"), 0.01, 4095.0)?;
        let states = 2 * pairs as u32 * pulse_steps;
        let mut words = Vec::with_capacity(states as usize);
        let mut accumulated = 0.0;
        let emit = |words: &mut Vec<u32>, phase: f64, steps: u32| {
            let bits = ((phase.rem_euclid(360.0) / PHASE_RESOLUTION + 0.5 + 1e-14).floor() as u32)
                & 0xffff;
            words.push(0x9000_0000 | bits);
            let mut repeats = steps - 1;
            while repeats > 0 {
                let repeat = repeats.min(255);
                words.push(0x9200_0000 | (repeat << 16));
                repeats -= repeat;
            }
        };
        for _ in 0..pairs as u32 {
            for (base, frequency) in [(0.0, center + deviation), (180.0, center - deviation)] {
                if frequency.abs() <= 1.0 {
                    emit(&mut words, accumulated + base, pulse_steps);
                    continue;
                }
                let increment = 360.0 * frequency * ramp::TICK;
                let mut previous = accumulated + base;
                let mut span = 0;
                for step in 1..=pulse_steps {
                    let mut delta = 0.0;
                    for _ in 0..ramp::STEP_TICKS {
                        delta += increment;
                    }
                    accumulated += delta;
                    let phase = accumulated + base;
                    span += 1;
                    if (phase - previous).abs() >= MIN_PHASE_CHANGE
                        || span == MAX_STEPS
                        || step == pulse_steps
                    {
                        emit(&mut words, (phase + previous) / 2.0, span);
                        previous = phase;
                        span = 0;
                    }
                }
            }
        }
        Ok(Self {
            power: (power * (65535.0 / 4095.0)) as u32,
            cycle: states * ramp::STEP_TICKS,
            words_per_state: words.len() as u32 / states,
            words,
        })
    }

    pub(super) fn cycle_ticks(&self) -> u64 {
        u64::from(self.cycle)
    }

    pub(in crate::ddr::acquisition::timing) fn into_waveform(self) -> (u32, u32, Vec<u32>) {
        (ramp::STEP_TICKS, self.cycle / ramp::STEP_TICKS, self.words)
    }

    pub(super) fn record(&self, pattern: u32) -> Record {
        super::super::pattern::record(pattern, self.words.clone())
    }

    pub(super) fn start(&self, fifo: &mut Fifo, pattern: u32, scans: u32) {
        fifo.pending.extend([0x0800_6006, 0x1c00_0000 | self.power]);
        start_program(
            fifo,
            pattern,
            ramp::STEP_TICKS,
            self.cycle,
            self.words_per_state,
            scans,
        );
    }
}

impl Hetcor {
    pub(super) fn contact_tables(&self) -> [u32; 2] {
        if self.refocused.is_some() {
            [5, 6]
        } else {
            [3, 4]
        }
    }

    pub(super) fn extra_ticks(&self) -> u64 {
        self.evolution
            + if self.refocused.is_some() {
                3 * self.tilt
            } else {
                0
            }
    }

    fn tilt_start(&self, scan: &Onepul, contact: &Contact, fifo: &mut Fifo, node: &str) {
        let [observe, _] = self.contact_tables();
        let (receiver, displacement) = self
            .refocused
            .as_ref()
            .map_or((5, 0), |scan| (7, scan.tppi));
        table(
            fifo,
            receiver,
            &[0, 1, 2, 3].map(|phase| (phase + displacement) % 4),
        );
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        binary_table(fifo, observe, 4, 0b1010);
        if node == "rf1" {
            observe_phase(fifo, observe);
        }
        binary_table(fifo, 0, 4, 0b1111);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
                fifo.delay(self.tilt);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                    fifo.delay(ticks);
                }
                self.pulse(fifo, scan, 0, self.tilt, false);
                fifo.pending.push(0x0802_8028);
            }
            "lock1" => {}
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, self.tilt] {
                    fifo.delay(ticks);
                }
            }
        }
        fifo.flush();
        binary_table(fifo, 1, 4, 0);
    }

    pub(super) fn prepare(&self, scan: &Onepul, contact: &Contact, fifo: &mut Fifo, node: &str) {
        self.tilt_start(scan, contact, fifo, node);
        if let Some(refocused) = &self.refocused {
            self.prepare_refocused(scan, contact, fifo, node, refocused);
            return;
        }
        if node == "rf2" {
            observe_phase(fifo, 1);
            self.fslg.start(fifo, PATTERN, scan.scans);
            stop_program(fifo, PATTERN, ramp::STEP_TICKS, self.evolution);
            fifo.pending.push(0x1c00_0000 | contact.excitation_power);
        } else if node != "lock1" {
            fifo.delay(self.evolution);
        }
        let second = contact.proton_width - self.tilt;
        if node == "rf2" {
            self.pulse(fifo, scan, 2, second, true);
        } else {
            fifo.flush();
            binary_table(fifo, 2, 4, 0b1111);
            if node != "lock1" {
                fifo.delay(second);
            }
        }
        fifo.flush();
        table(
            fifo,
            4,
            if self.quadrature {
                &[3, 3, 1, 1]
            } else {
                &[0, 0, 2, 2]
            },
        );
    }

    fn prepare_refocused(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        refocused: &Refocused,
    ) {
        // The refocusing pulse splits the indirect interval while RF2 plays one continuous FSLG period.
        match node {
            "rf2" => {
                observe_phase(fifo, 1);
                self.fslg.start(fifo, PATTERN, scan.scans);
                stop_program(fifo, PATTERN, ramp::STEP_TICKS, self.evolution);
                fifo.pending.push(0x1c00_0000 | contact.excitation_power);
            }
            "rf1" => {
                fifo.delay(refocused.half);
                fifo.pending.push(0x0803_9039);
                fifo.phase(super::PHASE_ZERO);
                scan.hard_pulse(fifo, refocused.carbon_pulse, 0x0800_9000);
                observe_phase(fifo, 5);
                fifo.delay(refocused.half);
            }
            "lock1" => {}
            _ => {
                fifo.delay(refocused.half);
                fifo.delay(refocused.carbon_pulse);
                fifo.delay(refocused.half);
            }
        }

        let displacement = refocused.tppi + if self.quadrature { 3 } else { 0 };
        for (index, width) in [(2, self.tilt), (3, contact.proton_width), (4, self.tilt)] {
            if node == "rf2" {
                fifo.pending.push(0x0803_8038);
            }
            fifo.flush();
            match index {
                2 => table(fifo, index, &[3; 4]),
                3 => binary_table(fifo, index, 4, 0b1111),
                _ => table(
                    fifo,
                    index,
                    &[1, 1, 3, 3].map(|phase| (phase + displacement) % 4),
                ),
            }
            match node {
                "rf2" => {
                    observe_phase(fifo, index);
                    scan.hard_pulse(fifo, width, 0x0800_8000);
                }
                "lock1" => {}
                _ => fifo.delay(width),
            }
        }
        fifo.flush();
        table(
            fifo,
            6,
            &[0, 0, 2, 2].map(|phase| (phase + displacement) % 4),
        );
    }

    fn pulse(&self, fifo: &mut Fifo, scan: &Onepul, index: u32, width: u64, declare: bool) {
        fifo.pending.push(0x0803_8038);
        if declare {
            fifo.flush();
            binary_table(fifo, index, 4, 0b1111);
        }
        observe_phase(fifo, index);
        scan.hard_pulse(fifo, width, 0x0800_8000);
    }
}
