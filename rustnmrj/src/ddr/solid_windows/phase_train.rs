// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Element, Event, HardwareLoop, PHASE_TABLE, RAW_DWELL, blank, fine_phase, phase, table,
};
use crate::{fid::Parameters, psg::custom::TablePhase};
use anyhow::{Context, Result, ensure};

use super::super::{CLOCK, delay_ticks, solids::DUMBO_PHASES};

const STEP_COUNT: u32 = 59;
const STEP_COUNTER: u32 = 58;
const CYCLES: u32 = 57;
const CYCLE_COUNTER: u32 = 56;
const BASE_PHASE: u32 = 55;
const STEP_PHASE: u32 = 54;
const STEP_INDEX: u32 = 53;
const QUARTER_TURN: u32 = 52;
const TILT_FIRST: u32 = 51;
const TILT_SECOND: u32 = 50;
const PHASE_SCALE: f64 = 360.0 / 65536.0;

pub(in super::super) const PARAMETERS: &[&str] = &[
    "aXprep",
    "pwXprep",
    "phXprep",
    "aXprep1",
    "pw1Xprep1",
    "pw2Xprep1",
    "phXprep1",
    "aXwdumbo",
    "pwXwdumbo",
    "r1Xwdumbo",
    "r2Xwdumbo",
    "r3Xwdumbo",
    "tauXwdumbo",
    "npaXwdumbo",
    "phXwdumbo",
    "aXwdumbot",
    "pw1Xwdumbot",
    "pw2Xwdumbot",
    "r1Xwdumbot",
    "r2Xwdumbot",
    "r3Xwdumbot",
    "tauXwdumbot",
    "npaXwdumbot",
    "phXwdumbot",
    "rof3",
    "aXwpmlg",
    "pwXwpmlg",
    "r1Xwpmlg",
    "r2Xwpmlg",
    "r3Xwpmlg",
    "tauXwpmlg",
    "npaXwpmlg",
    "qXwpmlg",
    "qXdcf",
    "scXdcf",
    "ca1Xdcf",
    "ca2Xdcf",
    "ca3Xdcf",
    "ca4Xdcf",
    "ca5Xdcf",
    "ca6Xdcf",
    "cb1Xdcf",
    "cb2Xdcf",
    "cb3Xdcf",
    "cb4Xdcf",
    "cb5Xdcf",
    "cb6Xdcf",
];

pub(in super::super) fn supports(name: &str) -> bool {
    matches!(
        name,
        "wdumbo1d" | "wdumbot1d" | "wdumboxmx1d" | "wdumbogen1d" | "wpmlg1d" | "wpmlgxmx1d"
    )
}

pub(in super::super) struct WindowedPhaseTrain {
    phases: Vec<u32>,
    receiver_phases: [u32; 4],
    steps_per_cycle: u32,
    base_phase_scale: u32,
    count: u32,
    recycle: u64,
    prep: [u64; 2],
    prep_power: u32,
    prep_phase: u32,
    power: u32,
    step: u64,
    tilt: Option<u64>,
    before: u64,
    after: u64,
    recovery: u64,
    acquisition_delay: u64,
    sample: u64,
}

