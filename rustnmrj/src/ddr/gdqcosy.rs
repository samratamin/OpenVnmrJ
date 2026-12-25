// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Gradient-selected double-quantum COSY from psglib/gDQCOSY.c.
use super::{
    Cpmg, Element, Event, Gradient, Indirect, PHASE_ZERO, Patterns, Preparation, Presaturation,
    Scan, Wet4, cosy_phase_code, delay_ticks,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::{f64::consts::PI, path::Path};

pub(in crate::ddr::acquisition::timing) struct Gdqc {
    pub(super) plan: Indirect,
    width: f64,
    encode: Gradient,
    decode: Gradient,
    pre_encode: u64,
    stabilize: u64,
    final_delay: u64,
    preparation: Option<Preparation>,
    hard_preparation: bool,
    saturation: Option<Presaturation>,
    wet: Option<Wet4>,
    cpmg: Option<Cpmg>,
    power: f64,
}

impl Gdqc {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            params.text("tn") == Some("H1") && params.text("probetype") != Some("nano"),
            "400-MR gDQCOSY requires H1 with unsynchronized z-gradients"
        );
        let bounded = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR gDQCOSY {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR gDQCOSY {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let level = bounded("gzlvlE", -2047.5, 2047.5)?;
        let ratio = bounded("EDratio", -1000.0, 1000.0)?;
        ensure!(ratio != 0.0, "400-MR gDQCOSY EDratio must be nonzero");
        let duration = bounded("gtE", 2.4e-6, 1.0)?;
        let settle = bounded("gstab", 0.0, 1.0)?;
        let sspul = params.text("sspul") == Some("y");
        let pfg = params.text("PFGflg") == Some("y");
        let preparation = if sspul && pfg {
            Some(Preparation {
                gradient: Gradient::rectangular(
                    bounded("hsglvl", -2047.5, 2047.5)?,
                    bounded("hsgt", 0.0, 1.0)?,
                )?,
            })
        } else {
            None
        };
        Ok(Self {
            plan: Indirect::saved(params, false)?,
            width: bounded("pw", 1.0, 50.0)? * 1e-6,
            encode: Gradient::rectangular(-level, duration)?
                .context("Missing gDQCOSY encode gradient")?,
            decode: Gradient::rectangular(level / ratio, duration)?
                .context("Missing gDQCOSY decode gradient")?,
            pre_encode: delay_ticks(duration + settle),
            stabilize: delay_ticks(settle),
            final_delay: delay_ticks(bounded("gstab2", 0.0, 1.0)?),
            preparation,
            hard_preparation: sspul && !pfg,
            saturation: Presaturation::read(params)?,
            wet: params
                .text("wet")
                .is_some_and(|wet| wet.starts_with('y'))
                .then(|| Wet4::read(params))
                .transpose()?,
            cpmg: Cpmg::read(params)?,
            power: bounded("tpwr", -16.0, 63.0)?,
        })
    }

    pub(super) fn element(
        &self,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        index: u32,
        quadrature: bool,
    ) -> Result<Element> {
        let pulse = |width, before, after, phase| Event::Pulse {
            channel: 0,
            width,
            before,
            after,
            phase,
            table: None,
            shape: None,
        };
        let mut events = vec![Event::Delay(delay_ticks(50e-6))];
        if let Some(preparation) = &self.preparation {
            events.extend(preparation.gradient.map(Event::Gradient));
            events.push(pulse(scan.pw, scan.rof1, scan.rof1, PHASE_ZERO));
            events.extend(preparation.gradient.map(Event::Gradient));
        } else if self.hard_preparation {
            let width = delay_ticks(500.0 * self.width);
            events.extend([
                Event::CoarsePower {
                    channel: 0,
                    power: self.power - 12.0,
                },
                pulse(width, scan.rof1, scan.rof1, PHASE_ZERO),
                pulse(width, scan.rof1, scan.rof1, PHASE_ZERO + 1),
                Event::CoarsePower {
                    channel: 0,
                    power: self.power,
                },
            ]);
        }
        if let Some(saturation) = &self.saturation {
            saturation.append(&mut events, scan, self.power, 35);
        } else {
            events.push(Event::Delay(scan.d1));
        }
        if let Some(wet) = &self.wet {
            wet.append(&mut events, runtime, patterns, self.power)?;
        }
        let recovery = delay_ticks(2e-6);
        let after = if self.cpmg.is_some() { 0 } else { recovery };
        events.push(pulse(scan.pw, scan.rof1, after, 30));
        if let Some(cpmg) = &self.cpmg {
            cpmg.append(&mut events, 30);
        }
        let indirect = self.plan.delay(index);
        let evolution = if indirect > 0.0 {
            indirect - 4.0 * self.width / PI - 4e-6
        } else {
            0.0
        };
        ensure!(
            evolution >= 0.0,
            "400-MR gDQCOSY indirect delay is shorter than pulse correction"
        );
        events.extend([
            Event::Delay(delay_ticks(evolution)),
            pulse(scan.pw, recovery, scan.rof1, 31),
            Event::Delay(self.pre_encode),
            pulse(delay_ticks(2.0 * self.width), scan.rof1, scan.rof1, 31),
            Event::Gradient(self.encode),
            Event::Delay(self.stabilize),
            pulse(scan.pw, scan.rof1, scan.rof2, 31),
            Event::Gradient(self.decode),
            Event::Delay(self.final_delay),
        ]);
        let tppi = ((indirect * self.plan.sweep + 0.5) as u32 % 2) * 2;
        Ok(Element {
            events,
            initial_phase: std::iter::once((39, tppi))
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .collect(),
            phase_code: cosy_phase_code(tppi, true, quadrature, true),
            solid: None,
        })
    }
}
