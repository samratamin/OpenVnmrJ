// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Long-range gHMBC transfer, low-pass J filter and S6 refocusing.
use super::{
    Event, Gradient, Heteronuclear, PHASE_OPH, PHASE_ZERO, Patterns, RT2OP, RT3OP,
    append_phase_tables, delay_ticks, hsqcad,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::{f64::consts::PI, path::Path};

pub(super) struct Hmbc {
    transfer: f64,
    settle: f64,
    gradients: [[Gradient; 2]; 2],
    j_filter: Option<Filter>,
    refocusing_width: f64,
    refocusing_power: f64,
    reference_shape: Option<String>,
}

struct Filter {
    intervals: [f64; 2],
    gradients: [Gradient; 3],
}

impl Hmbc {
    pub(super) fn read(params: &Parameters, adiabatic: bool) -> Result<Self> {
        let bounded = |name, lo, hi| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR gHMBC {name}"))?;
            ensure!(
                (lo..=hi).contains(&value),
                "400-MR gHMBC {name} outside {lo}–{hi}"
            );
            Ok(value)
        };
        let gradient = |level, width| {
            Gradient::rectangular(level, width)?.context("400-MR gHMBC gradient is too short")
        };
        let gt = bounded("gtE", 2.4e-6, 1.0)?;
        let level = bounded("gzlvlE", -2047.5, 2047.5)?;
        let ratio = bounded("EDratio", -1000.0, 1000.0)?;
        ensure!(ratio != -1.0, "400-MR gHMBC EDratio cannot be -1");
        let scaled = level * (ratio - 1.0) / (ratio + 1.0);
        let j_filter = if params
            .text("jfilter")
            .is_some_and(|s| s.starts_with(['y', 'Y']))
        {
            let minimum = bounded("j1min", 10.0, 500.0)?;
            let maximum = bounded("j1max", minimum, 500.0)?;
            let width = bounded("gt0", 2.4e-6, 1.0)?;
            let first = 0.5 / (minimum + 0.146 * (maximum - minimum));
            let second = 0.5 / (maximum - 0.146 * (maximum - minimum));
            ensure!(
                width <= second,
                "400-MR gHMBC gt0 exceeds the available J filter delays"
            );
            let level = bounded("gzlvl0", -2047.5, 2047.5)?;
            Some(Filter {
                intervals: [first - width, second - width],
                gradients: [
                    gradient(level / 2.0, width)?,
                    gradient(-level / 3.0, width)?,
                    gradient(-level / 6.0, width)?,
                ],
            })
        } else {
            None
        };
        let (name, lower, upper, power, reference_shape) = if adiabatic {
            let name = params
                .text("pwx180ad")
                .filter(|shape| !shape.is_empty())
                .context("Missing 400-MR gHMBCAD pwx180ad")?;
            ("pwx180", 1.0, 100_000.0, "pwxlvl180", Some(name.to_owned()))
        } else {
            ("pwxS6", 1.2, 26.0, "pwxlvlS6", None)
        };
        let refocusing_width = if params.is_pulse(name) {
            bounded(name, lower, upper)? * 1e-6
        } else {
            bounded(name, lower * 1e-6, upper * 1e-6)?
        };
        Ok(Self {
            transfer: 0.5 / bounded("jnxh", 0.1, 500.0)?,
            settle: bounded("gstab", 0.0, 1.0)?,
            gradients: [
                [gradient(level, gt)?, gradient(-scaled, gt)?],
                [gradient(-scaled, gt)?, gradient(level, gt)?],
            ],
            j_filter,
            refocusing_width,
            refocusing_power: bounded(power, -16.0, 63.0)?,
            reference_shape,
        })
    }

    pub(super) fn append(
        &self,
        scan: &Heteronuclear,
        events: &mut Vec<Event>,
        runtime: &Path,
        patterns: &mut Patterns,
        (d2, quadrature): (f64, bool),
    ) -> Result<()> {
        let delay = |seconds| Event::Delay(delay_ticks(seconds));
        let dec = |width, phase, pre, post| scan.pair([0.0, width], [PHASE_ZERO, phase], pre, post);
        let rf2_power = |power| Event::CoarsePower { channel: 1, power };
        if let Some(filter) = &self.j_filter {
            for (gradient, interval) in filter.gradients.into_iter().zip(filter.intervals) {
                events.extend([
                    Event::Gradient(gradient),
                    delay(interval),
                    dec(scan.decoupler_width, PHASE_ZERO, scan.rof1, scan.rof1)?,
                ]);
            }
            events.extend([Event::Gradient(filter.gradients[2]), delay(self.settle)]);
        }
        events.extend([
            delay(self.transfer),
            dec(scan.decoupler_width, 32, scan.rof1, scan.rof1)?,
            delay(d2 / 2.0),
            scan.pulse(2.0 * scan.observe_width, 33, scan.rof1, scan.rof1),
            delay(d2 / 2.0),
            rf2_power(self.refocusing_power),
        ]);
        let [before, after] = self.gradients[usize::from(quadrature)];
        let mut refocus = |timeline: &mut Vec<Event>| -> Result<()> {
            if let Some(name) = &self.reference_shape {
                timeline.push(hsqcad::refocus(
                    scan,
                    runtime,
                    patterns,
                    name,
                    self.refocusing_width,
                )?);
                return Ok(());
            }
            for (index, degrees) in [158.0, 171.2, 342.8, 145.5, 81.2, 85.3]
                .into_iter()
                .enumerate()
            {
                let pre = if index == 0 { scan.rof1 } else { 2e-6 };
                let post = if index == 5 { scan.rof1 } else { 2e-6 };
                timeline.push(dec(
                    degrees * self.refocusing_width / 90.0,
                    if index % 2 == 0 { PHASE_ZERO } else { 28 },
                    pre,
                    post,
                )?);
            }
            Ok(())
        };
        refocus(events)?;
        events.extend([
            delay(2.0 * scan.observe_width + 4.0 * scan.rof1 + 4.0 * scan.decoupler_width / PI),
            Event::Gradient(before),
            delay(self.settle),
        ]);
        refocus(events)?;
        events.extend([
            Event::Gradient(after),
            rf2_power(scan.power[1]),
            delay(self.settle),
            dec(scan.decoupler_width, 34, scan.rof1, scan.rof2)?,
            rf2_power(scan.power[2]),
        ]);
        Ok(())
    }

    pub(super) fn phase_code(&self, tppi: u32) -> Vec<u32> {
        let mut code = Vec::new();
        for (source, target) in [(2, 46), (PHASE_ZERO, 47), (PHASE_ZERO, 48)] {
            code.extend([RT2OP, 20, source, target]);
        }
        let mut tables: [(u32, u32, &[u32]); 6] = [
            (0, 30, &[0]),
            (1, 31, &[0]),
            (3, 33, &[0]),
            (4, 34, &[0, 0, 2, 2]),
            (2, 32, &[0, 2]),
            (5, PHASE_OPH, &[0, 2, 2, 0]),
        ];
        if self.reference_shape.is_some() {
            tables[2..=4].rotate_right(1);
        }
        append_phase_tables(&mut code, &tables);
        for purge in [47, 48] {
            code.extend([RT3OP, 30, PHASE_OPH, purge, PHASE_OPH]);
        }
        code.extend([0xacd0_0067, tppi, 39]);
        for phase in [32, PHASE_OPH] {
            code.extend([RT3OP, 30, phase, 39, phase]);
        }
        code
    }
}
