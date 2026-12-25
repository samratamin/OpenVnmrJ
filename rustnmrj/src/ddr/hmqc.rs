// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Multiple-quantum transfer from psglib/HMQC.c and gHMQC.c.
use super::{
    Event, Heteronuclear, PHASE_OPH, PHASE_ZERO, RT1OP, RT2OP, RT3OP, append_phase_tables,
    delay_ticks,
};
use anyhow::Result;
use std::f64::consts::PI;

impl Heteronuclear {
    pub(super) fn append_hmqc(
        &self,
        events: &mut Vec<Event>,
        d2: f64,
        quadrature: bool,
    ) -> Result<()> {
        let delay = |seconds: f64| Event::Delay(delay_ticks(seconds.max(0.0)));
        let pw = self.observe_width;
        let pwx = self.decoupler_width;
        let dec = |width, phase, before, after| {
            self.pair([0.0, width], [PHASE_ZERO, phase], before, after)
        };
        let readout_power = Event::CoarsePower {
            channel: 1,
            power: self.power[2],
        };
        events.push(delay(self.tau - 2.0 * self.rof1 - 2.0 * pw / PI));
        if let Some(selection) = &self.selection {
            let half_gradient = selection.duration / 2.0;
            let gstab = selection.stabilization;
            let transfer = half_gradient + 2.0 * gstab - 2.0 * pwx / PI - pwx - 1e-6 - self.rof1;
            let before_echo = gstab - self.rof1 - pw;
            events.extend([
                dec(pwx, 30, self.rof1, 1e-6)?,
                delay(transfer),
                dec(2.0 * pwx, 33, self.rof1, 1e-6)?,
                delay(gstab - pwx - 1e-6),
                Event::Gradient(selection.evolution),
                delay(before_echo),
                delay(d2 / 2.0),
                self.pulse(2.0 * pw, PHASE_ZERO, self.rof1, self.rof1),
                delay(d2 / 2.0),
                delay(before_echo),
                Event::Gradient(selection.evolution),
                delay(gstab - pwx - self.rof1),
                dec(2.0 * pwx, PHASE_ZERO, self.rof1, 1e-6)?,
                delay(transfer),
                dec(pwx, 31, self.rof1, self.rof2)?,
                readout_power,
                delay(gstab),
                Event::Gradient(selection.decode[usize::from(quadrature)]),
                delay(self.tau - half_gradient - gstab),
            ]);
        } else {
            let half_evolution = delay(d2 / 2.0 - pw - 3e-6 - 2.0 * pwx / PI);
            events.extend([
                dec(pwx, 32, self.rof1, 1e-6)?,
                half_evolution,
                self.pulse(2.0 * pw, 33, 2e-6, 2e-6),
                delay(d2 / 2.0 - pw - 3e-6 - 2.0 * pwx / PI),
                dec(pwx, 34, 1e-6, self.rof2)?,
                readout_power,
                delay(self.tau),
            ]);
        }
        Ok(())
    }
}

pub(super) fn phase_code(tppi: u32, quadrature: bool, selected: bool) -> (usize, Vec<u32>) {
    const INIT: u32 = 0xacd0_0067;
    let register = if selected { 39 } else { 43 };
    let mut code = Vec::new();
    if !selected {
        code.extend([INIT, tppi, register]);
    }
    for (src, dst) in [(2, 46), (PHASE_ZERO, 47), (PHASE_ZERO, 48)] {
        code.extend([RT2OP, 20, src, dst]);
    }
    if selected {
        code.extend([RT2OP, 20, PHASE_ZERO, 33]);
        append_phase_tables(
            &mut code,
            &[
                (0, 30, &[0, 2]),
                (1, 31, &[0, 0, 2, 2]),
                (2, PHASE_OPH, &[0, 2, 2, 0]),
            ],
        );
        code.extend([RT2OP, 20, PHASE_ZERO, 35]);
    } else {
        append_phase_tables(
            &mut code,
            &[
                (0, 30, &[0, 0, 0, 0, 2, 2, 2, 2]),
                (3, 33, &[0]),
                (4, 34, &[0, 0, 2, 2]),
                (2, 32, &[0, 2]),
                (1, PHASE_OPH, &[0, 2, 2, 0, 2, 0, 0, 2]),
            ],
        );
    }
    for purge_phase in [47, 48] {
        code.extend([RT3OP, 30, PHASE_OPH, purge_phase, PHASE_OPH]);
    }
    if selected {
        code.extend([INIT, tppi, register]);
        for phase in [30, 33, PHASE_OPH] {
            code.extend([RT3OP, 30, phase, register, phase]);
        }
    } else {
        if quadrature {
            code.extend([RT1OP, 2, 32]);
        }
        for phase in [32, PHASE_OPH] {
            code.extend([RT3OP, 30, register, phase, phase]);
        }
    }
    (register as usize, code)
}
