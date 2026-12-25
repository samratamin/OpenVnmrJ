// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// The phase cycles and multipulse windows in solidmpseqs.h and Solidspack.
use super::{
    AcquisitionDecoupling, Contact, Fifo, Onepul, PHASE_ZERO, Record,
    decoupling::{self, phase_word_precise},
    delay_ticks, observe_phase, ramp,
    transfers::{prepare_contact, publish, start, stop},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

pub(super) const STATE_SECONDS: f64 = (ramp::STEP_TICKS as f64) * ramp::TICK;
const FINE_PHASE: u32 = 0xacd0_012f;

pub(super) const NAMES: &[&str] = &[
    "babainad2d",
    "c7inad2d",
    "r14inad2d",
    "sc14inad2d",
    "spc5inad2d",
    "tancp2dspc5",
];

pub(in super::super) struct Programs {
    pub(super) power: u32,
    offset: f64,
    pub(super) first: Program,
    pub(super) second: Program,
}

pub(super) struct Program {
    pub(super) words: Vec<u32>,
    pub(super) states: u32,
}

pub(super) struct Segment {
    pub(super) states: u32,
    pub(super) phase: f64,
    pub(super) gate: Option<bool>,
}

pub(super) struct Recoupling {
    programs: Arc<Programs>,
    evolution: u64,
    storage: u64,
    width: u64,
    power: u32,
    mixing_power: u32,
    fine: [u32; 2],
    tancp: bool,
    baba: bool,
    quadrature: bool,
    cached_sc14: bool,
}

pub(in super::super) fn programs(params: &Parameters) -> Result<Option<Arc<Programs>>> {
    let Some(name) = params.text("seqfil").filter(|name| NAMES.contains(name)) else {
        return Ok(None);
    };
    let suffix = match name {
        "babainad2d" => "baba",
        "c7inad2d" => "c7",
        "r14inad2d" => "r14",
        "sc14inad2d" => "sc14",
        _ => "spc5",
    };
    build(params, suffix).map(|program| Some(Arc::new(program)))
}

pub(super) fn build(params: &Parameters, suffix: &str) -> Result<Programs> {
    let pulse = seconds(params, &format!("pwX{suffix}"), 0.05e-6, 0.01)?;
    let offset = value(params, &format!("ofX{suffix}"), -200_000.0, 200_000.0)?;
    let power = fine(params, &format!("aX{suffix}"))?;
    let repeats = value(params, &format!("qX{suffix}"), 1.0, 32_767.0)?;
    ensure!(
        repeats.fract() == 0.0,
        "400-MR recoupling cycle count must be an integer"
    );
    let repeats = repeats as usize;

    let (phases, times, supers) = match suffix {
        "baba" => {
            let rate = value(params, "srate", 500.0, 80_000.0)?;
            let half_rotor = 1.0 / (2.0 * rate);
            let half_rotor = f64::from(states(half_rotor)) * STATE_SECONDS;
            let pulse = (f64::from(states(pulse)) * STATE_SECONDS).min(half_rotor / 4.0);
            let pause = half_rotor - 2.0 * pulse;
            (
                vec![
                    0.0, 0.0, 0.0, 90.0, 270.0, 270.0, 0.0, 0.0, 0.0, 270.0, 90.0, 90.0,
                ],
                [pulse, pause, pulse].repeat(4),
                vec![0.0, 180.0],
            )
        }
        "r14" => (
            vec![0.0, 180.0],
            vec![pulse / 4.0, pulse * 0.75],
            vec![77.143, 282.857],
        ),
        "sc14" => (vec![0.0], vec![pulse], supercycle(14, 5.0 * 360.0 / 14.0)),
        "c7" => (
            vec![0.0, 180.0, 0.0],
            vec![pulse / 4.0, pulse, pulse * 0.75],
            supercycle(7, 360.0 / 7.0),
        ),
        _ => (
            vec![0.0, 180.0, 0.0],
            vec![pulse / 4.0, pulse, pulse * 0.75],
            vec![
                0.0, 72.0, 144.0, 216.0, 288.0, 180.0, 252.0, 324.0, 36.0, 108.0,
            ],
        ),
    };
    let lengths = times.into_iter().map(states).collect::<Vec<_>>();
    ensure!(
        lengths.iter().all(|&n| n > 0),
        "400-MR recoupling pulse or gap is shorter than one waveform state"
    );
    let total = lengths.iter().map(|length| u64::from(*length)).sum::<u64>() * repeats as u64;
    ensure!(
        total <= 250_000,
        "400-MR recoupling program exceeds 250,000 states"
    );
    let mut cycles = supers.iter().cycle().take(repeats * 2);
    let mut phase = 0.0;
    let mut build = || {
        let segments = cycles.by_ref().take(repeats).flat_map(|super_phase| {
            phases
                .iter()
                .zip(&lengths)
                .enumerate()
                .map(move |(index, (phase, &states))| Segment {
                    states,
                    phase: phase + super_phase,
                    gate: (suffix == "baba").then_some(index % 3 != 1),
                })
        });
        Program::build(segments, offset, &mut phase, total as u32)
    };
    let first = build();
    let second = build();
    Ok(Programs {
        power,
        offset,
        first,
        second,
    })
}

pub(super) fn windowed(
    params: &Parameters,
    patterns: &mut super::super::pattern::Patterns,
    kind: super::super::solid_windows::phase_train::C7Kind,
) -> Result<super::super::solid_windows::phase_train::C7Evolution> {
    use super::super::solid_windows::phase_train::C7Kind;
    let Programs {
        power,
        offset,
        first,
        second,
    } = build(params, "c7")?;
    let excitation = patterns.generated_decoupling(
        0,
        "\0solid/c7X0".into(),
        ramp::STEP_TICKS,
        first.states,
        first.words,
    )?;
    let (wave_power, waveform) = match kind {
        C7Kind::Pmlg => super::pmlg_evolution(params, patterns)?,
        C7Kind::TiltedDumbo => {
            super::multipulse::Acquisition::read_on(params, super::multipulse::Method::Dumbo, "X")?
                .evolution(patterns, "dumboX")?
        }
        C7Kind::FourierDumbo => super::multipulse::Acquisition::read_on(
            params,
            super::multipulse::Method::FourierDumbo,
            "X",
        )?
        .evolution(patterns, "dumboX")?,
    };
    let refocusing = patterns.generated_decoupling(
        0,
        "\0solid/c7X1".into(),
        ramp::STEP_TICKS,
        second.states,
        second.words,
    )?;
    Ok(super::super::solid_windows::phase_train::C7Evolution {
        pulses: [excitation, refocusing],
        power,
        offset,
        waveform,
        wave_power,
        tilt: super::delay_ticks(seconds(params, "pwXtilt", 0.05e-6, 100e-6)?),
    })
}

fn supercycle(count: usize, increment: f64) -> Vec<f64> {
    let mut phase = 0.0;
    (0..count)
        .map(|_| {
            let current = phase;
            phase += increment;
            current
        })
        .collect()
}

impl Program {
    pub(super) fn build(
        segments: impl Iterator<Item = Segment>,
        offset: f64,
        accumulated: &mut f64,
        states: u32,
    ) -> Self {
        let mut words = Vec::new();
        let mut last_gate = None;
        let mut last_phase = None;
        let increment = 360.0 * offset * ramp::TICK;
        for segment in segments {
            let mut gate = segment.gate;
            let output = |phase,
                          count,
                          gate: Option<bool>,
                          words: &mut Vec<u32>,
                          last_gate: &mut Option<bool>,
                          last_phase: &mut Option<u32>| {
                let beginning = words.len();
                if let Some(gate) = gate.filter(|gate| *last_gate != Some(*gate)) {
                    words.push(0x0800_4000 | if gate { 4 } else { 0 });
                    if last_gate.is_none() {
                        words.push(0x1800_ffff);
                    }
                    *last_gate = Some(gate);
                }
                let word = phase_word_precise(phase) & !0x8000_0000;
                if words.len() == beginning || *last_phase != Some(word) {
                    words.push(word);
                }
                *last_phase = Some(word);
                *words.last_mut().unwrap() |= 0x8000_0000;
                let mut repeat: u32 = count - 1;
                while repeat > 0 {
                    let next = repeat.min(255);
                    words.push(0x9200_0000 | next << 16);
                    repeat -= next;
                }
            };
            if offset.abs() <= 1.0 {
                output(
                    segment.phase + *accumulated,
                    segment.states,
                    gate,
                    &mut words,
                    &mut last_gate,
                    &mut last_phase,
                );
            } else {
                let mut from = *accumulated;
                let mut count = 0;
                for index in 1..=segment.states {
                    let mut delta = 0.0;
                    for _ in 0..ramp::STEP_TICKS {
                        delta += increment;
                    }
                    *accumulated += delta;
                    count += 1;
                    if (*accumulated - from).abs() >= 360.0 / 8192.0
                        || count == 5
                        || index == segment.states
                    {
                        output(
                            segment.phase + (from + *accumulated) / 2.0,
                            count,
                            gate.take(),
                            &mut words,
                            &mut last_gate,
                            &mut last_phase,
                        );
                        from = *accumulated;
                        count = 0;
                    }
                }
            }
        }
        Self { words, states }
    }

    pub(super) fn ticks(&self) -> u64 {
        u64::from(self.states) * u64::from(ramp::STEP_TICKS)
    }

    pub(super) fn play(&self, scan: &Onepul, fifo: &mut Fifo, id: u32, elapsed: u64) {
        decoupling::start_program(
            fifo,
            id,
            ramp::STEP_TICKS,
            self.ticks() as u32,
            self.words.len() as u32 / self.states,
            scan.scans,
        );
        decoupling::stop_on_channel(
            fifo,
            id,
            ramp::STEP_TICKS,
            elapsed,
            [0x0803_f03f, 0x0800_f000, 0x0802_9029],
        );
    }
}

impl Recoupling {
    pub(super) fn read(
        params: &Parameters,
        programs: Arc<Programs>,
        evolution: f64,
        maximum: f64,
        quadrature: bool,
        increment: u32,
        decoupled: bool,
    ) -> Result<(Self, f64, f64)> {
        let name = params.text("seqfil");
        let tancp = name == Some("tancp2dspc5");
        let width = delay_ticks(seconds(params, "pwX90", 0.05e-6, 100e-6)?);
        let storage = delay_ticks(seconds(params, "tZF", 0.0, 1.0)?);
        let mut offset_phase = evolution * programs.offset * 360.0 / (360.0 / 65536.0);
        offset_phase += offset_phase.signum() * 0.5005;
        let fine = if tancp {
            [0; 2]
        } else {
            [
                if quadrature { 8192 } else { 0 },
                offset_phase as i32 as u32,
            ]
        };
        let active_ticks = 2 * width + programs.first.ticks() + programs.second.ticks();
        let active =
            active_ticks as f64 / super::super::CLOCK + if decoupled { maximum } else { 0.0 };
        let idle = (2 * storage) as f64 / super::super::CLOCK;
        Ok((
            Self {
                programs,
                evolution: delay_ticks(evolution),
                storage,
                width,
                power: self::fine(params, "aX90")?,
                mixing_power: self::fine(params, "aHmix")?,
                fine,
                tancp,
                baba: name == Some("babainad2d"),
                quadrature,
                // NVPSG getsc14 uses the empty pattern key for its cache
                // check. Later array elements reuse the patterns but the
                // saved duration resolves to zero.
                cached_sc14: name == Some("sc14inad2d") && (increment != 0 || quadrature),
            },
            active,
            idle,
        ))
    }

    pub(super) fn ticks(&self) -> u64 {
        2 * (self.storage + self.width)
            + self.evolution
            + self.elapsed(&self.programs.first)
            + self.elapsed(&self.programs.second)
    }

    pub(super) fn initial_phase(&self) -> Option<[(usize, u32); 2]> {
        (!self.tancp).then_some([(30, self.fine[0]), (31, self.fine[1])])
    }

    pub(super) fn decoupler_pattern_id(&self, first: u32) -> u32 {
        first + u32::from(!self.tancp)
    }

    fn ids(&self, scan: &Onepul) -> [u32; 2] {
        let first = scan.decoupler_pattern_id();
        let phase_modulated = u32::from(matches!(
            scan.decoupling,
            AcquisitionDecoupling::PhaseModulated(_)
        ));
        if self.tancp {
            [first + phase_modulated, first + phase_modulated + 1]
        } else {
            [first - 1, first + phase_modulated]
        }
    }

    pub(super) fn records(&self, scan: &Onepul) -> [Record; 2] {
        let [first, second] = self.ids(scan);
        [
            super::super::pattern::record(first, self.programs.first.words.clone()),
            super::super::pattern::record(second, self.programs.second.words.clone()),
        ]
    }

    pub(super) fn emit(&self, scan: &Onepul, contact: &Contact, fifo: &mut Fifo, node: &str) {
        let [observe, proton] = if self.tancp { [2, 1] } else { [1, 2] };
        let shift = u32::from(self.tancp && self.quadrature);
        let h90 = if self.tancp { 0 } else { 1 };
        if let Some(phases) = self.initial_phase() {
            for (index, value) in phases {
                fifo.code
                    .extend([super::super::RTINIT, value, index as u32]);
            }
        }
        prepare_contact(
            scan,
            fifo,
            node,
            contact,
            [5, observe],
            [[0, 3, 2, 1], [shift; 4], [h90; 4]],
        );
        if self.baba {
            if node == "rf1" {
                fifo.pending.push(0x0802_9029);
                observe_phase(fifo, observe);
                fifo.pending.push(0x0800_6006);
            } else if node == "rf2" {
                fifo.pending.push(0x0802_8028);
            }
            fifo.flush();
            publish(fifo, proton, [0; 4]);
            match node {
                "rf1" => {
                    scan.contact_waveform(fifo, contact, scan.observe_power, true);
                    fifo.pending.extend([0x0800_6000, 0x0802_9029]);
                }
                "rf2" => {
                    observe_phase(fifo, proton);
                    scan.contact_pulse(fifo, contact, contact.proton_power, false);
                    fifo.pending.extend([0x0800_6000, 0x0802_8028]);
                }
                "lock1" => {}
                _ => fifo.delay(contact.ticks),
            }
        } else {
            fifo.flush();
            publish(fifo, proton, [if self.tancp { 3 } else { 0 }; 4]);
            scan.contact_window(fifo, node, contact, [observe, proton]);
        }

        if node == "rf1" {
            fifo.pending.push(0x1c00_0000 | self.power);
        }
        if self.tancp {
            self.evolve(scan, fifo, node);
        }
        if node == "rf1" {
            fifo.pending.push(0x0803_9039);
        }
        fifo.flush();
        publish(fifo, 3, [3; 4]);
        match node {
            "rf1" => {
                observe_phase(fifo, 3);
                scan.hard_pulse(fifo, self.width, 0x0800_9000);
                fifo.pending.push(0x1c00_0000 | self.programs.power);
                self.phase(fifo, 30);
                observe_phase(fifo, 3);
            }
            "lock1" => {}
            _ => {
                fifo.delay(self.width);
                if node == "rf2" && !self.tancp {
                    fifo.pending.push(0x0800_6000);
                }
            }
        }
        if node != "lock1" {
            fifo.delay(self.storage);
        }

        let [first, second] = self.ids(scan);
        self.block(scan, fifo, node, first, true);
        if node == "rf1" {
            self.phase(fifo, 31);
        }
        fifo.flush();
        publish(fifo, 4, [0, 1, 2, 3]);
        if node == "rf1" {
            observe_phase(fifo, 4);
        }
        if !self.tancp {
            self.evolve(scan, fifo, node);
        }
        self.block(scan, fifo, node, second, false);
        match node {
            "rf1" => {
                fifo.pending.push(0x1c00_0000 | self.power);
                self.phase(fifo, PHASE_ZERO);
                observe_phase(fifo, 4);
                fifo.delay(self.storage);
                fifo.pending.push(0x0803_9039);
                observe_phase(fifo, 4);
                scan.hard_pulse(fifo, self.width, 0x0800_9000);
            }
            "lock1" => {}
            _ => {
                fifo.delay(self.storage);
                fifo.delay(self.width);
            }
        }
    }

    pub(super) fn acquire(&self, scan: &Onepul, fifo: &mut Fifo) {
        let id = scan.decoupler_pattern_id();
        start(&scan.decoupling, fifo, id, scan.scans);
        stop(
            &scan.decoupling,
            fifo,
            id,
            &[
                scan.receiver_delay,
                scan.acquisition_delay,
                scan.acquisition,
            ],
        );
        fifo.pending.push(0x0802_8028);
    }

    fn elapsed(&self, program: &Program) -> u64 {
        if self.cached_sc14 { 0 } else { program.ticks() }
    }

    fn block(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, id: u32, first: bool) {
        let program = if first {
            &self.programs.first
        } else {
            &self.programs.second
        };
        let elapsed = self.elapsed(program);
        match node {
            "rf1" => {
                fifo.pending.push(0x0802_9029);
                observe_phase(fifo, if first { 3 } else { 4 });
                fifo.pending
                    .extend([0x0800_6006, 0x1c00_0000 | self.programs.power]);
                program.play(scan, fifo, id, elapsed);
            }
            "lock1" => {}
            "rf2" => {
                if first || !self.tancp {
                    fifo.pending.push(0x1c00_0000 | self.mixing_power);
                    if !self.tancp {
                        fifo.pending.push(0x0802_8028);
                    }
                    fifo.pending.push(0x0800_6006);
                }
                fifo.delay(elapsed);
                if !self.tancp || !first {
                    fifo.pending.push(0x0800_6000);
                }
            }
            _ => fifo.delay(elapsed),
        }
    }

    fn phase(&self, fifo: &mut Fifo, register: u32) {
        fifo.flush();
        fifo.code
            .extend([FINE_PHASE, if self.tancp { 0 } else { 32768 }, register]);
    }

    fn evolve(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        if node == "rf2" {
            let id = scan.decoupler_pattern_id();
            start(&scan.decoupling, fifo, id, scan.scans);
            stop(&scan.decoupling, fifo, id, &[self.evolution]);
        } else if node != "lock1" {
            fifo.delay(self.evolution);
        }
    }
}

fn value(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    let number = params
        .number(name)
        .with_context(|| format!("Missing recoupling {name}"))?;
    ensure!(
        (min..=max).contains(&number),
        "400-MR recoupling {name}={number} is outside {min}–{max}"
    );
    Ok(number)
}

fn seconds(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    if params.is_pulse(name) {
        value(params, name, min * 1e6, max * 1e6).map(|value| value * 1e-6)
    } else {
        value(params, name, min, max)
    }
}

fn fine(params: &Parameters, name: &str) -> Result<u32> {
    value(params, name, 0.0, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32)
}

pub(super) fn states(seconds: f64) -> u32 {
    (seconds / STATE_SECONDS + 0.5).floor() as u32
}
