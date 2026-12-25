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
const TABLE_STATES: u32 = DUMBO_PHASES.len() as u32;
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
];

pub(in super::super) struct WindowedDumbo {
    count: u32,
    recycle: u64,
    prep: [u64; 2],
    prep_power: u32,
    prep_phase: u32,
    offset: u32,
    power: u32,
    step: u64,
    tilt: Option<u64>,
    before: u64,
    after: u64,
    recovery: u64,
    acquisition_delay: u64,
    sample: u64,
}

impl WindowedDumbo {
    pub(in super::super) fn read(params: &Parameters, name: &str) -> Result<Self> {
        let number = |key: &str, low, high| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing DUMBO {key}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR DUMBO {key} is outside {low}–{high}"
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
        let suffix = if tilted { "wdumbot" } else { "wdumbo" };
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
        let prep = if tilted {
            [delay_ticks(time("pwXprep", 0.05e-6, 100e-6)?), 0]
        } else {
            [
                delay_ticks(time("pw1Xprep1", 0.05e-6, 100e-6)?),
                delay_ticks(time("pw2Xprep1", 0.05e-6, 100e-6)?),
            ]
        };
        let prep_power = level(if tilted { "aXprep" } else { "aXprep1" })?;
        let prep_phase = number(if tilted { "phXprep" } else { "phXprep1" }, -360.0, 360.0)?;
        let step = (width * CLOCK / f64::from(TABLE_STATES) + 0.5 + 1e-14) as u64;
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
        let acquisition_delay = tau - width - before - after - r3 - sample;
        ensure!(
            step >= 4 && acquisition_delay >= 0.05e-6,
            "400-MR DUMBO RF steps and receiver recovery do not fit in tau"
        );
        let points = number("np", 64.0, 8_388_608.0)?;
        let sweep = number("sw", 1_000.0, 50_000.0)?;
        let at = number("at", 1e-6, 0.82)?;
        let count = (points / (tau * 2.0 * sweep)) as u32;
        let recycle = delay_ticks(number("d1", 0.0, 600.0)?);
        ensure!(
            count > 0 && (at - tau * f64::from(count)).abs() <= tau,
            "400-MR DUMBO cycle count does not match the saved acquisition duration"
        );
        let pulse_per_cycle = u64::from(TABLE_STATES) * step + 2 * tilt.unwrap_or(0);
        let nominal_at = delay_ticks(at);
        let actual_prep = prep.iter().sum::<u64>();
        let duty_prep = delay_ticks(time("pwXprep", 0.0, 200e-6)?).max(actual_prep);
        let transmit = duty_prep + u64::from(count) * pulse_per_cycle;
        ensure!(
            transmit <= (recycle + nominal_at + delay_ticks(9e-6 + before + after)) / 10,
            "400-MR DUMBO exceeds the original 10% RF duty limit"
        );
        Ok(Self {
            count,
            recycle,
            prep,
            prep_power,
            prep_phase: (prep_phase.rem_euclid(360.0) / PHASE_SCALE + 0.1) as u32,
            offset: phase_steps(number(&format!("phX{suffix}"), -360.0, 360.0)?),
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
        let [phase_register, zero_register, receiver, window, steps] = if tilted {
            [49, 48, 2, 1, 20]
        } else {
            [51, 50, 3, 2, 10]
        };
        let receiver_phases = if tilted { [2, 0, 2, 0] } else { [2, 0, 1, 3] };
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
            TABLE_STATES,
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
        setup.extend([0xacd0_0067, 2048, QUARTER_TURN]);
        setup.extend(table(receiver, &receiver_phases));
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
            Event::PhaseCode(table(0, &receiver_phases)),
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
        if !tilted {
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
        let phase_values = DUMBO_PHASES.map(|angle| (phase_steps(angle) + self.offset) % 65536);
        cycle.extend([
            counted_loop(
                STEP_COUNT,
                STEP_COUNTER,
                TABLE_STATES,
                vec![
                    Event::PhaseCode(table(steps, &phase_values)),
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
                (STEP_COUNT as usize, TABLE_STATES),
                (CYCLES as usize, self.count),
                (QUARTER_TURN as usize, 2048),
                (phase_register as usize, self.prep_phase),
            ],
            solid: None,
        }
    }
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
