// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, ConsoleId, Contact, Fifo, Onepul, Record, TICKS_2US, binary_table,
    cpm::Cpm, delay_ticks, observe_phase, qmas, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const OBSERVE_AMP: u32 = 0x0802_9029;
const OBSERVE_READY: u32 = 0x0803_9039;
const COUNT: u32 = 30;
const LOOP_INDEX: u32 = 31;
const EXCITATION_PHASE: u32 = 32;
const RECONVERSION_PHASE: u32 = 33;
const PULSE_PHASE: u32 = 34;
const GAMMA_DELAY: u32 = 43;
const CP_CARBON: [u32; 8] = [0, 0, 1, 1, 2, 2, 3, 3];
const FIRST_CARBON: [u32; 16] = [1, 1, 2, 2, 3, 3, 0, 0, 3, 3, 0, 0, 1, 1, 2, 2];
const EXCITATION: [u32; 8] = [3, 3, 0, 0, 1, 1, 2, 2];
const EXCITATION_END: [u32; 64] = [
    3, 3, 0, 0, 1, 1, 2, 2, 3, 3, 0, 0, 1, 1, 2, 2, 2, 2, 3, 3, 0, 0, 1, 1, 2, 2, 3, 3, 0, 0, 1, 1,
    1, 1, 2, 2, 3, 3, 0, 0, 1, 1, 2, 2, 3, 3, 0, 0, 0, 0, 1, 1, 2, 2, 1, 1, 0, 0, 1, 1, 2, 2, 1, 1,
];
const RECONVERSION: [u32; 32] = [
    1, 1, 2, 2, 3, 3, 0, 0, 3, 3, 0, 0, 1, 1, 2, 2, 0, 0, 1, 1, 2, 2, 3, 3, 2, 2, 3, 3, 0, 0, 1, 1,
];
const FINAL_EXCITATION: [u32; 8] = [1, 1, 2, 2, 3, 3, 0, 0];
const RECEIVER: [u32; 64] = [
    0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3, 2, 0, 3, 1,
    2, 0, 3, 1, 0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3, 2, 0, 3, 1, 0, 2, 1, 3,
];

pub(super) struct Codex {
    mixing_decoupler: AcquisitionDecoupling,
    loops: u32,
    evolution: u64,
    carbon_width: u64,
    carbon_power: u32,
    rotor_width: u64,
    rotor_power: u32,
    echo_width: u64,
    echo_power: u32,
    rotor_delays: [u64; 4],
    echo_delays: [u64; 2],
    z_filter: [u64; 2],
    exchange: u64,
    gamma: [u32; 4],
}

