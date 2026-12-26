// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::pattern::{Decoupling, Patterns, Playback};
use super::solids::{self, Onepul};
use super::{
    CLOCK, ConsoleId, PHASE_OPH, PHASE_ZERO, RTINIT, Scan, console_delay_ticks, delay_ticks,
};
use crate::{fid::Parameters, psg::custom};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

#[path = "cpmg.rs"]
mod cpmg;
use cpmg::Cpmg;
#[path = "gdqcosy.rs"]
mod gdqcosy;
use gdqcosy::Gdqc;
#[path = "heteronuclear.rs"]
mod heteronuclear;
use heteronuclear::{Correlation, Heteronuclear};
#[path = "jresolved.rs"]
mod jresolved;
use jresolved::JResolved;
#[path = "noesy.rs"]
mod noesy;
use noesy::Noesy;
#[path = "presaturation.rs"]
mod presaturation;
use presaturation::Presaturation;
#[path = "roesy.rs"]
mod roesy;
use roesy::Roesy;
#[path = "tocsy.rs"]
mod tocsy;
use tocsy::Tocsy;
#[path = "wet.rs"]
mod wet;
use wet::Wet4;

pub(super) enum Sequence {
    Windowed(super::solid_windows::Windowed),
    WindowedPhaseTrain(super::solid_windows::phase_train::WindowedPhaseTrain),
    WindowedShapedPmlg,
    WindowedSmallAngle,
    WindowedIndirect(
        Indirect,
        super::solid_windows::phase_train::WindowedPhaseTrain,
    ),
    S2pul,
    Cosy(Cosy),
    Gdqc(Gdqc),
    JResolved(JResolved),
    Volume(super::indirect_volume::Volume),
    Onepul,
    Trapdor(Vec<f64>),
    Redor(Vec<f64>),
    Redor2(Option<PulseArray>),
    PairedSolids(Vec<f64>),
    PboxOnepul(Vec<solids::PboxOnepul>),
    SolidIndirect(Indirect, Option<Arc<solids::Fslg>>),
    SolidRecovery {
        delays: Vec<f64>,
        uses_d2: bool,
    },
    Custom(Custom),
    Noesy(Noesy),
    Roesy(Roesy),
    Tocsy(Tocsy),
    Heteronuclear(Heteronuclear),
}

pub(super) struct Custom {
    program: custom::Program,
    plan: CustomPlan,
}

enum CustomPlan {
    Single,
    Indirect(Indirect),
    Array(PulseArray),
}

pub(super) struct PulseArray {
    axes: Vec<ArrayAxis>,
    count: u32,
}

struct ArrayAxis {
    names: Vec<String>,
    values: usize,
}

impl PulseArray {
    fn read(params: &Parameters, array: &str) -> Result<Self> {
        let mut axes: Vec<Vec<String>> = Vec::new();
        let mut grouped: Option<Vec<String>> = None;
        let mut used = BTreeSet::new();
        for field in array.split(',') {
            let mut name = field.trim();
            if let Some(start) = name.strip_prefix('(') {
                ensure!(
                    grouped.is_none(),
                    "400-MR pulse array groups cannot be nested"
                );
                grouped = Some(Vec::new());
                name = start.trim();
            }
            let closing = name.ends_with(')');
            if closing {
                name = name[..name.len() - 1].trim_end();
                ensure!(
                    grouped.is_some(),
                    "Unmatched closing parenthesis in 400-MR pulse array"
                );
            }
            ensure!(
                name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                    && used.insert(name),
                "Invalid or duplicate parameter {name:?} in 400-MR pulse array"
            );
            ensure!(
                !matches!(
                    name,
                    "seqfil"
                        | "pslabel"
                        | "array"
                        | "arraydim"
                        | "acqcycles"
                        | "ni"
                        | "ni2"
                        | "ni3"
                        | "np"
                        | "sw"
                        | "sw1"
                        | "at"
                        | "nt"
                        | "bs"
                        | "ct"
                        | "celem"
                        | "nf"
                        | "nfmod"
                        | "il"
                        | "ss"
                        | "ss2"
                        | "rof1"
                        | "rof2"
                        | "rof3"
                        | "alfa"
                        | "gain"
                        | "dp"
                        | "dsp"
                        | "hs"
                        | "rcvrs"
                        | "rfchannel"
                        | "tn"
                        | "dn"
                        | "dn2"
                        | "dn3"
                        | "sfrq"
                        | "dfrq"
                        | "dfrq2"
                        | "dfrq3"
                        | "tof"
                        | "dof"
                        | "dof2"
                        | "tpwr"
                        | "dpwr"
                        | "dpwr2"
                        | "tpwrf"
                        | "dpwrf"
                        | "dpwrf2"
                        | "tpwrm"
                        | "dpwrm"
                        | "dpwrm2"
                        | "pad"
                        | "spin"
                        | "load"
                        | "loc"
                        | "temp"
                        | "vtc"
                        | "wshim"
                        | "alock"
                        | "expargs"
                ) && !name.starts_with("ddr")
                    && !name.starts_with("rcvr")
                    && !name.starts_with("maxattench"),
                "400-MR arrayed startup or receiver parameter {name} needs a calibrated acquisition path"
            );
            if let Some(group) = &mut grouped {
                group.push(name.to_owned());
            } else {
                axes.push(vec![name.to_owned()]);
            }
            if closing {
                let group = grouped.take().unwrap();
                ensure!(
                    group.len() > 1,
                    "A jointly arrayed 400-MR group needs at least two parameters"
                );
                axes.push(group);
            }
        }
        ensure!(grouped.is_none(), "Unclosed group in 400-MR pulse array");

        let mut count = 1;
        let mut dimensions = Vec::with_capacity(axes.len());
        for axis in axes {
            let sizes = axis
                .iter()
                .map(|name| {
                    params
                        .values(name)
                        .map(<[_]>::len)
                        .with_context(|| format!("Missing 400-MR arrayed parameter {name}"))
                })
                .collect::<Result<Vec<_>>>()?;
            let values = sizes[0];
            ensure!(
                (2..=8192).contains(&values) && sizes.iter().all(|&size| size == values),
                "Joint 400-MR pulse array members must contain the same number of saved values"
            );
            count *= values as u32;
            ensure!(
                count <= 8192,
                "400-MR pulse array exceeds 8192 acquisition elements"
            );
            dimensions.push(ArrayAxis {
                names: axis,
                values,
            });
        }
        Ok(Self {
            axes: dimensions,
            count,
        })
    }

    fn d2_axis(&self) -> Option<(u32, u32)> {
        let mut inner = 1;
        for axis in self.axes.iter().rev() {
            let values = axis.values as u32;
            if axis.names.iter().any(|name| name == "d2") {
                return Some((values, inner));
            }
            inner *= values;
        }
        None
    }

    fn select(&self, params: &Parameters, current: &mut Parameters, mut index: usize) {
        for axis in self.axes.iter().rev() {
            let position = index % axis.values;
            index /= axis.values;
            for name in &axis.names {
                current.set(name, params.values(name).unwrap()[position].clone());
            }
        }
    }
}

pub(super) struct Indirect {
    increments: u32,
    start: f64,
    sweep: f64,
    phases: u32,
    paired_report: Option<f64>,
}

impl Indirect {
    fn saved(params: &Parameters, paired_only: bool) -> Result<Self> {
        Self::read(params, paired_only, false, 2.0)
    }

    fn read_quadrupolar(params: &Parameters, whole_echo: bool) -> Result<Self> {
        Self::read(params, false, whole_echo, 1.0)
    }

