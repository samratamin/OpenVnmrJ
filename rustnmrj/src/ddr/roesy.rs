// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// States-TPPI ROESY and the spin-lock trains in psglib/ROESY.c and nvpsg/chempack.h.
use super::Presaturation;
use super::{
    Cpmg, Element, Event, Gradient, HardwareLoop, Indirect, PHASE_OPH, PHASE_ZERO, Patterns,
    RTINIT, Scan, Wet4, delay_ticks,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(in crate::ddr::acquisition::timing) struct Roesy {
    pub(super) plan: Indirect,
    lock: SpinLock,
    transverse: bool,
    spin_power: f64,
    observe_power: f64,
    dec_power: f64,
    zfilt: bool,
    zfilter: Option<(Option<Gradient>, u64)>,
    filter_phase: u32,
    flipback: Option<Flipback>,
    preparation: Option<Option<Gradient>>,
    wet: Option<Wet4>,
    presaturation: Option<Presaturation>,
    cpmg: Option<Cpmg>,
    correction: f64,
    no_filter_tail: u64,
}

pub(super) struct Flipback {
    name: String,
    width: f64,
    power: f64,
}

enum SpinLock {
    Off,
    Continuous(u64),
    Transverse {
        cycles: u32,
        half: u64,
    },
    Dante {
        cycles: u32,
        width: u64,
        gap: u64,
        pad: u64,
    },
}

impl Roesy {
    pub fn read(params: &Parameters) -> Result<Self> {
        let flag = |name| params.text(name) == Some("y");
        let bounded = |name: &str, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing ROESY {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR ROESY {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let gradient = |level, width| {
            Gradient::rectangular(bounded(level, -2047.5, 2047.5)?, bounded(width, 0.0, 1.0)?)
        };
        let zfilt = flag("zfilt");
        let pfg = flag("PFGflg");
        let sspul = flag("sspul");
        ensure!(
            !sspul || pfg,
            "400-MR ROESY steady-state preparation requires enabled PFG"
        );
        let zfilter = (zfilt && pfg)
            .then(|| -> Result<_> {
                Ok((
                    gradient("gzlvlz", "gtz")?,
                    delay_ticks(bounded("gtz", 0.0, 1.0)? / 3.0),
                ))
            })
            .transpose()?;
        let flipback = (zfilter.is_some() && flag("flipback"))
            .then(|| Flipback::read(params, &bounded))
            .transpose()?;
        let mix = bounded("mixR", 0.0, 1.0)?;
        let pattern = params.text("slpatR").context("Missing ROESY slpatR")?;
        ensure!(
            matches!(pattern, "cw" | "troesy" | "dante"),
            "Unsupported ROESY spin-lock pattern {pattern}"
        );
        let lock = if mix == 0.0 {
            SpinLock::Off
        } else if pattern == "cw" {
            ensure!(
                mix >= 50e-9,
                "400-MR ROESY spin lock is shorter than four ticks"
            );
            SpinLock::Continuous(delay_ticks(mix))
        } else {
            let width = if params.is_pulse("slpwR") {
                bounded("slpwR", 0.3, 10_000.0)? * 1e-6
            } else {
                bounded("slpwR", 0.3e-6, 0.01)?
            };
            let ratio = if pattern == "dante" {
                bounded("ratio", 0.0, 100.0)?
            } else {
                0.0
            };
            let period = if pattern == "troesy" {
                4.0 * width
            } else {
                width / 3.0 * 16.0 * (ratio + 1.0)
            };
            let cycles = (mix / period / 2.0).floor() * 2.0;
            ensure!(
                (2.0..=32766.0).contains(&cycles),
                "400-MR ROESY spin lock requires 2–32766 cycles"
            );
            if pattern == "troesy" {
                SpinLock::Transverse {
                    cycles: cycles as u32,
                    half: delay_ticks(2.0 * width),
                }
            } else {
                let gap = delay_ticks(ratio * width / 3.0);
                let pad = delay_ticks(ratio * width / 6.0);
                ensure!(
                    [gap, pad].into_iter().all(|time| time == 0 || time >= 4),
                    "400-MR ROESY DANTE recovery is shorter than four ticks"
                );
                SpinLock::Dante {
                    cycles: cycles as u32,
                    width: delay_ticks(width / 3.0),
                    gap,
                    pad,
                }
            }
        };
        let d1 = bounded("d1", 0.0, 600.0)?;
        ensure!(
            mix <= d1 / 9.0,
            "400-MR ROESY spin-lock window exceeds 10% RF duty"
        );
        let width_correction = 2.0 * bounded("pw", 1.0, 50.0)? * 1e-6 / std::f64::consts::PI;
        let zphase = bounded("zfphinc", -540.0, 180.0)? + 180.0;
        let filter_phase = (if zphase < 0.0 { zphase + 360.0 } else { zphase }).round() as u32;
        Ok(Self {
            plan: Indirect::saved(params, false)?,
            lock,
            transverse: pattern == "troesy",
            spin_power: bounded("slpwrR", -16.0, 63.0)?,
            observe_power: bounded("tpwr", -16.0, 63.0)?,
            dec_power: bounded("dpwr", -16.0, 63.0)?,
            zfilt,
            zfilter,
            filter_phase,
            flipback,
            preparation: sspul.then(|| gradient("hsglvl", "hsgt")).transpose()?,
            presaturation: Presaturation::read(params)?,
            wet: flag("wet").then(|| Wet4::read(params)).transpose()?,
            cpmg: Cpmg::read(params)?,
            correction: bounded("rof1", 0.0, 100.0)? * 1e-6 + width_correction,
            no_filter_tail: delay_ticks(bounded("rof2", 0.0, 100.0)? * 1e-6 + width_correction),
        })
    }

    pub fn element(
        &self,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        index: u32,
        phase: u32,
    ) -> Result<Element> {
        let pulse = |phase, before, after| hard_pulse(scan.pw, phase, before, after);
        let power = |channel, power| Event::CoarsePower { channel, power };
        let d2 = self.plan.delay(index);
        ensure!(
            d2 == 0.0 || d2 >= self.correction,
            "400-MR ROESY evolution is shorter than the pulse correction"
        );
        let mut events = vec![
            power(0, self.observe_power),
            Event::Delay(delay_ticks(50e-6)),
        ];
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
        events.push(power(1, self.dec_power));
        events.push(pulse(
            30,
            scan.rof1,
            if self.cpmg.is_some() { 0 } else { scan.rof1 },
        ));
        if let Some(cpmg) = &self.cpmg {
            cpmg.append(&mut events, 30);
        }
        events.extend([
            Event::Delay(delay_ticks((d2 - self.correction).max(0.0))),
            power(0, self.spin_power),
        ]);
        self.lock.append(&mut events);

        if let Some((gradient, settle)) = self.zfilter {
            events.extend([power(0, self.observe_power), pulse(38, 80, scan.rof1)]);
            events.extend(gradient.map(Event::Gradient));
            events.push(Event::Delay(settle));
            if let Some(flipback) = &self.flipback {
                flipback.append(&mut events, scan, runtime, patterns, self.observe_power)?;
            }
            events.push(pulse(37, scan.rof1, scan.rof2));
        } else {
            events.push(Event::Delay(self.no_filter_tail));
        }

        let tppi = ((d2 * self.plan.sweep + 0.5) as u32 % 2) * 2;
        Ok(Element {
            events,
            phase_code: self.phase_code(tppi, phase == 2),
            initial_phase: [(42, tppi), (39, self.filter_phase)]
                .into_iter()
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .chain(self.lock.cycles().map(|cycles| (53, cycles)))
                .collect(),
            solid: None,
        })
    }

    fn phase_code(&self, tppi: u32, quadrature: bool) -> Vec<u32> {
        const ASSIGN: u32 = 0xacd0_0065;
        const OP: u32 = 0xacd0_0066;
        let mut words = vec![ASSIGN, 20, 2, 46, ASSIGN, 20, 26, 47, ASSIGN, 20, 26, 48];
        let table = |words: &mut Vec<u32>, index, target, phases: &[u32]| {
            let len = phases.len() as u32;
            words.extend([0xacd0_0081, 0x4000_0000 | index, len, 0, 1, 0, 32, len + 7]);
            words.extend(phases);
            words.extend([0xacd0_007f, index, 46, target]);
        };
        table(&mut words, 0, 30, &[1, 3, 2, 0]);
        table(&mut words, 1, 49, &[3, 3, 0, 0, 1, 1, 2, 2]);
        table(&mut words, 7, 37, &[3, 3, 0, 0]);
        table(&mut words, 5, 35, &[1, 1, 2, 2, 3, 3, 0, 0]);
        words.extend([ASSIGN, 20, 30, PHASE_OPH]);
        if self.zfilt {
            table(&mut words, 2, PHASE_OPH, &[1, 3, 2, 0, 3, 1, 0, 2]);
        }
        words.extend([ASSIGN, 20, 49, 38]);
        if self.transverse {
            words.extend([ASSIGN, 20, 49, 50]);
        } else {
            words.extend([OP, 30, 49, 27, 50]);
        }
        words.extend([
            OP, 30, PHASE_OPH, 47, PHASE_OPH, OP, 30, PHASE_OPH, 48, PHASE_OPH,
        ]);
        if quadrature {
            words.extend([0xacd0_0064, 2, 30, 0xacd0_0064, 2, 35]);
        }
        words.extend([RTINIT, tppi, 42]);
        for register in [30, 35, PHASE_OPH] {
            words.extend([OP, 30, register, 42, register]);
        }
        words.extend([RTINIT, self.filter_phase, 39]);
        words
    }
}

impl SpinLock {
    fn cycles(&self) -> Option<u32> {
        match *self {
            Self::Transverse { cycles, .. } | Self::Dante { cycles, .. } => Some(cycles),
            _ => None,
        }
    }

    fn append(&self, events: &mut Vec<Event>) {
        if matches!(self, Self::Off) {
            return;
        }
        events.push(spinlock_phases(self.cycles()));

        let phase = |register| Event::SetPhase {
            channel: 0,
            register,
            table: None,
            increment: None,
        };
        let repeat = |cycles, body_ticks, body| {
            Event::Loop(HardwareLoop {
                count: 53,
                counter: 94,
                repetitions: [cycles; 2],
                body_ticks,
                body,
            })
        };
        match *self {
            Self::Off => {}
            Self::Continuous(width) => events.push(hard_pulse(width, 50, 0, 0)),
            Self::Transverse { cycles, half } => events.extend([
                Event::AmplifierBlank {
                    channel: 0,
                    blank: false,
                },
                Event::TransmitGate {
                    channel: 0,
                    on: true,
                },
                repeat(
                    cycles,
                    2 * half,
                    vec![phase(50), Event::Delay(half), phase(52), Event::Delay(half)],
                ),
                Event::TransmitGate {
                    channel: 0,
                    on: false,
                },
                Event::AmplifierBlank {
                    channel: 0,
                    blank: true,
                },
            ]),
            Self::Dante {
                cycles,
                width,
                gap,
                pad,
            } => events.extend([
                Event::Delay(pad),
                repeat(
                    cycles,
                    16 * (width + gap),
                    (0..16).map(|_| hard_pulse(width, 50, 0, gap)).collect(),
                ),
                Event::Delay(pad),
            ]),
        }
    }
}

pub(super) fn spinlock_phases(cycles: Option<u32>) -> Event {
    let mut phase = vec![0xacd0_0066, 31, 50, 27, 49];
    for register in 49..52 {
        phase.extend([0xacd0_0066, 30, register, 27, register + 1]);
    }
    if let Some(cycles) = cycles {
        phase.extend([RTINIT, cycles, 53]);
    }
    Event::PhaseCode(phase)
}

impl Flipback {
    pub(super) fn read(
        params: &Parameters,
        bounded: &impl Fn(&str, f64, f64) -> Result<f64>,
    ) -> Result<Self> {
        let width = if params.is_pulse("fbpw") {
            bounded("fbpw", 1.0, 100_000.0)? * 1e-6
        } else {
            bounded("fbpw", 1e-6, 0.1)?
        };
        Ok(Self {
            name: params
                .text("fbshp")
                .context("Missing flipback fbshp")?
                .to_owned(),
            width,
            power: bounded("fbpwr", -16.0, 63.0)?,
        })
    }

    pub(super) fn append(
        &self,
        events: &mut Vec<Event>,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        restore_power: f64,
    ) -> Result<()> {
        let shape = patterns.playback(0, runtime, &self.name, self.width)?;
        let step = crate::psg::custom::phase_increment(1.0);
        let fine_phase = |register| Event::SetPhase {
            channel: 0,
            register,
            table: None,
            increment: Some(step),
        };
        events.extend([
            Event::CoarsePower {
                channel: 0,
                power: self.power,
            },
            fine_phase(39),
            Event::Pulse {
                channel: 0,
                width: shape.ticks,
                before: scan.rof1,
                after: scan.rof1,
                phase: 37,
                table: None,
                shape: Some(shape),
            },
            Event::CoarsePower {
                channel: 0,
                power: restore_power,
            },
            fine_phase(PHASE_ZERO),
        ]);
        Ok(())
    }
}

pub(super) fn hard_pulse(width: u64, phase: u32, before: u64, after: u64) -> Event {
    Event::Pulse {
        channel: 0,
        width,
        before,
        after,
        phase,
        table: None,
        shape: None,
    }
}
