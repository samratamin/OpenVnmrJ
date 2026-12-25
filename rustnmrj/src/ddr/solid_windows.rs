// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack XX and XmX windowed acquisition.
use super::{
    delay_ticks,
    sequence::{Element, Event, HardwareLoop},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const CTSS: u32 = 9;
const PHASE_TABLE: u32 = 74;
const PHASE_FINE: u32 = 32768;
const CYCLES: u32 = 59;
const COUNTER: u32 = 58;
const BASE_PHASE: u32 = 57;
const STEP_PHASE: u32 = 56;
const INDEX: u32 = 55;
const PREP_PHASE: u32 = 54;
const ZERO_PHASE: u32 = 53;
const RAW_DWELL: f64 = 2e-7;

pub(super) const PARAMETERS: &[&str] = &[
    "aXprep", "pwXprep", "phXprep", "rof3", "aXxx", "pwXxx", "r1Xxx", "r2Xxx", "r3Xxx", "tauXxx",
    "npaXxx", "aXxmx", "pwXxmx", "r1Xxmx", "r2Xxmx", "r3Xxmx", "tauXxmx", "npaXxmx",
];

pub(super) fn supports(name: &str) -> bool {
    matches!(name, "xx" | "xmx")
}

pub(super) struct Windowed {
    alternate: bool,
    recycle: u64,
    initial_width: u64,
    initial_power: u32,
    initial_phase: u32,
    power: u32,
    width: u64,
    before_pulse: u64,
    after_pulse: u64,
    recovery: u64,
    acquisition_delay: u64,
    sample: u64,
    count: u32,
}

impl Windowed {
    pub(super) fn read(params: &Parameters, name: &str) -> Result<Self> {
        let number = |key: &str, low, high| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing windowed acquisition {key}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR windowed {key} is outside {low}–{high}"
            );
            Ok(value)
        };
        let time = |key: &str, min, max| {
            if params.is_pulse(key) {
                number(key, min * 1e6, max * 1e6).map(|value| value * 1e-6)
            } else {
                number(key, min, max)
            }
        };
        let power =
            |key: &str| number(key, 0.01, 4095.0).map(|level| (level * (65535.0 / 4095.0)) as u32);
        let setting = |prefix| time(&format!("{prefix}X{name}"), 0.0, 1e-3);
        let initial_width = time("pwXprep", 0.05e-6, 100e-6)?;
        let phase = number("phXprep", -360.0, 360.0)?;
        let width = setting("pw")?;
        let before_pulse = setting("r1")?;
        let after_pulse = setting("r2")?;
        let pulse_recovery = setting("r3")?;
        let period = setting("tau")?;
        let recovery = time("rof3", 0.05e-6, 5e-6)?;
        let samples = number(&format!("npaX{name}"), 2.0, 8192.0)?;
        ensure!(
            samples % 2.0 == 0.0 && delay_ticks(recovery) == delay_ticks(pulse_recovery),
            "400-MR windowed acquisition requires an even raw sample count and matching rof3 and r3 recovery"
        );
        let sample = samples * RAW_DWELL / 2.0;
        let acquisition_delay =
            period - width - before_pulse - after_pulse - pulse_recovery - sample;
        ensure!(
            width >= 0.05e-6 && acquisition_delay >= 0.05e-6,
            "400-MR windowed pulse and recovery timings do not fit in tau"
        );
        let points = number("np", 64.0, 8_388_608.0)?;
        let sweep = number("sw", 1_000.0, 50_000.0)?;
        let count = (points / ((2.0 * period) * 2.0 * sweep)) as u32;
        let recycle = number("d1", 0.0, 600.0)?;
        let time = [
            sample,
            width,
            before_pulse,
            after_pulse,
            recovery,
            acquisition_delay,
        ];
        let [
            sample,
            width,
            before_pulse,
            after_pulse,
            recovery,
            acquisition_delay,
        ] = time.map(delay_ticks);
        let cycle = 2 * time.into_iter().map(delay_ticks).sum::<u64>();
        let at = number("at", 1e-6, 0.82)?;
        ensure!(
            count > 0 && cycle * u64::from(count) == delay_ticks(at),
            "400-MR saved windowed cycles must fit the acquisition duration"
        );
        let transmit = delay_ticks(initial_width) + 2 * u64::from(count) * width;
        let total = delay_ticks(recycle + 9e-6) + delay_ticks(at) + before_pulse + after_pulse;
        ensure!(
            transmit <= total / 10,
            "400-MR windowed acquisition exceeds the original 10% RF duty limit"
        );
        Ok(Self {
            alternate: name == "xmx",
            recycle: delay_ticks(recycle),
            initial_width: delay_ticks(initial_width),
            initial_power: power("aXprep")?,
            initial_phase: (phase.rem_euclid(360.0) * 65536.0 / 360.0 + 0.1) as u32,
            power: power(&format!("aX{name}"))?,
            width,
            before_pulse,
            after_pulse,
            recovery,
            acquisition_delay,
            sample,
            count,
        })
    }

    pub(super) fn element(&self) -> Element {
        let mut setup = vec![
            0xacd0_0065,
            20,
            26,
            CYCLES,
            0xacd0_0065,
            20,
            26,
            COUNTER,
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
            INDEX,
            0xacd0_0067,
            0,
            INDEX,
        ];
        setup.extend(table(2, &[0, 2, 0, 2]));
        setup.extend([0xacd0_007f, 2, CTSS, 13]);
        setup.extend([
            0xacd0_0065,
            20,
            26,
            PREP_PHASE,
            0xacd0_0067,
            self.initial_phase,
            PREP_PHASE,
            0xacd0_0065,
            20,
            26,
            ZERO_PHASE,
            0xacd0_0067,
            0,
            ZERO_PHASE,
        ]);
        let mut events = vec![
            Event::PhaseCode(setup),
            fine_phase(PREP_PHASE),
            Event::PhaseCode(table(0, &[0, 2, 0, 2])),
            phase(PHASE_TABLE, Some([0, CTSS])),
            Event::FinePower(self.initial_power),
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
            Event::Delay(self.before_pulse),
            Event::Pulse {
                channel: 0,
                width: self.initial_width,
                before: 0,
                after: 0,
                phase: PHASE_TABLE,
                table: Some(crate::psg::custom::TablePhase {
                    definition: Vec::new(),
                    lookup: [0, CTSS],
                }),
                shape: None,
            },
            fine_phase(ZERO_PHASE),
            blank(1, true),
            Event::PhaseCode(table(1, &[0; 4])),
            Event::PhaseCode(vec![0xacd0_007f, 1, 2, BASE_PHASE]),
            Event::FinePower(self.power),
        ];

        let mut body = Vec::new();
        for first in [true, false] {
            body.extend([
                blank(0, true),
                Event::Delay(self.after_pulse),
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
            ]);
            if first {
                let mut initialize = vec![0xacd0_0066, 31, INDEX, INDEX, INDEX];
                initialize.extend(table(10, &[0, if self.alternate { 2 } else { 0 }]));
                body.push(Event::PhaseCode(initialize));
            }
            body.extend([
                Event::PhaseCode(vec![
                    0xacd0_007f,
                    10,
                    INDEX,
                    STEP_PHASE,
                    0xacd0_0064,
                    2,
                    INDEX,
                    0xacd0_0066,
                    30,
                    BASE_PHASE,
                    STEP_PHASE,
                    STEP_PHASE,
                ]),
                phase(STEP_PHASE, None),
                Event::Delay(self.before_pulse),
                Event::TransmitGate {
                    channel: 0,
                    on: true,
                },
                Event::Delay(self.width),
                Event::TransmitGate {
                    channel: 0,
                    on: false,
                },
            ]);
        }
        events.push(Event::Loop(HardwareLoop {
            count: CYCLES,
            counter: COUNTER,
            repetitions: [self.count; 2],
            body_ticks: body.iter().map(Event::ticks).sum(),
            body,
        }));
        events.extend([Event::EndAcquisition, blank(0, false), blank(1, false)]);
        Element {
            events,
            phase_code: Vec::new(),
            initial_phase: vec![
                (CYCLES as usize, self.count),
                (PREP_PHASE as usize, self.initial_phase),
            ],
            solid: None,
        }
    }
}

fn blank(channel: usize, blank: bool) -> Event {
    Event::AmplifierBlank { channel, blank }
}

fn phase(register: u32, table: Option<[u32; 2]>) -> Event {
    Event::SetPhase {
        channel: 0,
        register,
        table,
        increment: None,
    }
}

fn fine_phase(register: u32) -> Event {
    Event::SetPhase {
        channel: 0,
        register,
        table: None,
        increment: Some(PHASE_FINE),
    }
}

fn table(id: u32, phases: &[u32]) -> Vec<u32> {
    let size = phases.len() as u32;
    if phases.iter().all(|&phase| phase < 2) {
        let encoded = phases
            .iter()
            .enumerate()
            .map(|(index, value)| value << index)
            .sum();
        vec![0xacd0_0081, 0x4000_0000 | id, size, 0, 1, 0, 1, 8, encoded]
    } else {
        let mut words = vec![0xacd0_0081, 0x4000_0000 | id, size, 0, 1, 0, 32, 7 + size];
        words.extend_from_slice(phases);
        words
    }
}