    fn read(
        params: &Parameters,
        paired_only: bool,
        whole_echo: bool,
        minimum: f64,
    ) -> Result<Self> {
        let phases = match (params.text("array"), params.values("phase")) {
            (Some("phase"), Some(phase)) if phase == ["1", "2"] => 2,
            (None | Some(""), Some(phase)) if whole_echo && phase == ["0"] => 1,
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
            (minimum..=8192.0).contains(&increments)
                && increments.fract() == 0.0
                && (1.0..=100_000.0).contains(&sweep)
                && (0.0..=600.0).contains(&start)
                && start + (increments - 1.0) / sweep <= 600.0,
            "Invalid 400-MR indirect count, sweep, or evolution delay"
        );
        let paired = params.text("seqfil") == Some("hetcorlgcp2dxyr");
        ensure!(
            !paired || increments >= 1.0 || phases == 1,
            "400-MR paired HETCOR phase array requires a nonzero indirect count"
        );
        let last = start + (increments - 1.0) / sweep;
        ensure!(
            !paired || last.abs() <= (f64::from(i32::MAX) - 1.0) / CLOCK,
            "400-MR paired HETCOR indirect delay exceeds the legacy reporting range"
        );
        Ok(Self {
            increments: (increments as u32).max(1),
            start,
            sweep,
            phases,
            paired_report: paired.then_some(last),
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
    width_seconds: f64,
    second_width: u64,
    double_quantum: bool,
    phases: u32,
    preparation: Option<Preparation>,
    selection: Option<GradientSelection>,
    cpmg: Option<Cpmg>,
    saturation: Option<Presaturation>,
    wet: Option<Wet4>,
    observe_power: f64,
}

struct Preparation {
    gradient: Option<Gradient>,
}

struct GradientSelection {
    encode: Option<Gradient>,
    decode: Option<Gradient>,
    settle: u64,
}

pub(super) struct CompiledElements {
    pub elements: Vec<Element>,
    pub archive_edits: custom::AcquisitionEdits,
    pub current_edits: custom::AcquisitionEdits,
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
        table: Option<custom::TablePhase>,
        shape: Option<Playback>,
    },
    WindowPulse {
        before: u64,
        width: u64,
        after: u64,
        phase: u32,
    },
    FinePower(u32),
    VariableFinePower {
        channel: usize,
        register: u32,
        icat_step: u32,
    },
    DecFinePower(u32),
    ThirdFinePower(u32),
    CoarsePower {
        channel: usize,
        power: f64,
    },
    PulsePair(PulsePair),
    PulseTriplet(PulsePair<3>),
    ShapedPair(ShapedPair),
    ShapedTriplet(ShapedPair<3>),
    Gradient(Gradient),
    GradientLevel(u32),
    ProgramStart {
        channel: usize,
        waveform: Decoupling,
    },
    ProgramStop(usize),
    Spinlock {
        channel: usize,
        waveform: Decoupling,
        phase: u32,
        cycles: u32,
    },
    AcquisitionProgram {
        channel: usize,
        waveform: Decoupling,
    },
    ReceiverGate {
        on: bool,
        ticks: u64,
    },
    SpareLine {
        channel: usize,
        mask: u32,
        on: bool,
    },
    ReceiverPhase(i32),
    ReceiverStep(f64),
    StartAcquisition(u64),
    Acquire(u64),
    AdcAcquire(u64),
    EndAcquisition,
    TransmitGate {
        channel: usize,
        on: bool,
    },
    AmplifierBlank {
        channel: usize,
        blank: bool,
    },
    CarrierOffset {
        channel: usize,
        offset: f64,
    },
    Loop(HardwareLoop),
    ExternalGate(u32),
    VariableDelay {
        register: u32,
        factor: u32,
        maximum: u64,
    },
    RotorSync {
        register: u32,
        estimated_ticks: u64,
    },
    PhaseCode(Vec<u32>),
    SetPhase {
        channel: usize,
        register: u32,
        table: Option<[u32; 2]>,
        increment: Option<u32>,
    },
    Conditional(Conditional),
}

pub(super) struct Conditional {
    pub register: u32,
    pub even: bool,
    pub when_true: Vec<Event>,
    pub when_false: Option<Vec<Event>>,
}

impl Conditional {
    pub fn changes_broadcast_state(&self) -> bool {
        let phase_code = |event: &Event| {
            matches!(event, Event::PhaseCode(_))
                || event
                    .pulse_tables()
                    .iter()
                    .flatten()
                    .any(|table| !table.definition.is_empty())
        };
        Event::any(&self.when_true, &phase_code)
            || self
                .when_false
                .as_ref()
                .is_some_and(|events| Event::any(events, &phase_code))
    }
}

pub(super) struct HardwareLoop {
    pub count: u32,
    pub counter: u32,
    pub repetitions: [u32; 2],
    pub body_ticks: u64,
    pub body: Vec<Event>,
}

pub(super) struct ShapedPair<const CHANNELS: usize = 2> {
    pub shapes: [Option<Playback>; CHANNELS],
    pub phases: [u32; CHANNELS],
    pub tables: [Option<custom::TablePhase>; CHANNELS],
    pub padding: [u64; CHANNELS],
    pub recovery: [u64; 2],
    pub total: u64,
}

impl<const CHANNELS: usize> ShapedPair<CHANNELS> {
    pub(super) fn read(
        shapes: [Option<Playback>; CHANNELS],
        phases: [u32; CHANNELS],
        before: f64,
        after: f64,
    ) -> Result<Option<Self>> {
        let widths = shapes
            .each_ref()
            .map(|shape| shape.as_ref().map_or(0, |shape| shape.ticks));
        let longest = widths.iter().copied().max().unwrap_or(0);
        if longest == 0 {
            return Ok(None);
        }
        // Legacy gensim2shaped_pulse tracks even durations. Reject a waveform
        // whose actual duration would diverge from that controller timeline.
        ensure!(
            widths.iter().all(|ticks| ticks.is_multiple_of(2)),
            "400-MR simultaneous shaped pulse needs even waveform durations in ticks"
        );
        let padding = widths.map(|ticks| (longest - ticks) / 2);
        ensure!(
            padding
                .into_iter()
                .zip(widths)
                .all(|(pad, width)| width == 0 || pad == 0 || pad >= 4),
            "400-MR simultaneous shaped pulse centering needs at least four ticks of padding"
        );
        let recovery = [delay_ticks(before), delay_ticks(after)];
        Ok(Some(Self {
            shapes,
            phases,
            tables: std::array::from_fn(|_| None),
            padding,
            recovery,
            total: recovery[0] + longest + recovery[1],
        }))
    }
}

pub(super) struct PulsePair<const CHANNELS: usize = 2> {
    pub widths: [u64; CHANNELS],
    pub phases: [u32; CHANNELS],
    pub tables: [Option<custom::TablePhase>; CHANNELS],
    pub before: [u64; CHANNELS],
    pub after: [u64; CHANNELS],
    pub total: u64,
}

impl<const CHANNELS: usize> PulsePair<CHANNELS> {
    fn read(
        widths: [f64; CHANNELS],
        phases: [u32; CHANNELS],
        before: f64,
        after: f64,
    ) -> Result<Option<Self>> {
        Self::read_with_ticks(widths, phases, [before, after].map(delay_ticks))
    }

    fn read_with_ticks(
        widths: [f64; CHANNELS],
        phases: [u32; CHANNELS],
        recovery: [u64; 2],
    ) -> Result<Option<Self>> {
        let widths = widths.map(delay_ticks);
        let longest = *widths.iter().max().unwrap();
        if longest == 0 {
            return Ok(None);
        }
        ensure!(
            widths
                .iter()
                .all(|width| *width == 0 || (80..=8000).contains(width)),
            "400-MR simultaneous hard pulse widths must be 1–100 µs"
        );
        ensure!(
            CHANNELS != 2
                || recovery
                    .iter()
                    .all(|ticks| *ticks == 0 || (80..=8000).contains(ticks)),
            "400-MR simultaneous receiver recovery must be zero or 1–100 µs"
        );
        let [before, after] = recovery;
        let difference = widths.map(|width| longest - width);
        let mut lead = difference.map(|gap| before + gap / 2);
        let mut tail = difference.map(|gap| after + gap.div_ceil(2));
        // Bridge.cpp::gensim_pulse preserves the alignment by padding all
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
        let index = widths.iter().position(|&width| width == longest).unwrap();
        Ok(Some(Self {
            widths,
            phases,
            tables: std::array::from_fn(|_| None),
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
    pub(super) fn rectangular(amplitude: f64, duration: f64) -> Result<Option<Self>> {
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

    pub(super) fn encode(amplitude: f64) -> Result<u32> {
        ensure!(
            (-2047.5..=2047.5).contains(&amplitude),
            "400-MR low-power PFG amplitude {amplitude} exceeds ±2047 DAC"
        );
        Ok(u32::from((amplitude * 16.0).floor() as i16 as u16))
    }
}

impl Element {
    pub fn uses_decoupler(&self) -> bool {
        Event::any(&self.events, &|event| {
            matches!(
                event,
                Event::Pulse { channel: 1, .. }
                    | Event::ProgramStart { channel: 1, .. }
                    | Event::AcquisitionProgram { channel: 1, .. }
                    | Event::TransmitGate {
                        channel: 1,
                        on: true
                    }
            ) || matches!(event, Event::PulsePair(pair) if pair.widths[1] > 0)
                || matches!(event, Event::PulseTriplet(group) if group.widths[1] > 0)
                || matches!(event, Event::ShapedPair(pair) if pair.shapes[1].is_some())
                || matches!(event, Event::ShapedTriplet(group) if group.shapes[1].is_some())
        })
    }

    pub(super) fn uses_third_transmitter(&self) -> bool {
        Event::any(&self.events, &|event| {
            matches!(
                event,
                Event::Pulse { channel: 2, .. }
                    | Event::ProgramStart { channel: 2, .. }
                    | Event::AcquisitionProgram { channel: 2, .. }
                    | Event::TransmitGate {
                        channel: 2,
                        on: true
                    }
            ) || matches!(event, Event::PulseTriplet(group) if group.widths[2] > 0)
                || matches!(event, Event::ShapedTriplet(group) if group.shapes[2].is_some())
        })
    }

    pub fn needs_rf2(&self) -> bool {
        self.uses_decoupler()
            || Event::any(&self.events, &|event| {
                matches!(
                    event,
                    Event::Spinlock { channel: 1, .. }
                        | Event::CarrierOffset { channel: 1, .. }
                        | Event::AmplifierBlank { channel: 1, .. }
                        | Event::VariableFinePower { channel: 1, .. }
                )
            })
    }

    pub fn activates_gradient(&self) -> bool {
        self.solid.as_ref().is_some_and(Onepul::activates_gradient)
            || Event::any(&self.events, &|event| match event {
                Event::Gradient(gradient) => gradient.amplitude != 0,
                Event::GradientLevel(amplitude) => *amplitude != 0,
                _ => false,
            })
    }

    pub fn has_explicit_acquisition(&self) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, Event::StartAcquisition(_)))
    }

    pub fn uses_rotor_sync(&self) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, Event::RotorSync { .. }))
    }

    pub fn uses_adc_windows(&self) -> bool {
        Event::any(&self.events, &|event| matches!(event, Event::AdcAcquire(_)))
    }

    pub fn uses_gradient(&self) -> bool {
        self.solid.as_ref().is_some_and(Onepul::uses_gradient)
            || Event::any(&self.events, &|event| {
                matches!(event, Event::Gradient(_) | Event::GradientLevel(_))
            })
    }
}

impl Event {
    fn any(events: &[Self], predicate: &impl Fn(&Self) -> bool) -> bool {
        events.iter().any(|event| {
            predicate(event)
                || match event {
                    Self::Loop(loop_) => Self::any(&loop_.body, predicate),
                    Self::Conditional(branch) => {
                        Self::any(&branch.when_true, predicate)
                            || branch
                                .when_false
                                .as_ref()
                                .is_some_and(|events| Self::any(events, predicate))
                    }
                    _ => false,
                }
        })
    }

    fn total_ticks(events: &[Self]) -> u64 {
        events.iter().map(Self::ticks).fold(0, u64::saturating_add)
    }

    pub fn ticks(&self) -> u64 {
        match *self {
            Self::Delay(ticks) => ticks,
            Self::VariableDelay { maximum, .. } => maximum,
            Self::Pulse {
                width,
                before,
                after,
                ..
            }
            | Self::WindowPulse {
                before,
                width,
                after,
                ..
            } => width + before + after,
            Self::Spinlock {
                waveform, cycles, ..
            } => waveform.cycle_ticks.saturating_mul(u64::from(cycles)),
            Self::Loop(ref loop_) => loop_
                .body_ticks
                .saturating_mul(u64::from(loop_.repetitions[1])),
            Self::Conditional(ref branch) => Self::total_ticks(&branch.when_true).max(
                branch
                    .when_false
                    .as_ref()
                    .map_or(0, |events| Self::total_ticks(events)),
            ),
            Self::SetPhase { .. } => 0,
            Self::StartAcquisition(ticks) | Self::Acquire(ticks) | Self::AdcAcquire(ticks) => ticks,
            Self::RotorSync {
                estimated_ticks, ..
            } => estimated_ticks,
            Self::ReceiverGate { ticks, .. } => ticks,
            Self::EndAcquisition
            | Self::SpareLine { .. }
            | Self::ReceiverPhase(_)
            | Self::ReceiverStep(_) => 0,
            Self::ExternalGate(_) => 12,
            Self::ProgramStart { .. }
            | Self::ProgramStop(_)
            | Self::AcquisitionProgram { .. }
            | Self::TransmitGate { .. }
            | Self::AmplifierBlank { .. } => 0,
            Self::CarrierOffset { .. } => super::startup::OFFSET_TICKS,
            Self::FinePower(_)
            | Self::VariableFinePower { .. }
            | Self::DecFinePower(_)
            | Self::ThirdFinePower(_)
            | Self::PhaseCode(_)
            | Self::GradientLevel(_) => 0,
            Self::CoarsePower { .. } => 4,
            Self::PulsePair(ref pair) => pair.total,
            Self::PulseTriplet(ref group) => group.total,
            Self::ShapedPair(ref pair) => pair.total,
            Self::ShapedTriplet(ref group) => group.total,
            Self::Gradient(gradient) => gradient.ticks,
        }
    }

    pub fn seconds(&self) -> f64 {
        self.ticks() as f64 / CLOCK
    }

    pub fn pulse_tables(&self) -> &[Option<custom::TablePhase>] {
        match self {
            Self::Pulse { table, .. } => std::slice::from_ref(table),
            Self::PulsePair(pair) => &pair.tables,
            Self::PulseTriplet(group) => &group.tables,
            Self::ShapedPair(pair) => &pair.tables,
            Self::ShapedTriplet(group) => &group.tables,
            _ => &[],
        }
    }

    fn requires_site(&self) -> bool {
        matches!(
            self,
            Self::Loop(_)
                | Self::Conditional(_)
                | Self::SetPhase { .. }
                | Self::AmplifierBlank { .. }
                | Self::CarrierOffset { .. }
                | Self::Pulse { table: Some(_), .. }
                | Self::RotorSync { .. }
                | Self::WindowPulse { .. }
                | Self::VariableDelay { .. }
                | Self::ExternalGate(_)
                | Self::VariableFinePower { .. }
                | Self::ReceiverGate { .. }
                | Self::ReceiverPhase(_)
                | Self::ReceiverStep(_)
                | Self::SpareLine { .. }
                | Self::StartAcquisition(_)
                | Self::Acquire(_)
                | Self::AdcAcquire(_)
                | Self::EndAcquisition
                | Self::ProgramStart { .. }
                | Self::ProgramStop(_)
                | Self::Spinlock { .. }
                | Self::AcquisitionProgram { .. }
                | Self::TransmitGate { .. }
                | Self::Pulse { channel: 1, .. }
                | Self::DecFinePower(_)
                | Self::ThirdFinePower(_)
                | Self::CoarsePower { .. }
                | Self::PulsePair(_)
                | Self::PulseTriplet(_)
                | Self::ShapedPair(_)
                | Self::ShapedTriplet(_)
                | Self::GradientLevel(_)
                | Self::PhaseCode(_)
        )
    }
}

impl Sequence {
    pub fn checks_cosy_thermal_load(&self) -> bool {
        matches!(self, Self::Cosy(cosy) if cosy.saturation.is_some() || cosy.wet.is_some())
    }

