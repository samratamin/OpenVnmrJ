// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    Fifo, Onepul, Record, decoupling, observe_phase, ramp,
    recoupling::{Program, STATE_SECONDS, Segment, states},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Blew,
    Dumbo,
    FourierDumbo,
    Pmlg,
    WindowedPmlg,
    Pips,
}

pub(super) fn method(name: &str) -> Option<Method> {
    match name {
        "tancpxblew" => Some(Method::Blew),
        "tancpxdumbo" => Some(Method::Dumbo),
        "tancpxpmlg" => Some(Method::Pmlg),
        "tancpxpips" => Some(Method::Pips),
        _ => None,
    }
}

pub(super) struct Acquisition {
    waveform: Option<Program>,
    power: u32,
    gated: bool,
}

impl Acquisition {
    pub(super) fn read(params: &Parameters, method: Method) -> Result<Self> {
        Self::read_on(params, method, "H")
    }

    pub(super) fn read_on(params: &Parameters, method: Method, axis: &str) -> Result<Self> {
        let suffix = match method {
            Method::Blew => "blew",
            Method::Dumbo | Method::FourierDumbo => "dumbo",
            Method::Pmlg => "pmlg",
            Method::WindowedPmlg => "wpmlg",
            Method::Pips => "pips",
        };
        Self::read_with_suffix(params, method, &format!("{axis}{suffix}"))
    }

    pub(super) fn read_with_suffix(
        params: &Parameters,
        method: Method,
        suffix: &str,
    ) -> Result<Self> {
        let get = |prefix, min, max| number(params, &format!("{prefix}{suffix}"), min, max);
        let level = get("a", 0.0, 4095.0)?;
        let gated = method == Method::Pips;
        let power = (level * (65535.0 / 4095.0)) as u32;
        let offset = get("of", -200_000.0, 200_000.0)?;
        let width = if params.is_pulse(&format!("pw{suffix}")) {
            get("pw", 0.2, 10_000.0)? * 1e-6
        } else {
            get("pw", 0.2e-6, 0.01)?
        };
        let repeats = if gated {
            get("q", 1.0, 8_192.0)?
        } else {
            get(
                "n",
                if method == Method::FourierDumbo {
                    0.0
                } else {
                    1.0
                },
                8_192.0,
            )?
            .max(1.0)
        };
        ensure!(
            repeats.fract() == 0.0,
            "400-MR {suffix} repeat count must be a whole number"
        );

        let (phases, lengths) = match method {
            Method::Blew => (
                vec![
                    0.0, 90.0, 180.0, 90.0, 0.0, 90.0, 270.0, 180.0, 270.0, 0.0, 270.0, 180.0,
                ],
                vec![states(width / 4.0); 12],
            ),
            Method::Dumbo => {
                let phase = get("ph", -360.0, 360.0)?;
                (
                    DUMBO.iter().map(|value| value + phase).collect(),
                    step_lengths(states(width), DUMBO.len()),
                )
            }
            Method::FourierDumbo => {
                let count = number(params, "qXdcf1", 2.0, 512.0)?;
                ensure!(
                    count % 2.0 == 0.0,
                    "400-MR Fourier DUMBO qXdcf1 must be an even integer"
                );
                let phase = get("ph", -360.0, 360.0)?;
                ensure!(
                    params.text("chXdumbo") == Some("obs"),
                    "400-MR Fourier DUMBO evolution requires the saved observe channel"
                );
                let mut a = [0.0; 6];
                let mut b = [0.0; 6];
                for index in 0..6 {
                    a[index] = number(params, &format!("ca{}Xdcf1", index + 1), -360.0, 360.0)?;
                    b[index] = number(params, &format!("cb{}Xdcf1", index + 1), -360.0, 360.0)?;
                }
                let angles =
                    super::super::solid_windows::phase_train::fourier_angles(count as u32, a, b)
                        .into_iter()
                        .map(|angle| {
                            let step = 360.0 / 65536.0;
                            (angle.mul_add(1.0, phase).rem_euclid(360.0) / step + 0.5).floor()
                                * step
                        })
                        .collect();
                let half = count as usize / 2;
                let pulse = (width / 0.1e-6 + 0.5 + 1e-14).floor() * 0.1e-6;
                let mut previous = 0.0;
                let widths: Vec<_> = (1..=half)
                    .map(|index| {
                        let boundary =
                            (index as f64 * pulse / count / 0.1e-6 + 0.5 + 1e-14).floor() * 0.1e-6;
                        let duration = states(boundary - previous);
                        previous = boundary;
                        duration
                    })
                    .collect();
                (angles, widths.repeat(2))
            }
            Method::Pmlg | Method::WindowedPmlg => {
                let count = get("q", -128.0, 128.0)?;
                ensure!(
                    count != 0.0 && count.fract() == 0.0,
                    "400-MR PMLG step count must be a nonzero integer"
                );
                let steps = count.abs() as usize;
                let delta = 360.0 / (3.0_f64.sqrt() * steps as f64);
                let forward =
                    (0..steps).map(|step| count.signum() * (step as f64 * delta + delta / 2.0));
                let reverse = (1..=steps)
                    .rev()
                    .map(|step| 180.0 + count.signum() * (step as f64 * delta - delta / 2.0));
                let phases = forward
                    .chain(reverse)
                    .map(|phase| {
                        let increment = 360.0 / 8192.0;
                        (phase.rem_euclid(360.0) / increment + 0.5).floor() * increment
                    })
                    .collect();
                (phases, step_lengths(states(width), steps).repeat(2))
            }
            Method::Pips => {
                let rate = number(params, "srate", 500.0, 80_000.0)?;
                let periods = get("n", 1.0, 128.0)?;
                ensure!(
                    periods.fract() == 0.0,
                    "400-MR PIPS rotor count must be a whole number"
                );
                let period = 2 * states(0.5 / rate) * periods as u32;
                let pulse = states(width);
                ensure!(
                    pulse < period,
                    "400-MR PIPS pulse must fit within its rotor periods"
                );
                (
                    vec![0.0, 0.0, 90.0, 90.0],
                    vec![period - pulse, pulse, period - pulse, pulse],
                )
            }
        };
        ensure!(
            lengths.iter().all(|&length| length > 0),
            "400-MR {suffix} pulse step is shorter than {STATE_SECONDS} seconds"
        );
        let total = lengths.iter().map(|&length| u64::from(length)).sum::<u64>() * repeats as u64;
        ensure!(
            total <= 250_000,
            "400-MR {suffix} exceeds 250,000 waveform states"
        );
        let waveform = if !gated || level > 0.0 {
            let segments =
                phases
                    .iter()
                    .zip(&lengths)
                    .enumerate()
                    .map(|(index, (&phase, &states))| Segment {
                        states,
                        phase,
                        gate: gated.then_some(index % 2 == 1),
                    });
            Some(Program::build(
                segments.cycle().take(lengths.len() * repeats as usize),
                offset,
                &mut 0.0,
                total as u32,
            ))
        } else {
            None
        };
        Ok(Self {
            waveform,
            power,
            gated,
        })
    }