impl Codex {
    pub(super) fn read(
        params: &Parameters,
        exchange: Option<f64>,
        console_id: ConsoleId,
    ) -> Result<Self> {
        super::super::ensure_external_gate_profile(console_id)?;
        let number = |name: &str, min, max| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR CODEX {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR CODEX {name}={value} is outside {min}–{max}"
            );
            Ok::<_, anyhow::Error>(value)
        };
        let seconds = |name, min, max| {
            let unit = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok::<_, anyhow::Error>(number(name, min / unit, max / unit)? * unit)
        };
        let power =
            |name| -> Result<u32> { Ok((number(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32) };
        let rotor = 1.0 / number("srate", 500.0, 80_000.0)?;
        let carbon = seconds("pwX90", 0.05e-6, 100e-6)?;
        let rotor_pulse = seconds("pwXcdx", 0.05e-6, 100e-6)?;
        let quarter = rotor / 4.0;
        ensure!(
            quarter >= (1.5 * carbon).max(rotor_pulse),
            "400-MR CODEX pulses do not fit the saved quarter-rotor interval"
        );
        let count = (number("nXcdx", 0.5, 1024.0)? + 0.5).floor() as u32;
        let exchange = exchange.map_or_else(|| seconds("tXmix", 0.0, 10.0), Ok)?;
        ensure!(
            (0.0..=10.0).contains(&exchange),
            "400-MR CODEX tXmix is outside 0–10 s"
        );
        let exchange = ((exchange / rotor + 0.5).floor() * rotor - quarter).max(0.0);
        Ok(Self {
            mixing_decoupler: qmas::decoupling_on(params, "Hmix")?,
            loops: 2 * (count - 1),
            evolution: delay_ticks(seconds("d2", 0.0, 1.0)?),
            carbon_width: delay_ticks(carbon),
            carbon_power: power("aX90")?,
            rotor_width: delay_ticks(rotor_pulse),
            rotor_power: power("aXcdx")?,
            echo_width: delay_ticks(seconds("pwXecho", 0.05e-6, 100e-6)?),
            echo_power: power("aXecho")?,
            rotor_delays: [
                quarter - carbon,
                quarter,
                quarter - rotor_pulse,
                quarter - 1.5 * carbon,
            ]
            .map(delay_ticks),
            echo_delays: [
                delay_ticks(seconds("t1Xecho", 0.0, 1.0)?),
                delay_ticks(seconds("t2Xecho", 0.0, 1.0)?),
            ],
            z_filter: [
                delay_ticks(seconds("t1ZF", 0.0, 1.0)?),
                delay_ticks(seconds("t2ZF", 0.0, 1.0)?),
            ],
            exchange: delay_ticks(exchange),
            gamma: [1, 2, 3, 4].map(|advance| {
                (rotor * f64::from(advance) / (4.0 * 12.5e-9) + 0.5 + 1e-14).floor() as u32
            }),
        })
    }

    pub(super) fn initial_phase(&self) -> (usize, u32) {
        (COUNT as usize, self.loops)
    }

    fn loop_ticks(&self) -> u64 {
        self.rotor_delays[1] + self.rotor_delays[2] + self.rotor_width
    }

    pub(super) fn duty(&self, decoupling: &AcquisitionDecoupling) -> (u64, u64) {
        let [first, quarter, _, last] = self.rotor_delays;
        let mixing = self.evolution
            + 5 * self.carbon_width
            + 2 * (first
                + 2 * quarter
                + last
                + self.rotor_width
                + u64::from(self.loops) * self.loop_ticks());
        let mixing_pulse = 5 * self.carbon_width + 2 * u64::from(self.loops + 1) * self.rotor_width;
        let mixing_active = if enabled(&self.mixing_decoupler) {
            mixing
        } else {
            mixing_pulse
        };
        let echo_delays = self.echo_delays.iter().sum::<u64>();
        let echo_active = if enabled(decoupling) { echo_delays } else { 0 };
        (
            mixing_active + self.carbon_width + self.echo_width + echo_active,
            mixing - mixing_active + echo_delays - echo_active
                + self.z_filter.iter().sum::<u64>()
                + self.exchange
                + u64::from(self.gamma[0]),
        )
    }

    fn mix_id(scan: &Onepul) -> u32 {
        1 + u32::from(scan.contact.as_ref().is_some_and(|cp| cp.ramp.is_some()))
    }

    pub(super) fn acquisition_id(&self, scan: &Onepul) -> u32 {
        Self::mix_id(scan)
            + u32::from(matches!(
                self.mixing_decoupler,
                AcquisitionDecoupling::PhaseModulated(_)
            ))
    }

    pub(super) fn record(&self, scan: &Onepul) -> Option<Record> {
        match &self.mixing_decoupler {
            AcquisitionDecoupling::PhaseModulated(program) => {
                Some(program.record(Self::mix_id(scan)))
            }
            _ => None,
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
        fifo.code.extend([super::super::RTINIT, self.loops, COUNT]);
        table(fifo, 12, &RECEIVER);
        fifo.code
            .extend([super::TASSIGN, 12, super::CTSS, super::PHASE_OPH]);
        table(fifo, 1, &CP_CARBON);
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        table(fifo, 0, &[0, 2, 0, 2]);
        if node == "rf1" {
            fifo.pending
                .extend([0x1c00_0000 | scan.observe_power, OBSERVE_AMP]);
        } else if node == "rf2" {
            observe_phase(fifo, 0);
            fifo.pending
                .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
        }
        if node != "lock1" {
            fifo.delay(scan.d1);
        }
        fifo.external_gate(node, 1);
        match node {
            "rf1" => {
                scan.probe_mark(fifo);
                fifo.delay(contact.proton_width);
            }
            "rf2" => {
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
            }
            "lock1" => {}
            _ => {
                for ticks in [TICKS_2US, TICKS_2US, contact.proton_width] {
                    fifo.delay(ticks);
                }
            }
        }
        fifo.flush();
        transfers::publish(fifo, 2, [1; 4]);
        scan.contact_window(fifo, node, contact, [1, 2]);

        let mut timeline = Timeline {
            settings: self,
            scan,
            fifo,
            node,
            running: None,
        };
        timeline.start_mix();
        timeline.phase(3, &FIRST_CARBON);
        timeline.power(self.carbon_power);
        timeline.delay(self.evolution);
        timeline.pulse(3, self.carbon_width);
        timeline.stop_mix();

        timeline.phase(4, &EXCITATION);
        timeline.delay(self.z_filter[0]);
        timeline.fifo.external_gate(node, 1);
        timeline.start_mix();
        timeline.excitation();

        timeline.phase(8, &RECONVERSION);
        timeline.delay(self.exchange);
        timeline.start_mix();
        timeline.reconversion();

        timeline.phase(10, &FINAL_EXCITATION);
        timeline.fifo.flush();
        table(timeline.fifo, 13, &self.gamma);
        timeline
            .fifo
            .code
            .extend([super::TASSIGN, 13, 2, GAMMA_DELAY]);
        timeline.delay(self.z_filter[1]);
        if node != "lock1" {
            timeline.fifo.flush();
            timeline.fifo.code.extend([0xacd0_0078, GAMMA_DELAY, 1]);
        }
        timeline.start(&scan.decoupling, self.acquisition_id(scan));
        timeline.pulse(10, self.carbon_width);
        timeline.phase(11, &CP_CARBON);
        timeline.power(self.echo_power);
        timeline.delay(self.echo_delays[0]);
        timeline.pulse(11, self.echo_width);
        timeline.delay(self.echo_delays[1]);

        if node == "rf1" {
            scan.observe_acquire(timeline.fifo);
        } else if node == "rf2" {
            for ticks in [
                scan.receiver_delay,
                scan.acquisition_delay,
                scan.acquisition,
            ] {
                timeline.delay(ticks);
            }
            timeline.stop(&scan.decoupling, self.acquisition_id(scan));
            timeline.fifo.pending.push(0x0802_8028);
        } else if node != "lock1" {
            timeline.delay(scan.receiver_delay);
            if node == "ddr1" {
                timeline.fifo.flush();
                receive(timeline.fifo)?;
            } else {
                timeline.delay(scan.acquisition_delay);
                timeline.delay(scan.acquisition);
            }
        }
        Ok(())
    }
}

struct Timeline<'a> {
    settings: &'a Codex,
    scan: &'a Onepul,
    fifo: &'a mut Fifo,
    node: &'a str,
    running: Option<u64>,
}

impl Timeline<'_> {
    fn delay(&mut self, ticks: u64) {
        if let Some(running) = &mut self.running {
            *running += ticks;
        } else if self.node != "lock1" {
            self.fifo.delay(ticks);
        }
    }

