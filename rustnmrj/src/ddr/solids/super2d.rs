// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, CTSS, Contact, Fifo, Onepul, PHASE_OPH, Record, TASSIGN, TICKS_2US,
    cpm::Cpm,
    decoupling, delay_ticks, observe_phase, ramp,
    recoupling::{Program, STATE_SECONDS, Segment, states},
    table,
    transfers::{publish, read_mixing, start, stop},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const RECEIVER: [u32; 8] = [0, 2, 1, 3, 2, 0, 3, 1];
const CONTACT_OBSERVE: [u32; 8] = [0, 0, 1, 1, 2, 2, 3, 3];
const FIRST: [u32; 8] = [1, 1, 2, 2, 3, 3, 0, 0];
const SECOND: [u32; 8] = [3, 3, 0, 0, 1, 1, 2, 2];
const LAST: [u32; 8] = [2, 2, 1, 1, 0, 0, 3, 3];
const PHI: [u32; 65] = [
    0, 2, 1, 3, 2, 0, 3, 1, 0, 0, 1, 1, 2, 2, 3, 3, 2, 1, 2, 3, 0, 3, 0, 1, 0, 1, 2, 1, 2, 3, 0, 3,
    3, 2, 1, 2, 3, 0, 3, 0, 1, 0, 1, 2, 1, 2, 3, 0, 3, 0, 2, 1, 3, 2, 0, 3, 1, 0, 0, 1, 1, 2, 2, 3,
    0,
];

pub(in super::super) struct Settings {
    waveform: Program,
    power: u32,
    mixing: AcquisitionDecoupling,
    spin_wait: [u32; 4],
    direct_width: u64,
    toss_width: u64,
    toss_power: u32,
    gaps: [u64; 5],
}

pub(super) struct Super {
    settings: Arc<Settings>,
    evolution: u64,
    quadrature: bool,
}

impl Settings {
    pub(in super::super) fn read(params: &Parameters) -> Result<Self> {
        let number = |key: &str, low, high| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing SUPER {key}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR SUPER {key} is outside {low}–{high}"
            );
            Ok(value)
        };
        let duration = |key: &str, low, high| {
            if params.is_pulse(key) {
                number(key, low * 1e6, high * 1e6).map(|value| value * 1e-6)
            } else {
                number(key, low, high)
            }
        };
        let amplitude =
            |key: &str| number(key, 0.01, 4095.0).map(|level| (level * (65535.0 / 4095.0)) as u32);

        let rotor_states = states(duration("t1Xsuper", 12.5e-6, 2e-3)?);
        let flanking = states(duration("t2Xsuper", STATE_SECONDS, 1e-3)?);
        let half_width = states(duration("pwXsuper", 2.0 * STATE_SECONDS, 200e-6)? / 2.0);
        let spacing = rotor_states
            .checked_sub(2 * flanking + 8 * half_width)
            .filter(|length| *length > 0)
            .context("400-MR SUPER refocusing pulses do not fit the saved rotor interval")?;
        let widths = [
            flanking,
            2 * half_width,
            2 * half_width,
            spacing,
            2 * half_width,
            2 * half_width,
            2 * flanking,
            half_width,
            2 * half_width,
            half_width,
            spacing,
            half_width,
            2 * half_width,
            half_width,
            flanking,
        ];
        let gates = [
            false, true, true, false, true, true, false, true, true, true, false, true, true, true,
            false,
        ];
        let repeats = number("qXsuper", 1.0, 256.0)?;
        ensure!(
            repeats.fract() == 0.0,
            "400-MR SUPER repeat count must be an integer"
        );
        let states = u64::from(widths.iter().sum::<u32>()) * 32 * repeats as u64;
        ensure!(
            states <= 250_000,
            "400-MR SUPER waveform exceeds 250,000 states"
        );
        let phase_segments = PHI.windows(3).step_by(2).flat_map(|cycle| {
            let [a, b, c] = [cycle[0], cycle[1], cycle[2]];
            [
                a,
                a,
                a + 2,
                a + 2,
                a + 2,
                a,
                b,
                b,
                b + 2,
                b,
                b + 2,
                b + 2,
                b,
                b + 2,
                c,
            ]
            .into_iter()
            .zip(widths)
            .zip(gates)
            .map(|((phase, states), gate)| Segment {
                phase: f64::from(phase) * 90.0,
                states,
                gate: Some(gate),
            })
        });
        let waveform = Program::build(
            phase_segments.cycle().take(480 * repeats as usize),
            number("ofXsuper", -50_000.0, 50_000.0)?,
            &mut 0.0,
            states as u32,
        );

        let period = 1.0 / number("srate", 500.01, 80_000.0)?;
        let width = duration("pwXtoss", 0.05e-6, 100e-6)?;
        let gaps = [
            0.1226 * period - width / 2.0,
            0.0773 * period - width,
            0.2236 * period - width,
            1.0433 * period - width,
            0.774 * period - width,
        ];
        ensure!(
            gaps.into_iter().all(|gap| gap >= 0.0),
            "400-MR SUPER TOSS pulses overlap at the saved rotor rate"
        );
        Ok(Self {
            power: amplitude("aXsuper")?,
            waveform,
            mixing: read_mixing(params, number, duration)?,
            spin_wait: [1.0, 2.0, 3.0, 4.0]
                .map(|cycles| (period * cycles / 50e-9 + 0.5).floor() as u32),
            direct_width: delay_ticks(duration("pwX90", 0.05e-6, 100e-6)?),
            toss_width: delay_ticks(width),
            toss_power: amplitude("aXtoss")?,
            gaps: gaps.map(delay_ticks),
        })
    }

    fn toss_ticks(&self) -> u64 {
        self.gaps.iter().sum::<u64>() + 4 * self.toss_width
    }
}

