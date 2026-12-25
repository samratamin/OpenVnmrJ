// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Hard presaturation as used by Chempack's satpulse().
use super::{Event, Scan, delay_ticks, roesy::hard_pulse};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct Presaturation {
    delay: u64,
    width: u64,
    saturation: Saturation,
}

pub(super) struct Saturation {
    power: f64,
    offset: f64,
    carrier: f64,
}

impl Presaturation {
    pub(super) fn read(params: &Parameters) -> Result<Option<Self>> {
        if !params
            .text("satmode")
            .is_some_and(|mode| mode.starts_with('y'))
        {
            return Ok(None);
        }
        ensure!(
            !params
                .text("prgflg")
                .is_some_and(|value| value.starts_with(['y', 'Y'])),
            "400-MR presaturation purge is unsupported when prgflg is enabled"
        );
        let width = read(params, "satdly", 0.0, 600.0)?;
        let d1 = read(params, "d1", 0.0, 600.0)?;
        let width_ticks = delay_ticks(width);
        ensure!(
            width_ticks == 0 || width_ticks >= 4,
            "400-MR satdly must be at least four ticks"
        );
        Ok(Some(Self {
            delay: delay_ticks((d1 - width).max(0.02)),
            width: width_ticks,
            saturation: Saturation::read(params)?,
        }))
    }

    pub(super) fn append(&self, events: &mut Vec<Event>, scan: Scan, power: f64, phase: u32) {
        events.push(Event::Delay(self.delay));
        self.saturation
            .append(events, scan, self.width, power, phase);
    }
}

impl Saturation {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            !params
                .text("slpsat")
                .is_some_and(|value| value.starts_with(['y', 'Y'])),
            "400-MR shaped presaturation is unsupported when slpsat is enabled"
        );
        Ok(Self {
            power: read(params, "satpwr", -16.0, 63.0)?,
            offset: read(params, "satfrq", -200_000.0, 200_000.0)?,
            carrier: params.number("tof").unwrap_or_default(),
        })
    }

    pub(super) fn append(
        &self,
        events: &mut Vec<Event>,
        scan: Scan,
        width: u64,
        observe_power: f64,
        phase: u32,
    ) {
        let power = |power| Event::CoarsePower { channel: 0, power };
        events.push(power(self.power));
        if self.offset != self.carrier {
            events.push(Event::CarrierOffset {
                channel: 0,
                offset: self.offset,
            });
        }
        if width > 0 {
            events.push(hard_pulse(width, phase, scan.rof1, scan.rof1));
        }
        if self.offset != self.carrier {
            events.push(Event::CarrierOffset {
                channel: 0,
                offset: self.carrier,
            });
        }
        events.push(power(observe_power));
    }
}

fn read(params: &Parameters, name: &str, low: f64, high: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing presaturation {name}"))?;
    ensure!(
        (low..=high).contains(&value),
        "400-MR presaturation {name} is outside {low}–{high}"
    );
    Ok(value)
}
