// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{Parameters, decoupling::phase_word_precise, homoecho, multipulse, ramp};
use anyhow::{Context, Result, ensure};

const STEP: f64 = ramp::STEP_TICKS as f64 * ramp::TICK;
const MAX_STATES: u32 = 250_000;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Method {
    LeeGoldburg,
    SinglePulse,
    PostC6,
    PostC7,
    Spc5,
    Fslg,
    Pmlg,
    Dumbo,
    Sam,
}

pub(in crate::ddr) struct Train {
    pub(super) power: u32,
    nominal_cycle: f64,
    supercycle: Vec<f64>,
    shape: Shape,
}

enum Shape {
    Phase(Vec<Segment>),
    Sam {
        width: f64,
        cycles: u32,
        offset: f64,
    },
}

struct Segment {
    phase: f64,
    states: u32,
    offset: f64,
}

pub(in crate::ddr) struct Wave {
    pub(in crate::ddr) step: u32,
    pub(in crate::ddr) states: u32,
    pub(in crate::ddr) words: Vec<u32>,
}

impl Wave {
    pub(in crate::ddr) fn ticks(&self) -> u64 {
        u64::from(self.step) * u64::from(self.states)
    }
}

impl Train {
    pub(in crate::ddr) fn named(params: &Parameters, name: &str) -> Result<Self> {
        let plain = name.strip_suffix(".plain");
        let (method, axis) = match plain.unwrap_or(name) {
            "lgH" => (Method::LeeGoldburg, "H"),
            "lgX" => (Method::LeeGoldburg, "X"),
            "pulH" => (Method::SinglePulse, "H"),
            "pulX" => (Method::SinglePulse, "X"),
            "c6H" => (Method::PostC6, "H"),
            "c6X" => (Method::PostC6, "X"),
            "c7H" => (Method::PostC7, "H"),
            "c7X" => (Method::PostC7, "X"),
            "spc5H" => (Method::Spc5, "H"),
            "spc5X" => (Method::Spc5, "X"),
            "fslgH" => (Method::Fslg, "H"),
            "fslgX" => (Method::Fslg, "X"),
            "pmlgH" => (Method::Pmlg, "H"),
            "pmlgX" => (Method::Pmlg, "X"),
            "dumboH" => (Method::Dumbo, "H"),
            "dumboX" => (Method::Dumbo, "X"),
            "samH" => (Method::Sam, "H"),
            "samX" => (Method::Sam, "X"),
            _ => anyhow::bail!("Unsupported 400-MR multipulse waveform {name}"),
        };
        ensure!(
            plain.is_none() || matches!(method, Method::Pmlg | Method::Dumbo),
            "The plain 400-MR waveform variant is only used for PMLG and DUMBO"
        );
        Self::read_mode(params, method, axis, plain.is_some())
    }

    pub(in crate::ddr) fn supercycle(&self) -> u32 {
        self.supercycle.len() as u32
    }

    pub(super) fn read(params: &Parameters, method: Method, axis: &str) -> Result<Self> {
        Self::read_mode(params, method, axis, false)
    }

