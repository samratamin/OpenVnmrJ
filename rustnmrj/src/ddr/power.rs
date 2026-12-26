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

    fn bounded_scan_energy(
        &self,
        energy: f64,
        leading_cooling: f64,
        on_window: [f64; 2],
        scans: u32,
        power: f64,
    ) -> (f64, f64) {
        let [minimum_on, maximum_on] = on_window;
        let decay = -(leading_cooling + minimum_on) / self.time_constant;
        let heat = power * self.pulse_integral(maximum_on);
        if decay == 0.0 {
            return (energy + heat, energy + heat * f64::from(scans));
        }
        let repeated = decay * f64::from(scans);
        let first = energy * decay.exp() + heat;
        let last = energy * repeated.exp() + heat * repeated.exp_m1() / decay.exp_m1();
        (first, last)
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

// For the custom RF3 path, conservatively combine all emitted RF
// time at the largest power in each element. Only explicit leading delay
// events cool the channel before a scan. Saved d1 does not imply a delay.
pub(super) fn check_custom_rf3(
    params: &Parameters,
    globals: &Parameters,
    startup: &Startup,
    scan: Scan,
    elements: &[Element],
    patterns: &Patterns,
) -> Result<()> {
    for (channel, (rf, coarse_name)) in startup
        .channels
        .iter()
        .zip(startup.coarse_parameters())
        .enumerate()
    {
        let number = channel + 1;
        let alarm = Alarm::from_site(globals, &startup.system, &format!("rf{number}"))?;
        let initial_coarse = params
            .number(coarse_name)
            .with_context(|| format!("Missing RF{number} {coarse_name}"))?;
        let initial_coarse = rf.upper_coarse_power(initial_coarse)?;
        let mut energy = 0.0;
        for (index, element) in elements.iter().enumerate() {
            let mut maximum_coarse = initial_coarse;
            let mut maximum_fine = rf.initial_fine_word();
            let mut transmitting = false;
            let mut program_state_ticks = None;
            let mut adc_decoupling = false;
            let mut emitted = false;
            let mut on_ticks = 0;
            let mut uncertain_ticks = 0;
            let mut peak_fraction_squared = 1.0_f64;
            let mut cooling_ticks = 0;
            for event in &element.events {
                if transmitting || program_state_ticks.is_some() {
                    on_ticks += event.ticks();
                }
                match *event {
                    Event::CoarsePower {
                        channel: target,
                        power,
                    } if target == channel => {
                        maximum_coarse = maximum_coarse.max(rf.upper_coarse_power(power)?);
                    }
                    Event::FinePower(word) if channel == 0 => maximum_fine = maximum_fine.max(word),
                    Event::DecFinePower(word) if channel == 1 => {
                        maximum_fine = maximum_fine.max(word)
                    }
                    Event::ThirdFinePower(word) if channel == 2 => {
                        maximum_fine = maximum_fine.max(word)
                    }
                    Event::Pulse {
                        channel: target,
                        width,
                        shape,
                        ..
                    } if target == channel => {
                        if let Some(playback) = shape {
                            peak_fraction_squared = peak_fraction_squared
                                .max(patterns.rf_peak_power_fraction_squared(channel, playback)?);
                        }
                        on_ticks += width;
                        emitted = true;
                    }
                    Event::ProgramStart {
                        channel: target,
                        waveform,
                    } if target == channel => {
                        program_state_ticks = Some(u64::from(waveform.state_ticks));
                        emitted = true;
                    }
                    Event::AcquisitionProgram {
                        channel: target,
                        waveform,
                    } if target == channel => {
                        program_state_ticks = Some(u64::from(waveform.state_ticks));
                        adc_decoupling = true;
                        emitted = true;
                    }
                    Event::ProgramStop(target) if target == channel => {
                        // Bound the trailing firmware state as fully on.
                        let extra = program_state_ticks
                            .take()
                            .context("Programmable RF stopped without a heat record")?;
                        on_ticks += extra;
                        uncertain_ticks += extra;
                        // STOPEND includes the firmware idle gate even when
                        // the source's earlier TX-off was suppressed.
                        transmitting = false;
                    }
                    Event::PulseTriplet(ref group) => {
                        let width = group.widths[channel];
                        on_ticks += width;
                        emitted |= width > 0;
                    }
                    Event::ShapedTriplet(ref group) => {
                        if let Some(playback) = group.shapes[channel] {
                            on_ticks += playback.ticks;
                            peak_fraction_squared = peak_fraction_squared
                                .max(patterns.rf_peak_power_fraction_squared(channel, playback)?);
                            emitted = true;
                        }
                    }
                    Event::TransmitGate {
                        channel: target,
                        on,
                    } if target == channel => {
                        transmitting = on;
                        emitted |= on;
                    }
                    Event::Loop(ref loop_) => {
                        let pulse_ticks: u64 = loop_
                            .body
                            .iter()
                            .filter_map(|event| match event {
                                Event::Pulse {
                                    channel: target,
                                    width,
                                    ..
                                } if *target == channel => Some(*width),
                                _ => None,
                            })
                            .sum();
                        // The validated body cannot change power or start a program.
                        // Accumulate every repeated pulse before crediting any later cooling.
                        let [minimum, maximum] = loop_.repetitions;
                        on_ticks += pulse_ticks * u64::from(maximum);
                        uncertain_ticks += pulse_ticks * u64::from(maximum - minimum);
                        emitted |= pulse_ticks > 0;
                    }
                    Event::Delay(ticks) if !emitted => cooling_ticks += ticks,
                    _ => {}
                }
            }
            if adc_decoupling {
                let extra = program_state_ticks
                    .take()
                    .context("Missing RF3 readout heat record")?;
                on_ticks += startup.receiver.acquire + startup.receiver.alfa + extra;
                uncertain_ticks += extra;
            }
            ensure!(
                !transmitting && program_state_ticks.is_none(),
                "Custom RF{number} gate remains open at the end of a scan"
            );
            let cooling = cooling_ticks as f64 / CLOCK;
            if on_ticks == 0 {
                energy = alarm.cool(energy, cooling * f64::from(scan.nt));
                continue;
            }
            // The longest window bounds input heat. Using it for decay
            // could underestimate inherited heat when the actual RF window
            // is shorter or the optional trailing waveform state is skipped.
            let on_window =
                [on_ticks - uncertain_ticks, on_ticks].map(|ticks| ticks as f64 / CLOCK);
            let amplitude = f64::from((maximum_fine + 1).min(65535)) / 65535.0;
            let power = alarm.calibration
                * 10.0_f64.powf((maximum_coarse - 47.0) / 10.0)
                * amplitude.powi(2)
                * peak_fraction_squared;
            let (first, last) =
                alarm.bounded_scan_energy(energy, cooling, on_window, scan.nt, power);
            energy = last;
            let peak = first.max(energy);
            ensure!(
                first.is_finite() && energy.is_finite() && peak <= alarm.limit,
                "RF{number} thermal energy {peak:.4} exceeds the site limit {:.4} in custom PSG FID {}",
                alarm.limit,
                index + 1
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod rf3_runtime_heat_tests {
    use super::Alarm;

    #[test]
    fn variable_windows_cannot_hide_heat_carried_to_later_fids() {
        let alarm = Alarm {
            calibration: 1.0,
            limit: 1.0,
            time_constant: 1.0,
        };
        let (_, previous) = alarm.bounded_scan_energy(0.0, 0.0, [0.5, 0.5], 1, 2.0);
        let (_, shortest) = alarm.bounded_scan_energy(previous, 0.0, [0.1, 0.1], 1, 0.1);
        let (_, longest) = alarm.bounded_scan_energy(previous, 0.0, [1.0, 1.0], 1, 0.1);
        let (_, inherited_bound) = alarm.bounded_scan_energy(previous, 0.0, [0.1, 1.0], 1, 0.1);
        assert!(inherited_bound >= shortest && shortest > longest);
        let (understated, _) = alarm.bounded_scan_energy(longest, 0.0, [0.3, 0.3], 1, 2.0);
        let (actual, _) = alarm.bounded_scan_energy(shortest, 0.0, [0.3, 0.3], 1, 2.0);
        let (proven, _) = alarm.bounded_scan_energy(inherited_bound, 0.0, [0.3, 0.3], 1, 2.0);
        let limit = 0.9;
        assert!(understated < limit && actual > limit && proven >= actual);
    }
}
