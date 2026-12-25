// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CLOCK, Element, Event, Patterns, Scan,
    startup::{Rf, Startup},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};

struct Alarm {
    calibration: f64,
    limit: f64,
    time_constant: f64,
}

pub(super) fn check_cosy(
    params: &Parameters,
    globals: &Parameters,
    startup: &Startup,
    scan: Scan,
    elements: &[Element],
    patterns: &Patterns,
) -> Result<()> {
    let alarm = Alarm::from_site(globals, &startup.system, "rf1")?;
    let base_coarse = params.number("tpwr").context("Missing RF1 coarse power")?;
    let base_fine = params
        .number("tpwrf")
        .or_else(|| params.number("tpwrm"))
        .unwrap_or(4095.0)
        / 4095.0;
    let rf = &startup.channels[0];
    let initial_power = (rf.upper_coarse_power(base_coarse)?, base_fine);
    let mut energy = 0.0;
    let receiver = (startup.receiver.acquire + startup.receiver.alfa) as f64 / CLOCK;
    for (index, element) in elements.iter().enumerate() {
        let relaxation = element.events.iter().map(Event::seconds).sum::<f64>() + receiver;
        let observed = |energy| {
            alarm
                .scan_energy(
                    energy,
                    &element.events,
                    receiver,
                    initial_power,
                    rf,
                    patterns,
                )
                .with_context(|| format!("Check RF1 heat in COSY FID {}", index + 1))
        };
        let first_scan = observed(energy)?;
        if scan.nt == 1 {
            energy = first_scan;
        } else {
            // Each scan is affine in its entering energy. The first and last
            // scans therefore bound every intermediate pulse, including when
            // the thermal steady state is lower than the preceding FID.
            let exponent = -relaxation / alarm.time_constant;
            let source = first_scan - energy * exponent.exp();
            let previous = f64::from(scan.nt - 1) * exponent;
            let last_start =
                energy * previous.exp() + source * previous.exp_m1() / exponent.exp_m1();
            energy = observed(last_start)?;
        }
    }
    Ok(())
}

impl Alarm {
    fn from_site(globals: &Parameters, system: &Parameters, channel: &str) -> Result<Self> {
        // Defaults and power reference follow nvpsg/Console.cpp and RFController.cpp.
        let calibrated = |suffix, default| -> Result<f64> {
            let name = format!("{channel}{suffix}");
            // SYSTEMGLOBAL arrives first in the original PSG, then GLOBAL can override it.
            let source = if globals.values(&name).is_some() {
                globals
            } else {
                system
            };
            if source.values(&name).is_none() {
                return Ok(default);
            }
            let value = source
                .number(&name)
                .filter(|_| !source.is_string(&name))
                .with_context(|| format!("Invalid thermal parameter {name}"))?;
            ensure!(value > 0.0, "Thermal parameter {name} must be positive");
            Ok(value)
        };
        Ok(Self {
            calibration: calibrated("pcal", 2.0)?,
            limit: calibrated("elimit", 15.0)?,
            time_constant: calibrated("ptc", 10.0)?,
        })
    }

    fn cool(&self, energy: f64, seconds: f64) -> f64 {
        energy * (-seconds / self.time_constant).exp()
    }

    fn pulse_integral(&self, seconds: f64) -> f64 {
        if self.time_constant < 1000.0 {
            -self.time_constant * (-seconds / self.time_constant).exp_m1()
        } else {
            seconds
        }
    }

