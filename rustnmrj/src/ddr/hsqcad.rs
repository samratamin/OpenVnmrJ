// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Gradient-selected adiabatic transfer and multiplicity editing from psglib/gHSQCAD.c.
use super::{Event, Heteronuclear, PHASE_ZERO, Patterns, delay_ticks};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::{f64::consts::PI, path::Path};

pub(super) struct Adiabatic {
    forward: String,
    reverse: String,
    width: f64,
    power: f64,
    editing: Option<Editing>,
}

struct Editing {
    shape: String,
    width: f64,
    power: f64,
}

impl Adiabatic {
    pub(super) fn read(params: &Parameters, edited: bool) -> Result<Self> {
        let shape = |parameter| {
            params
                .text(parameter)
                .filter(|name| !name.is_empty())
                .with_context(|| format!("Missing 400-MR gHSQCAD {parameter}"))
                .map(str::to_owned)
        };
        let width = |name| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR gHSQCAD {name}"))?;
            let seconds = if params.is_pulse(name) {
                value * 1e-6
            } else {
                value
            };
            ensure!(
                (1e-6..=0.1).contains(&seconds),
                "400-MR gHSQCAD {name} must be 1 µs–100 ms"
            );
            Ok(seconds)
        };
        let power = |name| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR gHSQCAD {name}"))?;
            ensure!(
                (-16.0..=63.0).contains(&value),
                "400-MR gHSQCAD {name} is outside -16–63 dB"
            );
            Ok(value)
        };
        let editing = edited
            .then(|| -> Result<_> {
                Ok(Editing {
                    shape: shape("pwx180ref")?,
                    width: width("pwx180r")?,
                    power: power("pwxlvl180r")?,
                })
            })
            .transpose()?;
        Ok(Self {
            forward: shape("pwx180ad")?,
            reverse: shape("pwx180adR")?,
            width: width("pwx180")?,
            power: power("pwxlvl180")?,
            editing,
        })
    }

    pub(super) fn null(
        &self,
        scan: &Heteronuclear,
        events: &mut Vec<Event>,
        runtime: &Path,
        patterns: &mut Patterns,
    ) -> Result<()> {
        let gradient = scan
            .preparation
            .context("Missing gHSQCAD homospoil gradient")?;
        events.push(scan.pulse(0.5 * scan.observe_width, PHASE_ZERO, scan.rof1, scan.rof1));
        self.transfer(scan, events, runtime, patterns, scan.tau * 2.0)?;
        events.extend([
            scan.pulse(1.5 * scan.observe_width, 28, scan.rof1, scan.rof1),
            Event::Gradient(gradient),
            delay(1e-3),
        ]);
        Ok(())
    }

    fn transfer(
        &self,
        scan: &Heteronuclear,
        events: &mut Vec<Event>,
        runtime: &Path,
        patterns: &mut Patterns,
        coupling: f64,
    ) -> Result<()> {
        events.extend([delay(coupling), power(self.power)]);
        events.push(refocus(scan, runtime, patterns, &self.forward, self.width)?);
        events.extend([
            scan.pulse(2.0 * scan.observe_width, PHASE_ZERO, scan.rof1, scan.rof1),
            delay(coupling),
        ]);
        events.push(refocus(scan, runtime, patterns, &self.reverse, self.width)?);
        events.push(power(scan.power[1]));
        Ok(())
    }

    pub(super) fn append(
        &self,
        scan: &Heteronuclear,
        events: &mut Vec<Event>,
        runtime: &Path,
        patterns: &mut Patterns,
        evolution: (f64, bool),
    ) -> Result<()> {
        let (d2, quadrature) = evolution;
        let [clean, spoil] = scan.clean.context("Missing gHSQCAD clean-up gradients")?;
        let selection = scan
            .selection
            .as_ref()
            .context("Missing gHSQCAD encoding gradient")?;
        let observe = |phase| scan.pulse(scan.observe_width, phase, scan.rof1, scan.rof1);
        self.transfer(scan, events, runtime, patterns, scan.tau)?;
        events.extend([
            observe(30),
            Event::Gradient(clean),
            delay(1e-3),
            scan.pair(
                [0.0, scan.decoupler_width],
                [PHASE_ZERO, 31],
                scan.rof1,
                2e-6,
            )?,
            delay(d2 / 2.0),
            scan.pulse(2.0 * scan.observe_width, PHASE_ZERO, 2e-6, 2e-6),
            delay(d2 / 2.0),
            delay(scan.taug),
        ]);

        let correction = 4.0 * scan.decoupler_width / PI + 2.0 * scan.observe_width + 8e-6;
        let (shape, width, amplitude) = self
            .editing
            .as_ref()
            .map_or((self.forward.as_str(), self.width, self.power), |edited| {
                (edited.shape.as_str(), edited.width, edited.power)
            });
        events.extend([
            power(amplitude),
            refocus(scan, runtime, patterns, shape, width)?,
        ]);
        let mut encode_delay =
            scan.taug - selection.duration - selection.stabilization + correction;
        if self.editing.is_some() {
            let width = scan.mult * scan.observe_width;
            events.push(scan.pulse(width, PHASE_ZERO, scan.rof1, scan.rof1));
            encode_delay -= width + 2.0 * scan.rof1;
        }
        let transfer = scan.tau - 2.0 * scan.observe_width / PI - 2.0 * scan.rof1;
        let decode = scan.tau - selection.duration / 2.0;
        ensure!(
            [encode_delay, transfer, decode]
                .into_iter()
                .all(|interval| interval >= 0.0),
            "400-MR gHSQCAD coupling and gradient settings leave a negative transfer delay"
        );
        events.extend([
            delay(encode_delay),
            Event::Gradient(selection.evolution),
            delay(selection.stabilization),
            refocus(scan, runtime, patterns, shape, width)?,
            power(scan.power[1]),
            scan.pair(
                [0.0, scan.decoupler_width],
                [PHASE_ZERO, 33],
                2e-6,
                scan.rof1,
            )?,
            Event::Gradient(spoil),
            delay(1e-3),
            observe(32),
            power(self.power),
            refocus(scan, runtime, patterns, &self.reverse, self.width)?,
            power(scan.power[2]),
            delay(transfer),
            scan.pulse(2.0 * scan.observe_width, PHASE_ZERO, scan.rof1, scan.rof2),
            power(self.power),
            refocus(scan, runtime, patterns, &self.forward, self.width)?,
            power(scan.power[2]),
            Event::Gradient(selection.decode[usize::from(quadrature)]),
            delay(decode),
        ]);
        Ok(())
    }
}

fn power(power: f64) -> Event {
    Event::CoarsePower { channel: 1, power }
}

fn delay(seconds: f64) -> Event {
    Event::Delay(delay_ticks(seconds))
}

pub(super) fn refocus(
    scan: &Heteronuclear,
    runtime: &Path,
    patterns: &mut Patterns,
    name: &str,
    width: f64,
) -> Result<Event> {
    let shape = patterns.playback(1, runtime, name, width)?;
    Ok(Event::Pulse {
        channel: 1,
        width: shape.ticks,
        before: delay_ticks(scan.rof1),
        after: delay_ticks(scan.rof1),
        phase: PHASE_ZERO,
        table: None,
        shape: Some(shape),
    })
}