    pub(super) fn into_program(self) -> Result<(u32, Program)> {
        let waveform = self
            .waveform
            .context("Missing 400-MR multipulse waveform")?;
        Ok((self.power, waveform))
    }

    pub(super) fn evolution(
        self,
        patterns: &mut super::super::pattern::Patterns,
        name: &str,
    ) -> Result<(u32, super::super::pattern::Decoupling)> {
        let waveform = self
            .waveform
            .context("Missing 400-MR PMLG evolution waveform")?;
        let registered = patterns.generated_decoupling(
            0,
            format!("\0solid/{name}"),
            ramp::STEP_TICKS,
            waveform.states,
            waveform.words,
        )?;
        Ok((self.power, registered))
    }

    pub(super) fn enabled(&self) -> bool {
        self.waveform.is_some()
    }

    pub(super) fn record(&self, id: u32) -> Option<Record> {
        self.waveform
            .as_ref()
            .map(|waveform| super::super::pattern::record(id, waveform.words.clone()))
    }

    pub(super) fn play(&self, scan: &Onepul, fifo: &mut Fifo, phase: u32) {
        let delays = [
            scan.receiver_delay,
            scan.acquisition_delay,
            scan.acquisition,
        ];
        if let Some(waveform) = &self.waveform {
            fifo.pending.push(0x0802_8028);
            if !self.gated {
                observe_phase(fifo, phase);
                fifo.pending.push(0x0800_6006);
            }
            fifo.pending.push(0x1c00_0000 | self.power);
            let id = scan.decoupler_pattern_id();
            decoupling::start_program(
                fifo,
                id,
                ramp::STEP_TICKS,
                waveform.ticks() as u32,
                waveform.words.len() as u32 / waveform.states,
                scan.scans,
            );
            decoupling::stop_program(fifo, id, ramp::STEP_TICKS, delays.iter().sum());
        } else {
            for ticks in delays {
                fifo.delay(ticks);
            }
        }
        fifo.pending.push(0x0802_8028);
    }
}

fn number(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing 400-MR {name}"))?;
    ensure!(
        (min..=max).contains(&value),
        "400-MR {name}={value} is outside {min}–{max}"
    );
    Ok(value)
}

fn step_lengths(total: u32, steps: usize) -> Vec<u32> {
    let mut previous = 0;
    (1..=steps)
        .map(|index| {
            let boundary = (f64::from(total) * index as f64 / steps as f64 + 0.5).floor() as u32;
            let length = boundary - previous;
            previous = boundary;
            length
        })
        .collect()
}

pub(super) const DUMBO: [f64; 64] = [
    31.824000, 111.959215, 140.187768, 118.272283, 86.096791, 73.451274, 71.082669, 53.716611,
    21.276000, 2.170197, 12.992428, 28.379246, 5.986118, 302.048261, 248.763031, 264.564610,
    348.552000, 74.378423, 94.391707, 45.146603, 343.815209, 323.373522, 341.072484, 353.743630,
    333.756000, 296.836742, 274.284097, 271.756242, 268.693882, 255.782366, 257.225816, 304.420775,
    124.420775, 77.225816, 75.782366, 88.693882, 91.756242, 94.284097, 116.836742, 153.756000,
    173.743630, 161.072484, 143.373522, 163.815209, 225.146603, 274.391707, 254.378423, 168.552000,
    84.564610, 68.763031, 122.048261, 185.986118, 208.379246, 192.992428, 182.170197, 201.276000,
    233.716611, 251.082669, 253.451274, 266.096791, 298.272283, 320.187768, 291.959215, 211.824000,
];
