use super::pattern::{Patterns, Playback};
use super::solids::{self, Onepul};
use super::{CLOCK, PHASE_OPH, PHASE_ZERO, Scan, delay_ticks};
use crate::{fid::Parameters, psg::custom};
use anyhow::{Context, Result, ensure};
use std::path::Path;

#[path = "noesy.rs"]
mod noesy;
use noesy::Noesy;

pub(super) enum Sequence {
    S2pul,
    Cosy(Cosy),
    Onepul,
    Exsy(Indirect),
    Custom(Custom),
    Noesy(Noesy),
}

pub(super) struct Custom {
    program: custom::Program,
    indirect: Option<Indirect>,
}

pub(super) struct Indirect {
    increments: u32,
    start: f64,
    sweep: f64,
    phases: u32,
}

impl Indirect {
    fn saved(params: &Parameters, paired_only: bool) -> Result<Self> {
        let phases = match (params.text("array"), params.values("phase")) {
            (Some("phase"), Some(phase)) if phase == ["1", "2"] => 2,
            (None | Some(""), Some(phase)) if !paired_only && phase == ["1"] => 1,
            (None | Some(""), None) if !paired_only => 1,
            _ => anyhow::bail!(
                "400-MR indirect acquisition needs phase=1 or phase=1,2 with array='phase'"
            ),
        };
        ensure!(
            ["ni2", "ni3", "ss2"]
                .into_iter()
                .all(|name| params.number(name).unwrap_or_default() == 0.0),
            "400-MR acquisition supports one indirect dimension"
        );
        let increments = params.number("ni").context("Missing 400-MR ni")?;
        let start = params.number("d2").context("Missing 400-MR d2")?;
        let sweep = params.number("sw1").context("Missing 400-MR sw1")?;
        ensure!(
            (2.0..=8192.0).contains(&increments)
                && increments.fract() == 0.0
                && (1.0..=100_000.0).contains(&sweep)
                && (0.0..=600.0).contains(&start)
                && start + (increments - 1.0) / sweep <= 600.0,
            "Invalid 400-MR indirect count, sweep, or evolution delay"
        );
        Ok(Self {
            increments: increments as u32,
            start,
            sweep,
            phases,
        })
    }

    fn delay(&self, index: u32) -> f64 {
        self.start + f64::from(index) / self.sweep
    }
}

pub(super) struct Cosy {
    increments: u32,
    start: f64,
    sweep: f64,
    multiplier: f64,
    double_quantum: bool,
    phases: u32,
    preparation: Option<Preparation>,
    selection: Option<GradientSelection>,
}

struct Preparation {
    gradient: Option<Gradient>,
}

struct GradientSelection {
    encode: Option<Gradient>,
    decode: Option<Gradient>,
    settle: u64,
}

pub(super) struct Element {
    pub events: Vec<Event>,
    pub phase_code: Vec<u32>,
    pub initial_phase: Vec<(usize, u32)>,
    pub solid: Option<Onepul>,
}

pub(super) enum Event {
    Delay(u64),
    Pulse {
        channel: usize,
        width: u64,
        before: u64,
        after: u64,
        phase: u32,
        shape: Option<Playback>,
    },
    FinePower(u32),
    DecFinePower(u32),
    CoarsePower {
        channel: usize,
        power: f64,
    },
    PulsePair(PulsePair),
    Gradient(Gradient),
    GradientLevel(u32),
    PhaseCode(Vec<u32>),
}

pub(super) struct PulsePair {
    pub widths: [u64; 2],
    pub phases: [u32; 2],
    pub before: [u64; 2],
    pub after: [u64; 2],
    pub total: u64,
}

