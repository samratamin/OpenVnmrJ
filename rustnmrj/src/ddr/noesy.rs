// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// States-TPPI NOESY. The phase tables and pulse order follow psglib/NOESY.c.
use super::presaturation::{Presaturation, Saturation};
use super::{
    Cpmg, Element, Event, Gradient, Indirect, PHASE_OPH, PHASE_ZERO, Patterns, Preparation, Scan,
    Wet4, delay_ticks,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(in crate::ddr::acquisition::timing) struct Noesy {
    pub(super) plan: Indirect,
    pfg: bool,
    preparation: Option<Preparation>,
    mixing_gradient: Option<Gradient>,
    zero_quantum: Option<ZeroQuantum>,
    mixing: f64,
    settle: f64,
    observe_power: f64,
    cpmg: Option<Cpmg>,
    wet: Option<Wet4>,
    saturate_relaxation: Option<Presaturation>,
    saturate_mixing: Option<Saturation>,
    wet_relaxation: bool,
    wet_mixing: bool,
}

struct ZeroQuantum {
    shape: String,
    width: f64,
    power: f64,
    gradient: u32,
}

impl Noesy {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let satmode = params.text("satmode").unwrap_or_default().as_bytes();
        let saturate_mixing = (satmode.get(1) == Some(&b'y'))
            .then(|| Saturation::read(params))
            .transpose()?;
        let wet_flags = params.text("wet").unwrap_or_default().as_bytes();
        let wet_relaxation = wet_flags.first() == Some(&b'y');
        let wet_mixing = wet_flags.get(1) == Some(&b'y');
        let wet = (wet_relaxation || wet_mixing)
            .then(|| Wet4::read(params))
            .transpose()?;
        let bounded = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing NOESY {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR NOESY {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let pfg = params.text("PFGflg") == Some("y");
        let prepare = params.text("sspul") == Some("y");
        ensure!(
            !prepare || pfg,
            "400-MR NOESY steady-state preparation requires enabled PFG"
        );
        let settle = if pfg {
            bounded("gstab", 0.0, 1.0)?
        } else {
            0.0
        };
        let (mixing_gradient, mixing_time) = if pfg {
            let duration = bounded("gt1", 0.0, 1.0)?;
            (
                Gradient::rectangular(bounded("gzlvl1", -2047.5, 2047.5)?, duration)?,
                duration,
            )
        } else {
            (None, 0.0)
        };
        let zero_quantum = if pfg && params.text("Gzqfilt") == Some("y") {
            let width = if params.is_pulse("zqfpw1") {
                bounded("zqfpw1", 1.0, 1_000_000.0)? * 1e-6
            } else {
                bounded("zqfpw1", 1e-6, 1.0)?
            };
            Some(ZeroQuantum {
                shape: params
                    .text("zqfpat1")
                    .context("Missing NOESY zqfpat1")?
                    .to_owned(),
                width,
                power: bounded("zqfpwr1", -16.0, 63.0)?,
                gradient: Gradient::encode(bounded("gzlvlzq1", -2047.5, 2047.5)?)?,
            })
        } else {
            None
        };
        let mut correction =
            mixing_time + settle + zero_quantum.as_ref().map_or(0.0, |zq| settle + zq.width);
        if pfg
            && wet_mixing
            && let Some(wet) = &wet
        {
            correction += wet.mixing_correction();
        }
        Ok(Self {
            plan: Indirect::saved(params, false)?,
            pfg,
            preparation: if prepare {
                Some(Preparation {
                    gradient: Gradient::rectangular(
                        bounded("hsglvl", -2047.5, 2047.5)?,
                        bounded("hsgt", 0.0, 1.0)?,
                    )?,
                })
            } else {
                None
            },
            mixing_gradient,
            zero_quantum,
            mixing: (bounded("mixN", 0.0, 600.0)? - correction).max(0.0),
            settle,
            observe_power: bounded("tpwr", -16.0, 63.0)?,
            cpmg: Cpmg::read(params)?,
            wet,
            saturate_relaxation: Presaturation::read(params)?,
            saturate_mixing,
            wet_relaxation,
            wet_mixing,
        })
    }

    pub(super) fn element(
        &self,
        params: &Parameters,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        increment: u32,
        phase: u32,
    ) -> Result<Element> {
        let pulse = |phase, after| Event::Pulse {
            channel: 0,
            width: scan.pw,
            before: scan.rof1,
            after,
            phase,
            table: None,
            shape: None,
        };
        let observe_power = Event::CoarsePower {
            channel: 0,
            power: self.observe_power,
        };
        let mut events = vec![observe_power, Event::Delay(delay_ticks(50e-6))];
        if let Some(preparation) = &self.preparation {
            events.extend(preparation.gradient.map(Event::Gradient));
            events.push(pulse(PHASE_ZERO, scan.rof1));
            events.extend(preparation.gradient.map(Event::Gradient));
        }
        let d2 = self.plan.delay(increment);
        let correction = (params.number("rof1").context("Missing NOESY rof1")?
            + 4.0 * params.number("pw").context("Missing NOESY pw")? / std::f64::consts::PI)
            * 1e-6;
        ensure!(
            d2 == 0.0 || d2 >= correction,
            "400-MR NOESY evolution is shorter than the pulse correction"
        );
        if let Some(saturation) = &self.saturate_relaxation {
            saturation.append(&mut events, scan, self.observe_power, 35);
        } else {
            events.push(Event::Delay(scan.d1));
        }
        if self.wet_relaxation
            && let Some(wet) = &self.wet
        {
            wet.append(&mut events, runtime, patterns, self.observe_power)?;
        }
        events.push(pulse(
            30,
            if self.cpmg.is_some() {
                0
            } else {
                delay_ticks(2e-6)
            },
        ));
        if let Some(cpmg) = &self.cpmg {
            cpmg.append(&mut events, 30);
        }
        events.extend([
            Event::Delay(delay_ticks((d2 - correction).max(0.0))),
            pulse(31, scan.rof1),
        ]);
        self.mixing_interval(&mut events, scan, 0.7);
        if self.pfg {
            let settle = delay_ticks(self.settle);
            if let Some(zq) = &self.zero_quantum {
                let shape = patterns.playback(0, runtime, &zq.shape, zq.width)?;
                events.extend([
                    Event::CoarsePower {
                        channel: 0,
                        power: zq.power,
                    },
                    Event::GradientLevel(zq.gradient),
                    Event::Delay(delay_ticks(100e-6)),
                    Event::Pulse {
                        channel: 0,
                        width: shape.ticks,
                        before: scan.rof1,
                        after: scan.rof1,
                        phase: PHASE_ZERO,
                        table: None,
                        shape: Some(shape),
                    },
                    Event::Delay(delay_ticks(100e-6)),
                    Event::GradientLevel(0),
                    Event::Delay(settle),
                    Event::CoarsePower {
                        channel: 0,
                        power: self.observe_power,
                    },
                ]);
            }
            events.extend(self.mixing_gradient.map(Event::Gradient));
            events.push(Event::Delay(settle));
        }
        self.mixing_interval(&mut events, scan, 0.3);
        if self.wet_mixing
            && let Some(wet) = &self.wet
        {
            wet.append(&mut events, runtime, patterns, self.observe_power)?;
        }
        events.push(pulse(32, scan.rof2));
        let tppi = ((d2 * self.plan.sweep + 0.5) as u32 % 2) * 2;
        Ok(Element {
            events,
            initial_phase: std::iter::once((43, tppi))
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .collect(),
            phase_code: phase_code(tppi, phase == 2),
            solid: None,
        })
    }
    fn mixing_interval(&self, events: &mut Vec<Event>, scan: Scan, fraction: f64) {
        let ticks = delay_ticks(self.mixing * fraction);
        if let Some(saturation) = &self.saturate_mixing {
            saturation.append(events, scan, ticks, self.observe_power, 36);
        } else {
            events.push(Event::Delay(ticks));
        }
    }
}

fn phase_code(tppi: u32, quadrature: bool) -> Vec<u32> {
    const RT1OP: u32 = 0xacd0_0064;
    const RT2OP: u32 = 0xacd0_0065;
    const RT3OP: u32 = 0xacd0_0066;
    const RTINIT: u32 = 0xacd0_0067;
    const TABLE: u32 = 0xacd0_0081;
    const TABLE_GET: u32 = 0xacd0_007f;
    const V14: u32 = 43;
    const V17: u32 = 46;
    const V18: u32 = 47;
    const V19: u32 = 48;
    const V1: u32 = 30;
    const V2: u32 = 31;
    const V3: u32 = 32;
    const V6: u32 = 35;
    const V7: u32 = 36;
    const FIRST: [u32; 32] = [
        0, 0, 0, 0, 2, 2, 2, 2, 0, 0, 0, 0, 2, 2, 2, 2, 1, 1, 1, 1, 3, 3, 3, 3, 1, 1, 1, 1, 3, 3,
        3, 3,
    ];
    const TABLES: [(u32, [u32; 32]); 6] = [
        (V6, FIRST),
        (
            V1,
            [
                2, 0, 2, 0, 2, 0, 2, 0, 2, 0, 2, 0, 2, 0, 2, 0, 3, 1, 3, 1, 3, 1, 3, 1, 3, 1, 3, 1,
                3, 1, 3, 1,
            ],
        ),
        (V2, FIRST),
        (
            V7,
            [
                2, 0, 2, 0, 0, 2, 0, 2, 3, 1, 3, 1, 1, 3, 1, 3, 3, 1, 3, 1, 1, 3, 1, 3, 0, 2, 0, 2,
                2, 0, 2, 0,
            ],
        ),
        (
            V3,
            [
                0, 0, 2, 2, 0, 0, 2, 2, 1, 1, 3, 3, 1, 1, 3, 3, 1, 1, 3, 3, 1, 1, 3, 3, 2, 2, 0, 0,
                2, 2, 0, 0,
            ],
        ),
        (
            PHASE_OPH,
            [
                0, 2, 2, 0, 2, 0, 0, 2, 1, 3, 3, 1, 3, 1, 1, 3, 1, 3, 3, 1, 3, 1, 1, 3, 2, 0, 0, 2,
                0, 2, 2, 0,
            ],
        ),
    ];
    let mut code = Vec::new();
    for (src, dst) in [(2, V17), (PHASE_ZERO, V18), (PHASE_ZERO, V19)] {
        code.extend([RT2OP, 20, src, dst]);
    }
    for (index, (dst, phases)) in TABLES.into_iter().enumerate() {
        let index = index as u32;
        code.extend([TABLE, 0x4000_0000 | index, 32, 0, 1, 0, 32, 39]);
        code.extend(phases);
        code.extend([TABLE_GET, index, V17, dst]);
    }
    for src in [V18, V19] {
        code.extend([RT3OP, 30, PHASE_OPH, src, PHASE_OPH]);
    }
    code.extend([RTINIT, tppi, V14]);
    if quadrature {
        code.extend([RT1OP, 2, V1, RT1OP, 2, V6]);
    }
    for dst in [V1, PHASE_OPH] {
        code.extend([RT3OP, 30, dst, V14, dst]);
    }
    code
}
