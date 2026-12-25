// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack windowed acquisition pulse trains.
use super::{
    delay_ticks,
    sequence::{Element, Event, HardwareLoop},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

#[path = "solid_windows/hssmall.rs"]
pub(super) mod hssmall;
#[path = "solid_windows/phase_train.rs"]
pub(super) mod phase_train;
#[path = "solid_windows/shaped_pmlg.rs"]
pub(super) mod shaped_pmlg;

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
    "aXprep",
    "pwXprep",
    "phXprep",
    "rof3",
    "aXxx",
    "pwXxx",
    "r1Xxx",
    "r2Xxx",
    "r3Xxx",
    "tauXxx",
    "npaXxx",
    "aXxmx",
    "pwXxmx",
    "r1Xxmx",
    "r2Xxmx",
    "r3Xxmx",
    "tauXxmx",
    "npaXxmx",
    "aXbr24",
    "pwXbr24",
    "r1Xbr24",
    "r2Xbr24",
    "r3Xbr24",
    "tauXbr24",
    "npaXbr24",
    "aXmrev8",
    "pwXmrev8",
    "r1Xmrev8",
    "r2Xmrev8",
    "r3Xmrev8",
    "tauXmrev8",
    "npaXmrev8",
    "aXswwhh4",
    "pwXswwhh4",
    "r1Xswwhh4",
    "r2Xswwhh4",
    "r3Xswwhh4",
    "tauXswwhh4",
    "npaXswwhh4",
];

pub(super) fn supports(name: &str) -> bool {
    matches!(
        name,
        "xx" | "xmx" | "br24" | "mrev8" | "br24q" | "mrev8q" | "swwhh4"
    )
}

pub(super) fn uses_raw_receiver(name: &str) -> bool {
    supports(name)
        || phase_train::supports(name)
        || matches!(name, "wpmlgxmx1d1" | "hssmall" | "qcpmgsh1d")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Train {
    Xx,
    Xmx,
    Br24,
    Mrev8,
    Swwhh4,
}

impl Train {
    fn phases(self) -> &'static [u32] {
        match self {
            Self::Xx => &[0, 0],
            Self::Xmx => &[0, 2],
            Self::Br24 => &[
                0, 1, 3, 2, 2, 1, 3, 0, 1, 0, 2, 3, 3, 0, 1, 0, 2, 3, 3, 0, 2, 1, 2, 1,
            ],
            Self::Mrev8 => &[0, 3, 1, 2, 2, 3, 1, 0],
            Self::Swwhh4 => &[0, 1, 3, 2],
        }
    }

    fn paired(self) -> bool {
        matches!(self, Self::Xx | Self::Xmx)
    }
}