impl Super {
    pub(super) fn new(settings: Arc<Settings>, evolution: f64, quadrature: bool) -> Self {
        Self {
            settings,
            evolution: delay_ticks(evolution),
            quadrature,
        }
    }

    pub(super) fn ticks(&self) -> u64 {
        self.evolution
            + self.settings.toss_ticks()
            + 2 * self.settings.direct_width
            + u64::from(self.settings.spin_wait[3])
    }

    pub(super) fn duty_time(&self, maximum: f64, acquisition_decouples: bool) -> f64 {
        maximum
            + (2 * self.settings.direct_width
                + if acquisition_decouples {
                    self.settings.toss_ticks()
                } else {
                    4 * self.settings.toss_width
                }) as f64
                / super::super::CLOCK
    }

    fn mix_program(&self) -> Option<&super::Decoupler> {
        match &self.settings.mixing {
            AcquisitionDecoupling::PhaseModulated(decoupling) => Some(decoupling),
            AcquisitionDecoupling::Cpm(Cpm::Off | Cpm::Cw(_)) => None,
            _ => unreachable!("SUPER uses stock mixing decoupling"),
        }
    }

    pub(super) fn acquisition_id(&self, base: u32) -> u32 {
        base + u32::from(self.mix_program().is_some()) + 1
    }