    fn read_mode(params: &Parameters, method: Method, axis: &str, plain: bool) -> Result<Self> {
        let suffix = match method {
            Method::LeeGoldburg => "lg",
            Method::SinglePulse => "pul",
            Method::PostC6 => "c6",
            Method::PostC7 => "c7",
            Method::Spc5 => "spc5",
            Method::Fslg => "fslg",
            Method::Pmlg => "pmlg",
            Method::Dumbo => "dumbo",
            Method::Sam => "sam",
        };
        let suffix = format!("{axis}{suffix}");
        let number = |prefix: &str, min, max| {
            let name = format!("{prefix}{suffix}");
            let value = params
                .number(&name)
                .with_context(|| format!("Missing {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR {name}={value} is outside {min}–{max}"
            );
            Ok::<_, anyhow::Error>(value)
        };
        let duration = if method == Method::LeeGoldburg {
            "t"
        } else {
            "pw"
        };
        let scale = if params.is_pulse(&format!("{duration}{suffix}")) {
            1e-6
        } else {
            1.0
        };
        let width = number(duration, STEP / scale, 0.01 / scale)? * scale;
        let offset = number("of", -50_000.0, 50_000.0)?;
        let power = (number("a", 0.01, 4095.0)? * (65535.0 / 4095.0)) as u32;
        let mut nominal_cycle = width;
        let mut supercycle = vec![0.0];
        let shape = match method {
            Method::LeeGoldburg | Method::SinglePulse => Shape::Phase(vec![Segment {
                phase: 0.0,
                // MPchopper quantizes these single-width modules without a tie bias.
                states: (width / STEP + 0.5) as u32,
                offset,
            }]),
            Method::PostC6 | Method::PostC7 | Method::Spc5 => {
                nominal_cycle *= 2.0;
                supercycle = if method == Method::Spc5 {
                    vec![
                        0.0, 72.0, 144.0, 216.0, 288.0, 180.0, 252.0, 324.0, 36.0, 108.0,
                    ]
                } else {
                    let count = if method == Method::PostC6 { 6 } else { 7 };
                    let step = 360.0 / f64::from(count);
                    (0..count)
                        .scan(0.0, |phase, _| {
                            let current = *phase;
                            *phase += step;
                            Some(current)
                        })
                        .collect()
                };
                Shape::Phase(
                    [(0.0, 0.25), (180.0, 1.0), (0.0, 0.75)]
                        .into_iter()
                        .map(|(phase, fraction)| Segment {
                            phase,
                            states: (fraction * width / STEP + 0.5) as u32,
                            offset,
                        })
                        .collect(),
                )
            }
            Method::Fslg => {
                nominal_cycle *= 2.0;
                let deviation = number("ofd", -50_000.0, 50_000.0)?;
                Shape::Phase(
                    [(0.0, deviation + offset), (180.0, -deviation + offset)]
                        .into_iter()
                        .map(|(phase, offset)| Segment {
                            phase,
                            states: states(width),
                            offset,
                        })
                        .collect(),
                )
            }
            Method::Pmlg => {
                nominal_cycle *= 2.0;
                if !plain {
                    supercycle = vec![0.0, 180.0];
                }
                let count = number("q", -128.0, 128.0)?;
                ensure!(
                    count != 0.0 && count.fract() == 0.0,
                    "400-MR PMLG needs a nonzero integral step count"
                );
                let length = count.abs() as usize;
                let delta = 360.0 / (3.0_f64.sqrt() * length as f64);
                let phases = (0..length)
                    .map(|index| count.signum() * (index as f64 * delta + delta / 2.0))
                    .chain((1..=length).rev().map(|index| {
                        180.0 + count.signum() * (index as f64 * delta - delta / 2.0)
                    }));
                let width = f64::from(states(width)) * STEP;
                let lengths = distributed_widths(width, length);
                Shape::Phase(
                    phases
                        .zip(lengths.into_iter().cycle())
                        .map(|(phase, states)| {
                            let resolution = 360.0 / 8192.0;
                            let phase = (phase.rem_euclid(360.0) / resolution + 0.5 + 1e-14)
                                .floor()
                                * resolution;
                            Segment {
                                phase,
                                states,
                                offset,
                            }
                        })
                        .collect(),
                )
            }
            Method::Dumbo => {
                if !plain {
                    supercycle = vec![0.0, 180.0];
                }
                let phase = number("ph", -360.0, 360.0)?;
                let length = multipulse::DUMBO.len();
                let width = if plain {
                    f64::from(states(width)) * STEP
                } else {
                    length as f64 * f64::from(states(width / length as f64)) * STEP
                };
                Shape::Phase(
                    multipulse::DUMBO
                        .iter()
                        .zip(distributed_widths(width, length))
                        .map(|(base, states)| Segment {
                            phase: base + phase,
                            states,
                            offset,
                        })
                        .collect(),
                )
            }
            Method::Sam => {
                let cycles = number("q", 1.0, 128.0)?;
                ensure!(
                    cycles.fract() == 0.0,
                    "400-MR SAM needs a whole number of cycles"
                );
                Shape::Sam {
                    width,
                    cycles: cycles as u32,
                    offset,
                }
            }
        };
        if let Shape::Phase(segments) = &shape {
            ensure!(
                segments.iter().all(|segment| segment.states > 0),
                "400-MR {suffix} has a pulse shorter than one waveform state"
            );
        }
        Ok(Self {
            power,
            nominal_cycle,
            supercycle,
            shape,
        })
    }

    pub(super) fn repeats_for(&self, duration: f64) -> u32 {
        (duration / self.nominal_cycle + 0.1) as u32
    }

    pub(in crate::ddr) fn build(
        &self,
        repeats: u32,
        supercycle: u32,
        accumulated: &mut f64,
    ) -> Result<Option<Wave>> {
        if repeats == 0 {
            return Ok(None);
        }
        let Shape::Phase(segments) = &self.shape else {
            let Shape::Sam {
                width,
                cycles,
                offset,
            } = self.shape
            else {
                unreachable!()
            };
            let program =
                homoecho::sam_program(self.power, width, cycles, repeats, offset, accumulated)?;
            let (step, states, words) = program.into_waveform();
            return Ok(Some(Wave {
                step,
                states,
                words,
            }));
        };
        let states_per_cycle = segments.iter().map(|segment| segment.states).sum::<u32>();
        let states = states_per_cycle.checked_mul(repeats).unwrap_or(u32::MAX);
        ensure!(
            states <= MAX_STATES,
            "400-MR coherent pulse train exceeds {MAX_STATES} states"
        );
        let mut words = Vec::new();
        for repeat in 0..repeats {
            // MPchopper wraps the starting supercycle index as the train advances.
            let shift =
                self.supercycle[(repeat as usize + supercycle as usize) % self.supercycle.len()];
            for segment in segments {
                emit_segment(&mut words, segment, shift, accumulated);
            }
        }
        Ok(Some(Wave {
            step: ramp::STEP_TICKS,
            states,
            words,
        }))
    }
}

fn states(width: f64) -> u32 {
    (width / STEP + 0.5 + 1e-14).floor() as u32
}

fn distributed_widths(width: f64, length: usize) -> Vec<u32> {
    let mut previous = 0;
    (1..=length)
        .map(|index| {
            let boundary = states(index as f64 * width / length as f64);
            let count = boundary - previous;
            previous = boundary;
            count
        })
        .collect()
}

fn emit_segment(words: &mut Vec<u32>, segment: &Segment, shift: f64, accumulated: &mut f64) {
    let base = segment.phase + shift;
    if segment.offset.abs() <= 1.0 {
        emit(words, *accumulated + base, segment.states);
        return;
    }
    let per_tick = 360.0 * segment.offset * ramp::TICK;
    let advance = (0..ramp::STEP_TICKS).fold(0.0, |phase, _| phase + per_tick);
    let mut from = *accumulated + base;
    let mut count = 0;
    for step in 1..=segment.states {
        *accumulated += advance;
        let phase = *accumulated + base;
        count += 1;
        if (phase - from).abs() >= 360.0 / 8192.0 || count == 5 || step == segment.states {
            emit(words, (phase + from) / 2.0, count);
            from = phase;
            count = 0;
        }
    }
}

fn emit(words: &mut Vec<u32>, phase: f64, states: u32) {
    words.push(phase_word_precise(phase));
    let mut additional = states - 1;
    while additional > 0 {
        let repeats = additional.min(255);
        words.push(0x9200_0000 | (repeats << 16));
        additional -= repeats;
    }
}