pub(super) struct Windowed {
    train: Train,
    quadrature: Option<[u32; 2]>,
    gap: u64,
    long_gap: u64,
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
        let quadrature = name.ends_with('q') || name == "swwhh4";
        let name = name.strip_suffix('q').unwrap_or(name);
        let setting = |prefix| time(&format!("{prefix}X{name}"), 0.0, 1e-3);
        let train = match name {
            "xx" => Train::Xx,
            "xmx" => Train::Xmx,
            "br24" => Train::Br24,
            "swwhh4" => Train::Swwhh4,
            _ => Train::Mrev8,
        };
        let pulses_per_loop = train.phases().len() as u32;
        let periods_per_loop = if train.paired() {
            2
        } else {
            pulses_per_loop * 3 / 2
        };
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
        let gap = period - width - before_pulse - if train.paired() { 0.0 } else { after_pulse };
        let long_gap = gap + period;
        let acquisition_delay = if train.paired() {
            gap - after_pulse
        } else {
            long_gap
        } - pulse_recovery
            - sample;
        ensure!(
            width >= 0.05e-6
                && acquisition_delay >= 0.05e-6
                && (gap >= 0.05e-6 || train == Train::Swwhh4),
            "400-MR windowed pulse and recovery timings do not fit in tau"
        );
        let points = number("np", 64.0, 8_388_608.0)?;
        let sweep = number("sw", 1_000.0, 50_000.0)?;
        let cycle_seconds = if train == Train::Swwhh4 {
            4.0 * period + 2.0 * width
        } else {
            f64::from(periods_per_loop) * period
        };
        let count = (points / (cycle_seconds * 2.0 * sweep)) as u32;
        let recycle = number("d1", 0.0, 600.0)?;
        let [
            sample,
            width,
            before_pulse,
            after_pulse,
            recovery,
            acquisition_delay,
            gap,
            long_gap,
        ] = [
            sample,
            width,
            before_pulse,
            after_pulse,
            recovery,
            acquisition_delay,
            gap,
            long_gap,
        ]
        .map(delay_ticks);
        let cycle = if train.paired() {
            2 * (sample + width + before_pulse + after_pulse + recovery + acquisition_delay)
        } else if train == Train::Swwhh4 {
            sample
                + recovery
                + acquisition_delay
                + long_gap
                + 2 * (before_pulse + 2 * width + after_pulse)
        } else {
            let pulses = u64::from(pulses_per_loop);
            sample
                + recovery
                + acquisition_delay
                + pulses * (width + before_pulse + after_pulse)
                + pulses / 2 * gap
                + (pulses / 2 - 1) * long_gap
        };
        let at = number("at", 1e-6, 0.82)?;
        ensure!(
            count > 0 && cycle * u64::from(count) == delay_ticks(at),
            "400-MR saved windowed cycles must fit the acquisition duration"
        );
        // The stock MREV8 duty check uses the BR24 count as a conservative bound.
        let duty_pulses = if train.paired() {
            2
        } else if train == Train::Swwhh4 {
            4
        } else {
            24
        };
        let prep = quadrature.then(|| {
            let angle = if train == Train::Mrev8 { 45.0 } else { 54.7 };
            [
                (initial_width / 0.0125e-6) as u32,
                (initial_width * angle / (90.0 * 0.0125e-6)) as u32,
            ]
        });
        let prep_max = prep.map_or_else(
            || delay_ticks(initial_width),
            |[base, extra]| u64::from(base + extra),
        );
        let transmit = prep_max + duty_pulses * u64::from(count) * width;
        let total = delay_ticks(recycle + 9e-6) + delay_ticks(at) + before_pulse + after_pulse;
        ensure!(
            transmit <= total / 10,
            "400-MR windowed acquisition exceeds the original 10% RF duty limit"
        );
        Ok(Self {
            train,
            quadrature: prep,
            gap,
            long_gap,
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
        let [initial, window, receiver] = if self.quadrature.is_some() {
            [2, 3, 4]
        } else {
            [0, 1, 2]
        };
        let phases = if self.quadrature.is_none() {
            [0, 2, 0, 2]
        } else if self.train != Train::Mrev8 {
            [0, 2, 3, 1]
        } else {
            [0, 1, 2, 3]
        };
        setup.extend(table(receiver, &phases));
        setup.extend([0xacd0_007f, receiver, CTSS, 13]);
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
        if let Some([base, extra]) = self.quadrature {
            setup.extend(table(0, &[base; 4]));
            setup.extend([0xacd0_007f, 0, 2, 30]);
            let increment = if self.train != Train::Mrev8 {
                [0, 0, extra, extra.wrapping_neg()]
            } else {
                [0, extra, 0, extra.wrapping_neg()]
            };
            setup.extend(table(1, &increment));
            setup.extend([
                0xacd0_007f,
                1,
                2,
                31,
                0xacd0_0066,
                30,
                30,
                31,
                32,
                0xacd0_0066,
                31,
                30,
                31,
                33,
            ]);
        }
        let mut events = vec![
            Event::PhaseCode(setup),
            fine_phase(PREP_PHASE),
            Event::PhaseCode(table(initial, &phases)),
            phase(PHASE_TABLE, Some([initial, CTSS])),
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
        ];
        if let Some([base, extra]) = self.quadrature {
            let maximum = u64::from(base + extra);
            events.extend([
                Event::VariableDelay {
                    register: 33,
                    factor: 1,
                    maximum,
                },
                Event::TransmitGate {
                    channel: 0,
                    on: true,
                },
                Event::VariableDelay {
                    register: 32,
                    factor: 1,
                    maximum,
                },
                Event::TransmitGate {
                    channel: 0,
                    on: false,
                },
                fine_phase(ZERO_PHASE),
                Event::Delay(self.after_pulse),
            ]);
        } else {
            events.push(Event::Pulse {
                channel: 0,
                width: self.initial_width,
                before: 0,
                after: 0,
                phase: PHASE_TABLE,
                table: Some(crate::psg::custom::TablePhase {
                    definition: Vec::new(),
                    lookup: [initial, CTSS],
                }),
                shape: None,
            });
            if !self.train.paired() {
                events.push(Event::Delay(self.after_pulse));
            }
            events.push(fine_phase(ZERO_PHASE));
        }
        events.extend([
            blank(1, true),
            Event::PhaseCode(table(window, &[0; 4])),
            Event::PhaseCode(vec![0xacd0_007f, window, 2, BASE_PHASE]),
            Event::FinePower(self.power),
        ]);

        if self.train == Train::Br24 {
            events.push(blank(0, false));
        }
        let mut body = Vec::new();
        if self.train.paired() {
            for pulse in 0..2 {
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
                self.window_phase(&mut body, pulse == 0);
                body.extend([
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
        } else if self.train == Train::Swwhh4 {
            body.extend([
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
            ]);
            for pulse in 0..4 {
                if pulse == 2 {
                    body.push(Event::Delay(self.long_gap));
                }
                self.window_phase(&mut body, pulse == 0);
                body.push(phase(STEP_PHASE, None));
                if pulse % 2 == 0 {
                    body.extend([
                        Event::Delay(self.before_pulse),
                        Event::TransmitGate {
                            channel: 0,
                            on: true,
                        },
                        Event::Delay(self.width),
                    ]);
                } else {
                    body.extend([
                        Event::Delay(self.width),
                        Event::TransmitGate {
                            channel: 0,
                            on: false,
                        },
                        Event::Delay(self.after_pulse),
                    ]);
                }
            }
        } else {
            if self.train == Train::Mrev8 {
                body.push(blank(0, true));
            }
            body.extend([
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
            ]);
            for pulse in 0..self.train.phases().len() {
                if pulse > 0 {
                    body.push(Event::Delay(if pulse % 2 == 0 {
                        self.long_gap
                    } else {
                        self.gap
                    }));
                }
                self.window_phase(&mut body, pulse == 0);
                body.push(Event::WindowPulse {
                    width: self.width,
                    before: self.before_pulse,
                    after: self.after_pulse,
                    phase: STEP_PHASE,
                });
            }
            if self.train == Train::Br24 {
                body.push(blank(0, true));
            }
        }
        events.push(Event::Loop(HardwareLoop {
            count: CYCLES,
            counter: COUNTER,
            repetitions: [self.count; 2],
            body_ticks: body.iter().map(Event::ticks).sum(),
            body,
        }));
        if self.train == Train::Br24 {
            events.push(blank(0, false));
        }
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

    fn window_phase(&self, events: &mut Vec<Event>, first: bool) {
        let mut words = Vec::new();
        if first {
            words.extend([0xacd0_0066, 31, INDEX, INDEX, INDEX]);
            words.extend(table(10, self.train.phases()));
        }
        words.extend([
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
        ]);
        events.push(Event::PhaseCode(words));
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
    if size > 1 && phases.iter().all(|&phase| phase < 2) {
        let packed_len = size.div_ceil(32);
        let mut words = vec![
            0xacd0_0081,
            0x4000_0000 | id,
            size,
            0,
            1,
            0,
            1,
            7 + packed_len,
        ];
        words.extend(phases.chunks(32).map(|chunk| {
            chunk
                .iter()
                .enumerate()
                .map(|(index, value)| value << index)
                .sum::<u32>()
        }));
        words
    } else {
        let mut words = vec![0xacd0_0081, 0x4000_0000 | id, size, 0, 1, 0, 32, 7 + size];
        words.extend_from_slice(phases);
        words
    }
}