    pub(super) fn patterns(&self, node: &str, base: u32, records: &mut Vec<Record>) {
        if node == "rf2" {
            records.extend(self.mix_program().map(|decoupling| decoupling.record(base)));
        }
        if node == "rf1" {
            let id = self.acquisition_id(base) - 1;
            records.push(super::super::pattern::record(
                id,
                self.settings.waveform.words.clone(),
            ));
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
        let passive = !matches!(node, "rf1" | "rf2" | "lock1");
        eight_phase_contact(scan, contact, fifo, node, [11, 1, 2], &RECEIVER);
        fifo.flush();
        publish(fifo, 3, [1; 4]);
        let acquisition_id = scan.decoupler_pattern_id();
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x0802_9029, 0x1c00_0000 | self.settings.power]);
                let waveform = &self.settings.waveform;
                let id = acquisition_id - 1;
                decoupling::start_program(
                    fifo,
                    id,
                    ramp::STEP_TICKS,
                    waveform.ticks() as u32,
                    waveform.words.len() as u32 / waveform.states,
                    scan.scans,
                );
                decoupling::stop_on_channel(
                    fifo,
                    id,
                    ramp::STEP_TICKS,
                    self.evolution,
                    [0x0803_f03f, 0x0800_f000, 0x0802_9029],
                );
            }
            "rf2" => {
                observe_phase(fifo, 3);
                let mix_id = scan.contact_pattern_id() + u32::from(contact.ramp.is_some());
                start(&self.settings.mixing, fifo, mix_id, scan.scans);
                stop(&self.settings.mixing, fifo, mix_id, &[self.evolution]);
            }
            "lock1" => {}
            _ => fifo.delay(self.evolution),
        }
        self.integral(scan, fifo, node);
        if node == "rf2" {
            start(&scan.decoupling, fifo, acquisition_id, scan.scans);
        }
        self.toss(scan, fifo, node);
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                let sampling = [
                    scan.receiver_delay,
                    scan.acquisition_delay,
                    scan.acquisition,
                ];
                if matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_)) {
                    stop(
                        &scan.decoupling,
                        fifo,
                        acquisition_id,
                        &[self.settings.toss_ticks() + sampling.iter().sum::<u64>()],
                    );
                } else {
                    stop(&scan.decoupling, fifo, acquisition_id, &sampling);
                }
                fifo.pending.push(0x0802_8028);
            }
            "ddr1" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            _ if passive => {
                fifo.delay(scan.receiver_delay);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
            }
            _ => {}
        }
        Ok(())
    }

    fn integral(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let observe = node == "rf1";
        let cycle = if self.quadrature {
            FIRST.map(|phase| (phase + 3) % 4)
        } else {
            FIRST
        };
        for (table_id, phases) in [(5, cycle), (6, SECOND)] {
            if observe {
                fifo.pending.push(0x0803_9039);
            }
            fifo.flush();
            table(fifo, table_id, &phases);
            if observe {
                observe_phase(fifo, table_id);
                scan.hard_pulse(fifo, self.settings.direct_width, 0x0800_9000);
                fifo.pending.push(0x0802_9029);
            } else if node != "lock1" {
                fifo.delay(self.settings.direct_width);
            }
            if table_id == 5 {
                fifo.flush();
                table(fifo, 13, &self.settings.spin_wait);
                fifo.code.extend([TASSIGN, 13, 2, 30]);
                if node != "lock1" {
                    fifo.code.extend([0xacd0_0078, 30, 1]);
                }
            }
        }
    }

    fn toss(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let observe = node == "rf1";
        let timed = node != "lock1"
            && (node != "rf2"
                || !matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_)));
        if observe {
            fifo.pending.push(0x1c00_0000 | self.settings.toss_power);
        }
        for (((id, phases), pulse), &gap) in [(7, FIRST), (8, SECOND), (9, FIRST), (10, LAST)]
            .into_iter()
            .zip([7, 8, 9, 9])
            .zip(&self.settings.gaps)
        {
            fifo.flush();
            table(fifo, id, &phases);
            if observe {
                observe_phase(fifo, id);
            }
            if timed {
                fifo.delay(gap);
            }
            if observe {
                fifo.pending.push(0x0803_9039);
                observe_phase(fifo, pulse);
                scan.hard_pulse(fifo, self.settings.toss_width, 0x0800_9000);
                fifo.pending.push(0x0802_9029);
            } else if timed {
                fifo.delay(self.settings.toss_width);
            }
        }
        if timed {
            fifo.delay(self.settings.gaps[4]);
        }
    }
}

pub(super) fn eight_phase_contact(
    scan: &Onepul,
    contact: &Contact,
    fifo: &mut Fifo,
    node: &str,
    [receiver, observe, proton]: [u32; 3],
    receiver_phases: &[u32],
) {
    table(fifo, receiver, receiver_phases);
    fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
    table(fifo, observe, &CONTACT_OBSERVE);
    if node == "rf1" {
        observe_phase(fifo, observe);
    }
    publish(fifo, 0, [1, 3, 1, 3]);
    match node {
        "rf1" => {
            fifo.pending
                .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
            scan.probe_trigger(fifo);
            fifo.delay(contact.proton_width);
        }
        "rf2" => {
            observe_phase(fifo, 0);
            fifo.pending
                .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            fifo.pending.push(0x0803_8038);
            observe_phase(fifo, 0);
            scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
        }
        "lock1" => {}
        _ => {
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            fifo.delay(contact.proton_width);
        }
    }

    fifo.flush();
    publish(fifo, proton, [0; 4]);
    scan.contact_window(fifo, node, contact, [observe, proton]);
}
