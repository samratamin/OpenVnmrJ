// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Gradient-selected and phase-sensitive heteronuclear correlation from psglib.
use super::{
    Cpmg, Element, Event, Gradient, Indirect, PHASE_OPH, PHASE_ZERO, Patterns, Presaturation,
    PulsePair, Scan, Wet4, delay_ticks,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

#[path = "hmbc.rs"]
mod hmbc;
#[path = "hmqc.rs"]
mod hmqc;
#[path = "hsqcad.rs"]
mod hsqcad;

#[derive(Clone, Copy)]
pub(super) enum Correlation {
    Hsqc,
    Ghsqc,
    Ghsqcad,
    Hmqc,
    Ghmqc,
    Ghmbc,
    Ghmbcad,
}

impl Correlation {
    fn label(self) -> &'static str {
        match self {
            Self::Hsqc => "HSQC",
            Self::Ghsqc => "gHSQC",
            Self::Ghsqcad => "gHSQCAD",
            Self::Hmqc => "HMQC",
            Self::Ghmqc => "gHMQC",
            Self::Ghmbc => "gHMBC",
            Self::Ghmbcad => "gHMBCAD",
        }
    }
}

const RT1OP: u32 = 0xacd0_0064;
const RT2OP: u32 = 0xacd0_0065;
const RT3OP: u32 = 0xacd0_0066;
const TABLE: u32 = 0xacd0_0081;
const GET: u32 = 0xacd0_007f;

struct Selection {
    evolution: Gradient,
    decode: [Gradient; 2],
    duration: f64,
    stabilization: f64,
}

pub(in crate::ddr::acquisition::timing) struct Heteronuclear {
    pub(super) plan: Indirect,
    tau: f64,
    multiple: bool,
    hmbc: Option<hmbc::Hmbc>,
    adiabatic: Option<hsqcad::Adiabatic>,
    saturation: Option<Presaturation>,
    selection: Option<Selection>,
    taug: f64,
    clean: Option<[Gradient; 2]>,
    preparation: Option<Gradient>,
    sspul: bool,
    wet: Option<Wet4>,
    null_gradient: bool,
    bird: f64,
    observe_width: f64,
    decoupler_width: f64,
    mult: f64,
    power: [f64; 3],
    rof1: f64,
    rof2: f64,
    cpmg: Option<Cpmg>,
}

