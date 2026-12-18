// Gradient-selected HSQC from psglib/gHSQC.c.
use super::{
    Cpmg, Element, Event, Gradient, Indirect, PHASE_OPH, PHASE_ZERO, Patterns, PulsePair, Scan,
    delay_ticks,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(in crate::ddr::acquisition::timing) struct Ghsqc {
    pub(super) plan: Indirect,
    tau: f64,
    evolution_gradient: Gradient,
    decode: [Gradient; 2],
    taug: f64,
    clean: [Gradient; 2],
    preparation: Option<Gradient>,
    null: bool,
    observe_width: f64,
    decoupler_width: f64,
    mult: f64,
    power: [f64; 3],
    rof1: f64,
    rof2: f64,
    gt: f64,
    cpmg: Option<Cpmg>,
}

impl Ghsqc {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        for flag in ["satmode", "wet"] {
            ensure!(
                params
                    .text(flag)
                    .is_none_or(|value| value.bytes().all(|mode| mode == b'n')),
                "Native 400-MR gHSQC requires {flag} off"
            );
        }
        ensure!(
            params.text("tn") == Some("H1")
                && params.text("dn") == Some("C13")
                && params.text("probetype") != Some("nano"),
            "Native 400-MR gHSQC requires H1/C13 with unsynchronized z-gradients"
        );
        let bounded = |name, lo, hi| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR gHSQC {name}"))?;
            ensure!(
                (lo..=hi).contains(&value),
                "400-MR gHSQC {name} is outside {lo}–{hi}"
            );
            Ok(value)
        };
        let gradient = |level, seconds| {
            Gradient::rectangular(level, seconds)?
                .context("400-MR gHSQC gradient must last at least 2.4 µs")
        };
        let tau = 1.0 / (4.0 * bounded("j1xh", 10.0, 500.0)?);
        let mult = bounded("mult", 0.0, 2.0)?;
        let gt = bounded("gtE", 4.8e-6, 1.0)?;
        let level = bounded("gzlvlE", -2047.5, 2047.5)?;
        let ratio = bounded("EDratio", -1000.0, 1000.0)?;
        ensure!(ratio != 0.0, "400-MR gHSQC EDratio must be nonzero");
        let hsgt = bounded("hsgt", 2.4e-6, 0.5)?;
        let hsglvl = bounded("hsglvl", -2047.5, 2047.5)?;
        let preparation =
            if params.text("sspul") == Some("y") || params.text("nullflg") == Some("y") {
                Some(gradient(hsglvl, hsgt)?)
            } else {
                None
            };
        let gstab = bounded("gstab", 0.0, 1.0)?;
        let pwx = if params.is_pulse("pwx") {
            bounded("pwx", 1.0, 50.0)? * 1e-6
        } else {
            bounded("pwx", 1e-6, 50e-6)?
        };
        Ok(Self {
            plan: Indirect::saved(params, true)?,
            tau,
            evolution_gradient: gradient(level, gt)?,
            decode: [
                gradient(2.0 * level / ratio, gt / 2.0)?,
                gradient(-2.0 * level / ratio, gt / 2.0)?,
            ],
            taug: if mult > 0.5 { 2.0 * tau } else { gt + gstab },
            clean: [
                gradient(hsglvl, 2.0 * hsgt)?,
                gradient(if mult == 2.0 { 0.6 } else { -0.6 } * hsglvl, 1.2 * hsgt)?,
            ],
            preparation,
            null: params.text("nullflg") == Some("y"),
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
            gt,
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
        let mut events = vec![Event::CoarsePower {
            channel: 0,
            power: self.power[0],
        }];
        let delay = |seconds| Event::Delay(delay_ticks(seconds));
        let pulse = |width: f64, phase, before, after| Event::Pulse {
            channel: 0,
            width: delay_ticks(width),
            before: delay_ticks(before),
            after: delay_ticks(after),
            phase,
            shape: None,
        };
        let observe = |phase| pulse(self.observe_width, phase, self.rof1, self.rof1);
        let pair = |observe, decouple, first, second, before, after| -> Result<Event> {
            let body = PulsePair::read([observe, decouple], [first, second], before, after)?
                .context("Empty gHSQC pulse pair")?;
            Ok(Event::PulsePair(body))
        };
        let double = |after| {
            pair(
                2.0 * self.observe_width,
                2.0 * self.decoupler_width,
                PHASE_ZERO,
                PHASE_ZERO,
                self.rof1,
                after,
            )
        };
        let mut timing = [
            self.taug - self.gt,
            self.tau - 2.0 * self.observe_width / std::f64::consts::PI - 2.0 * self.rof1,
            self.tau - self.gt / 2.0,
        ];
        // NVPSG delay() discards nonpositive intervals.
        timing.iter_mut().for_each(|time| *time = time.max(0.0));
        events.push(delay(50e-6));
        if params.text("sspul") == Some("y")
            && let Some(gradient) = self.preparation
        {
            events.extend([
                Event::Gradient(gradient),
                observe(PHASE_ZERO),
                Event::Gradient(gradient),
            ]);
        }
        events.extend([
            Event::Delay(scan.d1),
            Event::CoarsePower {
                channel: 1,
                power: self.power[1],
            },
        ]);
        if self.null
            && let Some(gradient) = self.preparation
        {
            events.extend([
                pulse(0.5 * self.observe_width, PHASE_ZERO, self.rof1, self.rof1),
                delay(2.0 * self.tau),
                double(self.rof1)?,
                delay(2.0 * self.tau),
                pulse(1.5 * self.observe_width, 28, self.rof1, self.rof1),
                Event::Gradient(gradient),
                delay(1e-3),
            ]);
        }
        let d2 = self.plan.delay(index);
        if let Some(cpmg) = &self.cpmg {
            events.push(pulse(self.observe_width, 35, self.rof1, 0.0));
            cpmg.append(&mut events, 35);
        } else {
            events.push(observe(35));
        }
        events.extend([
            delay(self.tau),
            double(self.rof1)?,
            delay(self.tau),
            observe(30),
            Event::Gradient(self.clean[0]),
            delay(1e-3),
            pair(0.0, self.decoupler_width, PHASE_ZERO, 31, self.rof1, 2e-6)?,
            delay(d2 / 2.0),
            pulse(2.0 * self.observe_width, PHASE_ZERO, 2e-6, 2e-6),
            delay(d2 / 2.0),
            Event::Gradient(self.evolution_gradient),
            delay(timing[0]),
            pair(
                self.mult * self.observe_width,
                2.0 * self.decoupler_width,
                PHASE_ZERO,
                PHASE_ZERO,
                self.rof1,
                self.rof1,
            )?,
            delay(self.taug + 2.0 * self.observe_width + 4e-6),
            pair(0.0, self.decoupler_width, PHASE_ZERO, 33, 2e-6, self.rof1)?,
            Event::Gradient(self.clean[1]),
            delay(1e-3),
            observe(32),
            delay(timing[1]),
            double(self.rof2)?,
            Event::CoarsePower {
                channel: 1,
                power: self.power[2],
            },
            Event::Gradient(self.decode[usize::from(quadrature)]),
            delay(timing[2]),
        ]);
        events.extend(
            patterns
                .acquisition_decoupling(runtime, params)?
                .map(Event::AcquisitionProgram),
        );
        let tppi = ((d2 * self.plan.sweep + 0.5) as u32 % 2) * 2;
        Ok(Element {
            events,
            phase_code: phase_code(tppi),
            initial_phase: std::iter::once((43, tppi))
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .collect(),
            solid: None,
        })
    }
}

fn phase_code(tppi: u32) -> Vec<u32> {
    const RT2OP: u32 = 0xacd0_0065;
    const RT3OP: u32 = 0xacd0_0066;
    const TABLE: u32 = 0xacd0_0081;
    const GET: u32 = 0xacd0_007f;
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
    for &(index, register, phases) in tables {
        let len = phases.len() as u32;
        code.extend([TABLE, 0x4000_0000 | index, len, 0, 1, 0, 32, len + 7]);
        code.extend(phases);
        code.extend([GET, index, 46, register]);
    }
    code.extend([RT2OP, 20, PHASE_ZERO, 35]);
    for register in [47, 48] {
        code.extend([RT3OP, 30, PHASE_OPH, register, PHASE_OPH]);
    }
    code.extend([0xacd0_0067, tppi, 43]);
    for register in [31, PHASE_OPH] {
        code.extend([RT3OP, 30, register, 43, register]);
    }
    code
}
