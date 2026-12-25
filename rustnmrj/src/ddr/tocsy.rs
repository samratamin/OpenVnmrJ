// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// States-TPPI TOCSY and zTOCSY, using the spin trains from nvpsg/chempack.h.
use super::Presaturation;
use super::roesy::{Flipback, hard_pulse, spinlock_phases};
use super::{
    Cpmg, Element, Event, Gradient, HardwareLoop, Indirect, PHASE_OPH, PHASE_ZERO, Patterns,
    RTINIT, Scan, Wet4, delay_ticks,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(in crate::ddr::acquisition::timing) struct Tocsy {
    pub(super) plan: Indirect,
    mixing: Option<Mixing>,
    variant: Variant,
    preparation: Option<Option<Gradient>>,
    observe_power: f64,
    spin_power: f64,
    correction: f64,
    wet: Option<Wet4>,
    presaturation: Option<Presaturation>,
    cpmg: Option<Cpmg>,
}

enum Variant {
    Tocsy {
        zfilt: bool,
        filter: Option<ZFilter>,
        flip_phase: u32,
        trim: u64,
        tail: u64,
    },
    ZeroQuantum {
        cleaning: [GradientPulse; 2],
        filters: Option<[ZeroQuantum; 2]>,
    },
}

struct ZFilter {
    gradient: GradientPulse,
    flipback: Option<Flipback>,
}

struct GradientPulse {
    pulse: Option<Gradient>,
    settle: u64,
}

struct ZeroQuantum {
    level: u32,
    name: String,
    width: f64,
    power: f64,
}

struct Mixing {
    cycles: Option<u32>,
    body: Vec<SpinEvent>,
    ticks: u64,
}

#[derive(Clone, Copy)]
enum SpinEvent {
    Phase(u32),
    Gate(bool),
    Delay(u64),
}

impl Tocsy {
    pub(super) fn read(params: &Parameters, zero_quantum: bool) -> Result<Self> {
        let flag = |name| {
            params
                .text(name)
                .is_some_and(|value| value.starts_with(['y', 'Y']))
        };
        let bounded = |name: &str, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing TOCSY {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR TOCSY {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let seconds = |name: &str, lo: f64, hi: f64| {
            if params.is_pulse(name) {
                bounded(name, lo * 1e6, hi * 1e6).map(|value| value * 1e-6)
            } else {
                bounded(name, lo, hi)
            }
        };
        let gradient = |level, width, settle: f64| -> Result<GradientPulse> {
            let width = bounded(width, 0.0, 1.0)?;
            Ok(GradientPulse {
                pulse: Gradient::rectangular(bounded(level, -2047.5, 2047.5)?, width)?,
                settle: delay_ticks(width * settle),
            })
        };
        let sspul = flag("sspul");
        let pfg = flag("PFGflg");
        ensure!(
            !sspul || pfg,
            "400-MR TOCSY steady-state preparation requires enabled PFG"
        );
        let mix = bounded("mixT", 0.0, 1.0)?;
        let width = seconds("slpwT", 0.3e-6, 0.01)?;
        let spin = params.text("slpatT").context("Missing TOCSY slpatT")?;
        let mixing = Mixing::read(spin, mix, width)?;
        let pw = bounded("pw", 1.0, 50.0)? * 1e-6;
        let rof1 = bounded("rof1", 0.0, 100.0)? * 1e-6;
        let rof2 = bounded("rof2", 0.0, 100.0)? * 1e-6;
        let (variant, correction, trim_duty) = if zero_quantum {
            let zq = |index: u32| -> Result<_> {
                let width = format!("zqfpw{index}");
                let pattern = format!("zqfpat{index}");
                let name = params
                    .text(&pattern)
                    .with_context(|| format!("Missing TOCSY {pattern}"))?;
                Ok(ZeroQuantum {
                    level: Gradient::encode(bounded(&format!("gzlvlzq{index}"), -2047.5, 2047.5)?)?,
                    name: name.to_owned(),
                    width: seconds(&width, 1e-6, 1.0)?,
                    power: bounded(&format!("zqfpwr{index}"), -16.0, 63.0)?,
                })
            };
            let filters = (mix > 0.0 && flag("Gzqfilt"))
                .then(|| -> Result<_> { Ok([zq(1)?, zq(2)?]) })
                .transpose()?;
            let cleaning = [
                gradient("gzlvl1", "gt1", 1.0)?,
                gradient("gzlvl2", "gt2", 1.0)?,
            ];
            (
                Variant::ZeroQuantum { cleaning, filters },
                4e-6 + 4.0 * pw / std::f64::consts::PI,
                0.0,
            )
        } else {
            let zfilt = flag("zfilt");
            let filter = (zfilt && pfg)
                .then(|| -> Result<_> {
                    Ok(ZFilter {
                        gradient: gradient("gzlvlz", "gtz", 1.0 / 3.0)?,
                        flipback: flag("flipback")
                            .then(|| Flipback::read(params, &bounded))
                            .transpose()?,
                    })
                })
                .transpose()?;
            let flip_phase = bounded("zfphinc", -540.0, 180.0)? + 180.0;
            let flip_phase = (if flip_phase < 0.0 {
                flip_phase + 360.0
            } else {
                flip_phase
            })
            .round() as u32;
            let trim = seconds("trim", 0.0, 0.1)?;
            let correction = 2.0 * pw / std::f64::consts::PI;
            (
                Variant::Tocsy {
                    zfilt,
                    filter,
                    flip_phase,
                    trim: delay_ticks(trim),
                    tail: delay_ticks(rof2 + correction),
                },
                rof1 + correction,
                if mix > 0.0 { trim } else { 0.0 },
            )
        };
        ensure!(
            mix + trim_duty <= bounded("d1", 0.0, 600.0)? / 9.0,
            "400-MR TOCSY mixing and trim exceed 10% RF duty"
        );
        Ok(Self {
            plan: Indirect::saved(params, false)?,
            mixing,
            variant,
            preparation: sspul
                .then(|| gradient("hsglvl", "hsgt", 0.0).map(|value| value.pulse))
                .transpose()?,
            observe_power: bounded("tpwr", -16.0, 63.0)?,
            spin_power: bounded("slpwrT", -16.0, 63.0)?,
            correction,
            presaturation: Presaturation::read(params)?,
            wet: flag("wet").then(|| Wet4::read(params)).transpose()?,
            cpmg: Cpmg::read(params)?,
        })
    }

    pub(super) fn element(
        &self,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        index: u32,
        quadrature: bool,
    ) -> Result<Element> {
        let pulse = |phase, before, after| hard_pulse(scan.pw, phase, before, after);
        let delay = |seconds| Event::Delay(delay_ticks(seconds));
        let d2 = self.plan.delay(index);
        let tppi = ((d2 * self.plan.sweep + 0.5) as u32 % 2) * 2;
        let zero_quantum = matches!(self.variant, Variant::ZeroQuantum { .. });
        ensure!(
            d2 == 0.0 || d2 >= self.correction,
            "400-MR TOCSY evolution is shorter than the pulse correction"
        );
        let mut events = vec![power(self.observe_power), delay(50e-6)];
        if let Some(gradient) = self.preparation {
            events.extend(gradient.map(Event::Gradient));
            events.push(pulse(PHASE_ZERO, scan.rof1, scan.rof1));
            events.extend(gradient.map(Event::Gradient));
        }
        if let Some(presaturation) = &self.presaturation {
            presaturation.append(&mut events, scan, self.observe_power, 35);
        } else {
            events.push(Event::Delay(scan.d1));
        }
        if let Some(wet) = &self.wet {
            wet.append(&mut events, runtime, patterns, self.observe_power)?;
        }
        let after = if self.cpmg.is_some() {
            0
        } else if zero_quantum {
            160
        } else {
            scan.rof1
        };
        events.push(pulse(30, scan.rof1, after));
        if let Some(cpmg) = &self.cpmg {
            cpmg.append(&mut events, 30);
        }
        let evolution = delay((d2 - self.correction).max(0.0));
        match &self.variant {
            Variant::Tocsy {
                filter, trim, tail, ..
            } => {
                events.extend([power(self.spin_power), phase(42), evolution]);
                if let Some(mixing) = &self.mixing {
                    if *trim > 0 {
                        events.push(hard_pulse(*trim, 42, 0, 0));
                    }
                    mixing.append(&mut events);
                }
                if let Some(filter) = filter {
                    events.extend([power(self.observe_power), pulse(36, 80, scan.rof1)]);
                    filter.gradient.append(&mut events);
                    if let Some(flipback) = &filter.flipback {
                        flipback.append(
                            &mut events,
                            scan,
                            runtime,
                            patterns,
                            self.observe_power,
                        )?;
                    }
                    events.push(pulse(37, scan.rof1, scan.rof2));
                } else {
                    events.push(Event::Delay(*tail));
                }
            }
            Variant::ZeroQuantum { cleaning, filters } => {
                events.extend([evolution, pulse(36, 160, scan.rof1)]);
                if let Some(mixing) = &self.mixing {
                    if let Some(filters) = filters {
                        filters[0].append(&mut events, scan, runtime, patterns)?;
                    }
                    events.push(power(self.spin_power));
                    cleaning[0].append(&mut events);
                    mixing.append(&mut events);
                    if let Some(filters) = filters {
                        filters[1].append(&mut events, scan, runtime, patterns)?;
                    }
                    events.push(power(self.observe_power));
                    cleaning[1].append(&mut events);
                }
                events.push(pulse(37, scan.rof1, scan.rof2));
            }
        }
        let flip_phase = match self.variant {
            Variant::Tocsy { flip_phase, .. } => Some(flip_phase),
            Variant::ZeroQuantum { .. } => None,
        };
        Ok(Element {
            events,
            phase_code: self.phase_code(tppi, quadrature, flip_phase),
            initial_phase: [(43, tppi)]
                .into_iter()
                .chain(flip_phase.map(|value| (39, value)))
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .chain(
                    self.mixing
                        .as_ref()
                        .and_then(|mixing| mixing.cycles)
                        .map(|value| (53, value)),
                )
                .collect(),
            solid: None,
        })
    }

    fn phase_code(&self, tppi: u32, quadrature: bool, flip_phase: Option<u32>) -> Vec<u32> {
        const ASSIGN: u32 = 0xacd0_0065;
        const OP: u32 = 0xacd0_0066;
        const RECEIVER: [u32; 8] = [1, 3, 2, 0, 3, 1, 0, 2];
        let zero_quantum = flip_phase.is_none();
        let mut words = vec![
            ASSIGN, 20, 2, 46, ASSIGN, 20, 26, 47, ASSIGN, 20, 26, 48, RTINIT, tppi, 43,
        ];
        let table = |words: &mut Vec<u32>, index, destination, phases: &[u32]| {
            let len = phases.len() as u32;
            if phases == [0, 0, 1, 1] {
                words.extend([0xacd0_0081, 0x4000_0000 | index, len, 0, 1, 0, 1, 8, 12]);
            } else {
                words.extend([0xacd0_0081, 0x4000_0000 | index, len, 0, 1, 0, 32, len + 7]);
                words.extend(phases);
            }
            words.extend([0xacd0_007f, index, 46, destination]);
        };
        table(&mut words, 0, 35, &[0, 0, 1, 1]);
        table(&mut words, 1, 30, &[1, 3, 2, 0]);
        if zero_quantum {
            table(&mut words, 2, PHASE_OPH, &RECEIVER);
        } else {
            table(&mut words, 3, 42, &[0, 0, 1, 1]);
        }
        table(&mut words, 4, 50, &[0, 0, 1, 1]);
        table(&mut words, 6, 36, &[1, 1, 2, 2, 3, 3, 0, 0]);
        table(&mut words, 7, 37, &[3, 3, 0, 0]);
        if let Variant::Tocsy { zfilt, .. } = self.variant {
            words.extend([ASSIGN, 20, 30, PHASE_OPH]);
            if zfilt {
                table(&mut words, 2, PHASE_OPH, &RECEIVER);
            }
        }
        for register in [47, 48] {
            words.extend([OP, 30, PHASE_OPH, register, PHASE_OPH]);
        }
        if quadrature {
            words.extend([0xacd0_0064, 2, 30, 0xacd0_0064, 2, 35]);
        }
        for register in [30, 35, PHASE_OPH] {
            words.extend([OP, 30, register, 43, register]);
        }
        if let Some(angle) = flip_phase {
            words.extend([RTINIT, angle, 39]);
        }
        words
    }
}

impl GradientPulse {
    fn append(&self, events: &mut Vec<Event>) {
        events.extend(self.pulse.map(Event::Gradient));
        events.push(Event::Delay(self.settle));
    }
}

impl ZeroQuantum {
    fn append(
        &self,
        events: &mut Vec<Event>,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
    ) -> Result<()> {
        let shape = patterns.playback(0, runtime, &self.name, self.width)?;
        let settle = delay_ticks(100e-6);
        events.extend([
            power(self.power),
            Event::GradientLevel(self.level),
            Event::Delay(settle),
            Event::Pulse {
                channel: 0,
                width: shape.ticks,
                before: scan.rof1,
                after: scan.rof1,
                phase: PHASE_ZERO,
                table: None,
                shape: Some(shape),
            },
            Event::Delay(settle),
            Event::GradientLevel(0),
            Event::Delay(settle),
        ]);
        Ok(())
    }
}

impl Mixing {
    fn read(pattern: &str, duration: f64, width: f64) -> Result<Option<Self>> {
        let divisor = match pattern {
            "mlev17c" => 96.67,
            "mlev17" => 64.67,
            "dipsi2" => 115.11,
            "dipsi3" => 217.33,
            // The original SpinLock dispatcher emits the phase setup only for mlev16.
            "mlev16" => 0.0,
            _ => anyhow::bail!("Unsupported TOCSY spin-lock pattern {pattern}"),
        };
        if duration == 0.0 {
            return Ok(None);
        }
        if divisor == 0.0 {
            return Ok(Some(Self {
                cycles: None,
                body: Vec::new(),
                ticks: 0,
            }));
        }
        let cycles = 2.0 * (duration / (width * divisor) / 2.0).floor();
        ensure!(
            (2.0..=32766.0).contains(&cycles),
            "400-MR TOCSY spin lock requires 2–32766 cycles"
        );
        let gates = pattern == "mlev17c";
        let mut body = Vec::new();
        let delay = |seconds| SpinEvent::Delay(delay_ticks(seconds));
        let mut segment = |register, seconds| {
            body.extend([SpinEvent::Phase(register), delay(seconds)]);
        };
        if pattern.starts_with("dipsi") {
            const DIPSI2: [f64; 9] = [320., 410., 290., 285., 30., 245., 375., 265., 370.];
            const DIPSI3: [f64; 18] = [
                245., 395., 250., 275., 30., 230., 90., 245., 370., 340., 350., 260., 270., 30.,
                225., 365., 255., 395.,
            ];
            let angles = if pattern == "dipsi2" {
                &DIPSI2[..]
            } else {
                &DIPSI3[..]
            };
            for registers in [[50, 52], [52, 50], [52, 50], [50, 52]] {
                for (step, angle) in angles.iter().enumerate() {
                    segment(registers[step % 2], angle * width / 90.0);
                }
            }
        } else {
            for high in [
                true, false, false, true, true, true, false, false, false, true, true, false,
                false, false, true, true,
            ] {
                let a = if high { 51 } else { 49 };
                body.extend([SpinEvent::Phase(a), delay(width)]);
                if gates {
                    body.extend([SpinEvent::Gate(false), delay(width), SpinEvent::Gate(true)]);
                }
                body.extend([SpinEvent::Phase(a + 1), delay(2.0 * width)]);
                if gates {
                    body.extend([SpinEvent::Gate(false), delay(width), SpinEvent::Gate(true)]);
                }
                body.extend([SpinEvent::Phase(a), delay(width)]);
            }
            body.extend([SpinEvent::Phase(50), delay(0.67 * width)]);
        }
        let ticks = body
            .iter()
            .filter_map(|event| match event {
                SpinEvent::Delay(ticks) => Some(ticks),
                _ => None,
            })
            .sum();
        Ok(Some(Self {
            cycles: Some(cycles as u32),
            body,
            ticks,
        }))
    }

    fn append(&self, events: &mut Vec<Event>) {
        events.push(spinlock_phases(self.cycles));
        if let Some(cycles) = self.cycles {
            let body = self
                .body
                .iter()
                .map(|event| match *event {
                    SpinEvent::Phase(register) => phase(register),
                    SpinEvent::Gate(on) => transmit(on),
                    SpinEvent::Delay(ticks) => Event::Delay(ticks),
                })
                .collect();
            events.extend([
                Event::AmplifierBlank {
                    channel: 0,
                    blank: false,
                },
                transmit(true),
                Event::Loop(HardwareLoop {
                    count: 53,
                    counter: 94,
                    repetitions: [cycles; 2],
                    body_ticks: self.ticks,
                    body,
                }),
                transmit(false),
                Event::AmplifierBlank {
                    channel: 0,
                    blank: true,
                },
            ]);
        }
    }
}

fn phase(register: u32) -> Event {
    Event::SetPhase {
        channel: 0,
        register,
        table: None,
        increment: None,
    }
}

fn power(power: f64) -> Event {
    Event::CoarsePower { channel: 0, power }
}

fn transmit(on: bool) -> Event {
    Event::TransmitGate { channel: 0, on }
}