impl Heteronuclear {
    pub(super) fn read(params: &Parameters, kind: Correlation) -> Result<Self> {
        let label = kind.label();
        let adiabatic = matches!(kind, Correlation::Ghsqcad);
        let adiabatic_long_range = matches!(kind, Correlation::Ghmbcad);
        let selected = matches!(
            kind,
            Correlation::Ghsqc | Correlation::Ghsqcad | Correlation::Ghmqc
        );
        let multiple = matches!(kind, Correlation::Hmqc | Correlation::Ghmqc);
        ensure!(
            adiabatic
                || adiabatic_long_range
                || params
                    .text("satmode")
                    .is_none_or(|value| value.bytes().all(|mode| mode == b'n')),
            "Native 400-MR {label} requires satmode off"
        );
        let wet = params
            .text("wet")
            .is_some_and(|value| value.starts_with(['y', 'Y']))
            .then(|| Wet4::read(params))
            .transpose()?;
        ensure!(
            params.text("tn") == Some("H1")
                && params.text("dn") == Some("C13")
                && params.text("probetype") != Some("nano"),
            "Native 400-MR {label} requires H1/C13 with unsynchronized z-gradients"
        );
        let bounded = |name, lo, hi| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR {label} {name}"))?;
            ensure!(
                (lo..=hi).contains(&value),
                "400-MR {label} {name} is outside {lo}–{hi}"
            );
            Ok(value)
        };
        let gradient = |level, seconds| {
            Gradient::rectangular(level, seconds)?
                .with_context(|| format!("400-MR {label} gradient must last at least 2.4 µs"))
        };
        let hmbc = matches!(kind, Correlation::Ghmbc | Correlation::Ghmbcad)
            .then(|| hmbc::Hmbc::read(params, adiabatic_long_range))
            .transpose()?;
        let tau = if hmbc.is_some() {
            0.0
        } else {
            let coupling = bounded("j1xh", 10.0, 500.0)?;
            (if multiple { 0.5 } else { 0.25 }) / coupling
        };
        let mult = if multiple || hmbc.is_some() {
            0.0
        } else {
            bounded("mult", 0.0, 2.0)?
        };
        let mut taug = if mult > 0.5 { 2.0 * tau } else { 0.0 };
        if adiabatic && mult > 0.5 {
            taug += bounded("tauC", -1.0, 1.0)?;
            ensure!(
                taug >= 0.0,
                "400-MR gHSQCAD tauC makes the editing delay negative"
            );
        }
        let selection = if selected {
            let gt = bounded("gtE", 4.8e-6, 1.0)?;
            let level = bounded("gzlvlE", -2047.5, 2047.5)?;
            let ratio = bounded("EDratio", -1000.0, 1000.0)?;
            ensure!(ratio != 0.0, "400-MR {label} EDratio must be nonzero");
            let gstab = bounded("gstab", 0.0, 1.0)?;
            if mult <= 0.5 {
                taug = gt + gstab;
            }
            ensure!(
                !multiple || tau >= gt / 2.0 + gstab,
                "400-MR {label} tau must be at least gtE/2 + gstab"
            );
            Some(Selection {
                evolution: gradient(level, if multiple { gt / 2.0 } else { gt })?,
                decode: [
                    gradient(2.0 * level / ratio, gt / 2.0)?,
                    gradient(-2.0 * level / ratio, gt / 2.0)?,
                ],
                duration: gt,
                stabilization: gstab,
            })
        } else {
            None
        };
        let pfg = params.text("PFGflg") == Some("y");
        let sspul = params.text("sspul") == Some("y");
        let null_gradient =
            hmbc.is_none() && (selected || pfg) && params.text("nullflg") == Some("y");
        let clean_enabled = hmbc.is_none() && !multiple && (selected || pfg);
        let (preparation, clean) = if sspul && pfg || null_gradient || clean_enabled {
            let hsgt = bounded("hsgt", 2.4e-6, 0.5)?;
            let hsglvl = bounded("hsglvl", -2047.5, 2047.5)?;
            let preparation = if sspul && pfg || null_gradient {
                Some(gradient(hsglvl, hsgt)?)
            } else {
                None
            };
            let clean = if clean_enabled {
                Some([
                    gradient(hsglvl, 2.0 * hsgt)?,
                    gradient(if mult == 2.0 { 0.6 } else { -0.6 } * hsglvl, 1.2 * hsgt)?,
                ])
            } else {
                None
            };
            (preparation, clean)
        } else {
            (None, None)
        };
        let bird = if hmbc.is_none()
            && !selected
            && !null_gradient
            && params.number("null").unwrap_or_default() != 0.0
        {
            bounded("null", 0.0, 600.0)?
        } else {
            0.0
        };
        let pwx = if params.is_pulse("pwx") {
            bounded("pwx", 1.0, 50.0)? * 1e-6
        } else {
            bounded("pwx", 1e-6, 50e-6)?
        };
        Ok(Self {
            plan: Indirect::saved(params, true)?,
            tau,
            multiple,
            hmbc,
            adiabatic: adiabatic
                .then(|| hsqcad::Adiabatic::read(params, mult > 0.5))
                .transpose()?,
            saturation: if adiabatic || adiabatic_long_range {
                Presaturation::read(params)?
            } else {
                None
            },
            selection,
            taug,
            clean,
            preparation,
            sspul,
            wet,
            null_gradient,
            bird,
            observe_width: bounded("pw", 1.0, 50.0)? * 1e-6,
            decoupler_width: pwx,
            mult,
            power: [
                bounded("tpwr", -16.0, 63.0)?,
                bounded("pwxlvl", -16.0, 63.0)?,
                bounded("dpwr", -16.0, 63.0)?,
            ],
            rof1: bounded("rof1", 0.0, 100.0)? * 1e-6,
            rof2: bounded("rof2", 0.0, 100.0)? * 1e-6,
            cpmg: Cpmg::read(params)?,
        })
    }

    pub(super) fn element(
        &self,
        params: &Parameters,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        index: u32,
        quadrature: bool,
    ) -> Result<Element> {
        let mut events = Vec::new();
        if self.hmbc.is_none() {
            events.push(Event::CoarsePower {
                channel: 0,
                power: self.power[0],
            });
        }
        let delay = |seconds| Event::Delay(delay_ticks(seconds));
        let pulse = |width, phase, before, after| self.pulse(width, phase, before, after);
        let observe = |phase| pulse(self.observe_width, phase, self.rof1, self.rof1);
        let double = |after| self.double(after);
        events.push(delay(50e-6));
        if self.sspul {
            if params.text("PFGflg") == Some("y") {
                let gradient = self.preparation.context("Missing homospoil gradient")?;
                events.extend([
                    Event::Gradient(gradient),
                    observe(PHASE_ZERO),
                    Event::Gradient(gradient),
                ]);
            } else {
                events.extend([
                    Event::CoarsePower {
                        channel: 0,
                        power: self.power[0] - 12.0,
                    },
                    pulse(500.0 * self.observe_width, PHASE_ZERO, self.rof1, self.rof1),
                    pulse(500.0 * self.observe_width, 27, self.rof1, self.rof1),
                    Event::CoarsePower {
                        channel: 0,
                        power: self.power[0],
                    },
                ]);
            }
        }
        if let Some(saturation) = &self.saturation {
            saturation.append(&mut events, scan, self.power[0], PHASE_ZERO);
        } else {
            events.push(Event::Delay(scan.d1));
        }
        if let Some(wet) = &self.wet {
            wet.append(&mut events, runtime, patterns, self.power[0])?;
        }
        events.push(Event::CoarsePower {
            channel: 1,
            power: self.power[1],
        });
        let null_tau = if self.multiple {
            self.tau
        } else {
            2.0 * self.tau
        };
        if self.null_gradient
            && let Some(adiabatic) = &self.adiabatic
        {
            adiabatic.null(self, &mut events, runtime, patterns)?;
        } else if self.null_gradient
            && let Some(gradient) = self.preparation
        {
            events.extend([
                pulse(0.5 * self.observe_width, PHASE_ZERO, self.rof1, self.rof1),
                delay(null_tau),
                double(self.rof1)?,
                delay(null_tau),
                pulse(1.5 * self.observe_width, 28, self.rof1, self.rof1),
                Event::Gradient(gradient),
                delay(1e-3),
            ]);
        }
        if self.bird > 0.0 {
            events.extend([
                observe(PHASE_ZERO),
                delay(null_tau),
                double(self.rof1)?,
                delay(null_tau),
                observe(28),
                delay(self.bird),
            ]);
        }
        let d2 = self.plan.delay(index);
        let excite = if self.hmbc.is_some() || self.multiple && self.selection.is_none() {
            30
        } else {
            35
        };
        if let Some(cpmg) = &self.cpmg {
            events.push(pulse(self.observe_width, excite, self.rof1, 0.0));
            cpmg.append(&mut events, excite);
        } else {
            events.push(pulse(
                self.observe_width,
                excite,
                self.rof1,
                if self.hmbc.is_some() {
                    self.rof2
                } else {
                    self.rof1
                },
            ));
        }
        if let Some(hmbc) = &self.hmbc {
            hmbc.append(self, &mut events, runtime, patterns, (d2, quadrature))?;
        } else if let Some(adiabatic) = &self.adiabatic {
            adiabatic.append(self, &mut events, runtime, patterns, (d2, quadrature))?;
        } else if self.multiple {
            self.append_hmqc(&mut events, d2, quadrature)?;
        } else {
            self.append_hsqc(&mut events, d2, quadrature)?;
        }
        events.extend(
            patterns
                .acquisition_decoupling(1, runtime, params)?
                .map(|waveform| Event::AcquisitionProgram {
                    channel: 1,
                    waveform,
                }),
        );
        let tppi = ((d2 * self.plan.sweep + 0.5) as u32 % 2) * 2;
        let selected = self.selection.is_some();
        let (tppi_register, phase_code) = if let Some(hmbc) = &self.hmbc {
            (39, hmbc.phase_code(tppi))
        } else if self.multiple {
            hmqc::phase_code(tppi, quadrature, selected)
        } else {
            (
                43,
                phase_code(tppi, !selected && quadrature, !selected && self.mult > 0.5),
            )
        };
        Ok(Element {
            events,
            phase_code,
            initial_phase: std::iter::once((tppi_register, tppi))
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .collect(),
            solid: None,
        })
    }

    fn append_hsqc(&self, events: &mut Vec<Event>, d2: f64, quadrature: bool) -> Result<()> {
        let delay = |seconds| Event::Delay(delay_ticks(seconds));
        let observe = |phase| self.pulse(self.observe_width, phase, self.rof1, self.rof1);
        let pair = |observe, decouple, first, second, before, after| {
            self.pair([observe, decouple], [first, second], before, after)
        };
        let double = |after| self.double(after);
        events.extend([
            delay(self.tau),
            double(self.rof1)?,
            delay(self.tau),
            observe(30),
        ]);
        if let Some(clean) = self.clean {
            events.extend([Event::Gradient(clean[0]), delay(1e-3)]);
        }
        let half_d2 = if self.selection.is_some() || self.mult > 0.5 {
            d2 / 2.0
        } else {
            (d2 / 2.0
                - 2.0 * self.decoupler_width / std::f64::consts::PI
                - self.observe_width
                - 4e-6)
                .max(0.0)
        };
        events.extend([
            pair(0.0, self.decoupler_width, PHASE_ZERO, 31, self.rof1, 2e-6)?,
            delay(half_d2),
            self.pulse(2.0 * self.observe_width, PHASE_ZERO, 2e-6, 2e-6),
            delay(half_d2),
        ]);
        if let Some(selection) = &self.selection {
            events.extend([
                Event::Gradient(selection.evolution),
                delay((self.taug - selection.duration).max(0.0)),
            ]);
        } else if self.mult > 0.5 {
            events.push(delay(self.taug));
        }
        if self.selection.is_some() || self.mult > 0.5 {
            events.extend([
                pair(
                    self.mult * self.observe_width,
                    2.0 * self.decoupler_width,
                    PHASE_ZERO,
                    PHASE_ZERO,
                    self.rof1,
                    self.rof1,
                )?,
                delay(self.taug + 2.0 * self.observe_width + 4e-6),
            ]);
        }
        events.push(pair(
            0.0,
            self.decoupler_width,
            PHASE_ZERO,
            33,
            2e-6,
            self.rof1,
        )?);
        if let Some(clean) = self.clean {
            events.extend([Event::Gradient(clean[1]), delay(1e-3)]);
        }
        events.extend([
            observe(32),
            delay(
                (self.tau - 2.0 * self.observe_width / std::f64::consts::PI - 2.0 * self.rof1)
                    .max(0.0),
            ),
            double(self.rof2)?,
            Event::CoarsePower {
                channel: 1,
                power: self.power[2],
            },
        ]);
        if let Some(selection) = &self.selection {
            events.extend([
                Event::Gradient(selection.decode[usize::from(quadrature)]),
                delay((self.tau - selection.duration / 2.0).max(0.0)),
            ]);
        } else {
            events.push(delay(self.tau));
        }
        Ok(())
    }

    fn pulse(&self, width: f64, phase: u32, before: f64, after: f64) -> Event {
        Event::Pulse {
            channel: 0,
            width: delay_ticks(width),
            before: delay_ticks(before),
            after: delay_ticks(after),
            phase,
            table: None,
            shape: None,
        }
    }

    fn pair(&self, widths: [f64; 2], phases: [u32; 2], before: f64, after: f64) -> Result<Event> {
        let pulse = PulsePair::read(widths, phases, before, after)?
            .context("Empty heteronuclear pulse pair")?;
        Ok(Event::PulsePair(pulse))
    }

    fn double(&self, after: f64) -> Result<Event> {
        self.pair(
            [2.0 * self.observe_width, 2.0 * self.decoupler_width],
            [PHASE_ZERO; 2],
            self.rof1,
            after,
        )
    }
}

