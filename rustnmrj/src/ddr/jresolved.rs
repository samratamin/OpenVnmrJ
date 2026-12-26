// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Absolute-value J-resolved pulse sequences from psglib/HOMO2DJ.c and HETERO2DJ.c.
use super::{
    Cpmg, Element, Event, Gradient, Indirect, PHASE_OPH, PHASE_ZERO, Patterns, Preparation,
    Presaturation, Scan, ShapedPair, Wet4, delay_ticks, heteronuclear::append_phase_tables,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::{f64::consts::PI, path::Path};

pub(in crate::ddr::acquisition::timing) struct JResolved {
    pub(super) plan: Indirect,
    proton_width: f64,
    recovery: f64,
    power: f64,
    preparation: Option<Preparation>,
    hard_preparation: bool,
    selective: Option<Selective>,
    saturation: Option<Presaturation>,
    wet: Option<Wet4>,
    cpmg: Option<Cpmg>,
}

struct Selective {
    widths: [f64; 2],
    power: [f64; 2],
    acquisition_power: f64,
    shape: String,
}

impl JResolved {
    pub(super) fn read(params: &Parameters, heteronuclear: bool) -> Result<Self> {
        let plan = Indirect::saved(params, false)?;
        ensure!(
            plan.phases == 1,
            "400-MR J-resolved acquisition needs absolute-value phase=1"
        );
        ensure!(
            params.text("tn") == Some("H1"),
            "400-MR J-resolved acquisition requires proton observe"
        );
        let bounded = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR J-resolved {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR J-resolved {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let width = |name| {
            if params.is_pulse(name) {
                bounded(name, 1.0, 100_000.0).map(|value| value * 1e-6)
            } else {
                bounded(name, 1e-6, 0.1)
            }
        };
        let power = |name| bounded(name, -16.0, 63.0);
        let selective = if heteronuclear {
            ensure!(
                params.text("dn") == Some("C13"),
                "400-MR HETERO2DJ requires carbon decoupling channel"
            );
            Some(Selective {
                widths: [width("pw180")?, 2.0 * width("pp")?],
                power: [power("tpwr180")?, power("pplvl")?],
                acquisition_power: power("dpwr")?,
                shape: params
                    .text("pw180ad")
                    .filter(|shape| !shape.is_empty())
                    .unwrap_or("hard")
                    .to_owned(),
            })
        } else {
            None
        };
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
            plan,
            proton_width: bounded("pw", 1.0, 50.0)? * 1e-6,
            recovery: bounded("rof1", 0.0, 100.0)? * 1e-6,
            power: power("tpwr")?,
            preparation,
            hard_preparation: sspul && !pfg,
            selective,
            saturation: Presaturation::read(params)?,
            wet: params
                .text("wet")
                .is_some_and(|wet| wet.starts_with('y'))
                .then(|| Wet4::read(params))
                .transpose()?,
            cpmg: if heteronuclear {
                None
            } else {
                Cpmg::read(params)?
            },
        })
    }

    pub(super) fn element(
        &self,
        params: &Parameters,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        index: u32,
    ) -> Result<Element> {
        let power = |channel, power| Event::CoarsePower { channel, power };
        let delay = |seconds| Event::Delay(delay_ticks(seconds));
        let pulse = |width, phase, after| Event::Pulse {
            channel: 0,
            width: delay_ticks(width),
            before: scan.rof1,
            after: delay_ticks(after),
            shape: None,
            phase,
            table: None,
        };
        let mut events = vec![power(0, self.power), delay(50e-6)];
        if let Some(preparation) = &self.preparation {
            events.extend(preparation.gradient.map(Event::Gradient));
            events.push(pulse(self.proton_width, PHASE_ZERO, self.recovery));
            events.extend(preparation.gradient.map(Event::Gradient));
        } else if self.hard_preparation {
            events.extend([
                power(0, self.power - 12.0),
                pulse(500.0 * self.proton_width, PHASE_ZERO, self.recovery),
                pulse(500.0 * self.proton_width, 27, self.recovery),
                power(0, self.power),
            ]);
        }
        if let Some(saturation) = &self.saturation {
            saturation.append(&mut events, scan, self.power, 33);
        } else {
            events.push(Event::Delay(scan.d1));
        }
        if let Some(wet) = &self.wet {
            wet.append(&mut events, runtime, patterns, self.power)?;
        }

        if let Some(cpmg) = &self.cpmg {
            events.push(pulse(self.proton_width, 30, 0.0));
            cpmg.append(&mut events, 30);
        } else {
            events.push(pulse(self.proton_width, 30, self.recovery));
        }
        let half = self.plan.delay(index) / 2.0;
        if let Some(selective) = &self.selective {
            let shapes = [
                Some(patterns.playback(0, runtime, &selective.shape, selective.widths[0])?),
                Some(patterns.playback(1, runtime, "hard", selective.widths[1])?),
            ];
            let pair = ShapedPair::read(shapes, [31, 31], self.recovery, 2.0 * self.recovery)?
                .context("HETERO2DJ refocusing waveforms are empty")?;
            events.extend([
                power(1, selective.power[1]),
                power(0, selective.power[0]),
                delay(half),
                Event::ShapedPair(pair),
                delay(half),
                power(1, selective.acquisition_power),
                power(0, self.power),
            ]);
        } else {
            events.extend([
                delay(half),
                pulse(2.0 * self.proton_width, 31, 2.0 * self.recovery),
                delay(half + 2.0 * self.proton_width / PI),
            ]);
        }
        events.extend(
            patterns
                .acquisition_decoupling(1, runtime, params)?
                .map(|waveform| Event::AcquisitionProgram {
                    channel: 1,
                    waveform,
                }),
        );

        const ASSIGN: [u32; 2] = [0xacd0_0065, 20];
        let mut phase_code = vec![ASSIGN[0], ASSIGN[1], 2, 46];
        if self.selective.is_none() {
            phase_code.extend([ASSIGN[0], ASSIGN[1], PHASE_ZERO, 47]);
            phase_code.extend([ASSIGN[0], ASSIGN[1], PHASE_ZERO, 48]);
        }
        append_phase_tables(
            &mut phase_code,
            &[(0, 30, &[0, 2, 1, 3]), (1, 31, &[0, 0, 1, 1, 2, 2, 3, 3])],
        );
        phase_code.extend([ASSIGN[0], ASSIGN[1], 30, PHASE_OPH]);
        if self.selective.is_none() {
            for phase in [47, 48] {
                phase_code.extend([0xacd0_0066, 30, PHASE_OPH, phase, PHASE_OPH]);
            }
        }
        Ok(Element {
            events,
            phase_code,
            initial_phase: self
                .cpmg
                .as_ref()
                .map(Cpmg::initial_phase)
                .into_iter()
                .collect(),
            solid: None,
        })
    }
}