    fn power(&mut self, power: u32) {
        if self.node == "rf1" {
            self.fifo.pending.push(0x1c00_0000 | power);
        }
    }

    fn phase(&mut self, id: u32, phases: &[u32]) {
        self.fifo.flush();
        table(self.fifo, id, phases);
        if self.node == "rf1" {
            observe_phase(self.fifo, id);
        }
    }

    fn pulse(&mut self, phase: u32, width: u64) {
        if self.node == "rf1" {
            self.fifo.pending.push(OBSERVE_READY);
            if phase == PULSE_PHASE {
                self.fifo.phase(PULSE_PHASE);
            } else {
                observe_phase(self.fifo, phase);
            }
            self.scan.hard_pulse(self.fifo, width, 0x0800_9000);
            self.fifo.pending.push(OBSERVE_AMP);
        } else {
            self.delay(width);
        }
    }

    fn start_mix(&mut self) {
        self.start(&self.settings.mixing_decoupler, Codex::mix_id(self.scan));
    }

    fn stop_mix(&mut self) {
        self.stop(&self.settings.mixing_decoupler, Codex::mix_id(self.scan));
    }

    fn start(&mut self, decoupling: &AcquisitionDecoupling, id: u32) {
        if self.node == "rf2" {
            transfers::start(decoupling, self.fifo, id, self.scan.scans);
            if matches!(decoupling, AcquisitionDecoupling::PhaseModulated(_)) {
                self.running = Some(0);
            }
        }
    }

