// Hard relaxation presaturation as used by Chempack's satpulse().
use super::{Event, Scan, delay_ticks, roesy::hard_pulse};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) struct Presaturation {
    delay: u64,
    width: u64,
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
        for flag in ["slpsat", "prgflg"] {
            ensure!(
                !params
                    .text(flag)
                    .is_some_and(|value| value.starts_with(['y', 'Y'])),
                "400-MR shaped presaturation or purge is unsupported when {flag} is enabled"
            );
        }
        let read = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing presaturation {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR presaturation {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let width = read("satdly", 0.0, 600.0)?;
        let d1 = read("d1", 0.0, 600.0)?;
        let width_ticks = delay_ticks(width);
        ensure!(
            width_ticks == 0 || width_ticks >= 4,
            "400-MR satdly must be at least four ticks"
        );
        Ok(Some(Self {
            delay: delay_ticks((d1 - width).max(0.02)),
            width: width_ticks,
            power: read("satpwr", -16.0, 63.0)?,
            offset: read("satfrq", -200_000.0, 200_000.0)?,
            carrier: params.number("tof").unwrap_or_default(),
        }))
    }

    pub(super) fn append(
        &self,
        events: &mut Vec<Event>,
        scan: Scan,
        observe_power: f64,
        phase: u32,
    ) {
        let power = |power| Event::CoarsePower { channel: 0, power };
        events.extend([Event::Delay(self.delay), power(self.power)]);
        if self.offset != self.carrier {
            events.push(Event::CarrierOffset {
                channel: 0,
                offset: self.offset,
            });
        }
        if self.width > 0 {
            events.push(hard_pulse(self.width, phase, scan.rof1, scan.rof1));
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