pub(super) fn append_phase_tables(code: &mut Vec<u32>, tables: &[(u32, u32, &[u32])]) {
    for &(index, register, phases) in tables {
        let len = phases.len() as u32;
        code.extend([TABLE, 0x4000_0000 | index, len, 0, 1, 0, 32, len + 7]);
        code.extend(phases);
        code.extend([GET, index, 46, register]);
    }
}

fn phase_code(tppi: u32, quadrature: bool, edited: bool) -> Vec<u32> {
    let mut code = Vec::new();
    for (src, dst) in [(2, 46), (PHASE_ZERO, 47), (PHASE_ZERO, 48)] {
        code.extend([RT2OP, 20, src, dst]);
    }
    let tables: &[(u32, u32, &[u32])] = &[
        (0, 30, &[1, 1, 3, 3]),
        (2, 32, &[0, 0, 0, 0, 2, 2, 2, 2]),
        (3, 33, &[0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 2, 2, 2, 2, 2]),
        (1, 31, &[0, 2]),
        (
            4,
            PHASE_OPH,
            &[1, 3, 3, 1, 3, 1, 1, 3, 3, 1, 1, 3, 1, 3, 3, 1],
        ),
    ];
    append_phase_tables(&mut code, tables);
    code.extend([RT2OP, 20, PHASE_ZERO, 35]);
    for register in [47, 48] {
        code.extend([RT3OP, 30, PHASE_OPH, register, PHASE_OPH]);
    }
    code.extend([0xacd0_0067, tppi, 43]);
    if quadrature {
        code.extend([RT1OP, 2, 31]);
    }
    for register in [31, PHASE_OPH] {
        code.extend([RT3OP, 30, register, 43, register]);
    }
    if edited {
        code.extend([RT3OP, 30, PHASE_OPH, 28, PHASE_OPH]);
    }
    code
}