    fn scan_energy(
        &self,
        mut energy: f64,
        events: &[Event],
        receiver: f64,
        (mut coarse, mut fine): (f64, f64),
        rf: &Rf,
        patterns: &Patterns,
    ) -> Result<f64> {
        for event in events {
            match event {
                Event::CoarsePower { channel: 0, power } => {
                    energy = self.cool(energy, event.seconds());
                    coarse = rf.upper_coarse_power(*power)?;
                }
                Event::FinePower(word) => {
                    // Bound the unrounded request by the upper edge of the
                    // DAC word that was prepared for the firmware.
                    fine = f64::from((word + 1).min(65535)) / 65535.0;
                }
                Event::Pulse {
                    channel: 0,
                    width,
                    before,
                    after,
                    shape,
                    ..
                } => {
                    energy = self.cool(energy, *before as f64 / CLOCK);
                    let seconds = *width as f64 / CLOCK;
                    // Use the waveform peak so bursts cannot be hidden by its
                    // average, even with a fast configured thermal time constant.
                    let peak_square = shape.map_or(Ok(1.0), |wave| {
                        patterns.rf_peak_power_fraction_squared(0, wave)
                    })?;
                    let power = self.calibration
                        * 10.0_f64.powf((coarse - 47.0) / 10.0)
                        * fine.powi(2)
                        * peak_square;
                    let integral = self.pulse_integral(seconds);
                    energy = self.cool(energy, seconds) + power * integral;
                    ensure!(
                        energy <= self.limit,
                        "RF1 thermal energy {energy:.4} exceeds the site limit {:.4}",
                        self.limit
                    );
                    energy = self.cool(energy, *after as f64 / CLOCK);
                }
                Event::Delay(_) | Event::Gradient(_) | Event::CarrierOffset { channel: 0, .. } => {
                    energy = self.cool(energy, event.seconds());
                }
                _ => bail!("COSY preparation requires thermal verification for all RF events"),
            }
        }
        Ok(self.cool(energy, receiver))
    }
}
pub(super) fn check_three_channel_solids(
    params: &Parameters,
    globals: &Parameters,
    startup: &Startup,
    scan: Scan,
    elements: &[Element],
) -> Result<()> {
    let sequence = params
        .text("seqfil")
        .context("Missing three-channel solids sequence")?;
    for (channel, name) in startup.coarse_parameters().into_iter().enumerate() {
        let number = channel + 1;
        let alarm = Alarm::from_site(globals, &startup.system, &format!("rf{number}"))?;
        let requested = params
            .number(name)
            .with_context(|| format!("Missing RF{number} {name}"))?;
        let upper = elements
            .iter()
            .filter_map(|element| {
                element
                    .solid
                    .as_ref()?
                    .additional_coarse_power()
                    .map(|coarse| coarse[channel])
            })
            .fold(requested, f64::max);
        let coarse = startup.channels[channel].upper_coarse_power(upper)?;
        let full_power = alarm.calibration * 10.0_f64.powf((coarse - 47.0) / 10.0);
        let mut energy = 0.0;
        for (index, element) in elements.iter().enumerate() {
            let solid = element
                .solid
                .as_ref()
                .context("Missing three-channel solids scan")?;
            let (word, gate) = solid
                .three_channel_power()
                .context("Missing verified three-channel solids RF timing")?[channel];
            if gate == 0 {
                energy = alarm.cool(energy, solid.d1 as f64 / CLOCK * f64::from(scan.nt));
                continue;
            }
            let seconds = gate as f64 / CLOCK;
            let fine = f64::from((word + 1).min(65535)) / 65535.0;
            let heat = full_power * fine.powi(2) * alarm.pulse_integral(seconds);
            // Bound the peak by putting all transmission at the maximum fine
            // power into one contiguous window. Count only guaranteed D1
            // cooling between repetitions and carry the heat across FIDs.
            let cycle = -(solid.d1 as f64 / CLOCK + seconds) / alarm.time_constant;
            let first = energy * cycle.exp() + heat;
            let repeat = cycle * f64::from(scan.nt);
            energy = energy * repeat.exp() + heat * repeat.exp_m1() / cycle.exp_m1();
            let peak = first.max(energy);
            ensure!(
                first.is_finite() && energy.is_finite() && peak <= alarm.limit,
                "RF{number} thermal energy {peak:.4} exceeds the site limit {:.4} in {sequence} FID {}",
                alarm.limit,
                index + 1
            );
        }
    }
    Ok(())
}

// The three-RF Pbox sequence uses the generic timeline. Bound each physical
// channel at its largest commanded power for the total emitted RF duration.
pub(super) fn check_pbox_rf3(
    params: &Parameters,
    globals: &Parameters,
    startup: &Startup,
    scan: Scan,
    elements: &[Element],
) -> Result<()> {
    for (channel, name) in startup.coarse_parameters().into_iter().enumerate() {
        let number = channel + 1;
        let alarm = Alarm::from_site(globals, &startup.system, &format!("rf{number}"))?;
        let initial_coarse = params
            .number(name)
            .with_context(|| format!("Missing RF{number} {name}"))?;
        let mut energy = 0.0;
        for (index, element) in elements.iter().enumerate() {
            let mut coarse = initial_coarse;
            let mut fine = 0;
            let mut ticks = 0;
            let mut transmitting = false;
            for event in &element.events {
                if transmitting {
                    ticks += event.ticks();
                }
                match *event {
                    Event::CoarsePower {
                        channel: target,
                        power,
                    } if target == channel => {
                        coarse = coarse.max(power);
                    }
                    Event::FinePower(word) if channel == 0 => fine = fine.max(word),
                    Event::DecFinePower(word) if channel == 1 => fine = fine.max(word),
                    Event::ThirdFinePower(word) if channel == 2 => fine = fine.max(word),
                    Event::Pulse {
                        channel: target,
                        width,
                        ..
                    } if target == channel => ticks += width,
                    Event::ShapedPair(ref pair) => {
                        ticks += pair
                            .shapes
                            .get(channel)
                            .and_then(Option::as_ref)
                            .map_or(0, |shape| shape.ticks);
                    }
                    Event::ShapedTriplet(ref group) => {
                        ticks += group.shapes[channel]
                            .as_ref()
                            .map_or(0, |shape| shape.ticks);
                    }
                    Event::TransmitGate {
                        channel: target,
                        on,
                    } if target == channel => {
                        transmitting = on;
                    }
                    _ => {}
                }
            }
            ensure!(
                !transmitting,
                "400-MR Pbox RF{number} remains on after readout"
            );
            if ticks == 0 {
                energy = alarm.cool(energy, scan.d1 as f64 / CLOCK * f64::from(scan.nt));
                continue;
            }
            let seconds = ticks as f64 / CLOCK;
            let duty_cycle = -(scan.d1 as f64 / CLOCK + seconds) / alarm.time_constant;
            let repeat = duty_cycle * f64::from(scan.nt);
            let full_power = alarm.calibration
                * 10.0_f64
                    .powf((startup.channels[channel].upper_coarse_power(coarse)? - 47.0) / 10.0);
            let amplitude = f64::from((fine + 1).min(65535)) / 65535.0;
            let heat = full_power * amplitude.powi(2) * alarm.pulse_integral(seconds);
            let first = energy * duty_cycle.exp() + heat;
            energy = energy * repeat.exp() + heat * repeat.exp_m1() / duty_cycle.exp_m1();
            let peak = first.max(energy);
            ensure!(
                first.is_finite() && energy.is_finite() && peak <= alarm.limit,
                "RF{number} thermal energy {peak:.4} exceeds the site limit {:.4} in pboxonepul FID {}",
                alarm.limit,
                index + 1
            );
        }
    }
    Ok(())
}