    fn stop(&mut self, decoupling: &AcquisitionDecoupling, id: u32) {
        if self.node == "rf2" {
            let ticks = self.running.take().unwrap_or(0);
            transfers::stop(decoupling, self.fifo, id, &[ticks]);
        }
    }

    fn reset_phase(&mut self, register: u32) {
        self.fifo.flush();
        self.fifo
            .code
            .extend([0xacd0_0065, 20, super::PHASE_ZERO, register]);
    }

    fn next_phase(&mut self, table_id: u32, register: u32) {
        self.fifo.flush();
        self.fifo.code.extend([
            super::TASSIGN,
            table_id,
            register,
            PULSE_PHASE,
            0xacd0_0064,
            2,
            register,
        ]);
        if self.node == "rf1" {
            self.fifo.phase(PULSE_PHASE);
        }
    }

    fn rotor_loop(&mut self, body: impl FnOnce(&mut Self)) {
        if self.settings.loops == 0 {
            return;
        }
        self.fifo.flush();
        let start = self.fifo.code.len();
        self.fifo.code.extend([0xacd0_0082, COUNT, LOOP_INDEX, 0]);
        body(self);
        self.fifo.flush();
        if self.node != "lock1" {
            self.fifo.code[start + 3] = (self.fifo.code.len() - start - 1) as u32;
        }
        if self.running.is_some() {
            // The asynchronous timer adjustment follows the loop body counted by the branch.
            self.fifo
                .code
                .extend([0xacd0_0084, 0, self.settings.loop_ticks() as u32]);
        }
        self.fifo.code.extend([0xacd0_0083, 0, LOOP_INDEX]);
    }

    fn excitation(&mut self) {
        let settings = self.settings;
        let [first, quarter, interior, last] = settings.rotor_delays;
        self.pulse(4, settings.carbon_width);
        self.reset_phase(EXCITATION_PHASE);
        binary_table(self.fifo, 5, 8, 90);
        self.next_phase(5, EXCITATION_PHASE);
        self.power(settings.rotor_power);
        self.delay(first);
        self.delay(quarter);
        self.pulse(PULSE_PHASE, settings.rotor_width);
        self.delay(quarter);
        self.rotor_loop(|timeline| {
            timeline.next_phase(5, EXCITATION_PHASE);
            timeline.delay(interior);
            timeline.pulse(PULSE_PHASE, settings.rotor_width);
            timeline.delay(quarter);
        });
        self.phase(6, &EXCITATION_END);
        self.power(settings.carbon_power);
        self.delay(last);
        self.pulse(6, settings.carbon_width);
        self.stop_mix();
    }

    fn reconversion(&mut self) {
        let settings = self.settings;
        let [first, quarter, interior, last] = settings.rotor_delays;
        self.pulse(8, settings.carbon_width);
        self.power(settings.rotor_power);
        self.delay(last);
        self.reset_phase(RECONVERSION_PHASE);
        if settings.loops == 0 {
            binary_table(self.fifo, 7, 8, 90);
        }
        self.rotor_loop(|timeline| {
            binary_table(timeline.fifo, 7, 8, 90);
            timeline.next_phase(7, RECONVERSION_PHASE);
            timeline.delay(quarter);
            timeline.pulse(PULSE_PHASE, settings.rotor_width);
            timeline.delay(interior);
        });
        self.next_phase(7, RECONVERSION_PHASE);
        self.delay(quarter);
        self.pulse(PULSE_PHASE, settings.rotor_width);
        self.phase(9, &EXCITATION);
        self.power(settings.carbon_power);
        self.delay(quarter);
        self.delay(first);
        self.pulse(9, settings.carbon_width);
        self.stop_mix();
    }
}

fn enabled(decoupling: &AcquisitionDecoupling) -> bool {
    !matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off))
}