impl PulsePair {
    fn read(widths: [f64; 2], phases: [u32; 2], before: f64, after: f64) -> Result<Option<Self>> {
        let widths = widths.map(delay_ticks);
        let longest = *widths.iter().max().unwrap();
        if longest == 0 {
            return Ok(None);
        }
        ensure!(
            widths
                .iter()
                .all(|width| *width == 0 || (80..=8000).contains(width)),
            "400-MR dual-channel hard pulse widths must be 1–100 µs"
        );
        let (before, after) = (delay_ticks(before), delay_ticks(after));
        ensure!(
            [before, after]
                .into_iter()
                .all(|ticks| ticks == 0 || (80..=8000).contains(&ticks)),
            "400-MR dual-channel receiver recovery must be zero or 1–100 µs"
        );
        let difference = widths.map(|width| longest - width);
        let mut lead = difference.map(|gap| before + gap / 2);
        let mut tail = difference.map(|gap| after + gap.div_ceil(2));
        // Bridge.cpp::gensim_pulse preserves the alignment by padding both
        // channels if either centered recovery duration is shorter than four ticks.
        if widths
            .iter()
            .zip(lead)
            .any(|(&width, value)| width > 0 && (1..4).contains(&value))
        {
            lead = lead.map(|ticks| ticks + 4);
        }
        if widths
            .iter()
            .zip(tail)
            .any(|(&width, value)| width > 0 && (1..4).contains(&value))
        {
            tail = tail.map(|ticks| ticks + 4);
        }
        let index = usize::from(widths[1] > widths[0]);
        Ok(Some(Self {
            widths,
            phases,
            before: lead,
            after: tail,
            total: lead[index] + longest + tail[index],
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Gradient {
    pub ticks: u64,
    pub amplitude: u32,
}

impl Gradient {
    fn rectangular(amplitude: f64, duration: f64) -> Result<Option<Self>> {
        ensure!(
            (0.0..=1.0).contains(&duration),
            "Invalid 400-MR z-gradient duration {duration}"
        );
        if duration < 2.4e-6 {
            return Ok(None);
        }
        Ok(Some(Self {
            ticks: delay_ticks(duration),
            amplitude: Self::encode(amplitude)?,
        }))
    }

    fn encode(amplitude: f64) -> Result<u32> {
        ensure!(
            (-2047.5..=2047.5).contains(&amplitude),
            "400-MR low-power PFG amplitude {amplitude} exceeds ±2047 DAC"
        );
        Ok(u32::from((amplitude * 16.0).floor() as i16 as u16))
    }
}

impl Element {
    pub fn uses_decoupler(&self) -> bool {
        self.events.iter().any(|event| {
            matches!(event, Event::Pulse { channel: 1, .. })
                || matches!(event, Event::PulsePair(pair) if pair.widths[1] > 0)
        })
    }

    pub fn activates_gradient(&self) -> bool {
        self.events.iter().any(|event| match event {
            Event::Gradient(gradient) => gradient.amplitude != 0,
            Event::GradientLevel(amplitude) => *amplitude != 0,
            _ => false,
        })
    }

    pub fn uses_gradient(&self) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, Event::Gradient(_) | Event::GradientLevel(_)))
    }
}

impl Event {
    pub fn ticks(&self) -> u64 {
        match *self {
            Self::Delay(ticks) => ticks,
            Self::Pulse {
                width,
                before,
                after,
                ..
            } => width + before + after,
            Self::FinePower(_)
            | Self::DecFinePower(_)
            | Self::PhaseCode(_)
            | Self::GradientLevel(_) => 0,
            Self::CoarsePower { .. } => 4,
            Self::PulsePair(ref pair) => pair.total,
            Self::Gradient(gradient) => gradient.ticks,
        }
    }

    pub fn seconds(&self) -> f64 {
        self.ticks() as f64 / CLOCK
    }

    fn requires_site(&self) -> bool {
        matches!(
            self,
            Self::Pulse { channel: 1, .. }
                | Self::DecFinePower(_)
                | Self::CoarsePower { .. }
                | Self::PulsePair(_)
                | Self::GradientLevel(_)
                | Self::PhaseCode(_)
        )
    }
}

impl Sequence {
    pub fn open(params: &Parameters, runtime: &Path) -> Result<Self> {
        match params.text("seqfil") {
            Some("s2pul") => Ok(Self::S2pul),
            Some("COSY" | "cosy") => Ok(Self::Cosy(Cosy::read(params, false, false)?)),
            Some("gCOSY" | "gcosy") => Ok(Self::Cosy(Cosy::read(params, false, true)?)),
            Some("DQCOSY" | "dqcosy") => Ok(Self::Cosy(Cosy::read(params, true, false)?)),
            Some("onepul" | "hahnecho1d" | "tancpx" | "tancpxhahnecho") => Ok(Self::Onepul),
            Some("exsy2d") => Ok(Self::Exsy(Indirect::saved(params, true)?)),
            Some("NOESY" | "noesy") => Ok(Self::Noesy(Noesy::read(params)?)),
            Some(name) => Ok(Self::Custom(Custom {
                program: custom::Program::open_mr(name, runtime)?,
                indirect: (params.number("ni").unwrap_or_default() > 1.0)
                    .then(|| Indirect::saved(params, true))
                    .transpose()?,
            })),
            None => anyhow::bail!("The saved experiment needs a VNMR seqfil parameter"),
        }
    }

    pub fn is_solid(&self) -> bool {
        matches!(self, Self::Onepul | Self::Exsy(_))
    }

    pub fn count(&self) -> u32 {
        let increments = match self {
            Self::Cosy(cosy) => cosy.increments,
            Self::Custom(Custom {
                indirect: Some(plan),
                ..
            }) => plan.increments,
            Self::Noesy(noesy) => noesy.plan.increments,
            Self::Exsy(plan) => plan.increments,
            _ => 1,
        };
        increments * self.phases()
    }

    pub fn phases(&self) -> u32 {
        match self {
            Self::Cosy(cosy) => cosy.phases,
            Self::Custom(Custom {
                indirect: Some(plan),
                ..
            }) => plan.phases,
            Self::Noesy(noesy) => noesy.plan.phases,
            Self::Exsy(plan) => plan.phases,
            _ => 1,
        }
    }

    pub fn solid_indirect_timing(&self) -> Option<[f64; 2]> {
        let Self::Exsy(plan) = self else { return None };
        let saved = |seconds| (delay_ticks(seconds) as f64 * 1e6 / CLOCK).round_ties_even() / 1e6;
        Some([
            saved(plan.delay(plan.increments - 1)),
            saved(1.0 / plan.sweep),
        ])
    }

    pub fn verify_legacy_timing(&self, elements: &[Element]) -> Result<()> {
        ensure!(
            !elements.iter().any(|element| element.uses_gradient()
                || element.events.iter().any(Event::requires_site)
                || matches!(self, Self::Custom(_)) && !element.initial_phase.is_empty()),
            "Use --inspect-mr-site for this 400-MR sequence"
        );
        Ok(())
    }

    pub fn allows_parameter(&self, name: &str) -> bool {
        name == "seqfil"
            || self.is_solid() && solids::PARAMETERS.contains(&name)
            || matches!(self, Self::Cosy(_))
                && matches!(
                    name,
                    "ni" | "sw1"
                        | "phase"
                        | "cmult"
                        | "arraydim"
                        | "acqcycles"
                        | "proc1"
                        | "prgcycle"
                        | "prgflg"
                        | "satmode"
                        | "sspul"
                        | "slpsat"
                        | "wet"
                        | "cpmgflg"
                        | "gzlvlE"
                        | "gtE"
                        | "EDratio"
                        | "gstab"
                        | "PFGflg"
                        | "hsglvl"
                        | "hsgt"
                )
    }

    pub fn elements(
        &self,
        params: &Parameters,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
    ) -> Result<Vec<Element>> {
        let mut elements = Vec::with_capacity(self.count() as usize);
        match self {
            Self::S2pul => {
                let mut events = vec![Event::Delay(scan.d1)];
                if scan.p1 > 0 {
                    events.push(Event::Pulse {
                        channel: 0,
                        width: scan.p1,
                        before: scan.rof1,
                        after: scan.rof2,
                        phase: PHASE_ZERO,
                        shape: None,
                    });
                }
                events.push(Event::Delay(scan.d2));
                events.push(Event::Pulse {
                    channel: 0,
                    width: scan.pw,
                    before: scan.rof1,
                    after: scan.rof2,
                    phase: PHASE_OPH,
                    shape: None,
                });
                elements.push(Element {
                    events,
                    phase_code: Vec::new(),
                    initial_phase: Vec::new(),
                    solid: None,
                });
            }
            Self::Cosy(cosy) => {
                let pulse_seconds = params.number("pw").context("Missing COSY pulse width")? * 1e-6;
                let second_width = delay_ticks(pulse_seconds * cosy.multiplier);
                ensure!(
                    (80..=8_000).contains(&second_width),
                    "400-MR COSY second pulse must be 1–100 µs"
                );
                for increment in 0..cosy.increments {
                    for phase in 0..cosy.phases {
                        elements.push(cosy.element(
                            increment,
                            phase == 1,
                            scan,
                            pulse_seconds,
                            second_width,
                        )?);
                    }
                }
            }
            Self::Onepul => elements.push(Element {
                events: Vec::new(),
                phase_code: Vec::new(),
                initial_phase: Vec::new(),
                solid: Some(Onepul::read(params)?),
            }),
            Self::Exsy(plan) => {
                let maximum = plan.delay(plan.increments - 1);
                for index in 0..plan.increments {
                    let evolution = plan.delay(index);
                    for phase in 1..=plan.phases {
                        elements.push(Element {
                            events: Vec::new(),
                            phase_code: Vec::new(),
                            initial_phase: Vec::new(),
                            solid: Some(Onepul::read_exsy(params, evolution, maximum, phase == 2)?),
                        });
                    }
                }
            }
            Self::Custom(source) => {
                if let Some(plan) = &source.indirect {
                    let mut current = params.clone();
                    for index in 0..plan.increments {
                        let d2 = plan.delay(index);
                        current.set("d2", d2.to_string());
                        for phase in 1..=plan.phases {
                            current.set("phase", phase.to_string());
                            elements.push(source.element(&current, scan, runtime, patterns)?);
                        }
                    }
                } else {
                    elements.push(source.element(params, scan, runtime, patterns)?);
                }
            }
            Self::Noesy(noesy) => {
                for index in 0..noesy.plan.increments {
                    for phase in 1..=noesy.plan.phases {
                        elements
                            .push(noesy.element(params, scan, runtime, patterns, index, phase)?);
                    }
                }
            }
        }
        Ok(elements)
    }
}

impl Custom {
    fn element(
        &self,
        params: &Parameters,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
    ) -> Result<Element> {
        let input = self.program.events(
            params,
            params.number("d1").context("Missing d1")?,
            params.number("d2").context("Missing d2")?,
            [scan.rof1 as f64 / CLOCK, scan.rof2 as f64 / CLOCK],
        )?;
        let mut events = Vec::new();
        let mut phase_code = Vec::new();
        let mut initial_phase = Vec::new();
        let mut gradient_level = 0;
        let nf = |value| -> Result<u32> {
            ensure!(
                (0.0..=4095.0).contains(&value),
                "400-MR fine RF power {value} exceeds the 0–4095 range"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        let firmware_phase = |phase| if phase == 6 { PHASE_OPH } else { phase + 8 };
        for event in input {
            match event {
                custom::Event::Status { .. } => {}
                custom::Event::PhaseCode(words) => {
                    if events.is_empty() {
                        phase_code.extend(words);
                    } else {
                        events.push(Event::PhaseCode(words));
                    }
                }
                custom::Event::InitialPhase { register, value } => {
                    ensure!(
                        events.is_empty(),
                        "Custom 400-MR initval() must precede timed events"
                    );
                    phase_code.extend([super::RTINIT, value, register as u32]);
                    initial_phase.push((register, value));
                }
                custom::Event::Delay(seconds) => events.push(Event::Delay(delay_ticks(seconds))),
                custom::Event::ObserveFinePower(value) => events.push(Event::FinePower(nf(value)?)),
                custom::Event::DecouplerFinePower(value) => {
                    events.push(Event::DecFinePower(nf(value)?))
                }
                custom::Event::CoarsePower { channel, power } => {
                    events.push(Event::CoarsePower { channel, power })
                }
                custom::Event::Gradient {
                    amplitude,
                    duration,
                } => {
                    ensure!(
                        gradient_level == 0,
                        "Custom 400-MR rgradient must be zero before zgradpulse"
                    );
                    events.extend(Gradient::rectangular(amplitude, duration)?.map(Event::Gradient));
                }
                custom::Event::GradientLevel(amplitude) => {
                    gradient_level = Gradient::encode(amplitude)?;
                    events.push(Event::GradientLevel(gradient_level));
                }
                custom::Event::PulsePair {
                    widths,
                    phases,
                    before,
                    after,
                } => {
                    if let Some(pair) =
                        PulsePair::read(widths, phases.map(firmware_phase), before, after)?
                    {
                        events.push(Event::PulsePair(pair));
                    }
                }
                custom::Event::Pulse {
                    channel,
                    width,
                    before,
                    after,
                    phase,
                    shape,
                } => {
                    if width == 0.0 {
                        continue;
                    }
                    let shape = shape
                        .as_deref()
                        .map(|name| {
                            let name = if name.is_empty() { "hard" } else { name };
                            patterns.playback(channel, runtime, name, width)
                        })
                        .transpose()?;
                    let width = shape
                        .as_ref()
                        .map_or_else(|| delay_ticks(width), |shape| shape.ticks);
                    let (before, after) = (delay_ticks(before), delay_ticks(after));
                    ensure!(
                        (shape.is_some() || (80..=8_000).contains(&width))
                            && [before, after]
                                .into_iter()
                                .all(|value| value == 0 || (80..=8_000).contains(&value)),
                        "400-MR custom hard pulses must be 1–100 µs and recovery zero or 1–100 µs"
                    );
                    events.push(Event::Pulse {
                        channel,
                        width,
                        before,
                        after,
                        phase: firmware_phase(u32::from(phase)),
                        shape,
                    });
                }
            }
        }
        ensure!(
            gradient_level == 0,
            "Custom 400-MR rgradient must return to zero before receiver acquisition"
        );
        ensure!(
            events
                .iter()
                .any(|event| matches!(event, Event::Pulse { channel: 0, .. })
                    || matches!(event, Event::PulsePair(pair) if pair.widths[0] > 0)),
            "400-MR custom sequence needs an observe pulse"
        );
        Ok(Element {
            events,
            phase_code,
            initial_phase,
            solid: None,
        })
    }
}

impl Cosy {
    fn read(params: &Parameters, double_quantum: bool, gradient_selected: bool) -> Result<Self> {
        for flag in ["prgflg", "satmode", "slpsat", "wet", "cpmgflg"] {
            ensure!(
                params
                    .text(flag)
                    .is_none_or(|value| value.bytes().all(|flag| flag == b'n')),
                "Native 400-MR COSY requires {flag} to be off"
            );
        }
        let preparation = match params.text("sspul") {
            None | Some("n") => None,
            Some("y") if params.text("PFGflg") == Some("y") => Some(Preparation {
                gradient: Gradient::rectangular(
                    params.number("hsglvl").context("Missing 400-MR hsglvl")?,
                    params.number("hsgt").context("Missing 400-MR hsgt")?,
                )?,
            }),
            _ => anyhow::bail!("Native 400-MR COSY preparation requires rectangular PFG gradients"),
        };
        let phases = match (params.text("array"), params.values("phase")) {
            (Some(""), Some(phase)) if phase == ["1"] => 1,
            (Some("phase"), Some(phase)) if double_quantum && phase == ["1", "2"] => 2,
            _ => {
                anyhow::bail!("Use phase=1 for absolute-value COSY or paired phase=1,2 for DQCOSY")
            }
        };
        ensure!(
            ["ni2", "ni3", "ss2"]
                .iter()
                .all(|name| params.number(name).unwrap_or_default() == 0.0),
            "400-MR COSY requires a single indirect dimension"
        );
        let bounded = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing 400-MR COSY {name}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR COSY {name} is outside {low}–{high}"
            );
            Ok(value)
        };
        let count = bounded("ni", 2.0, 8192.0)?;
        ensure!(
            count.fract() == 0.0,
            "400-MR COSY ni must be a whole number"
        );
        let start = bounded("d2", 0.0, 600.0)?;
        let sweep = bounded("sw1", 1.0, 100_000.0)?;
        ensure!(
            start + (count - 1.0) / sweep <= 600.0,
            "400-MR COSY indirect delay exceeds the timer range"
        );
        let selection = if gradient_selected {
            ensure!(
                params.text("probetype") != Some("nano"),
                "400-MR gCOSY does not support the rotor-synchronized nano probe gradients"
            );
            let level = bounded("gzlvlE", -2047.5, 2047.5)?;
            let duration = bounded("gtE", 0.0, 1.0)?;
            let ratio = bounded("EDratio", -1000.0, 1000.0)?;
            ensure!(ratio != 0.0, "400-MR gCOSY EDratio must be nonzero");
            Some(GradientSelection {
                encode: Gradient::rectangular(level, duration)?,
                decode: Gradient::rectangular(level / ratio, duration)?,
                settle: delay_ticks(bounded("gstab", 0.0, 1.0)?),
            })
        } else {
            None
        };
        Ok(Self {
            increments: count as u32,
            start,
            sweep,
            multiplier: if double_quantum {
                1.0
            } else {
                bounded("cmult", 0.01, 10.0)?
            },
            double_quantum,
            phases,
            preparation,
            selection,
        })
    }

    fn tppi(&self, increment: u32) -> u32 {
        let d2 = self.start + f64::from(increment) / self.sweep;
        ((d2 * self.sweep + 0.5) as u32 % 2) * 2
    }

    fn element(
        &self,
        increment: u32,
        quadrature: bool,
        scan: Scan,
        pw: f64,
        second_width: u64,
    ) -> Result<Element> {
        let d2 = self.start + f64::from(increment) / self.sweep;
        let tppi = self.tppi(increment);
        let mut events = vec![Event::Delay(delay_ticks(50e-6))];
        let pulse = |width, before, after, phase| Event::Pulse {
            channel: 0,
            width,
            before,
            after,
            phase,
            shape: None,
        };
        if let Some(preparation) = &self.preparation {
            events.extend(preparation.gradient.map(Event::Gradient));
            events.push(pulse(scan.pw, scan.rof1, scan.rof1, PHASE_ZERO));
            events.extend(preparation.gradient.map(Event::Gradient));
        }
        events.push(Event::Delay(scan.d1));
        if self.double_quantum {
            let recovery = delay_ticks(2e-6);
            let evolution = if d2 > 0.0 {
                d2 - 4.0 * pw / std::f64::consts::PI - 4e-6
            } else {
                0.0
            };
            ensure!(
                evolution >= 0.0,
                "400-MR DQCOSY indirect delay is shorter than pulse correction"
            );
            events.extend([
                pulse(scan.pw, scan.rof1, recovery, 30),
                Event::Delay(delay_ticks(evolution)),
                pulse(scan.pw, recovery, scan.rof1, 31),
                pulse(scan.pw, scan.rof1, scan.rof2, 32),
            ]);
        } else {
            events.extend([
                pulse(scan.pw, scan.rof1, scan.rof1, 30),
                Event::Delay(delay_ticks(d2)),
            ]);
            if let Some(selection) = &self.selection {
                events.extend(selection.encode.map(Event::Gradient));
                events.push(Event::Delay(selection.settle));
            }
            events.push(pulse(second_width, scan.rof1, scan.rof2, 31));
            if let Some(selection) = &self.selection {
                events.extend(selection.decode.map(Event::Gradient));
                events.push(Event::Delay(selection.settle));
            }
        }
        Ok(Element {
            events,
            initial_phase: vec![(39, tppi)],
            phase_code: cosy_phase_code(
                tppi,
                self.double_quantum,
                quadrature,
                self.selection.is_some(),
            ),
            solid: None,
        })
    }
}

fn cosy_phase_code(
    tppi: u32,
    double_quantum: bool,
    quadrature: bool,
    gradient_selected: bool,
) -> Vec<u32> {
    // COSY.c, nvpsg/aptable.c and lc.h. Code for assign, getelem, and
    // the TPPI correction is broadcast to every controller.
    const RT2OP: u32 = 0xacd0_0065;
    const RT3OP: u32 = 0xacd0_0066;
    const RTINIT: u32 = 0xacd0_0067;
    const TABLE: u32 = 0xacd0_0081;
    const TABLE_GET: u32 = 0xacd0_007f;
    const ASSIGN: u32 = 20;
    const ADD: u32 = 30;
    const CT: u32 = 2;
    const V1: u32 = 30;
    const V2: u32 = 31;
    const V3: u32 = 32;
    const V4: u32 = 33;
    const V6: u32 = 35;
    const V10: u32 = 39;
    const V17: u32 = 46;
    const V18: u32 = 47;
    const V19: u32 = 48;
    let mut code = Vec::new();
    for (src, dst) in [(CT, V17), (PHASE_ZERO, V18), (PHASE_ZERO, V19)] {
        code.extend([RT2OP, ASSIGN, src, dst]);
    }
    let tables: &[(u32, u32, &[u32])] = if double_quantum {
        &[
            (0, V1, &[0, 0, 0, 0, 1, 1, 1, 1]),
            (1, V2, &[1, 1, 1, 1, 0, 0, 0, 0, 3, 3, 3, 3, 2, 2, 2, 2]),
            (5, V6, &[0]),
            (2, V3, &[1, 2, 3, 0, 2, 3, 0, 1, 3, 0, 1, 2, 0, 1, 2, 3]),
            (3, PHASE_OPH, &[0, 3, 2, 1, 3, 2, 1, 0]),
        ]
    } else {
        code.extend([RT2OP, ASSIGN, PHASE_ZERO, V4]);
        if gradient_selected {
            &[
                (0, V1, &[0, 2, 1, 3]),
                (1, V2, &[0, 2, 1, 3]),
                (2, PHASE_OPH, &[0, 2, 1, 3]),
            ]
        } else {
            &[
                (0, V1, &[0, 0, 1, 1, 2, 2, 3, 3]),
                (1, V2, &[0, 1, 3, 0, 2, 3, 1, 2]),
                (2, PHASE_OPH, &[0, 2, 1, 3, 2, 0, 3, 1]),
            ]
        }
    };
    for &(index, dst, phases) in tables {
        let size = phases.len() as u32;
        if size > 1 && phases.iter().all(|&phase| phase <= 1) {
            let bits = phases.iter().enumerate().map(|(i, phase)| phase << i).sum();
            code.extend([TABLE, 0x4000_0000 | index, size, 0, 1, 0, 1, 8, bits]);
        } else {
            code.extend([TABLE, 0x4000_0000 | index, size, 0, 1, 0, 32, size + 7]);
            code.extend_from_slice(phases);
        }
        code.extend([TABLE_GET, index, V17, dst]);
    }
    for src in [V18, V19] {
        code.extend([RT3OP, ADD, PHASE_OPH, src, PHASE_OPH]);
    }
    if quadrature {
        const RT1OP: u32 = 0xacd0_0064;
        const INCR: u32 = 2;
        code.extend([RT1OP, INCR, V1, RT1OP, INCR, V6]);
    }
    code.extend([RTINIT, tppi, V10]);
    let correction = if gradient_selected {
        [V1, PHASE_OPH, V4]
    } else {
        [V1, if double_quantum { V6 } else { V4 }, PHASE_OPH]
    };
    for dst in correction {
        code.extend([RT3OP, ADD, dst, V10, dst]);
    }
    code
}
