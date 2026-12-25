// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Selective water suppression from psg/wetfuncs.c.
use super::{Event, Gradient, PHASE_ZERO, Patterns, delay_ticks};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(super) struct Wet4 {
    shape: String,
    width: f64,
    gradient_time: f64,
    settle: f64,
    final_delay: f64,
    gradient_level: f64,
    coarse: f64,
    fine: f64,
    restore_fine: f64,
    decoupling: Option<WetDecoupling>,
}

struct WetDecoupling {
    shape: String,
    time_base: [f64; 2],
    offset: f64,
    power: f64,
    restore_offset: f64,
    restore_power: f64,
}

impl Wet4 {
    pub fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            params.text("tn") == Some("H1"),
            "400-MR WET requires H1 observe"
        );
        let bounded = |name, min, max| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing WET {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR WET {name}={value} is outside {min}–{max}"
            );
            Ok(value)
        };
        let power = bounded("wetpwr", -21.0, 58.0)?;
        let fraction = power.fract();
        let (coarse, fine) = if fraction == 0.0 {
            (power + 5.0, 4095.0)
        } else {
            (
                power.trunc() + 6.0,
                4095.0 * (-0.1151 * (1.0 - fraction)).exp(),
            )
        };
        let width = if params.is_pulse("pwwet") {
            bounded("pwwet", 1.0, 1_000_000.0)? * 1e-6
        } else {
            bounded("pwwet", 1e-6, 1.0)?
        };
        let decoupling = match params
            .text("c13wet")
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("n") => None,
            Some("y") => {
                ensure!(
                    params.text("dn") == Some("C13"),
                    "400-MR c13wet requires C13 on RF2"
                );
                Some(WetDecoupling {
                    shape: params
                        .text("dseqwet")
                        .context("Missing WET dseqwet")?
                        .to_owned(),
                    time_base: [
                        1.0 / bounded("dmfwet", 1.0, 1_000_000.0)?,
                        bounded("dreswet", 1.0, 360.0)?,
                    ],
                    offset: bounded("dofwet", -200_000.0, 200_000.0)?,
                    power: bounded("dpwrwet", -16.0, 63.0)?,
                    restore_offset: params.number("dof").unwrap_or(0.0),
                    restore_power: bounded("dpwr", -16.0, 63.0)?,
                })
            }
            _ => anyhow::bail!("Use c13wet='y' or 'n' for 400-MR WET"),
        };
        Ok(Self {
            shape: params
                .text("wetshape")
                .context("Missing WET wetshape")?
                .to_owned(),
            width,
            gradient_time: bounded("gtw", 2.4e-6, 1.0)?,
            settle: bounded("gswet", 0.0, 1.0)?,
            final_delay: bounded("dz", 0.0, 1.0)?,
            gradient_level: bounded("gzlvlw", -2047.5, 2047.5)?,
            coarse,
            fine,
            decoupling,
            restore_fine: params
                .number("tpwrf")
                .or_else(|| params.number("tpwrm"))
                .unwrap_or(4095.0),
        })
    }

    pub fn mixing_correction(&self) -> f64 {
        4.0 * (self.width + self.gradient_time + self.settle)
    }

    pub fn append(
        &self,
        events: &mut Vec<Event>,
        runtime: &Path,
        patterns: &mut Patterns,
        observe_power: f64,
    ) -> Result<()> {
        let amplitude_word = |power| (power * (65535.0 / 4095.0)) as u32;
        let waveform = if let Some(decoupling) = &self.decoupling {
            events.extend([
                Event::CarrierOffset {
                    channel: 1,
                    offset: decoupling.offset,
                },
                Event::CoarsePower {
                    channel: 1,
                    power: decoupling.power,
                },
            ]);
            Some(patterns.decoupling(1, runtime, &decoupling.shape, decoupling.time_base)?)
        } else {
            None
        };
        events.push(Event::CoarsePower {
            channel: 0,
            power: self.coarse,
        });
        for (index, (amplitude, divisor)) in
            [(0.5056, 1.0), (0.6298, 2.0), (0.4304, 4.0), (1.0, 8.0)]
                .into_iter()
                .enumerate()
        {
            let shape = patterns.playback(0, runtime, &self.shape, self.width)?;
            events.push(Event::FinePower(amplitude_word(amplitude * self.fine)));
            if let Some(waveform) = waveform {
                events.extend([
                    Event::AmplifierBlank {
                        channel: 1,
                        blank: false,
                    },
                    Event::TransmitGate {
                        channel: 1,
                        on: true,
                    },
                    Event::ProgramStart {
                        channel: 1,
                        waveform,
                    },
                ]);
            }
            events.push(Event::Pulse {
                channel: 0,
                width: shape.ticks,
                before: delay_ticks(20e-6),
                after: delay_ticks(10e-6),
                phase: PHASE_ZERO + u32::from(index > 0),
                table: None,
                shape: Some(shape),
            });
            if waveform.is_some() {
                events.extend([
                    Event::ProgramStop(1),
                    Event::TransmitGate {
                        channel: 1,
                        on: false,
                    },
                    Event::AmplifierBlank {
                        channel: 1,
                        blank: true,
                    },
                ]);
            }
            events.extend(
                Gradient::rectangular(self.gradient_level / divisor, self.gradient_time)?
                    .map(Event::Gradient),
            );
            events.push(Event::Delay(delay_ticks(self.settle)));
        }
        if let Some(decoupling) = &self.decoupling {
            events.extend([
                Event::CarrierOffset {
                    channel: 1,
                    offset: decoupling.restore_offset,
                },
                Event::CoarsePower {
                    channel: 1,
                    power: decoupling.restore_power,
                },
            ]);
        }
        events.extend([
            Event::CoarsePower {
                channel: 0,
                power: observe_power,
            },
            Event::FinePower(amplitude_word(self.restore_fine)),
            Event::Delay(delay_ticks(self.final_delay)),
        ]);
        Ok(())
    }
}