impl WindowedPhaseTrain {
    pub(in super::super) fn read(params: &Parameters, name: &str) -> Result<Self> {
        let number = |key: &str, low, high| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing {name} {key}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR {name} {key} is outside {low}–{high}"
            );
            Ok(value)
        };
        let time = |key: &str, min, max| {
            if params.is_pulse(key) {
                number(key, min * 1e6, max * 1e6).map(|microseconds| microseconds * 1e-6)
            } else {
                number(key, min, max)
            }
        };
        let level =
            |key: &str| number(key, 0.01, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
        let tilted = name == "wdumbot1d";
        let pmlg = matches!(name, "wpmlg1d" | "wpmlgxmx1d");
        let generated = name == "wdumbogen1d";
        let xmx = matches!(name, "wdumboxmx1d" | "wpmlgxmx1d");
        let two_prep = !tilted && !xmx;
        let suffix = if pmlg {
            "wpmlg"
        } else if tilted {
            "wdumbot"
        } else {
            "wdumbo"
        };
        let setting = |prefix| time(&format!("{prefix}X{suffix}"), 0.0, 1e-3);
        let width = setting(if tilted { "pw1" } else { "pw" })?;
        let tilt = if tilted {
            let ticks = delay_ticks(setting("pw2")?);
            ensure!(
                ticks >= 4,
                "400-MR DUMBO tilt pulse is below the RF timer minimum"
            );
            Some(ticks)
        } else {
            None
        };
        let prep = if two_prep {
            [
                delay_ticks(time("pw1Xprep1", 0.05e-6, 100e-6)?),
                delay_ticks(time("pw2Xprep1", 0.05e-6, 100e-6)?),
            ]
        } else {
            [delay_ticks(time("pwXprep", 0.05e-6, 100e-6)?), 0]
        };
        let prep_power = level(if two_prep { "aXprep1" } else { "aXprep" })?;
        let prep_phase = number(if two_prep { "phXprep1" } else { "phXprep" }, -360.0, 360.0)?;
        let (divisor, supercycle, phase_angles) = if pmlg {
            let limit = if xmx { 128.0 } else { 256.0 };
            let q = number("qXwpmlg", -limit, limit)?;
            ensure!(
                q != 0.0 && q.fract() == 0.0,
                "400-MR PMLG qXwpmlg must be a nonzero integer"
            );
            (q.abs() as u32, xmx, pmlg_angles(q))
        } else if generated {
            let steps = number("qXdcf", 2.0, 512.0)?;
            let sc = number("scXdcf", 0.0, 1.0)?;
            ensure!(
                steps % 2.0 == 0.0 && sc.fract() == 0.0,
                "400-MR Fourier DUMBO requires an even phase count and scXdcf of 0 or 1"
            );
            let mut a = [0.0; 6];
            let mut b = [0.0; 6];
            for index in 0..6 {
                a[index] = number(&format!("ca{}Xdcf", index + 1), -360.0, 360.0)?;
                b[index] = number(&format!("cb{}Xdcf", index + 1), -360.0, 360.0)?;
            }
            (steps as u32, sc == 1.0, fourier_angles(steps as u32, a, b))
        } else {
            (DUMBO_PHASES.len() as u32, xmx, DUMBO_PHASES.to_vec())
        };
        let steps_per_cycle = phase_angles.len() as u32;
        let step = (width * CLOCK / f64::from(divisor) + 0.5 + 1e-14) as u64;
        let offset = if pmlg {
            0
        } else {
            phase_steps(number(&format!("phX{suffix}"), -360.0, 360.0)?)
        };
        let phase_word = |angle| (phase_steps(angle) + offset) % 65536;
        let mut phases: Vec<_> = phase_angles.iter().copied().map(phase_word).collect();
        if supercycle {
            phases.extend(
                phase_angles
                    .into_iter()
                    .map(|angle| phase_word(angle + 180.0)),
            );
        }
        let receiver_phases = if tilted {
            [2, 0, 2, 0]
        } else if pmlg {
            [2, 0, 3, 1]
        } else {
            [2, 0, 1, 3]
        };
        let base_phase_scale = if generated || xmx && !pmlg {
            16384
        } else {
            2048
        };
        let before = setting("r1")?;
        let after = setting("r2")?;
        let r3 = setting("r3")?;
        let tau = setting("tau")?;
        let recovery = delay_ticks(time("rof3", 0.05e-6, 5e-6)?);
        let samples = number(&format!("npaX{suffix}"), 2.0, 8192.0)?;
        ensure!(
            samples % 2.0 == 0.0 && recovery == delay_ticks(r3),
            "400-MR DUMBO requires an even sample count and matching rof3 and r3"
        );
        let sample = samples * RAW_DWELL / 2.0;
        let requested_pulse = if pmlg { 2.0 * width } else { width };
        let acquisition_delay = tau - requested_pulse - before - after - r3 - sample;
        ensure!(
            step >= 4 && acquisition_delay >= 0.05e-6,
            "400-MR DUMBO RF steps and receiver recovery do not fit in tau"
        );
        let points = number("np", 64.0, 8_388_608.0)?;
        let sweep = number("sw", 1_000.0, 50_000.0)?;
        let at = number("at", 1e-6, 0.82)?;
        let cycle_pair = if xmx || generated { 2 } else { 1 };
        let count = cycle_pair * (points / (tau * 2.0 * f64::from(cycle_pair) * sweep)) as u32;
        let recycle = delay_ticks(number("d1", 0.0, 600.0)?);
        ensure!(
            count > 0 && (at - tau * f64::from(count)).abs() <= tau * f64::from(cycle_pair),
            "400-MR DUMBO cycle count does not match the saved acquisition duration"
        );
        let pulse_per_cycle = u64::from(steps_per_cycle) * step + 2 * tilt.unwrap_or(0);
        let nominal_at = delay_ticks(at);
        let actual_prep = prep.iter().sum::<u64>();
        let duty_prep = if generated || pmlg {
            actual_prep
        } else {
            delay_ticks(time("pwXprep", 0.0, 200e-6)?).max(actual_prep)
        };
        let transmit = duty_prep + u64::from(count) * pulse_per_cycle;
        ensure!(
            transmit <= (recycle + nominal_at + delay_ticks(9e-6 + before + after)) / 10,
            "400-MR DUMBO exceeds the original 10% RF duty limit"
        );
        Ok(Self {
            phases,
            receiver_phases,
            steps_per_cycle,
            base_phase_scale,
            count,
            recycle,
            prep,
            prep_power,
            prep_phase: (prep_phase.rem_euclid(360.0) / PHASE_SCALE + 0.1) as u32,
            power: level(&format!("aX{suffix}"))?,
            step,
            tilt,
            before: delay_ticks(before),
            after: delay_ticks(after),
            recovery,
            acquisition_delay: delay_ticks(acquisition_delay),
            sample: delay_ticks(sample),
        })
    }

    pub(in super::super) fn element(&self) -> Element {
        let tilted = self.tilt.is_some();
        let two_prep = self.prep[1] > 0;
        let [phase_register, zero_register, receiver, window, steps] = if tilted {
            [49, 48, 2, 1, 20]
        } else if two_prep {
            [51, 50, 3, 2, 10]
        } else {
            [51, 50, 2, 1, 10]
        };
        let mut setup = vec![
            0xacd0_0065,
            20,
            26,
            STEP_COUNT,
            0xacd0_0065,
            20,
            26,
            STEP_COUNTER,
            0xacd0_0067,
            self.steps_per_cycle,
            STEP_COUNT,
            0xacd0_0065,
            20,
            26,
            CYCLES,
            0xacd0_0065,
            20,
            26,
            CYCLE_COUNTER,
            0xacd0_0067,
            self.count,
            CYCLES,
            0xacd0_0065,
            20,
            26,
            BASE_PHASE,
            0xacd0_0065,
            20,
            26,
            STEP_PHASE,
            0xacd0_0065,
            20,
            26,
            STEP_INDEX,
            0xacd0_0067,
            0,
            STEP_INDEX,
            0xacd0_0065,
            20,
            26,
            QUARTER_TURN,
        ];
        if tilted {
            setup.extend([
                0xacd0_0065,
                20,
                26,
                TILT_FIRST,
                0xacd0_0065,
                20,
                26,
                TILT_SECOND,
            ]);
        }
        setup.extend([0xacd0_0067, self.base_phase_scale, QUARTER_TURN]);
        setup.extend(table(receiver, &self.receiver_phases));
        setup.extend([
            0xacd0_007f,
            receiver,
            CTSS,
            13,
            0xacd0_0065,
            20,
            26,
            phase_register,
            0xacd0_0067,
            self.prep_phase,
            phase_register,
            0xacd0_0065,
            20,
            26,
            zero_register,
            0xacd0_0067,
            0,
            zero_register,
        ]);
        let mut events = vec![
            Event::PhaseCode(setup),
            fine_phase(phase_register),
            Event::PhaseCode(table(0, &self.receiver_phases)),
            phase(PHASE_TABLE, Some([0, CTSS])),
            Event::FinePower(self.prep_power),
            blank(0, false),
            blank(1, false),
            Event::Delay(self.recycle),
            Event::SpareLine {
                channel: 0,
                mask: 1,
                on: true,
            },
            Event::Delay(160),
            Event::SpareLine {
                channel: 0,
                mask: 1,
                on: false,
            },
            Event::Delay(160),
            Event::StartAcquisition(400),
            Event::ReceiverGate {
                on: false,
                ticks: 0,
            },
            Event::Delay(self.before),
            prep_pulse(0, self.prep[0], Vec::new()),
        ];
        if two_prep {
            events.push(prep_pulse(1, self.prep[1], table(1, &[1; 4])));
        }
        events.extend([
            fine_phase(zero_register),
            Event::Delay(self.after),
            blank(1, true),
            Event::PhaseCode(table(window, &[0; 4])),
        ]);
        let mut base = vec![0xacd0_007f, window, 2, BASE_PHASE];
        if tilted {
            base.extend([
                0xacd0_0066,
                30,
                BASE_PHASE,
                27,
                TILT_FIRST,
                0xacd0_0066,
                30,
                BASE_PHASE,
                29,
                TILT_SECOND,
            ]);
        }
        base.extend([0xacd0_0066, 32, BASE_PHASE, QUARTER_TURN, BASE_PHASE]);
        if tilted {
            for register in [TILT_FIRST, TILT_SECOND] {
                base.extend([0xacd0_0066, 32, register, QUARTER_TURN, register]);
            }
        }
        let mut cycle = Vec::new();
        let reset_index =
            || Event::PhaseCode(vec![0xacd0_0066, 31, STEP_INDEX, STEP_INDEX, STEP_INDEX]);
        events.extend([
            Event::PhaseCode(base),
            Event::FinePower(self.power),
            blank(0, false),
        ]);
        if let Some(tilt) = self.tilt {
            cycle.extend([
                fine_phase(TILT_FIRST),
                tx(true),
                Event::Delay(tilt),
                tx(false),
            ]);
        } else {
            events.push(reset_index());
        }
        cycle.extend([
            blank(0, true),
            Event::ReceiverGate {
                on: true,
                ticks: self.recovery,
            },
            Event::Delay(self.acquisition_delay),
            Event::Acquire(self.sample),
            Event::ReceiverGate {
                on: false,
                ticks: 0,
            },
            blank(0, false),
            Event::Delay(self.before),
        ]);
        if let Some(tilt) = self.tilt {
            cycle.extend([
                reset_index(),
                fine_phase(TILT_SECOND),
                tx(true),
                Event::Delay(tilt),
            ]);
        } else {
            cycle.push(tx(true));
        }
        cycle.extend([
            counted_loop(
                STEP_COUNT,
                STEP_COUNTER,
                self.steps_per_cycle,
                vec![
                    Event::PhaseCode(table(steps, &self.phases)),
                    Event::PhaseCode(vec![
                        0xacd0_007f,
                        steps,
                        STEP_INDEX,
                        STEP_PHASE,
                        0xacd0_0064,
                        2,
                        STEP_INDEX,
                        0xacd0_0066,
                        30,
                        BASE_PHASE,
                        STEP_PHASE,
                        STEP_PHASE,
                    ]),
                    fine_phase(STEP_PHASE),
                    Event::Delay(self.step),
                ],
            ),
            tx(false),
            Event::Delay(self.after),
        ]);
        events.extend([
            counted_loop(CYCLES, CYCLE_COUNTER, self.count, cycle),
            blank(0, false),
            Event::EndAcquisition,
            blank(0, false),
            blank(1, false),
        ]);
        Element {
            events,
            phase_code: Vec::new(),
            initial_phase: vec![
                (STEP_COUNT as usize, self.steps_per_cycle),
                (CYCLES as usize, self.count),
                (QUARTER_TURN as usize, self.base_phase_scale),
                (phase_register as usize, self.prep_phase),
            ],
            solid: None,
        }
    }
}

