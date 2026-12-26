// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Pboxonepul timing follows D. Rice's original NVPSG sequence.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::super::{
    CLOCK, Element, Event, PHASE_OPH, PHASE_ZERO, Patterns, Scan, delay_ticks,
    pattern::Playback,
    sequence::{ShapedPair, rf3_receiver_recovery_ticks},
};
use super::{PHASE_CYCLE, Rsnob, rsnob, saved_rate};
use crate::{fid::Parameters, psg::custom::TablePhase};
use anyhow::{Context, Result, ensure};

use super::super::{CTSS, PHASE_TABLE, RT_TABLE, TASSIGN};

pub(in super::super::super) struct PboxOnepul {
    shapes: [Rsnob; 3],
    shape_indices: [usize; 3],
    third_rf: bool,
    padding: [u64; 2],
}

impl PboxOnepul {
    pub(in super::super::super) fn read_elements(params: &Parameters) -> Result<Vec<Self>> {
        let array = params.text("array").unwrap_or_default().trim();
        if array.is_empty() {
            return Ok(vec![Self::read(params, [0; 3])?]);
        }
        let (channel, field) = (1..=3)
            .find_map(|index| {
                ["a", "db", "pw", "of", "ph"].into_iter().find_map(|field| {
                    (array == format!("{field}Asft{index}")).then_some((index - 1, field))
                })
            })
            .context("400-MR pboxonepul accepts one saved numeric Asft parameter array")?;
        let values = params
            .values(array)
            .context("Missing saved Pbox pulse array")?;
        ensure!(
            (2..=8192).contains(&values.len()) && params.number("ni").unwrap_or_default() <= 1.0,
            "400-MR pboxonepul pulse arrays need 2–8192 values in one dimension"
        );
        let mut selected = params.clone();
        values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let mut shape_indices = [0; 3];
                if matches!(field, "pw" | "of" | "ph") {
                    shape_indices[channel] = index;
                }
                selected.set(array, value.clone());
                Self::read(&selected, shape_indices)
            })
            .collect()
    }

    fn read(params: &Parameters, shape_indices: [usize; 3]) -> Result<Self> {
        ensure!(
            ["obs", "dec", "dec2"]
                .into_iter()
                .zip(1..=3)
                .all(|(channel, index)| {
                    params.text(&format!("chAsft{index}")) == Some(channel)
                }),
            "400-MR pboxonepul uses the saved obs, dec and dec2 phase and waveform assignments"
        );
        let shapes = [
            Rsnob::read_group(params, "Asft1")?,
            Rsnob::read_group(params, "Asft2")?,
            Rsnob::read_group(params, "Asft3")?,
        ];
        let rate = saved_rate(params)?;
        let rotor = (CLOCK / rate + 0.5).floor() / CLOCK;
        let nominal = shapes[0].nominal;
        let mut periods = ((nominal + 4.95e-6) / rotor) as u32;
        periods += periods % 2;
        let half_gap = |periods| (f64::from(periods) * rotor - nominal - 5e-6) / 2.0;
        if half_gap(periods) < 0.0 {
            periods += 2;
        }
        let half_gap = half_gap(periods);
        let padding =
            [half_gap - 2.5e-6, half_gap + 2.5e-6].map(|seconds| delay_ticks(seconds.max(0.0)));
        Ok(Self {
            shapes,
            shape_indices,
            third_rf: params.text("rfchannel") == Some("123"),
            padding,
        })
    }

    pub(in super::super::super) fn element(
        &self,
        params: &Parameters,
        scan: Scan,
        patterns: &mut Patterns,
    ) -> Result<Element> {
        let number =
            |name: &str, low, high| super::super::super::startup::bounded(params, name, low, high);
        let time = |name: &str, low, high| {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            number(name, low / scale, high / scale).map(|value| value * scale)
        };
        let duty_pulse = time("pwX90", 1e-6, 100e-6)?;
        let pulse = delay_ticks(duty_pulse);
        let acquire = number("at", 1e-6, 60.0)?;
        let recovery = time("rd", 0.0, 1e-3)?;
        let acquisition_delay = time("ad", 2e-6, 1e-3)?;
        let sweep = number("sw", 1000.0, 500_000.0)?;
        let points = number("np", 2.0, 8_388_608.0)?;
        ensure!(
            points.fract() == 0.0
                && points as u32 % 2 == 0
                && delay_ticks(points / (2.0 * sweep)) == delay_ticks(acquire),
            "400-MR pboxonepul needs matching np, sw and at"
        );
        let mode = params.text("Hseq").context("Missing pboxonepul Hseq")?;
        ensure!(
            matches!(mode, "tppm" | "spinal"),
            "400-MR pboxonepul supports TPPM and SPINAL"
        );
        ensure!(
            params
                .text(&format!("chH{mode}"))
                .is_none_or(|channel| channel == "dec"),
            "400-MR pboxonepul uses RF2 for proton decoupling"
        );
        let fine = number(&format!("aH{mode}"), 0.0, 4095.0)?;
        let duty = duty_pulse + self.shapes.iter().map(|shape| shape.nominal).sum::<f64>();
        let sampling = acquire + recovery + acquisition_delay;
        let on = duty + if fine > 0.0 { sampling } else { 0.0 };
        let total = duty + sampling + scan.d1 as f64 / CLOCK + 4e-6;
        ensure!(
            on <= total * 0.1,
            "400-MR pboxonepul exceeds the original 10% duty-cycle limit"
        );

        let [first, second] = [self.playback(patterns, 0)?, self.playback(patterns, 1)?];
        let third = self
            .third_rf
            .then(|| self.playback(patterns, 2))
            .transpose()?;
        let mut phase_code = table(4, false);
        phase_code.extend([TASSIGN, 4, CTSS, PHASE_OPH]);
        let mut events = vec![
            Event::PhaseCode(table(0, false)),
            phase(0, 0),
            Event::SetPhase {
                channel: 1,
                register: PHASE_ZERO,
                table: None,
                increment: None,
            },
            Event::FinePower(power(number("aX90", 0.01, 4095.0)?)),
            amplifier(0, false),
            amplifier(1, false),
        ];
        if self.third_rf {
            events.push(amplifier(2, false));
        }
        events.extend([
            Event::Delay(scan.d1),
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
            observe_pulse(pulse, 0, None),
            Event::Delay(1600),
        ]);
        events.extend([
            amplifier(0, true),
            Event::CoarsePower {
                channel: 0,
                power: self.shapes[0].coarse,
            },
            Event::FinePower(power(self.shapes[0].fine)),
            Event::PhaseCode(table(1, true)),
            phase(0, 1),
        ]);
        self.before_shape(&mut events, 1);
        events.push(observe_pulse(first.ticks, 1, Some(first)));
        events.extend([
            Event::Delay(self.padding[1]),
            amplifier(0, false),
            Event::Delay(1600),
        ]);

        // NVPSG repeats the RF1/RF2 pair on a two-transmitter console.
        for pass in 0..2 {
            let triplet = (pass == 1).then_some(third.as_ref()).flatten();
            let channels = if triplet.is_some() { 3 } else { 2 };
            for channel in 0..channels {
                events.push(amplifier(channel, true));
            }
            self.set_group_power(&mut events, channels);
            events.push(phase(0, 1));
            if pass == 0 {
                events.push(Event::PhaseCode(table(2, true)));
            }
            events.push(phase(1, 2));
            if let Some(third) = triplet {
                events.push(Event::PhaseCode(table(3, true)));
                events.push(phase(2, 3));
                self.before_shape(&mut events, 3);
                let mut group = ShapedPair::read(
                    [Some(first), Some(second), Some(*third)],
                    [PHASE_TABLE; 3],
                    0.0,
                    0.0,
                )?
                .context("Missing 400-MR Pbox triplet")?;
                group.tables = [Some(lookup(1)), Some(lookup(2)), Some(lookup(3))];
                events.push(Event::ShapedTriplet(group));
            } else {
                self.before_shape(&mut events, 2);
                let mut pair =
                    ShapedPair::read([Some(first), Some(second)], [PHASE_TABLE; 2], 0.0, 0.0)?
                        .context("Missing 400-MR Pbox pair")?;
                pair.tables = [Some(lookup(1)), Some(lookup(2))];
                events.push(Event::ShapedPair(pair));
            }
            for channel in 0..channels {
                events.push(amplifier(channel, false));
            }
            events.push(Event::Delay(self.padding[1]));
            if pass == 0 {
                events.extend([Event::Delay(1600), Event::Delay(1600)]);
            }
        }

        let mut programmed = false;
        if fine > 0.0 {
            let angle = number(&format!("phH{mode}"), -360.0, 360.0)?;
            events.extend([
                amplifier(1, false),
                Event::TransmitGate {
                    channel: 1,
                    on: true,
                },
                Event::DecFinePower(power(fine)),
            ]);
            let width = if angle > 0.0 {
                time(&format!("pwH{mode}"), 0.0, 100e-6)?
            } else {
                0.0
            };
            if width > 0.5e-6 {
                let decoupler =
                    super::super::Decoupler::from_solid_dseq(mode, fine, width, angle, 0.0);
                let (state, states, words) = decoupler.into_waveform();
                let waveform =
                    patterns.generated_decoupling(1, mode.into(), state, states, words)?;
                events.push(Event::ProgramStart {
                    channel: 1,
                    waveform,
                });
                programmed = true;
            }
        }
        events.push(amplifier(0, true));
        if self.third_rf {
            events.push(amplifier(2, true));
        }
        events.extend([
            Event::Delay(delay_ticks(recovery)),
            Event::StartAcquisition(if self.third_rf {
                rf3_receiver_recovery_ticks(acquisition_delay)
            } else {
                delay_ticks(acquisition_delay)
            }),
            Event::Acquire(delay_ticks(acquire)),
            Event::EndAcquisition,
        ]);
        if fine > 0.0 {
            if programmed {
                events.push(Event::ProgramStop(1));
            }
            events.extend([
                Event::TransmitGate {
                    channel: 1,
                    on: false,
                },
                amplifier(1, false),
            ]);
        }
        events.extend([amplifier(0, false), amplifier(1, false)]);
        if self.third_rf {
            events.push(amplifier(2, false));
        }
        Ok(Element {
            events,
            phase_code,
            initial_phase: Vec::new(),
            solid: None,
        })
    }

    fn playback(&self, patterns: &mut Patterns, channel: usize) -> Result<Playback> {
        let shape = &self.shapes[channel];
        let name = format!("Asft{}0_{}", channel + 1, self.shape_indices[channel]);
        let text = rsnob(shape.width, shape.offset, shape.phase);
        patterns.generated_playback(channel, &name, &text, shape.nominal)
    }

    fn set_group_power(&self, events: &mut Vec<Event>, channels: usize) {
        for channel in 0..channels {
            events.push(Event::CoarsePower {
                channel,
                power: self.shapes[channel].coarse,
            });
        }
        events.extend([
            Event::FinePower(power(self.shapes[0].fine)),
            Event::DecFinePower(power(self.shapes[1].fine)),
        ]);
        if channels == 3 {
            events.push(Event::ThirdFinePower(power(self.shapes[2].fine)));
        }
    }

    fn before_shape(&self, events: &mut Vec<Event>, channels: usize) {
        events.push(Event::Delay(240));
        for channel in 0..channels {
            events.push(amplifier(channel, false));
        }
        events.extend([Event::Delay(self.padding[0]), Event::Delay(160)]);
    }
}

fn table(index: u32, zero: bool) -> Vec<u32> {
    if zero {
        vec![RT_TABLE, 0x4000_0000 | index, 4, 0, 1, 0, 1, 8, 0]
    } else {
        let mut words = vec![RT_TABLE, 0x4000_0000 | index, 4, 0, 1, 0, 32, 11];
        words.extend(PHASE_CYCLE);
        words
    }
}

fn lookup(table: u32) -> TablePhase {
    TablePhase {
        definition: Vec::new(),
        lookup: [table, CTSS],
    }
}

fn phase(channel: usize, table: u32) -> Event {
    Event::SetPhase {
        channel,
        register: PHASE_TABLE,
        table: Some([table, CTSS]),
        increment: None,
    }
}

fn amplifier(channel: usize, blank: bool) -> Event {
    Event::AmplifierBlank { channel, blank }
}

fn observe_pulse(width: u64, table: u32, shape: Option<Playback>) -> Event {
    Event::Pulse {
        channel: 0,
        width,
        before: 0,
        after: 0,
        phase: PHASE_TABLE,
        table: Some(lookup(table)),
        shape,
    }
}

fn power(fine: f64) -> u32 {
    (fine * (65535.0 / 4095.0)) as u32
}
