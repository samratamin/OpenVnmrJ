// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Shared liquid-sequence CPMG block from nvpsg/chempack.h.
use super::{Event, HardwareLoop, RTINIT, delay_ticks};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct Cpmg {
    count: u32,
    recovery: u64,
    gap: u64,
    pulse: u64,
    power: f64,
}

impl Cpmg {
    const COUNT: u32 = 44; // v15

    pub fn read(params: &Parameters) -> Result<Option<Self>> {
        match params.text("cpmgflg") {
            None | Some("n") => return Ok(None),
            Some("y") => {}
            _ => anyhow::bail!("Use cpmgflg='y' or 'n' for 400-MR CPMG"),
        }
        let bounded = |name, lo, hi| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR CPMG {name}"))?;
            ensure!(
                (lo..=hi).contains(&value),
                "400-MR CPMG {name} is outside {lo}–{hi}"
            );
            Ok(value)
        };
        let width = if params.is_pulse("cpmgpw") {
            bounded("cpmgpw", 1.0, 100.0)? * 1e-6
        } else {
            bounded("cpmgpw", 1e-6, 100e-6)?
        };
        let recovery = bounded("rof2", 0.0, 100.0)? * 1e-6;
        let loop_time = bounded("cpmglt", 1e-6, 600.0)?;
        let burst = bounded("cpmgbt", 1e-6, 600.0)?;
        let count = ((burst / (2.0 * loop_time) / 2.0 + 0.5).floor() * 2.0) as u32;
        ensure!(
            count > 0 && loop_time >= recovery + width / 2.0,
            "400-MR CPMG needs a positive echo count and room for pulse and receiver recovery"
        );
        Ok(Some(Self {
            count,
            recovery: delay_ticks(recovery),
            gap: delay_ticks(loop_time - width / 2.0 - recovery),
            pulse: delay_ticks(width),
            power: bounded("tpwr", -16.0, 63.0)?,
        }))
    }

    pub fn initial_phase(&self) -> (usize, u32) {
        (Self::COUNT as usize, self.count)
    }

    pub fn append(&self, events: &mut Vec<Event>, phase: u32) {
        let power = || Event::CoarsePower {
            channel: 0,
            power: self.power,
        };
        events.extend([
            Event::PhaseCode(vec![
                RTINIT,
                self.count,
                Self::COUNT,
                0xacd0_0065,
                21,
                phase,
                phase,
                0xacd0_0064,
                2,
                phase,
            ]),
            power(),
            Event::Loop(HardwareLoop {
                count: Self::COUNT,
                counter: 94,
                repetitions: [self.count; 2],
                body_ticks: 2 * self.gap + 2 * self.recovery + self.pulse,
                body: vec![
                    Event::Delay(self.gap),
                    Event::Pulse {
                        channel: 0,
                        width: self.pulse,
                        before: self.recovery,
                        after: self.recovery,
                        phase,
                        table: None,
                        shape: None,
                    },
                    Event::Delay(self.gap),
                ],
            }),
            power(),
        ]);
    }
}