fn pmlg_angles(q: f64) -> Vec<f64> {
    let steps = q.abs() as u32;
    let direction = q.signum();
    let delta = 360.0 / (3.0_f64.sqrt() * f64::from(steps));
    (0..2 * steps)
        .map(|index| {
            if index < steps {
                direction * (f64::from(index) * delta + delta / 2.0)
            } else {
                180.0 + direction * (f64::from(2 * steps - index) * delta - delta / 2.0)
            }
        })
        .collect()
}

fn fourier_angles(steps: u32, a: [f64; 6], b: [f64; 6]) -> Vec<f64> {
    let half = steps / 2;
    let mut angles: Vec<_> = (0..half)
        .map(|index| {
            let scale = std::f64::consts::TAU * f64::from(index) / f64::from(half);
            a.into_iter()
                .zip(b)
                .enumerate()
                .map(|(i, (cosine, sine))| {
                    let theta = (i + 1) as f64 * scale;
                    360.0 * sine * theta.sin() + 360.0 * cosine * theta.cos()
                })
                .sum::<f64>()
        })
        .collect();
    for index in (0..half as usize).rev() {
        angles.push(angles[index] + 180.0);
    }
    angles
}

fn phase_steps(angle: f64) -> u32 {
    (angle.rem_euclid(360.0) / PHASE_SCALE + 0.5 + 1e-14) as u32
}

fn prep_pulse(id: u32, width: u64, definition: Vec<u32>) -> Event {
    Event::Pulse {
        channel: 0,
        width,
        before: 0,
        after: 0,
        phase: PHASE_TABLE,
        shape: None,
        table: Some(TablePhase {
            definition,
            lookup: [id, CTSS],
        }),
    }
}

fn tx(on: bool) -> Event {
    Event::TransmitGate { channel: 0, on }
}

fn counted_loop(count: u32, counter: u32, repetitions: u32, body: Vec<Event>) -> Event {
    Event::Loop(HardwareLoop {
        count,
        counter,
        repetitions: [repetitions; 2],
        body_ticks: body.iter().map(Event::ticks).sum(),
        body,
    })
}