    pub fn open(params: &Parameters, runtime: &Path) -> Result<Self> {
        match params.text("seqfil") {
            Some("s2pul") => Ok(Self::S2pul),
            Some("trapdorycpx") => {
                let values = params.values("aYhytrap").context("Missing aYhytrap")?;
                let array = params.text("array").unwrap_or_default();
                ensure!(
                    params.number("ni").unwrap_or_default() <= 1.0
                        && ((array.is_empty() && values.len() == 1)
                            || (array == "aYhytrap" && (2..=32_767).contains(&values.len()))),
                    "Native trapdorycpx accepts one FID or a single aYhytrap array"
                );
                let powers = values
                    .iter()
                    .map(|value| {
                        let power: f64 = value
                            .parse()
                            .context("Invalid RF3 trapdorycpx fine power")?;
                        ensure!(
                            (0.0..=4095.0).contains(&power),
                            "RF3 aYhytrap must be between 0 and 4095"
                        );
                        Ok(power)
                    })
                    .collect::<Result<_>>()?;
                Ok(Self::Trapdor(powers))
            }
            Some("redor2onepul" | "redor2tancp") => {
                let array = params.text("array").unwrap_or_default().trim();
                ensure!(
                    params.number("ni").unwrap_or_default() <= 1.0,
                    "Native REDOR2 accepts a one-dimensional timing and toggle sweep"
                );
                let plan = (!array.is_empty())
                    .then(|| PulseArray::read(params, array))
                    .transpose()?;
                ensure!(
                    plan.as_ref()
                        .is_none_or(|plan| plan.axes.iter().all(|axis| axis
                            .names
                            .iter()
                            .all(|name| matches!(name.as_str(), "nYxy8" | "onYxy8"))))
                        && ["nYxy8", "onYxy8"].into_iter().all(|name| {
                            let arrayed = plan.as_ref().is_some_and(|plan| {
                                plan.axes
                                    .iter()
                                    .any(|axis| axis.names.iter().any(|field| field == name))
                            });
                            arrayed || params.values(name).is_some_and(|values| values.len() == 1)
                        }),
                    "Native REDOR2 arrays are limited to nYxy8 and onYxy8"
                );
                Ok(Self::Redor2(plan))
            }
            Some("redor1onepul" | "redor1tancp") => {
                let gate = "onYxyxy8";
                let values = params
                    .values(gate)
                    .with_context(|| format!("Missing REDOR {gate}"))?;
                let array = params.text("array").unwrap_or_default();
                ensure!(
                    params.number("ni").unwrap_or_default() <= 1.0
                        && ((array.is_empty() && values.len() == 1)
                            || (array == gate && (2..=32_767).contains(&values.len()))),
                    "Native REDOR accepts one FID or a single {gate} array"
                );
                let gates = values
                    .iter()
                    .map(|value| {
                        let enabled: f64 = value
                            .parse()
                            .with_context(|| format!("Invalid REDOR {gate}"))?;
                        ensure!(matches!(enabled, 1.0 | 2.0), "REDOR {gate} must be 1 or 2");
                        Ok(enabled)
                    })
                    .collect::<Result<_>>()?;
                Ok(Self::Redor(gates))
            }
            Some("dcp2tan3drad" | "dcptan3drad" | "dcptan3dspc5") => {
                Ok(Self::Volume(super::indirect_volume::Volume::read(params)?))
            }
            Some("pboxonepul") => Ok(Self::PboxOnepul(solids::PboxOnepul::read_elements(params)?)),
            Some("HOMO2DJ" | "homo2dj") => Ok(Self::JResolved(JResolved::read(params, false)?)),
            Some("HETERO2DJ" | "hetero2dj") => Ok(Self::JResolved(JResolved::read(params, true)?)),
            Some("COSY" | "cosy") => Ok(Self::Cosy(Cosy::read(params, false, false)?)),
            Some("gCOSY" | "gcosy") => Ok(Self::Cosy(Cosy::read(params, false, true)?)),
            Some("gDQCOSY" | "gdqcosy") => Ok(Self::Gdqc(Gdqc::read(params)?)),
            Some("DQCOSY" | "dqcosy") => Ok(Self::Cosy(Cosy::read(params, true, false)?)),
            Some(
                "onepul" | "onepulcpm" | "tancpxcpm" | "onepuldpth" | "hahnecho1d" | "ssecho1d"
                | "onepuldec2" | "tancpxdec2" | "tancpx" | "tancpxidref" | "tancpxecho"
                | "tancpxhahnecho" | "tancpxflip" | "tancpxedit" | "tancpxblew" | "tancpxdumbo"
                | "tancpxpmlg" | "tancpxpips" | "tancpxfslg" | "onepultoss" | "tancpxtoss"
                | "tancpxtoss5" | "onepulHrr" | "onepulhrr" | "onepuldfs" | "onepulsfs" | "repdfs"
                | "hahnechodfs1d" | "phasetest" | "trapdor1d" | "qcpmg1d" | "qcpmgsh1d"
                | "cpcpmg1d" | "tancpechocpmg1d" | "spsmall" | "lgcp" | "rotorsynctest"
                | "masapt1d" | "lgfmcp1d" | "moistlkcp" | "ssecho1dhdec" | "onepulhs" | "onepulref"
                | "tancpxref" | "seac71d" | "dcptan" | "ineptxyonepul" | "ineptxyrefonepul"
                | "ineptxytancp" | "ineptxyreftancp" | "fsredor",
            ) => Ok(Self::Onepul),
            Some(name)
                if solids::is_gradient_experiment(name)
                    || solids::is_rfdr(name)
                    || solids::is_presto(name) =>
            {
                Ok(Self::Onepul)
            }
            Some("wpmlgxmx1d1") => Ok(Self::WindowedShapedPmlg),
            Some("hssmall") => Ok(Self::WindowedSmallAngle),
            Some(
                name @ ("wpmlg2d" | "c7inadwpmlg2d" | "c7inadwdumbot2d" | "c7inadwdumbogen2d"),
            ) => Ok(Self::WindowedIndirect(
                Indirect::saved(params, false)?,
                super::solid_windows::phase_train::WindowedPhaseTrain::read(params, name)?,
            )),
            Some(name) if super::solid_windows::phase_train::supports(name) => {
                Ok(Self::WindowedPhaseTrain(
                    super::solid_windows::phase_train::WindowedPhaseTrain::read(params, name)?,
                ))
            }
            Some(name) if super::solid_windows::supports(name) => Ok(Self::Windowed(
                super::solid_windows::Windowed::read(params, name)?,
            )),
            Some(name) if solids::is_carbon_transfer(name) => {
                Ok(Self::SolidIndirect(Indirect::saved(params, true)?, None))
            }
            Some(name) if solids::is_quadrupolar(name) => Ok(Self::SolidIndirect(
                Indirect::read_quadrupolar(params, solids::whole_echo(name))?,
                None,
            )),
            Some(
                "exsy2d" | "wisetancp2d" | "wiselgcp2d" | "lgcp2d" | "cpinad2d" | "decorcptan2d",
            ) => Ok(Self::SolidIndirect(Indirect::saved(params, true)?, None)),
            Some(
                "pisema2d" | "pisematest1" | "pisematest2" | "sammy2d" | "sammymstlk2d"
                | "jmascacosh2d" | "jmasnca2d" | "jmasnco2d" | "mashmqc2d" | "mashsqc2d"
                | "tancpxhdec" | "tancpxhdeccpmg" | "hh2dhdec" | "idHetcor" | "idInept",
            ) => Ok(Self::SolidIndirect(Indirect::saved(params, false)?, None)),
            Some(name) if solids::TUNING_NAMES.contains(&name) => Ok(Self::Onepul),
            Some(name) if solids::OFFSET_HETCOR.contains(&name) => {
                Ok(Self::SolidIndirect(Indirect::saved(params, false)?, None))
            }
            Some("hetcortancp2d" | "hetcorlgcp2d") => Ok(Self::SolidIndirect(
                Indirect::saved(params, true)?,
                Some(Arc::new(solids::Fslg::read(params)?)),
            )),
            Some(
                name @ ("tancpxt1" | "tancpht1" | "twopul" | "satrec1d" | "onepult1rho"
                | "tancpxt1rho" | "tancpht1rho" | "shapedtwopul1d" | "r2inv1d" | "codex1d"),
            ) => {
                let parameter = match name {
                    "r2inv1d" => "tXr2inv",
                    "codex1d" => "tXmix",
                    name if name.ends_with("t1rho") => "tlock",
                    _ => "d2",
                };
                let scale = if parameter != "d2" && params.is_pulse(parameter) {
                    1e-6
                } else {
                    1.0
                };
                let delays = params
                    .values(parameter)
                    .with_context(|| format!("Missing {name} {parameter}"))?;
                let array = params.text("array").unwrap_or_default();
                ensure!(
                    params.number("ni").unwrap_or_default() <= 1.0
                        && (matches!((array, delays.len()), ("", 1))
                            || array == parameter && (2..=8192).contains(&delays.len())),
                    "400-MR {name} accepts a single {parameter} or array='{parameter}'"
                );
                let delays = delays
                    .iter()
                    .map(|delay| {
                        let value: f64 = delay
                            .parse()
                            .with_context(|| format!("Invalid {name} {parameter}"))?;
                        let seconds = value * scale;
                        ensure!(
                            (0.0..=600.0).contains(&seconds),
                            "{name} {parameter} outside 0–600 seconds"
                        );
                        Ok(seconds)
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(Self::SolidRecovery {
                    delays,
                    uses_d2: parameter == "d2",
                })
            }
            Some("gHSQC" | "ghsqc") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Ghsqc,
            )?)),
            Some("gHSQCAD" | "ghsqcad") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Ghsqcad,
            )?)),
            Some("HSQC" | "hsqc") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Hsqc,
            )?)),
            Some("gHMQC" | "ghmqc") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Ghmqc,
            )?)),
            Some("HMQC" | "hmqc") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Hmqc,
            )?)),
            Some("gHMBCAD" | "ghmbcad") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Ghmbcad,
            )?)),
            Some("gHMBC" | "ghmbc") => Ok(Self::Heteronuclear(Heteronuclear::read(
                params,
                Correlation::Ghmbc,
            )?)),
            Some("TOCSY" | "tocsy") => Ok(Self::Tocsy(Tocsy::read(params, false)?)),
            Some("zTOCSY" | "ztocsy") => Ok(Self::Tocsy(Tocsy::read(params, true)?)),
            Some("ROESY" | "roesy") => Ok(Self::Roesy(Roesy::read(params)?)),
            Some("NOESY" | "noesy") => Ok(Self::Noesy(Noesy::read(params)?)),
            Some("onepulxyr" | "tancpxyr") => {
                let parameter = if params.text("seqfil") == Some("onepulxyr") {
                    "aX90"
                } else {
                    "aXhx"
                };
                let values = params
                    .values(parameter)
                    .with_context(|| format!("Missing paired solids {parameter}"))?;
                let array = params.text("array").unwrap_or_default();
                ensure!(
                    params.number("ni").unwrap_or_default() <= 1.0
                        && ((array.is_empty() && values.len() == 1)
                            || (array == parameter && (2..=64).contains(&values.len()))),
                    "Native paired solids accepts a single experiment or a single {parameter} array"
                );
                let powers = values
                    .iter()
                    .map(|value| {
                        let power: f64 = value
                            .parse()
                            .with_context(|| format!("Invalid paired solids {parameter}"))?;
                        ensure!(
                            (0.0..=4095.0).contains(&power),
                            "Invalid paired solids {parameter}"
                        );
                        Ok(power)
                    })
                    .collect::<Result<_>>()?;
                Ok(Self::PairedSolids(powers))
            }
            Some("hetcorlgcp2dxyr") => {
                ensure!(
                    params.text("sampling") != Some("sparse"),
                    "Sparse 400-MR paired HETCOR sampling needs its original schedule"
                );
                Ok(Self::SolidIndirect(
                    Indirect::read(params, false, false, 0.0)?,
                    None,
                ))
            }
            Some(name) => {
                let plan = if params.number("ni").unwrap_or_default() > 1.0 {
                    CustomPlan::Indirect(Indirect::saved(params, true)?)
                } else {
                    let array = params.text("array").unwrap_or_default().trim();
                    if array.is_empty() {
                        CustomPlan::Single
                    } else {
                        CustomPlan::Array(PulseArray::read(params, array)?)
                    }
                };
                Ok(Self::Custom(Custom {
                    program: custom::Program::open_mr(name, runtime)?,
                    plan,
                }))
            }
            None => anyhow::bail!("The saved experiment needs a VNMR seqfil parameter"),
        }
    }

    pub fn volume(&self) -> Option<&super::indirect_volume::Volume> {
        if let Self::Volume(plan) = self {
            Some(plan)
        } else {
            None
        }
    }

    pub fn allows_custom_adc(&self) -> bool {
        matches!(self, Self::Custom(_))
    }

    pub fn allows_status_decoupling(&self) -> bool {
        matches!(
            self,
            Self::Custom(_) | Self::Heteronuclear(_) | Self::JResolved(_)
        )
    }

    pub fn is_quadrupolar(&self, params: &Parameters) -> bool {
        self.is_solid()
            && params
                .text("seqfil")
                .is_some_and(solids::supports_quadrupolar_observe)
    }

    pub fn allows_low_band_rf_events(&self) -> bool {
        matches!(self, Self::Custom(_) | Self::PboxOnepul(_))
    }

    pub fn is_solid(&self) -> bool {
        matches!(
            self,
            Self::Onepul
                | Self::Volume(_)
                | Self::Trapdor(_)
                | Self::Redor(_)
                | Self::Redor2(_)
                | Self::PairedSolids(_)
                | Self::PboxOnepul(_)
                | Self::SolidIndirect(..)
                | Self::SolidRecovery { .. }
        )
    }

    pub fn count(&self) -> u32 {
        let increments = match self {
            Self::Volume(plan) => plan.count() / plan.phase_count(),
            Self::Cosy(cosy) => cosy.increments,
            Self::Gdqc(gdqc) => gdqc.plan.increments,
            Self::JResolved(resolved) => resolved.plan.increments,
            Self::Custom(Custom {
                plan: CustomPlan::Indirect(plan),
                ..
            }) => plan.increments,
            Self::Custom(Custom {
                plan: CustomPlan::Array(plan),
                ..
            }) => plan.count,
            Self::Noesy(noesy) => noesy.plan.increments,
            Self::Roesy(roesy) => roesy.plan.increments,
            Self::Tocsy(tocsy) => tocsy.plan.increments,
            Self::Heteronuclear(correlation) => correlation.plan.increments,
            Self::SolidIndirect(plan, _) | Self::WindowedIndirect(plan, _) => plan.increments,
            Self::SolidRecovery { delays, .. } => delays.len() as u32,
            Self::Trapdor(powers) | Self::PairedSolids(powers) => powers.len() as u32,
            Self::Redor(gates) => gates.len() as u32,
            Self::Redor2(plan) => plan.as_ref().map_or(1, |plan| plan.count),
            Self::PboxOnepul(elements) => elements.len() as u32,
            _ => 1,
        };
        increments * self.phases()
    }

    pub fn phases(&self) -> u32 {
        match self {
            Self::Volume(plan) => plan.phase_count(),
            Self::Cosy(cosy) => cosy.phases,
            Self::Gdqc(gdqc) => gdqc.plan.phases,
            Self::Custom(Custom {
                plan: CustomPlan::Indirect(plan),
                ..
            }) => plan.phases,
            Self::Noesy(noesy) => noesy.plan.phases,
            Self::Roesy(roesy) => roesy.plan.phases,
            Self::Tocsy(tocsy) => tocsy.plan.phases,
            Self::Heteronuclear(correlation) => correlation.plan.phases,
            Self::SolidIndirect(plan, _) | Self::WindowedIndirect(plan, _) => plan.phases,
            _ => 1,
        }
    }

    pub fn manual_d2_axis(&self) -> Option<(u32, u32)> {
        if let Self::Custom(Custom {
            plan: CustomPlan::Array(plan),
            ..
        }) = self
        {
            plan.d2_axis()
        } else {
            None
        }
    }

    pub fn sets_indirect_counter(&self) -> bool {
        !matches!(
            self,
            Self::SolidRecovery { uses_d2: false, .. }
                | Self::Volume(_)
                | Self::Trapdor(_)
                | Self::Redor(_)
                | Self::Redor2(_)
                | Self::PairedSolids(_)
                | Self::PboxOnepul(_)
                | Self::Custom(Custom {
                    plan: CustomPlan::Array(_),
                    ..
                })
        )
    }

    pub fn archived_array_elements(&self) -> Option<u32> {
        match self {
            Self::Volume(plan) => Some(plan.array_elements()),
            Self::PboxOnepul(elements) if elements.len() > 1 => Some(1),
            Self::Custom(Custom {
                plan: CustomPlan::Indirect(plan),
                ..
            }) => Some(u32::from(plan.increments > 1) + u32::from(plan.phases > 1)),
            Self::SolidIndirect(plan, _) if plan.paired_report.is_some() => {
                Some(u32::from(plan.increments > 1) + u32::from(plan.phases > 1))
            }
            _ => None,
        }
    }

    pub fn solid_indirect_timing(&self) -> Option<[f64; 2]> {
        let (Self::SolidIndirect(plan, _) | Self::WindowedIndirect(plan, _)) = self else {
            return None;
        };
        if let Some(last) = plan.paired_report {
            use super::indirect_volume::reported_delay;
            return Some([reported_delay(last), reported_delay(1.0 / plan.sweep)]);
        }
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
        ensure!(
            !matches!(self, Self::SolidRecovery { .. } | Self::Volume(_)),
            "Use --inspect-mr-site for 400-MR inversion recovery"
        );
        ensure!(
            !matches!(
                self,
                Self::Trapdor(_) | Self::Redor(_) | Self::Redor2(_) | Self::PairedSolids(_)
            ),
            "Use --inspect-mr-site for a verified 400-MR third-transmitter profile"
        );
        Ok(())
    }

    pub fn allows_parameter(&self, name: &str) -> bool {
        name == "seqfil"
            || matches!(self, Self::Windowed(_)) && super::solid_windows::PARAMETERS.contains(&name)
            || matches!(
                self,
                Self::WindowedPhaseTrain(_) | Self::WindowedIndirect(..)
            ) && super::solid_windows::phase_train::PARAMETERS.contains(&name)
            || matches!(self, Self::WindowedSmallAngle)
                && super::solid_windows::hssmall::PARAMETERS.contains(&name)
            || matches!(self, Self::WindowedShapedPmlg)
                && (super::solid_windows::phase_train::PARAMETERS.contains(&name)
                    || matches!(name, "nXwpmlg" | "ofXwpmlg"))
            || self.is_solid() && solids::PARAMETERS.contains(&name)
            || matches!(self, Self::SolidIndirect(..))
                && solids::QUADRUPOLAR_PARAMETERS.contains(&name)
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
        transmitters: usize,
        console_id: ConsoleId,
    ) -> Result<CompiledElements> {
        let mut elements = Vec::with_capacity(self.count() as usize);
        let mut archive_edits = custom::AcquisitionEdits::new();
        let mut current_edits = custom::AcquisitionEdits::new();
        match self {
            Self::PboxOnepul(pulses) => {
                for pulse in pulses {
                    elements.push(pulse.element(params, scan, patterns)?);
                }
            }
            Self::S2pul => {
                let mut events = vec![Event::Delay(scan.d1)];
                if scan.p1 > 0 {
                    events.push(Event::Pulse {
                        channel: 0,
                        width: scan.p1,
                        before: scan.rof1,
                        after: scan.rof2,
                        phase: PHASE_ZERO,
                        table: None,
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
                    table: None,
                    shape: None,
                });
                elements.push(Element {
                    events,
                    phase_code: Vec::new(),
                    initial_phase: Vec::new(),
                    solid: None,
                });
            }
            Self::JResolved(resolved) => {
                for index in 0..resolved.plan.increments {
                    elements.push(resolved.element(params, scan, runtime, patterns, index)?);
                }
            }
            Self::Gdqc(gdqc) => {
                for index in 0..gdqc.plan.increments {
                    for phase in 0..gdqc.plan.phases {
                        elements.push(gdqc.element(scan, runtime, patterns, index, phase == 1)?);
                    }
                }
            }
            Self::Cosy(cosy) => {
                for increment in 0..cosy.increments {
                    for phase in 0..cosy.phases {
                        elements.push(cosy.element(
                            increment,
                            phase == 1,
                            scan,
                            runtime,
                            patterns,
                        )?);
                    }
                }
            }
            Self::Windowed(window) => elements.push(window.element()),
            Self::WindowedPhaseTrain(window) => elements.push(window.element()),
            Self::WindowedSmallAngle => {
                elements.push(super::solid_windows::hssmall::element(params)?);
            }
            Self::WindowedShapedPmlg => {
                elements.push(super::solid_windows::shaped_pmlg::element(
                    params, patterns,
                )?);
            }
            Self::WindowedIndirect(plan, window) => {
                let maximum = plan.delay(plan.increments - 1);
                let (recoupling, pmlg) = if let Some(kind) = window.c7_kind() {
                    let pulse = solids::windowed_c7(params, patterns, kind)?;
                    window.check_c7_duty(params, pulse, maximum)?;
                    (Some(pulse), None)
                } else {
                    let mix = window.pmlg_mix(params, maximum)?;
                    let (power, waveform) = solids::pmlg_evolution(params, patterns)?;
                    (
                        None,
                        Some(super::solid_windows::phase_train::PmlgEvolution {
                            power,
                            waveform,
                            mix,
                        }),
                    )
                };
                for index in 0..plan.increments {
                    let delay = plan.delay(index);
                    for phase in 0..plan.phases {
                        let element = if let Some(pulse) = recoupling {
                            window.c7_element(pulse, delay, phase == 1)
                        } else {
                            window.pmlg_element(
                                pmlg.expect("PMLG experiment has a waveform"),
                                delay,
                                phase == 1,
                            )
                        };
                        elements.push(element);
                    }
                }
            }
            Self::Volume(plan) => {
                let programs = solids::volume_spc5(params)?;
                for position in 0..plan.count() {
                    let solid = Onepul::read_rad(
                        params,
                        plan.element(position),
                        programs.clone(),
                        console_id,
                    )?;
                    elements.push(Element {
                        events: Vec::new(),
                        phase_code: Vec::new(),
                        initial_phase: solid.initial_phase(),
                        solid: Some(solid),
                    });
                }
            }
            Self::Onepul => {
                let mut solid = Onepul::read(params, console_id)?;
                solid.prepare_tuning(runtime, patterns)?;
                elements.push(Element {
                    events: Vec::new(),
                    phase_code: Vec::new(),
                    initial_phase: solid.initial_phase(),
                    solid: Some(solid),
                });
            }
            Self::Trapdor(powers) | Self::PairedSolids(powers) => {
                let power_parameter = if matches!(self, Self::Trapdor(_)) {
                    "aYhytrap"
                } else if params.text("seqfil") == Some("tancpxyr") {
                    "aXhx"
                } else {
                    "aX90"
                };
                let mut selected = params.clone();
                for power in powers {
                    selected.set(power_parameter, power.to_string());
                    let solid = Onepul::read(&selected, console_id)?;
                    elements.push(Element {
                        events: Vec::new(),
                        phase_code: Vec::new(),
                        initial_phase: solid.initial_phase(),
                        solid: Some(solid),
                    });
                }
            }
            Self::Redor(gates) => {
                let mut selected = params.clone();
                for gate in gates {
                    selected.set("onYxyxy8", gate.to_string());
                    let solid = Onepul::read(&selected, console_id)?;
                    elements.push(Element {
                        events: Vec::new(),
                        phase_code: Vec::new(),
                        initial_phase: solid.initial_phase(),
                        solid: Some(solid),
                    });
                }
            }
            Self::Redor2(plan) => {
                let mut selected = params.clone();
                for index in 0..self.count() {
                    if let Some(plan) = plan {
                        plan.select(params, &mut selected, index as usize);
                    }
                    let solid = Onepul::read(&selected, console_id)?;
                    elements.push(Element {
                        events: Vec::new(),
                        phase_code: Vec::new(),
                        initial_phase: solid.initial_phase(),
                        solid: Some(solid),
                    });
                }
            }
            Self::SolidRecovery { delays, .. } => {
                for &delay in delays {
                    let solid = Onepul::read_relaxation(params, delay, console_id)?;
                    elements.push(Element {
                        events: Vec::new(),
                        phase_code: Vec::new(),
                        initial_phase: solid.initial_phase(),
                        solid: Some(solid),
                    });
                }
            }
            Self::SolidIndirect(plan, fslg) => {
                let maximum = plan.delay(plan.increments - 1);
                let assets = solids::IndirectAssets::read(params, maximum, fslg.clone())?;
                for index in 0..plan.increments {
                    let evolution = plan.delay(index);
                    for phase in 1..=plan.phases {
                        let solid = Onepul::read_indirect(
                            params,
                            evolution,
                            maximum,
                            index,
                            phase == 2,
                            assets.clone(),
                            console_id,
                        )?;
                        elements.push(Element {
                            events: Vec::new(),
                            phase_code: Vec::new(),
                            initial_phase: solid.initial_phase(),
                            solid: Some(solid),
                        });
                    }
                }
            }
            Self::Custom(source) => {
                let mut registers = CustomElementState {
                    fine_steps: [16; 2],
                    phase_steps: [0; 3],
                    archive_edits: custom::AcquisitionEdits::new(),
                    current_edits: custom::AcquisitionEdits::new(),
                    scan_memory: custom::ScanMemory::default(),
                };
                if let CustomPlan::Indirect(plan) = &source.plan {
                    let mut current = params.clone();
                    // NVPSG advances d2 by adding one dwell after the phase
                    // pair. Recomputing from the index can round to a different
                    // controller tick at the half-tick boundary.
                    let mut d2 = plan.start;
                    let dwell = 1.0 / plan.sweep;
                    for index in 0..plan.increments {
                        current.set("d2", d2.to_string());
                        for phase in 1..=plan.phases {
                            current.set("phase", phase.to_string());
                            elements.push(source.element(
                                &current,
                                params,
                                scan,
                                runtime,
                                patterns,
                                transmitters,
                                console_id,
                                [index * plan.phases + phase, index],
                                &mut registers,
                            )?);
                        }
                        d2 += dwell;
                    }
                } else if let CustomPlan::Array(plan) = &source.plan {
                    let mut current = params.clone();
                    for index in 0..plan.count {
                        plan.select(params, &mut current, index as usize);
                        elements.push(
                            source.element(
                                &current,
                                params,
                                scan,
                                runtime,
                                patterns,
                                transmitters,
                                console_id,
                                [
                                    index + 1,
                                    plan.d2_axis()
                                        .map_or(0, |(values, inner)| index / inner % values),
                                ],
                                &mut registers,
                            )?,
                        );
                    }
                } else {
                    elements.push(source.element(
                        params,
                        params,
                        scan,
                        runtime,
                        patterns,
                        transmitters,
                        console_id,
                        [1, 0],
                        &mut registers,
                    )?);
                }
                archive_edits = registers.archive_edits;
                current_edits = registers.current_edits;
            }
            Self::Heteronuclear(correlation) => {
                for index in 0..correlation.plan.increments {
                    for phase in 1..=correlation.plan.phases {
                        elements.push(correlation.element(
                            params,
                            scan,
                            runtime,
                            patterns,
                            index,
                            phase == 2,
                        )?);
                    }
                }
            }
            Self::Tocsy(tocsy) => {
                for index in 0..tocsy.plan.increments {
                    for phase in 1..=tocsy.plan.phases {
                        elements.push(tocsy.element(scan, runtime, patterns, index, phase == 2)?);
                    }
                }
            }
            Self::Roesy(roesy) => {
                for index in 0..roesy.plan.increments {
                    for phase in 1..=roesy.plan.phases {
                        elements.push(roesy.element(scan, runtime, patterns, index, phase)?);
                    }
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
        Ok(CompiledElements {
            elements,
            archive_edits,
            current_edits,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct ExplicitAcquisition {
    active: bool,
    closed: bool,
    receiver_off: bool,
    between_windows: bool,
    adc_clock: bool,
    begins_in_adc_loop: bool,
    points: u32,
    ticks: u64,
}

pub(super) fn rf3_receiver_recovery_ticks(delay: f64) -> u64 {
    // DDR starts with fixed 2 µs recovery. A remainder through 50 ns
    // is omitted; longer tails round independently of the fixed recovery.
    let remainder = delay - 2e-6;
    delay_ticks(2e-6)
        + if remainder > 50e-9 {
            delay_ticks(remainder)
        } else {
            0
        }
}

impl ExplicitAcquisition {
    fn start(&mut self, delay: f64) -> Result<Event> {
        ensure!(
            !self.active && !self.closed,
            "400-MR supports one explicit acquisition per scan"
        );
        ensure!(
            (2e-6..=1e-3).contains(&delay),
            "400-MR startacq delay must be 2–1000 µs"
        );
        self.active = true;
        Ok(Event::StartAcquisition(delay_ticks(delay)))
    }

    fn segment(&mut self, params: &Parameters, points: f64, dwell: f64) -> Result<Event> {
        ensure!(
            !self.receiver_off,
            "Use rcvron before collecting another 400-MR acquisition window"
        );
        ensure!(
            !self.adc_clock,
            "400-MR acquisition cannot mix ADC and sweep-width windows"
        );
        self.between_windows = false;
        let sw = params.number("sw").context("Missing 400-MR sweep width")?;
        let expected = params.number("np").context("Missing 400-MR sample count")?;
        ensure!(
            (dwell * sw - 1.0).abs() <= 1e-9,
            "400-MR explicit acquisition dwell must match 1/sw"
        );
        ensure!(
            f64::from(self.points) + points <= expected,
            "400-MR explicit acquisition exceeds saved np"
        );
        let ticks = delay_ticks(0.5 * points * dwell);
        self.points += points as u32;
        self.ticks += ticks;
        Ok(Event::Acquire(ticks))
    }

    fn adc_segment(&mut self, params: &Parameters, clocks: u32) -> Result<Event> {
        ensure!(
            !self.receiver_off,
            "Use rcvron before collecting another 400-MR ADC window"
        );
        ensure!(
            self.points == 0,
            "400-MR acquisition cannot mix ADC and sweep-width windows"
        );
        self.between_windows = false;
        self.adc_clock = true;
        let ticks = u64::from(clocks) * 16;
        self.ticks += ticks;
        self.check_adc_duration(params)?;
        Ok(Event::AdcAcquire(ticks))
    }

    fn check_adc_duration(&self, params: &Parameters) -> Result<()> {
        let available = delay_ticks(params.number("at").context("Missing 400-MR at")?);
        ensure!(
            self.ticks <= available,
            "400-MR ADC receiver windows exceed the configured acquisition time"
        );
        Ok(())
    }

    fn repeat(&mut self, before: Self, count: u32, params: &Parameters) -> Result<()> {
        ensure!(
            self.receiver_off == before.receiver_off
                && self.between_windows == before.between_windows,
            "400-MR acquisition loop must restore its receiver gate state"
        );
        if before.ticks == 0 {
            ensure!(
                self.adc_clock && before.receiver_off && self.ticks > 0,
                "A 400-MR acquisition loop without a prior sample must collect a gated ADC window"
            );
            self.begins_in_adc_loop = true;
        }
        let points =
            u64::from(self.points - before.points) * u64::from(count) + u64::from(before.points);
        ensure!(
            points as f64 <= params.number("np").context("Missing 400-MR np")?,
            "400-MR acquisition loop collects more than saved np"
        );
        self.points = points as u32;
        self.ticks = (self.ticks - before.ticks) * u64::from(count) + before.ticks;
        if self.adc_clock {
            self.check_adc_duration(params)?;
        }
        Ok(())
    }

    fn finish(&mut self, params: &Parameters) -> Result<Event> {
        ensure!(self.active, "400-MR endacq needs an open acquisition");
        ensure!(
            !self.between_windows || (self.begins_in_adc_loop && self.receiver_off),
            "400-MR explicit acquisition segments must be contiguous to endacq after the last window"
        );
        if self.adc_clock {
            ensure!(
                self.ticks != 0,
                "400-MR ADC acquisition needs a receiver window"
            );
            self.check_adc_duration(params)?;
        } else {
            ensure!(
                params.number("np") == Some(f64::from(self.points))
                    && params.number("at").map(delay_ticks) == Some(self.ticks),
                "400-MR explicit acquisition must collect all saved points in the configured acquisition time"
            );
        }
        self.active = false;
        self.closed = true;
        Ok(Event::EndAcquisition)
    }
}

struct LoopFrame {
    count: u32,
    counter: u32,
    repetitions: [u32; 2],
    outer: Vec<Event>,
    programmed: [bool; 3],
    transmit: [bool; 3],
    gradient: u32,
    acquisition: Option<ExplicitAcquisition>,
}

struct ConditionalFrame {
    register: u32,
    even: bool,
    prior: Vec<Event>,
    when_true: Option<Vec<Event>>,
}

struct CustomElementState {
    fine_steps: [u32; 2],
    phase_steps: [u32; 3],
    archive_edits: custom::AcquisitionEdits,
    current_edits: custom::AcquisitionEdits,
    scan_memory: custom::ScanMemory,
}

impl Custom {
    fn element(
        &self,
        params: &Parameters,
        saved: &Parameters,
        scan: Scan,
        runtime: &Path,
        patterns: &mut Patterns,
        transmitters: usize,
        console_id: ConsoleId,
        element: [u32; 2],
        registers: &mut CustomElementState,
    ) -> Result<Element> {
        let custom::ScanEvents {
            events: input,
            phase_steps,
            archive_edits,
            current_edits,
        } = self.program.events_from_saved(
            params,
            saved,
            custom::ScanInput {
                delays: [
                    params.number("d1").context("Missing d1")?,
                    params.number("d2").context("Missing d2")?,
                ],
                recovery: [scan.rof1 as f64 / CLOCK, scan.rof2 as f64 / CLOCK],
                element,
                transmitters,
                phase_steps: registers.phase_steps,
            },
            &mut registers.scan_memory,
        )?;
        registers.phase_steps = phase_steps;
        registers.archive_edits.extend(archive_edits);
        registers.current_edits.extend(current_edits);
        if transmitters == 3 {
            ensure!(
                params
                    .text("dm")
                    .is_none_or(|mode| mode.bytes().all(|flag| flag == b'n'))
                    && params.text("dm2").is_none_or(|mode| {
                        mode == "nny" || mode.bytes().all(|flag| flag == b'n')
                    })
                    && input.iter().all(|event| matches!(
                        event,
                        custom::Event::Status { .. }
                            | custom::Event::Delay(_)
                            | custom::Event::PhaseCode(_)
                            | custom::Event::ReceiverPhase(_)
                            | custom::Event::ReceiverStep(_)
                            | custom::Event::ReceiverGate(_)
                            | custom::Event::SetPhase { .. }
                            | custom::Event::CarrierOffset { .. }
                            | custom::Event::Pulse { .. }
                            | custom::Event::PulseTriplet { .. }
                            | custom::Event::ShapedTriplet { .. }
                            | custom::Event::LoopBegin { .. }
                            | custom::Event::LoopEnd
                            | custom::Event::InitialPhase { force: false, .. }
                            | custom::Event::ProgramStart { channel: 2, .. }
                            | custom::Event::ProgramStop(_)
                            | custom::Event::Contact { .. }
                            | custom::Event::SolidDseqStart { channel: 1 | 2, .. }
                            | custom::Event::SolidDseqStop { channel: 1 | 2, .. }
                            | custom::Event::SpareLine {
                                channel: 0,
                                line: 0,
                                ..
                            }
                            | custom::Event::ObserveFinePower(_)
                            | custom::Event::DecouplerFinePower(_)
                            | custom::Event::ThirdFinePower(_)
                            | custom::Event::CoarsePower { .. }
                            | custom::Event::AmplifierBlank { .. }
                            | custom::Event::TransmitGate { .. }
                            | custom::Event::StartAcquisition(_)
                            | custom::Event::Acquire { .. }
                            | custom::Event::EndAcquisition
                    )),
                "Custom RF3 requires verified RF events and idle status decoupling"
            );
            let is_acquisition = |event: &custom::Event| {
                matches!(
                    event,
                    custom::Event::StartAcquisition(_)
                        | custom::Event::Acquire { .. }
                        | custom::Event::EndAcquisition
                )
            };
            if let Some(start) = input.iter().position(is_acquisition) {
                ensure!(
                    params.text("dm2") != Some("nny")
                        && matches!(
                            input.get(start..start + 3),
                            Some([
                                custom::Event::StartAcquisition(_),
                                custom::Event::Acquire { .. },
                                custom::Event::EndAcquisition,
                            ])
                        )
                        && !input[start + 3..].iter().any(is_acquisition),
                    "Custom RF3 requires one startacq/acquire/endacq window with explicit decoupling"
                );
            }
        }
        let mut events = Vec::new();
        let mut phase_code = Vec::new();
        let mut initial_phase = Vec::new();
        let mut gradient_level = 0;
        let mut loops: Vec<LoopFrame> = Vec::new();
        let mut conditionals: Vec<ConditionalFrame> = Vec::new();
        let mut programmed = [false; 3];
        let mut solid_dseq = [None; 3];
        let mut contact_ticks = 0;
        let mut acquisition_program = false;
        let mut rf3_acquisition_program = false;
        let mut transmit = [false; 3];
        let mut receiver_on = false;
        let mut spare_lines = [0; 2];
        let saved_offsets =
            ["tof", "dof", "dof2"].map(|name| params.number(name).unwrap_or_default());
        let mut offsets = saved_offsets;
        let mut acquisition = ExplicitAcquisition::default();
        let mut pbox_shapes = BTreeMap::new();
        let nf = |value| -> Result<u32> {
            ensure!(
                (0.0..=4095.0).contains(&value),
                "400-MR fine RF power {value} exceeds the 0–4095 range"
            );
            Ok((value * (65535.0 / 4095.0)) as u32)
        };
        let firmware_phase = |phase| if phase == 6 { PHASE_OPH } else { phase + 8 };
        for event in input {
            ensure!(
                !rf3_acquisition_program,
                "With programmed RF3 readout, status C must be the final PSG event"
            );
            if let custom::Event::VariableFineStep { channel, step } = event {
                if !programmed[channel] {
                    registers.fine_steps[channel] = step;
                }
                continue;
            }
            if acquisition.active {
                ensure!(
                    matches!(
                        event,
                        custom::Event::Acquire { .. }
                            | custom::Event::EndAcquisition
                            | custom::Event::AdcWindow { .. }
                            | custom::Event::Delay(_)
                            | custom::Event::ReceiverGate(_)
                            | custom::Event::LoopBegin { .. }
                            | custom::Event::LoopEnd
                    ) || (acquisition.receiver_off || acquisition.ticks == 0)
                        && matches!(
                            event,
                            custom::Event::PhaseCode(_)
                                | custom::Event::SetPhase { channel: 0, .. }
                                | custom::Event::ObserveFinePower(_)
                                | custom::Event::VariableFinePower { channel: 0, .. }
                        )
                        || acquisition.receiver_off
                            && matches!(
                                event,
                                custom::Event::Pulse { channel: 0, .. }
                                    | custom::Event::TransmitGate { channel: 0, .. }
                                    | custom::Event::AmplifierBlank { channel: 0, .. }
                                    | custom::Event::CoarsePower { channel: 0, .. }
                            ),
                    "400-MR explicit acquisition requires rcvroff before RF1 operations between receiver windows"
                );
            }
            if !conditionals.is_empty() {
                ensure!(
                    !matches!(
                        event,
                        custom::Event::Status { .. }
                            | custom::Event::ProgramStart { .. }
                            | custom::Event::CoherentTrainStart { .. }
                            | custom::Event::SweepStart { .. }
                            | custom::Event::OffsetPulseStart { .. }
                            | custom::Event::HomonuclearStart { .. }
                            | custom::Event::ProgramStop(_)
                            | custom::Event::Contact { .. }
                            | custom::Event::SolidDseqStart { .. }
                            | custom::Event::SolidDseqStop { .. }
                            | custom::Event::RotorSync { .. }
                            | custom::Event::ExternalGate(_)
                            | custom::Event::StartAcquisition(_)
                            | custom::Event::Acquire { .. }
                            | custom::Event::EndAcquisition
                            | custom::Event::AdcWindow { .. }
                    ),
                    "400-MR real-time conditionals cannot change status, gate the receiver, wait for triggers or start/stop programmable decoupling"
                );
            }
            match event {
                custom::Event::DefinePboxShape { name, shape } => {
                    ensure!(
                        pbox_shapes.len() < 128,
                        "Too many generated 400-MR Pbox waveforms in one element"
                    );
                    pbox_shapes.insert(name, shape);
                }
                custom::Event::ReceiverGate(on) => {
                    ensure!(
                        !programmed[0]
                            && !transmit[0]
                            && (loops.is_empty()
                                || loops
                                    .last()
                                    .is_some_and(|frame| frame.acquisition.is_some()))
                            && conditionals.is_empty(),
                        "400-MR receiver switching needs idle RF1 outside conditionals and unvalidated loops"
                    );
                    let ticks = if on {
                        let recovery = params.number("rof3").unwrap_or(2e-6);
                        let seconds = if params.is_pulse("rof3") {
                            recovery * 1e-6
                        } else {
                            recovery
                        };
                        ensure!(
                            (0.05e-6..=1e-3).contains(&seconds),
                            "400-MR receiver rof3 is outside 0.05–1000 µs"
                        );
                        delay_ticks(seconds)
                    } else {
                        0
                    };
                    if acquisition.active {
                        acquisition.receiver_off = !on;
                        acquisition.between_windows = true;
                    }
                    receiver_on = on;
                    events.push(Event::ReceiverGate { on, ticks });
                }
                custom::Event::SpareLine { channel, line, on } => {
                    ensure!(
                        !programmed[channel] && loops.is_empty() && conditionals.is_empty(),
                        "400-MR spare-line switching requires an available RF controller outside loops and conditionals"
                    );
                    let mask = 1 << line;
                    if on {
                        spare_lines[channel] |= mask;
                    } else {
                        spare_lines[channel] &= !mask;
                    }
                    events.push(Event::SpareLine { channel, mask, on });
                }
                custom::Event::Status { acquire } => {
                    ensure!(
                        solid_dseq.iter().all(Option::is_none),
                        "Stop Solidspack decoupling before changing VNMR status"
                    );
                    ensure!(
                        !programmed[2],
                        "Stop programmed RF3 before changing VNMR status"
                    );
                    ensure!(
                        !acquire || offsets == saved_offsets,
                        "Restore saved RF offsets before acquisition"
                    );
                    ensure!(
                        loops.is_empty(),
                        "VNMR status must be outside a 400-MR hardware loop"
                    );
                    if acquire
                        && let Some(waveform) =
                            patterns.acquisition_decoupling(1, runtime, params)?
                    {
                        ensure!(
                            !programmed[1] && !transmit[1],
                            "Close explicit RF2 decoupling before status C"
                        );
                        events.push(Event::AcquisitionProgram {
                            channel: 1,
                            waveform,
                        });
                        programmed[1] = true;
                        acquisition_program = true;
                    } else if programmed[1] {
                        events.push(Event::ProgramStop(1));
                        programmed[1] = false;
                        transmit[1] = false;
                    }
                    if acquire && transmitters == 3 && params.text("dm2") == Some("nny") {
                        ensure!(
                            !transmit[2] && params.text("homo").is_none_or(|mode| mode == "n"),
                            "RF3 readout requires an idle gate and homo='n'"
                        );
                        let waveform = patterns
                            .acquisition_decoupling(2, runtime, params)?
                            .context("Missing status C RF3 waveform")?;
                        events.push(Event::AcquisitionProgram {
                            channel: 2,
                            waveform,
                        });
                        programmed[2] = true;
                        rf3_acquisition_program = true;
                    }
                }
                custom::Event::PhaseCode(words) => {
                    if loops.is_empty() && conditionals.is_empty() && events.is_empty() {
                        phase_code.extend(words);
                    } else {
                        events.push(Event::PhaseCode(words));
                    }
                }
                custom::Event::SetPhase {
                    channel,
                    register,
                    table,
                    increment,
                } => {
                    ensure!(
                        !programmed[channel],
                        "Cannot set RF{} phase during programmable decoupling",
                        channel + 1
                    );
                    events.push(Event::SetPhase {
                        channel,
                        register,
                        table,
                        increment,
                    });
                }
                custom::Event::ConditionalBegin { register, even } => {
                    ensure!(
                        !programmed.contains(&true)
                            && !transmit.contains(&true)
                            && gradient_level == 0,
                        "Custom 400-MR conditionals require idle RF and gradients at entry"
                    );
                    conditionals.push(ConditionalFrame {
                        register,
                        even,
                        prior: std::mem::take(&mut events),
                        when_true: None,
                    });
                }
                custom::Event::ConditionalElse | custom::Event::ConditionalEnd => {
                    ensure!(
                        !transmit.contains(&true) && gradient_level == 0,
                        "Custom 400-MR conditional branches must end with RF and gradients idle"
                    );
                    let mut frame = conditionals
                        .pop()
                        .context("Missing 400-MR conditional start")?;
                    if matches!(event, custom::Event::ConditionalElse) {
                        frame.when_true = Some(std::mem::take(&mut events));
                        conditionals.push(frame);
                    } else {
                        let last = std::mem::replace(&mut events, frame.prior);
                        let (when_true, when_false) = match frame.when_true {
                            Some(when_true) => (when_true, Some(last)),
                            None => (last, None),
                        };
                        events.push(Event::Conditional(Conditional {
                            register: frame.register,
                            even: frame.even,
                            when_true,
                            when_false,
                        }));
                    }
                }
                custom::Event::InitialPhase {
                    register,
                    value,
                    force,
                } => {
                    ensure!(
                        transmitters != 3 || loops.is_empty(),
                        "Initialize RF3 hardware loop registers before the loop"
                    );
                    let opcode = if force {
                        super::startup::FRTINIT
                    } else {
                        RTINIT
                    };
                    let words = [opcode, value, register as u32];
                    if events.is_empty() {
                        phase_code.extend(words);
                    } else {
                        events.push(Event::PhaseCode(words.to_vec()));
                    }
                    initial_phase.push((register, value));
                }
                custom::Event::LoopBegin {
                    count,
                    counter,
                    repetitions,
                } => {
                    if transmitters == 3 {
                        ensure!(
                            repetitions[0] > 0
                                && loops.is_empty()
                                && !programmed.contains(&true)
                                && !transmit.contains(&true)
                                && !receiver_on
                                && !acquisition.active
                                && params
                                    .text("dm2")
                                    .is_none_or(|mode| mode.bytes().all(|flag| flag == b'n')),
                            "RF3 hardware loops require a positive count on every transient, an idle receiver and unoccupied RF gates"
                        );
                    }
                    ensure!(
                        repetitions[0] > 0 || !programmed.contains(&true),
                        "A 400-MR loop inside programmed decoupling needs a positive count on every scan"
                    );
                    ensure!(
                        loops.is_empty() || !programmed.contains(&true),
                        "The 400-MR firmware accepts one hardware loop depth during programmable decoupling"
                    );
                    let acquiring = if acquisition.active {
                        ensure!(
                            (acquisition.ticks > 0
                                || (acquisition.receiver_off && loops.is_empty()))
                                && repetitions[0] == repetitions[1]
                                && repetitions[0] > 0,
                            "400-MR receiver loops need a fixed positive count and a prior window or closed receiver gate"
                        );
                        Some(acquisition)
                    } else {
                        None
                    };
                    loops.push(LoopFrame {
                        count,
                        counter,
                        repetitions,
                        outer: std::mem::take(&mut events),
                        programmed,
                        transmit,
                        gradient: gradient_level,
                        acquisition: acquiring,
                    });
                }
                custom::Event::LoopEnd => {
                    let frame = loops.pop().context("Missing 400-MR hardware loop start")?;
                    ensure!(
                        transmit == frame.transmit
                            && gradient_level == frame.gradient
                            && programmed == frame.programmed,
                        "400-MR hardware loop must restore its RF and held-gradient state before repeating"
                    );
                    if let Some(before) = frame.acquisition {
                        acquisition.repeat(before, frame.repetitions[0], params)?;
                    }
                    let body = std::mem::replace(&mut events, frame.outer);
                    if transmitters == 3 {
                        ensure!(
                            body.iter().all(|event| matches!(
                                event,
                                Event::Delay(_)
                                    | Event::PhaseCode(_)
                                    | Event::SetPhase { .. }
                                    | Event::Pulse {
                                        channel: 0 | 2,
                                        shape: None,
                                        ..
                                    }
                            )),
                            "RF3 hardware loops support hard RF1 and RF3 pulses, phase commands and fixed delays"
                        );
                    }
                    let body_ticks = Event::total_ticks(&body);
                    ensure!(
                        body_ticks > 0
                            && body_ticks.saturating_mul(u64::from(frame.repetitions[1]))
                                <= (86400.0 * CLOCK) as u64,
                        "Invalid 400-MR hardware loop duration"
                    );
                    events.push(Event::Loop(HardwareLoop {
                        count: frame.count,
                        counter: frame.counter,
                        repetitions: frame.repetitions,
                        body_ticks,
                        body,
                    }));
                }
                custom::Event::VariableDelay {
                    register,
                    factor,
                    maximum,
                } => {
                    ensure!(
                        !programmed.iter().chain(&transmit).any(|&active| active)
                            && gradient_level == 0
                            && !acquisition.active
                            && loops.is_empty(),
                        "400-MR vdelay needs idle RF, gradients, and acquisition outside hardware loops"
                    );
                    events.push(Event::VariableDelay {
                        register,
                        factor,
                        maximum,
                    });
                }
                custom::Event::ExternalGate(count) => {
                    super::ensure_external_gate_profile(console_id)?;
                    ensure!(
                        loops.is_empty()
                            && !acquisition.closed
                            && !receiver_on
                            && !programmed.contains(&true)
                            && !transmit.contains(&true)
                            && gradient_level == 0,
                        "400-MR xgate requires idle RF, gradients and receiver outside hardware loops"
                    );
                    events.push(Event::ExternalGate(count));
                }
                custom::Event::RotorSync { register, maximum } => {
                    ensure!(
                        loops.is_empty()
                            && !programmed.contains(&true)
                            && !transmit.contains(&true)
                            && gradient_level == 0,
                        "400-MR rotorsync requires RF and gradients off outside receiver windows and hardware loops"
                    );
                    let rate = params
                        .number("srate")
                        .context("400-MR rotorsync needs a saved srate")?;
                    ensure!(
                        rate.is_finite() && rate >= 500.0,
                        "400-MR rotorsync needs srate of at least 500 Hz"
                    );
                    let estimated_ticks = if maximum > 0 {
                        delay_ticks((f64::from(maximum) + 1.0) / rate) + 16
                    } else {
                        0
                    };
                    events.push(Event::RotorSync {
                        register,
                        estimated_ticks,
                    });
                }
                custom::Event::ReceiverPhase(_) | custom::Event::ReceiverStep(_) => {
                    ensure!(
                        !acquisition.active
                            && !acquisition.closed
                            && conditionals.is_empty()
                            && loops.is_empty(),
                        "400-MR receiver phase and step must be set before acquisition and outside hardware loops or conditionals"
                    );
                    events.push(match event {
                        custom::Event::ReceiverPhase(register) => Event::ReceiverPhase(register),
                        custom::Event::ReceiverStep(step) => Event::ReceiverStep(step),
                        _ => unreachable!(),
                    });
                }
                custom::Event::StartAcquisition(delay) => {
                    ensure!(
                        offsets == saved_offsets,
                        "Restore saved RF offsets before acquisition"
                    );
                    ensure!(
                        loops.is_empty() && !programmed[0] && !transmit[0],
                        "400-MR startacq needs an idle observe transmitter outside hardware loops"
                    );
                    let event = acquisition.start(delay)?;
                    events.push(if transmitters == 3 {
                        Event::StartAcquisition(rf3_receiver_recovery_ticks(delay))
                    } else {
                        event
                    });
                }
                custom::Event::Acquire { points, dwell } => {
                    ensure!(
                        (loops.is_empty()
                            || loops
                                .last()
                                .is_some_and(|frame| frame.acquisition.is_some()))
                            && !programmed[0]
                            && !transmit[0],
                        "400-MR acquire needs idle RF1 and a validated receiver loop"
                    );
                    if !acquisition.active {
                        let delay = if params.is_active("alfa") {
                            params.number("alfa").context("Missing 400-MR alfa")? * 1e-6
                        } else {
                            3e-6
                        };
                        events.push(acquisition.start(delay)?);
                    }
                    events.push(acquisition.segment(params, points, dwell)?);
                }
                custom::Event::AdcWindow { clocks, tail } => {
                    ensure!(
                        acquisition.active
                            && !programmed[0]
                            && !transmit[0]
                            && (loops.is_empty()
                                || loops
                                    .last()
                                    .is_some_and(|frame| frame.acquisition.is_some())),
                        "400-MR ADC windows require startacq, idle RF1 and a validated receiver loop"
                    );
                    events.push(acquisition.adc_segment(params, clocks)?);
                    events.push(Event::Delay(console_delay_ticks(tail, console_id)));
                }
                custom::Event::EndAcquisition => {
                    ensure!(
                        loops.is_empty(),
                        "400-MR endacq must be outside a hardware loop"
                    );
                    events.push(acquisition.finish(params)?);
                }
                custom::Event::SolidDseqStart {
                    channel,
                    power,
                    waveform,
                    gate_after_power,
                } => {
                    ensure!(
                        !programmed[channel]
                            && !transmit[channel]
                            && solid_dseq[channel].is_none()
                            && loops.is_empty()
                            && (channel != 0 || !receiver_on)
                            && !acquisition.closed,
                        "400-MR Solidspack decoupling requires idle RF before acquisition and outside hardware loops"
                    );
                    let waveform = waveform
                        .map(|waveform| patterns.solid_decoupling(channel, waveform, power))
                        .transpose()?;
                    programmed[channel] = waveform.is_some();
                    transmit[channel] = true;
                    solid_dseq[channel] = Some(waveform.is_some());
                    events.push(Event::AmplifierBlank {
                        channel,
                        blank: false,
                    });
                    if !gate_after_power {
                        events.push(Event::TransmitGate { channel, on: true });
                    }
                    let fine = nf(power)?;
                    events.push(match channel {
                        0 => Event::FinePower(fine),
                        1 => Event::DecFinePower(fine),
                        2 => Event::ThirdFinePower(fine),
                        _ => unreachable!("The validated route uses at most three transmitters"),
                    });
                    if let Some(waveform) = waveform {
                        events.push(Event::ProgramStart { channel, waveform });
                    } else if gate_after_power {
                        events.push(Event::TransmitGate { channel, on: true });
                    }
                }
                custom::Event::SolidDseqStop {
                    channel,
                    gate_before_stop,
                } => {
                    ensure!(
                        loops.is_empty(),
                        "400-MR Solidspack decoupling must stop outside hardware loops"
                    );
                    let shaped = solid_dseq[channel]
                        .take()
                        .context("No Solidspack decoupling is active on this 400-MR RF channel")?;
                    if shaped {
                        events.push(Event::ProgramStop(channel));
                    }
                    // The gate change preceding progDecOff is suppressed while
                    // the programmable decoupler owns this transmitter.
                    if !gate_before_stop || !shaped {
                        events.push(Event::TransmitGate { channel, on: false });
                    }
                    events.push(Event::AmplifierBlank {
                        channel,
                        blank: false,
                    });
                    programmed[channel] = false;
                    transmit[channel] = false;
                }
                custom::Event::Contact {
                    programmed: shaped,
                    channel,
                    fixed,
                    name,
                    mean,
                    span,
                    slope,
                    offset,
                    duration,
                } => {
                    let idle_or_dseq = if channel == 2 || fixed == 2 {
                        // RF2 may decouple throughout a YX contact. Its DSEQ
                        // remains independent of both contact transmitters.
                        match solid_dseq[1] {
                            Some(shaped) => transmit[1] && programmed[1] == shaped,
                            None => !transmit[1] && !programmed[1],
                        }
                    } else {
                        !transmit[2] && !programmed[2]
                    };
                    ensure!(
                        idle_or_dseq
                            && [channel, fixed].into_iter().all(|rf| {
                                transmit[rf] && !programmed[rf] && solid_dseq[rf].is_none()
                            })
                            && !receiver_on
                            && !acquisition.active
                            && !acquisition.closed
                            && loops.is_empty()
                            && conditionals.is_empty(),
                        "400-MR custom CP requires two dedicated transmitters and a closed receiver outside runtime branches and loops"
                    );
                    let ticks = delay_ticks(duration) as u32;
                    contact_ticks += u64::from(ticks);
                    if !shaped {
                        continue;
                    }
                    let ramp =
                        solids::ramp::Ramp::build(channel == 0, mean, span, slope, offset, ticks)?;
                    let (state_ticks, states, words) = ramp.into_waveform();
                    ensure!(
                        states != 0 && ticks.is_multiple_of(state_ticks),
                        "Invalid 400-MR CP timebase"
                    );
                    let waveform = patterns.generated_decoupling(
                        channel,
                        format!("\0contact/{name}"),
                        state_ticks,
                        states,
                        words,
                    )?;
                    programmed[channel] = true;
                    events.push(Event::ProgramStart { channel, waveform });
                }
                custom::Event::ProgramStart {
                    channel,
                    name,
                    width,
                    resolution,
                } => {
                    ensure!(
                        channel != 0 || !receiver_on,
                        "Use rcvroff before programmed RF1"
                    );
                    ensure!(
                        !programmed[channel],
                        "400-MR RF{} already has a decoupling program",
                        channel + 1
                    );
                    if channel == 2 {
                        ensure!(
                            !transmit[2]
                                && offsets[2] == saved_offsets[2]
                                && params.text("homo").is_none_or(|mode| mode == "n"),
                            "Programmed RF3 requires an idle gate, saved carrier and homo='n'"
                        );
                    }
                    let waveform =
                        patterns.decoupling(channel, runtime, &name, [width, resolution])?;
                    programmed[channel] = true;
                    events.push(Event::ProgramStart { channel, waveform });
                }
                custom::Event::CoherentTrainStart {
                    channel,
                    name,
                    record,
                    repeats,
                    supercycle,
                    phase,
                    remainder,
                } => {
                    ensure!(
                        !programmed[channel] && (channel != 0 || !receiver_on),
                        "400-MR multipulse playback requires an available RF channel and rcvroff on RF1"
                    );
                    let train = solids::CoherentTrain::named(params, &name)?;
                    let mut phase = phase + remainder;
                    let wave = train
                        .build(repeats, supercycle, &mut phase)?
                        .context("400-MR multipulse playback requires at least one repeat")?;
                    let waveform = patterns.generated_decoupling(
                        channel,
                        format!("\0solid/{name}/{record}"),
                        wave.step,
                        wave.states,
                        wave.words,
                    )?;
                    programmed[channel] = true;
                    events.push(Event::ProgramStart { channel, waveform });
                }
                custom::Event::HomonuclearStart {
                    channel,
                    index,
                    record,
                } => {
                    ensure!(
                        !programmed[channel] && (channel != 0 || !receiver_on),
                        "400-MR homonuclear decoupling requires an available RF channel and rcvroff on RF1"
                    );
                    let (state_ticks, states, words) =
                        solids::HomoProgram::waveform_on(params, &format!("Hhdec{index}"))?
                            .into_waveform();
                    let waveform = patterns.generated_decoupling(
                        channel,
                        format!("\0solid/hdec{index}H/{record}"),
                        state_ticks,
                        states,
                        words,
                    )?;
                    programmed[channel] = true;
                    events.push(Event::ProgramStart { channel, waveform });
                }
                custom::Event::OffsetPulseStart {
                    channel,
                    name,
                    record,
                    pulse,
                } => {
                    ensure!(
                        !programmed[channel] && (channel != 0 || !receiver_on),
                        "400-MR offset pulse requires an available RF channel and rcvroff on RF1"
                    );
                    let (state_ticks, states, words) = pulse.into_waveform();
                    let waveform = patterns.generated_decoupling(
                        channel,
                        format!("\0solid/offset/{name}/{record}"),
                        state_ticks,
                        states,
                        words,
                    )?;
                    programmed[channel] = true;
                    events.push(Event::ProgramStart { channel, waveform });
                }
                custom::Event::SweepStart { channel, suffix } => {
                    ensure!(
                        !programmed[channel] && (channel != 0 || !receiver_on),
                        "400-MR frequency sweep requires an available RF channel and rcvroff on RF1"
                    );
                    let (state_ticks, states, words) = solids::sweep_waveform(params, suffix)?;
                    let waveform = patterns.generated_decoupling(
                        channel,
                        format!("\0solid/{suffix}"),
                        state_ticks,
                        states,
                        words,
                    )?;
                    programmed[channel] = true;
                    events.push(Event::ProgramStart { channel, waveform });
                }
                custom::Event::Spinlock {
                    channel,
                    name,
                    time_base,
                    phase,
                    cycles,
                } => {
                    ensure!(
                        channel != 0 || !receiver_on,
                        "Use rcvroff before an RF1 spin lock"
                    );
                    if !programmed[channel] {
                        let waveform = patterns.decoupling(channel, runtime, &name, time_base)?;
                        transmit[channel] = false;
                        events.push(Event::Spinlock {
                            channel,
                            waveform,
                            phase: firmware_phase(u32::from(phase)),
                            cycles,
                        });
                    }
                }
                custom::Event::ProgramStop(channel) => {
                    ensure!(
                        loops.iter().all(|frame| !frame.programmed[channel]),
                        "400-MR hardware loop cannot stop a decoupling program that started outside it"
                    );
                    ensure!(
                        programmed[channel]
                            && solid_dseq[channel].is_none()
                            && !(channel == 1 && acquisition_program),
                        "400-MR RF{} has no active explicit decoupling program",
                        channel + 1
                    );
                    programmed[channel] = false;
                    transmit[channel] = false;
                    events.push(Event::ProgramStop(channel));
                }
                custom::Event::CarrierOffset { channel, offset } => {
                    ensure!(
                        !programmed[channel]
                            && !transmit[channel]
                            && loops.is_empty()
                            && conditionals.is_empty()
                            && !acquisition.closed,
                        "400-MR carrier changes require idle RF outside loops, conditionals, and acquisition"
                    );
                    offsets[channel] = offset;
                    events.push(Event::CarrierOffset { channel, offset });
                }
                custom::Event::OffsetDelay {
                    channel,
                    seconds,
                    offset,
                } => {
                    ensure!(
                        loops.is_empty() && conditionals.is_empty() && !acquisition.closed,
                        "400-MR offset delays require a fixed segment before acquisition ends"
                    );
                    let settling = if offset == 0.0 {
                        0.0
                    } else {
                        if !programmed[channel] {
                            let offset = saved_offsets[channel] + offset;
                            offsets[channel] = offset;
                            events.push(Event::CarrierOffset { channel, offset });
                        }
                        // VNMR subtracts four microseconds even when the firmware
                        // interlock keeps the running decoupler frequency unchanged.
                        4e-6
                    };
                    events.push(Event::Delay(console_delay_ticks(
                        (seconds - settling).max(0.0),
                        console_id,
                    )));
                }
                custom::Event::AmplifierBlank { channel, blank } => {
                    let receiver_gap = channel == 0
                        && acquisition.receiver_off
                        && loops
                            .last()
                            .is_some_and(|frame| frame.acquisition.is_some());
                    ensure!(
                        !programmed[channel]
                            && !transmit[channel]
                            && (loops.is_empty() || receiver_gap)
                            && conditionals.is_empty(),
                        "400-MR amplifier blanking requires idle RF in an acquisition gap or outside loops"
                    );
                    events.push(Event::AmplifierBlank { channel, blank });
                }
                custom::Event::TransmitGate { channel, on } => {
                    ensure!(
                        solid_dseq[channel].is_none(),
                        "Use _dseqoff before changing the transmitter during Solidspack decoupling"
                    );
                    ensure!(
                        !on || channel != 0 || !receiver_on,
                        "Use rcvroff before enabling RF1"
                    );
                    // genTxGateOnOff does not change a controller reserved by progDecOn.
                    if !programmed[channel] {
                        transmit[channel] = on;
                        events.push(Event::TransmitGate { channel, on });
                    }
                }
                custom::Event::Delay(seconds) => {
                    let ticks = console_delay_ticks(seconds, console_id);
                    if acquisition.active && ticks > 0 {
                        acquisition.between_windows = true;
                    }
                    events.push(Event::Delay(ticks));
                }
                custom::Event::VariableFinePower { channel, register } => {
                    ensure!(
                        !programmed[channel],
                        "400-MR real-time fine power requires RF{} outside programmable decoupling",
                        channel + 1
                    );
                    events.push(Event::VariableFinePower {
                        channel,
                        register,
                        icat_step: registers.fine_steps[channel],
                    });
                }
                custom::Event::VariableFineStep { .. } => {
                    unreachable!("The host applies the fine step before generating an event")
                }
                custom::Event::ObserveFinePower(value) if !programmed[0] => {
                    events.push(Event::FinePower(nf(value)?))
                }
                custom::Event::DecouplerFinePower(value) if !programmed[1] => {
                    events.push(Event::DecFinePower(nf(value)?))
                }
                custom::Event::ThirdFinePower(value) if !programmed[2] => {
                    events.push(Event::ThirdFinePower(nf(value)?))
                }
                custom::Event::ThirdFinePower(_) => {}
                custom::Event::CoarsePower { channel, power } if !programmed[channel] => {
                    events.push(Event::CoarsePower { channel, power })
                }
                custom::Event::ObserveFinePower(_)
                | custom::Event::DecouplerFinePower(_)
                | custom::Event::CoarsePower { .. } => {}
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
                custom::Event::PulseTriplet {
                    widths,
                    phases,
                    tables,
                    before,
                    after,
                } => {
                    if let Some(mut group) = PulsePair::read_with_ticks(
                        widths,
                        phases.map(firmware_phase),
                        [before, after].map(super::controller_ticks),
                    )? {
                        ensure!(!receiver_on, "Use rcvroff before pulsing RF1");
                        ensure!(
                            !transmit.contains(&true) && !programmed.contains(&true),
                            "Custom 400-MR simultaneous hard pulses require all RF gates idle"
                        );
                        group.tables = tables;
                        events.push(Event::PulseTriplet(group));
                    }
                }
                custom::Event::ShapedTriplet {
                    shapes,
                    widths,
                    phases,
                    tables,
                    before,
                    after,
                } => {
                    if widths.iter().all(|&width| delay_ticks(width) == 0) {
                        continue;
                    }
                    ensure!(!receiver_on, "Use rcvroff before pulsing RF1");
                    ensure!(
                        !transmit.into_iter().any(|on| on) && !programmed.into_iter().any(|on| on),
                        "Custom 400-MR simultaneous shapes require all RF gates idle"
                    );
                    let mut playback = [None, None, None];
                    for (channel, (name, width)) in shapes.into_iter().zip(widths).enumerate() {
                        if delay_ticks(width) != 0 {
                            playback[channel] =
                                Some(patterns.playback(channel, runtime, &name, width)?);
                        }
                    }
                    if let Some(mut group) =
                        ShapedPair::read(playback, phases.map(firmware_phase), before, after)?
                    {
                        group.tables = tables;
                        events.push(Event::ShapedTriplet(group));
                    }
                }
                custom::Event::PulsePair {
                    shapes,
                    widths,
                    phases,
                    tables,
                    before,
                    after,
                } => {
                    ensure!(
                        widths
                            .iter()
                            .zip(&tables)
                            .all(|(&width, table)| table.is_none() || delay_ticks(width) > 0),
                        "A table-phased simultaneous pulse must last at least four ticks"
                    );
                    ensure!(
                        !receiver_on || widths[0] == 0.0,
                        "Use rcvroff before pulsing RF1"
                    );
                    if widths
                        .iter()
                        .zip(programmed)
                        .any(|(&width, running)| running && width > 0.0)
                    {
                        ensure!(
                            tables.iter().all(Option::is_none),
                            "A table-phased simultaneous pulse cannot use a channel with programmed RF"
                        );
                        continue;
                    }
                    let phases = phases.map(firmware_phase);
                    if let Some(shapes) = shapes {
                        let mut playback = [None, None];
                        for (channel, (name, width)) in shapes.into_iter().zip(widths).enumerate() {
                            if delay_ticks(width) > 0 {
                                let name = if name.is_empty() { "hard" } else { &name };
                                playback[channel] =
                                    Some(if let Some(shape) = pbox_shapes.get(name) {
                                        patterns.pbox_rsnob(channel, name, shape, width)?
                                    } else {
                                        patterns.playback(channel, runtime, name, width)?
                                    });
                                transmit[channel] = false;
                            }
                        }
                        if let Some(mut pair) = ShapedPair::read(playback, phases, before, after)? {
                            pair.tables = tables;
                            events.push(Event::ShapedPair(pair));
                        }
                    } else {
                        if let Some(mut pair) = PulsePair::read(widths, phases, before, after)? {
                            pair.tables = tables;
                            for (width, gate) in pair.widths.into_iter().zip(&mut transmit) {
                                if width > 0 {
                                    *gate = false;
                                }
                            }
                            events.push(Event::PulsePair(pair));
                        }
                    }
                }
                custom::Event::Pulse {
                    channel,
                    width,
                    before,
                    after,
                    phase,
                    table,
                    shape,
                } => {
                    if width == 0.0 {
                        continue;
                    }
                    ensure!(
                        channel != 0 || !receiver_on,
                        "Use rcvroff before pulsing RF1"
                    );
                    ensure!(
                        !programmed[channel],
                        "Cannot pulse RF{} during its programmed decoupling",
                        channel + 1
                    );
                    ensure!(
                        transmitters != 3 || !transmit[channel],
                        "Stop a custom transmitter gate before pulsing the same RF channel"
                    );
                    transmit[channel] = false;
                    let shape = shape
                        .as_deref()
                        .map(|name| {
                            let name = if name.is_empty() { "hard" } else { name };
                            if let Some(shape) = pbox_shapes.get(name) {
                                patterns.pbox_rsnob(channel, name, shape, width)
                            } else {
                                patterns.playback(channel, runtime, name, width)
                            }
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
                        table,
                        shape,
                    });
                }
            }
        }
        if acquisition.active {
            events.push(acquisition.finish(params)?);
        }
        ensure!(
            spare_lines == [0; 2],
            "Clear the 400-MR RF spare lines before the end of the scan"
        );
        ensure!(
            !programmed[0]
                && programmed[1] == acquisition_program
                && programmed[2] == rf3_acquisition_program
                && !transmit.contains(&true)
                && solid_dseq.iter().all(Option::is_none),
            "Custom 400-MR PSG must turn off programmed decoupling and transmit gates before acquisition"
        );
        ensure!(
            acquisition_program
                || params
                    .text("dm")
                    .is_none_or(|value| value.bytes().all(|byte| byte == b'n')),
            "Saved 400-MR acquisition decoupling requires status(C)"
        );
        ensure!(
            params.text("dm2") != Some("nny") || rf3_acquisition_program,
            "Saved RF3 decoupling requires status C on the verified three-transmitter site"
        );
        ensure!(
            Event::total_ticks(&events) <= (86400.0 * CLOCK) as u64,
            "Custom 400-MR scan duration exceeds one day"
        );
        ensure!(
            gradient_level == 0,
            "Custom 400-MR rgradient must return to zero before receiver acquisition"
        );
        ensure!(
            contact_ticks <= Event::total_ticks(&events) / 10,
            "400-MR custom CP exceeds the 10% duty limit before other RF pulses"
        );
        ensure!(
            contact_ticks > 0
                || Event::any(&events, &|event| matches!(
                    event,
                    Event::Pulse { channel: 0, .. }
                        | Event::TransmitGate {
                            channel: 0,
                            on: true
                        }
                ) || matches!(event, Event::PulsePair(pair) if pair.widths[0] > 0)
                    || matches!(event, Event::ShapedPair(pair) if pair.shapes[0].is_some())
                    || matches!(event, Event::PulseTriplet(group) if group.widths[0] > 0)
                    || matches!(event, Event::ShapedTriplet(group) if group.shapes[0].is_some())),
            "400-MR custom sequence needs an observe pulse"
        );
        ensure!(
            offsets == saved_offsets,
            "Restore saved RF offsets before acquisition"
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
        for flag in ["prgflg", "slpsat"] {
            ensure!(
                params
                    .text(flag)
                    .is_none_or(|value| value.bytes().all(|flag| flag == b'n')),
                "Native 400-MR COSY requires {flag} to be off"
            );
        }
        let saturation = Presaturation::read(params)?;
        let wet = params
            .text("wet")
            .is_some_and(|wet| wet.starts_with(['y', 'Y']))
            .then(|| Wet4::read(params))
            .transpose()?;
        ensure!(
            !double_quantum || (saturation.is_none() && wet.is_none()),
            "Native 400-MR DQCOSY does not yet support presaturation or WET"
        );
        if wet.is_some() {
            ensure!(
                params
                    .text("c13wet")
                    .is_none_or(|mode| mode.eq_ignore_ascii_case("n")),
                "Native 400-MR COSY WET covers the observe channel only"
            );
            ensure!(
                params
                    .number("tpwrf")
                    .zip(params.number("tpwrm"))
                    .is_none_or(|(current, legacy)| current == legacy),
                "Different tpwrf and tpwrm settings require a verified WET fine-power restore"
            );
        }
        let cpmg = Cpmg::read(params)?;
        ensure!(
            cpmg.is_none() || (saturation.is_none() && wet.is_none()),
            "Native 400-MR COSY preparation with CPMG requires calibrated loop power verification"
        );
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
        let width_seconds = params.number("pw").context("Missing COSY pulse width")? * 1e-6;
        let multiplier = if double_quantum {
            1.0
        } else {
            bounded("cmult", 0.01, 10.0)?
        };
        let second_width = delay_ticks(width_seconds * multiplier);
        ensure!(
            (80..=8_000).contains(&second_width),
            "400-MR COSY second pulse must be 1–100 µs"
        );
        Ok(Self {
            increments: count as u32,
            start,
            sweep,
            width_seconds,
            second_width,
            double_quantum,
            phases,
            preparation,
            selection,
            cpmg,
            saturation,
            wet,
            observe_power: params.number("tpwr").context("Missing 400-MR COSY tpwr")?,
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
        runtime: &Path,
        patterns: &mut Patterns,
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
            table: None,
            shape: None,
        };
        if let Some(preparation) = &self.preparation {
            events.extend(preparation.gradient.map(Event::Gradient));
            events.push(pulse(scan.pw, scan.rof1, scan.rof1, PHASE_ZERO));
            events.extend(preparation.gradient.map(Event::Gradient));
        }
        if let Some(saturation) = &self.saturation {
            // COSY and gCOSY use v4 after TPPI has updated it.
            saturation.append(&mut events, scan, self.observe_power, 33);
        } else {
            events.push(Event::Delay(scan.d1));
        }
        if let Some(wet) = &self.wet {
            wet.append(&mut events, runtime, patterns, self.observe_power)?;
        }
        let first_after = if self.cpmg.is_some() {
            0
        } else if self.double_quantum {
            delay_ticks(2e-6)
        } else {
            scan.rof1
        };
        events.push(pulse(scan.pw, scan.rof1, first_after, 30));
        if let Some(cpmg) = &self.cpmg {
            cpmg.append(&mut events, 30);
        }
        if self.double_quantum {
            let recovery = delay_ticks(2e-6);
            let evolution = if d2 > 0.0 {
                d2 - 4.0 * self.width_seconds / std::f64::consts::PI - 4e-6
            } else {
                0.0
            };
            ensure!(
                evolution >= 0.0,
                "400-MR DQCOSY indirect delay is shorter than pulse correction"
            );
            events.extend([
                Event::Delay(delay_ticks(evolution)),
                pulse(scan.pw, recovery, scan.rof1, 31),
                pulse(scan.pw, scan.rof1, scan.rof2, 32),
            ]);
        } else {
            events.push(Event::Delay(delay_ticks(d2)));
            if let Some(selection) = &self.selection {
                events.extend(selection.encode.map(Event::Gradient));
                events.push(Event::Delay(selection.settle));
            }
            events.push(pulse(self.second_width, scan.rof1, scan.rof2, 31));
            if let Some(selection) = &self.selection {
                events.extend(selection.decode.map(Event::Gradient));
                events.push(Event::Delay(selection.settle));
            }
        }
        Ok(Element {
            events,
            initial_phase: std::iter::once((39, tppi))
                .chain(self.cpmg.as_ref().map(Cpmg::initial_phase))
                .collect(),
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
    let tables: &[(u32, u32, &[u32])] = if double_quantum && gradient_selected {
        &[
            (0, V1, &[0, 2, 0, 2, 1, 3, 1, 3]),
            (1, V2, &[1, 1, 3, 3, 2, 2, 0, 0]),
            (5, V6, &[0]),
            (2, PHASE_OPH, &[0, 2, 0, 2, 1, 3, 1, 3]),
        ]
    } else if double_quantum {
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
        [V1, PHASE_OPH, if double_quantum { V6 } else { V4 }]
    } else {
        [V1, if double_quantum { V6 } else { V4 }, PHASE_OPH]
    };
    for dst in correction {
        code.extend([RT3OP, ADD, dst, V10, dst]);
    }
    code
}
