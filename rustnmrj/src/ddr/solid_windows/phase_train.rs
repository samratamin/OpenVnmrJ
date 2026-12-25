// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CTSS, Element, Event, HardwareLoop, PHASE_TABLE, RAW_DWELL, blank, fine_phase, phase, table,
};
use crate::{fid::Parameters, psg::custom::TablePhase};
use anyhow::{Context, Result, ensure};

use super::super::{CLOCK, delay_ticks, pattern::Decoupling, solids::DUMBO_PHASES};

const STEP_COUNT: u32 = 59;
const STEP_COUNTER: u32 = 58;
const CYCLES: u32 = 57;
const CYCLE_COUNTER: u32 = 56;
const BASE_PHASE: u32 = 55;
const STEP_PHASE: u32 = 54;
const STEP_INDEX: u32 = 53;
const QUARTER_TURN: u32 = 52;
const TILT_FIRST: u32 = 51;
const TILT_SECOND: u32 = 50;
const PHASE_SCALE: f64 = 360.0 / 65536.0;

pub(in super::super) const PARAMETERS: &[&str] = &[
    "aXprep",
    "pwXprep",
    "phXprep",
    "aXprep1",
    "pw1Xprep1",
    "pw2Xprep1",
    "phXprep1",
    "aXwdumbo",
    "pwXwdumbo",
    "r1Xwdumbo",
    "r2Xwdumbo",
    "r3Xwdumbo",
    "tauXwdumbo",
    "npaXwdumbo",
    "phXwdumbo",
    "aXwdumbot",
    "pw1Xwdumbot",
    "pw2Xwdumbot",
    "r1Xwdumbot",
    "r2Xwdumbot",
    "r3Xwdumbot",
    "tauXwdumbot",
    "npaXwdumbot",
    "phXwdumbot",
    "rof3",
    "aXwsam",
    "pwXwsam",
    "r1Xwsam",
    "r2Xwsam",
    "r3Xwsam",
    "tauXwsam",
    "npaXwsam",
    "qXwsam",
    "aXwpmlg",
    "pwXwpmlg",
    "r1Xwpmlg",
    "r2Xwpmlg",
    "r3Xwpmlg",
    "tauXwpmlg",
    "npaXwpmlg",
    "qXwpmlg",
    "tXmix",
    "qXpmlg",
    "pwXpmlg",
    "ofXpmlg",
    "aXpmlg",
    "nXpmlg",
    "ni",
    "sw1",
    "phase",
    "array",
    "srate",
    "pwXtilt",
    "pwXc7",
    "qXc7",
    "aXc7",
    "ofXc7",
    "tXzf",
    "aX90",
    "pwX90",
    "ofXdumbo",
    "nXdumbo",
    "pwXdumbo",
    "aXdumbo",
    "phXdumbo",
    "qXdcf1",
    "scXdcf1",
    "ca1Xdcf1",
    "ca2Xdcf1",
    "ca3Xdcf1",
    "ca4Xdcf1",
    "ca5Xdcf1",
    "ca6Xdcf1",
    "cb1Xdcf1",
    "cb2Xdcf1",
    "cb3Xdcf1",
    "cb4Xdcf1",
    "cb5Xdcf1",
    "cb6Xdcf1",
    "qXdcf",
    "scXdcf",
    "ca1Xdcf",
    "ca2Xdcf",
    "ca3Xdcf",
    "ca4Xdcf",
    "ca5Xdcf",
    "ca6Xdcf",
    "cb1Xdcf",
    "cb2Xdcf",
    "cb3Xdcf",
    "cb4Xdcf",
    "cb5Xdcf",
    "cb6Xdcf",
];

pub(in super::super) fn supports(name: &str) -> bool {
    matches!(
        name,
        "wdumbo1d"
            | "wdumbot1d"
            | "wdumboxmx1d"
            | "wdumbogen1d"
            | "wpmlg1d"
            | "wpmlgxmx1d"
            | "wsam1d"
            | "wpmlg2d"
            | "c7inadwpmlg2d"
            | "c7inadwdumbot2d"
            | "c7inadwdumbogen2d"
    )
}

#[derive(Clone, Copy)]
pub(in super::super) struct PmlgEvolution {
    pub power: u32,
    pub waveform: Decoupling,
    pub mix: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum C7Kind {
    Pmlg,
    TiltedDumbo,
    FourierDumbo,
}

impl C7Kind {
    fn for_sequence(name: &str) -> Option<Self> {
        match name {
            "c7inadwpmlg2d" => Some(Self::Pmlg),
            "c7inadwdumbot2d" => Some(Self::TiltedDumbo),
            "c7inadwdumbogen2d" => Some(Self::FourierDumbo),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(in super::super) struct C7Evolution {
    pub pulses: [Decoupling; 2],
    pub power: u32,
    pub offset: f64,
    pub waveform: Decoupling,
    pub wave_power: u32,
    pub tilt: u64,
}

#[derive(Clone, Copy)]
enum Preparation {
    Pmlg {
        evolution: PmlgEvolution,
        delay: u64,
        second: bool,
    },
    C7 {
        evolution: C7Evolution,
        delay: u64,
        phases: [u32; 2],
    },
}

pub(in super::super) struct WindowedPhaseTrain {
    phases: Vec<u32>,
    amplitudes: Option<Vec<u32>>,
    receiver_phases: &'static [u32],
    c7: Option<C7Kind>,
    storage: u64,
    skip_tilt: bool,
    steps_per_cycle: u32,
    base_phase_scale: u32,
    count: u32,
    recycle: u64,
    prep: [u64; 2],
    prep_power: u32,
    prep_phase: u32,
    power: u32,
    step: u64,
    tilt: Option<u64>,
    before: u64,
    after: u64,
    recovery: u64,
    acquisition_delay: u64,
    sample: u64,
}

impl WindowedPhaseTrain {
    pub(in super::super) fn read(params: &Parameters, name: &str) -> Result<Self> {
        let number = |key: &str, low, high| {
            let value = params
                .number(key)
                .with_context(|| format!("Missing {name} {key}"))?;
            ensure!(
                (low..=high).contains(&value),
                "400-MR {name} {key} is outside {low}–{high}"
            );
            Ok(value)
        };
        let time = |key: &str, min, max| {
            if params.is_pulse(key) {
                number(key, min * 1e6, max * 1e6).map(|microseconds| microseconds * 1e-6)
            } else {
                number(key, min, max)
            }
        };
        let level =
            |key: &str| number(key, 0.01, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
        let c7 = C7Kind::for_sequence(name);
        let tilted = name == "wdumbot1d" || c7 == Some(C7Kind::TiltedDumbo);
        let sam = name == "wsam1d";
        let pmlg = c7 == Some(C7Kind::Pmlg) || matches!(name, "wpmlg1d" | "wpmlgxmx1d" | "wpmlg2d");
        let generated_c7 = c7 == Some(C7Kind::FourierDumbo);
        let generated = name == "wdumbogen1d" || generated_c7;
        let xmx = matches!(name, "wdumboxmx1d" | "wpmlgxmx1d");
        let two_prep = !tilted && !xmx && !sam && !generated_c7;
        let suffix = if pmlg {
            "wpmlg"
        } else if sam {
            "wsam"
        } else if tilted {
            "wdumbot"
        } else {
            "wdumbo"
        };
        let setting = |prefix| time(&format!("{prefix}X{suffix}"), 0.0, 1e-3);
        let width = setting(if tilted { "pw1" } else { "pw" })?;
        let mut amplitudes = None;
        let tilt = if tilted {
            let ticks = delay_ticks(setting("pw2")?);
            ensure!(
                ticks >= 4,
                "400-MR DUMBO tilt pulse is below the RF timer minimum"
            );
            Some(ticks)
        } else {
            None
        };
        let prep = if two_prep {
            [
                delay_ticks(time("pw1Xprep1", 0.05e-6, 100e-6)?),
                delay_ticks(time("pw2Xprep1", 0.05e-6, 100e-6)?),
            ]
        } else {
            [
                delay_ticks(time(
                    if generated_c7 { "pwX90" } else { "pwXprep" },
                    0.05e-6,
                    100e-6,
                )?),
                0,
            ]
        };
        let prep_power = level(if two_prep {
            "aXprep1"
        } else if generated_c7 {
            "aX90"
        } else {
            "aXprep"
        })?;
        let prep_phase = if generated_c7 || (pmlg && (c7.is_some() || name == "wpmlg2d")) {
            0.0
        } else {
            number(if two_prep { "phXprep1" } else { "phXprep" }, -360.0, 360.0)?
        };
        let (divisor, supercycle, phase_angles) = if sam {
            let q = number("qXwsam", 1.0, 512.0)?;
            ensure!(q.fract() == 0.0, "400-MR WSAM qXwsam must be an integer");
            let level = number("aXwsam", 0.01, 4095.0)?;
            let step_seconds = 300e-9;
            let multiple = q * step_seconds;
            let rounded = (width / multiple + 0.5 + 1e-14).floor() * multiple;
            let steps = (rounded / step_seconds + 0.5 + 1e-14) as u32;
            ensure!(
                (2..=4096).contains(&steps),
                "400-MR WSAM phase and amplitude count is outside 2–4096"
            );
            let mut phase_angles = Vec::with_capacity(steps as usize);
            let mut amplitude_values = Vec::with_capacity(steps as usize);
            for index in 0..steps {
                let angle = std::f64::consts::TAU * (f64::from(index) + 0.5) * q / f64::from(steps);
                let value = level * angle.cos();
                amplitude_values.push((value.abs() + 0.5 + 1e-14) as u32);
                // WSAM sends 0 and 2 to the fine-phase register.
                phase_angles.push(if value < 0.0 { 2.0 * PHASE_SCALE } else { 0.0 });
            }
            amplitudes = Some(amplitude_values);
            (steps, false, phase_angles)
        } else if pmlg {
            let limit = if xmx { 128.0 } else { 256.0 };
            let q = number("qXwpmlg", -limit, limit)?;
            ensure!(
                q != 0.0 && q.fract() == 0.0,
                "400-MR PMLG qXwpmlg must be a nonzero integer"
            );
            (q.abs() as u32, xmx, pmlg_angles(q))
        } else if generated {
            let steps = number("qXdcf", 2.0, 512.0)?;
            let sc = number("scXdcf", 0.0, 1.0)?;
            ensure!(
                steps % 2.0 == 0.0 && sc.fract() == 0.0,
                "400-MR Fourier DUMBO requires an even phase count and scXdcf of 0 or 1"
            );
            let mut a = [0.0; 6];
            let mut b = [0.0; 6];
            for index in 0..6 {
                a[index] = number(&format!("ca{}Xdcf", index + 1), -360.0, 360.0)?;
                b[index] = number(&format!("cb{}Xdcf", index + 1), -360.0, 360.0)?;
            }
            (steps as u32, sc == 1.0, fourier_angles(steps as u32, a, b))
        } else {
            (DUMBO_PHASES.len() as u32, xmx, DUMBO_PHASES.to_vec())
        };
        let steps_per_cycle = phase_angles.len() as u32;
        let step = if sam {
            delay_ticks(300e-9)
        } else {
            (width * CLOCK / f64::from(divisor) + 0.5 + 1e-14) as u64
        };
        let offset = if pmlg || sam {
            0
        } else {
            phase_steps(number(&format!("phX{suffix}"), -360.0, 360.0)?)
        };
        let phase_word = |angle| (phase_steps(angle) + offset) % 65536;
        let mut phases: Vec<_> = phase_angles.iter().copied().map(phase_word).collect();
        if supercycle {
            phases.extend(
                phase_angles
                    .into_iter()
                    .map(|angle| phase_word(angle + 180.0)),
            );
        }
        let receiver_phases: &'static [u32] = match c7 {
            Some(C7Kind::TiltedDumbo) => &[0, 2, 0, 2, 2, 0, 2, 0],
            Some(C7Kind::FourierDumbo) => &[0, 2, 0, 2, 2, 0, 2, 0, 1, 3, 1, 3, 3, 1, 3, 1],
            Some(C7Kind::Pmlg) => &[0, 2, 1, 3],
            None if name == "wpmlg2d" => &[0, 2, 1, 3],
            None if tilted => &[2, 0, 2, 0],
            None if pmlg || sam => &[2, 0, 3, 1],
            None => &[2, 0, 1, 3],
        };
        let base_phase_scale = if generated || xmx && !pmlg {
            16384
        } else {
            2048
        };
        let before = setting("r1")?;
        let storage = if matches!(c7, Some(C7Kind::TiltedDumbo | C7Kind::FourierDumbo)) {
            let delay = time("tXzf", 0.0, 1.0)? - (5e-6 + before);
            ensure!(
                delay >= 0.0,
                "400-MR C7 DUMBO Z filter must fit receiver startup"
            );
            delay_ticks(delay)
        } else {
            0
        };
        let skip_tilt = if generated_c7 {
            let flag = number("scXdcf1", 0.0, 1.0)?;
            ensure!(
                flag.fract() == 0.0,
                "400-MR Fourier DUMBO scXdcf1 must be 0 or 1"
            );
            flag != 0.0
        } else {
            false
        };
        let after = setting("r2")?;
        let r3 = setting("r3")?;
        let tau = setting("tau")?;
        let recovery = delay_ticks(time("rof3", 0.05e-6, 5e-6)?);
        let samples = number(&format!("npaX{suffix}"), 2.0, 8192.0)?;
        ensure!(
            samples % 2.0 == 0.0 && recovery == delay_ticks(r3),
            "400-MR DUMBO requires an even sample count and matching rof3 and r3"
        );
        let sample = samples * RAW_DWELL / 2.0;
        let requested_pulse = if sam {
            f64::from(divisor) * 300e-9
        } else if pmlg {
            2.0 * width
        } else {
            width
        };
        let acquisition_delay = tau - requested_pulse - before - after - r3 - sample;
        ensure!(
            step >= 4 && acquisition_delay >= 0.05e-6,
            "400-MR DUMBO RF steps and receiver recovery do not fit in tau"
        );
        let points = number("np", 64.0, 8_388_608.0)?;
        let sweep = number("sw", 1_000.0, 50_000.0)?;
        let at = number("at", 1e-6, 0.82)?;
        let cycle_pair = if xmx || generated { 2 } else { 1 };
        let count = cycle_pair * (points / (tau * 2.0 * f64::from(cycle_pair) * sweep)) as u32;
        let recycle = delay_ticks(number("d1", 0.0, 600.0)?);
        ensure!(
            count > 0 && (at - tau * f64::from(count)).abs() <= tau * f64::from(cycle_pair),
            "400-MR DUMBO cycle count does not match the saved acquisition duration"
        );
        let pulse_per_cycle = u64::from(steps_per_cycle) * step + 2 * tilt.unwrap_or(0);
        let nominal_at = delay_ticks(at);
        let actual_prep = prep.iter().sum::<u64>();
        let duty_prep = if generated || pmlg {
            actual_prep
        } else {
            delay_ticks(time("pwXprep", 0.0, 200e-6)?).max(actual_prep)
        };
        let transmit = duty_prep + u64::from(count) * pulse_per_cycle;
        ensure!(
            transmit <= (recycle + nominal_at + delay_ticks(9e-6 + before + after)) / 10,
            "400-MR DUMBO exceeds the original 10% RF duty limit"
        );
        Ok(Self {
            phases,
            amplitudes,
            receiver_phases,
            c7,
            storage,
            skip_tilt,
            steps_per_cycle,
            base_phase_scale,
            count,
            recycle,
            prep,
            prep_power,
            prep_phase: (prep_phase.rem_euclid(360.0) / PHASE_SCALE + 0.1) as u32,
            power: level(&format!("aX{suffix}"))?,
            step,
            tilt,
            before: delay_ticks(before),
            after: delay_ticks(after),
            recovery,
            acquisition_delay: delay_ticks(acquisition_delay),
            sample: delay_ticks(sample),
        })
    }

    pub(in super::super) fn pmlg_mix(&self, params: &Parameters, maximum: f64) -> Result<u64> {
        let mix = params.number("tXmix").context("Missing 400-MR tXmix")?;
        let rate = params.number("srate").context("Missing 400-MR srate")?;
        ensure!(
            (0.0..=80_000.0).contains(&rate),
            "400-MR PMLG spin rate is out of range"
        );
        let mix = if params.is_pulse("tXmix") {
            mix * 1e-6
        } else {
            mix
        };
        ensure!(
            (0.0..=60.0).contains(&mix),
            "400-MR PMLG mixing delay is out of range"
        );
        let mix = if rate > 500.0 {
            (mix * rate + 0.5 + 1e-14).floor() / rate
        } else {
            mix
        };
        let max = delay_ticks(maximum);
        let train = u64::from(self.count) * u64::from(self.steps_per_cycle) * self.step;
        let active = 3 * self.prep.iter().sum::<u64>() + train + max;
        let total = active - train
            + self.recycle
            + 320
            + delay_ticks(mix)
            + self.before
            + self.after
            + delay_ticks(params.number("at").context("Missing 400-MR at")?);
        ensure!(
            active <= total / 10,
            "400-MR PMLG 2D exceeds the original 10% RF duty limit"
        );
        Ok(delay_ticks(mix))
    }

    pub(in super::super) fn element(&self) -> Element {
        self.build_element(None)
    }

    pub(in super::super) fn pmlg_element(
        &self,
        pulse: PmlgEvolution,
        delay: f64,
        second: bool,
    ) -> Element {
        self.build_element(Some(Preparation::Pmlg {
            evolution: pulse,
            delay: delay_ticks(delay),
            second,
        }))
    }

    pub(in super::super) fn c7_kind(&self) -> Option<C7Kind> {
        self.c7
    }

    pub(in super::super) fn check_c7_duty(
        &self,
        params: &Parameters,
        pulse: C7Evolution,
        maximum: f64,
    ) -> Result<()> {
        let inner = u64::from(self.steps_per_cycle) * self.step + 2 * self.tilt.unwrap_or(0);
        let train = u64::from(self.count) * inner;
        let excitation = pulse
            .pulses
            .iter()
            .map(|wave| wave.cycle_ticks)
            .sum::<u64>()
            + 2 * pulse.tilt
            + self.prep.iter().sum::<u64>()
            + delay_ticks(maximum);
        let extra = if self.c7 == Some(C7Kind::FourierDumbo) {
            self.storage + 400 + self.before + self.after
        } else {
            0
        };
        let total = self.recycle
            + 320
            + excitation
            + extra
            + delay_ticks(params.number("at").context("Missing at")?);
        ensure!(
            excitation + train <= total / 10,
            "400-MR windowed C7 exceeds the original 10% RF duty limit"
        );
        Ok(())
    }

    pub(in super::super) fn c7_element(
        &self,
        pulse: C7Evolution,
        delay: f64,
        second: bool,
    ) -> Element {
        let angle = delay * pulse.offset * 65536.0;
        let angle = (angle + angle.signum() * 0.5005) as i32 as u32;
        self.build_element(Some(Preparation::C7 {
            evolution: pulse,
            delay: delay_ticks(delay),
            phases: [if second { 8192 } else { 0 }, angle],
        }))
    }

    fn build_element(&self, evolution: Option<Preparation>) -> Element {
        let tilted = self.tilt.is_some();
        let two_prep = self.prep[1] > 0;
        let c7 = self.c7;
        let [phase_register, zero_register, receiver, window, steps] = match c7 {
            Some(C7Kind::Pmlg) => [0, 0, 8, 7, 20],
            Some(C7Kind::TiltedDumbo) => [49, 0, 7, 6, 20],
            Some(C7Kind::FourierDumbo) => [51, 0, 5, 4, 20],
            None if evolution.is_some() => [0, 0, 8, 7, 10],
            None if tilted => [49, 48, 2, 1, 20],
            None if two_prep => [51, 50, 3, 2, 10],
            None => [51, 50, 2, 1, 10],
        };
        let sam = self.amplitudes.is_some();
        let [
            loop_count,
            loop_counter,
            base_phase,
            step_phase,
            step_index,
            inner_count,
            inner_counter,
        ] = if sam {
            [59, 58, 57, 56, 54, 53, 52]
        } else {
            [
                CYCLES,
                CYCLE_COUNTER,
                BASE_PHASE,
                STEP_PHASE,
                STEP_INDEX,
                STEP_COUNT,
                STEP_COUNTER,
            ]
        };
        let amplitude_register = 55;
        let mut setup = Vec::new();
        let mut initial_phase: Vec<(usize, u32)> = Vec::new();
        if !sam {
            initial_value(
                &mut setup,
                &mut initial_phase,
                inner_count,
                inner_counter,
                self.steps_per_cycle,
            );
        }
        initial_value(
            &mut setup,
            &mut initial_phase,
            loop_count,
            loop_counter,
            self.count,
        );
        for register in [base_phase, step_phase] {
            allocate(&mut setup, register);
        }
        if sam {
            allocate(&mut setup, amplitude_register);
        }
        allocate(&mut setup, step_index);
        setup.extend([0xacd0_0067, 0, step_index]);
        if sam {
            initial_value(
                &mut setup,
                &mut initial_phase,
                inner_count,
                inner_counter,
                self.steps_per_cycle,
            );
        } else {
            allocate(&mut setup, QUARTER_TURN);
            if tilted {
                allocate(&mut setup, TILT_FIRST);
                allocate(&mut setup, TILT_SECOND);
            }
            setup.extend([0xacd0_0067, self.base_phase_scale, QUARTER_TURN]);
            initial_phase.push((QUARTER_TURN as usize, self.base_phase_scale));
        }
        if matches!(c7, Some(C7Kind::TiltedDumbo | C7Kind::FourierDumbo)) {
            allocate(&mut setup, phase_register);
            setup.extend([0xacd0_0067, self.prep_phase, phase_register]);
            initial_phase.push((phase_register as usize, self.prep_phase));
        }
        if let Some(Preparation::C7 {
            phases: [first, second],
            ..
        }) = evolution
        {
            setup.extend([
                0xacd0_0067,
                first,
                30,
                0xacd0_0067,
                second,
                31,
                0xacd0_0067,
                0,
                32,
            ]);
            initial_phase.extend([(30, first), (31, second)]);
        }
        setup.extend(table(receiver, self.receiver_phases));
        setup.extend([0xacd0_007f, receiver, CTSS, 13]);
        if evolution.is_none() {
            initial_phase.push((phase_register as usize, self.prep_phase));
            allocate(&mut setup, phase_register);
            setup.extend([0xacd0_0067, self.prep_phase, phase_register]);
            allocate(&mut setup, zero_register);
            setup.extend([0xacd0_0067, 0, zero_register]);
        }
        let mut events = vec![Event::PhaseCode(setup)];
        if c7.is_some() {
            events.push(fine_phase(30));
        } else if evolution.is_none() {
            events.push(fine_phase(phase_register));
        }
        let excitation = if evolution.is_some() {
            &[0; 4][..]
        } else {
            self.receiver_phases
        };
        let excitation_power = match evolution {
            Some(Preparation::C7 { evolution, .. }) => evolution.power,
            _ => self.prep_power,
        };
        events.extend([
            Event::PhaseCode(table(0, excitation)),
            phase(PHASE_TABLE, Some([0, CTSS])),
            Event::FinePower(excitation_power),
            blank(0, false),
            blank(1, false),
            Event::Delay(self.recycle),
            Event::SpareLine {
                channel: 0,
                mask: 1,
                on: true,
            },
            Event::Delay(160),
            Event::SpareLine {
                channel: 0,
                mask: 1,
                on: false,
            },
            Event::Delay(160),
        ]);
        if let Some(Preparation::Pmlg {
            evolution,
            delay,
            second,
        }) = evolution
        {
            events.extend([
                prep_pulse(0, self.prep[0], Vec::new()),
                prep_pulse(1, self.prep[1], table(1, &[1; 4])),
                blank(0, false),
                Event::PhaseCode(table(2, &[0; 4])),
                phase(PHASE_TABLE, Some([2, CTSS])),
                tx(true),
                Event::FinePower(evolution.power),
                Event::ProgramStart {
                    channel: 0,
                    waveform: evolution.waveform,
                },
                Event::Delay(delay),
                Event::ProgramStop(0),
                tx(false),
                blank(0, false),
                Event::FinePower(self.prep_power),
                prep_pulse(4, self.prep[1], table(4, &[3; 4])),
                prep_pulse(3, self.prep[0], table(3, &[if second { 3 } else { 0 }; 4])),
                Event::Delay(evolution.mix),
            ]);
        }
        if let Some(Preparation::C7 {
            evolution, delay, ..
        }) = evolution
        {
            let kind = c7.expect("C7 experiment uses a saved waveform kind");
            let [first_tilt, evolution_table, second_tilt, refocusing] = match kind {
                C7Kind::FourierDumbo => [6, 1, 7, 2],
                _ => [1, 2, 3, 4],
            };
            pulse_train(
                &mut events,
                0,
                Vec::new(),
                evolution.power,
                evolution.pulses[0],
                evolution.pulses[0].cycle_ticks,
            );
            if kind != C7Kind::Pmlg {
                events.push(fine_phase(32));
            }
            if !self.skip_tilt {
                events.extend([
                    Event::FinePower(self.prep_power),
                    prep_pulse(first_tilt, evolution.tilt, table(first_tilt, &[1; 4])),
                ]);
            }
            if kind == C7Kind::FourierDumbo {
                events.push(Event::FinePower(evolution.wave_power));
            }
            if kind != C7Kind::Pmlg {
                events.push(blank(0, false));
            }
            pulse_train(
                &mut events,
                evolution_table,
                table(evolution_table, &[0; 4]),
                evolution.wave_power,
                evolution.waveform,
                delay,
            );
            if !self.skip_tilt {
                events.extend([
                    Event::FinePower(self.prep_power),
                    prep_pulse(second_tilt, evolution.tilt, table(second_tilt, &[3; 4])),
                ]);
            }
            if kind == C7Kind::FourierDumbo {
                events.push(Event::FinePower(self.prep_power));
            }
            if kind != C7Kind::Pmlg {
                events.push(blank(0, false));
            }
            events.push(fine_phase(31));
            let refocusing_phases = if kind == C7Kind::Pmlg {
                [0, 2, 1, 3]
            } else {
                [0, 1, 2, 3]
            };
            pulse_train(
                &mut events,
                refocusing,
                table(refocusing, &refocusing_phases),
                evolution.power,
                evolution.pulses[1],
                evolution.pulses[1].cycle_ticks,
            );
            match kind {
                C7Kind::Pmlg => events.push(fine_phase(32)),
                C7Kind::TiltedDumbo => {
                    events.extend([
                        Event::Delay(self.storage),
                        fine_phase(phase_register),
                        Event::PhaseCode(table(5, &[0, 0, 0, 0, 2, 2, 2, 2])),
                        phase(PHASE_TABLE, Some([5, CTSS])),
                    ]);
                }
                C7Kind::FourierDumbo => {
                    events.extend([
                        Event::Delay(self.storage),
                        Event::PhaseCode(table(
                            3,
                            &[0, 0, 0, 0, 2, 2, 2, 2, 1, 1, 1, 1, 3, 3, 3, 3],
                        )),
                        phase(PHASE_TABLE, Some([3, CTSS])),
                    ]);
                }
            }
            events.push(Event::FinePower(self.prep_power));
        }
        events.extend([
            Event::StartAcquisition(400),
            Event::ReceiverGate {
                on: false,
                ticks: 0,
            },
            Event::Delay(self.before),
        ]);
        if matches!(c7, Some(C7Kind::TiltedDumbo | C7Kind::FourierDumbo)) {
            let prep = if c7 == Some(C7Kind::TiltedDumbo) {
                5
            } else {
                3
            };
            events.extend([
                prep_pulse(prep, self.prep[0], Vec::new()),
                blank(0, false),
                fine_phase(32),
            ]);
        } else if evolution.is_some() {
            events.extend([
                prep_pulse(5, self.prep[0], table(5, self.receiver_phases)),
                prep_pulse(6, self.prep[1], table(6, &[1; 4])),
            ]);
        } else {
            events.push(prep_pulse(0, self.prep[0], Vec::new()));
            if two_prep {
                events.push(prep_pulse(1, self.prep[1], table(1, &[1; 4])));
            }
            events.push(fine_phase(zero_register));
        }
        let window_phases = if c7 == Some(C7Kind::TiltedDumbo) {
            [1; 4]
        } else {
            [0; 4]
        };
        events.extend([
            Event::Delay(self.after),
            blank(1, true),
            Event::PhaseCode(table(window, &window_phases)),
        ]);
        let mut base = vec![0xacd0_007f, window, 2, base_phase];
        if tilted {
            base.extend([
                0xacd0_0066,
                30,
                base_phase,
                27,
                TILT_FIRST,
                0xacd0_0066,
                30,
                base_phase,
                29,
                TILT_SECOND,
            ]);
        }
        if !sam {
            base.extend([0xacd0_0066, 32, base_phase, QUARTER_TURN, base_phase]);
        }
        if tilted {
            for register in [TILT_FIRST, TILT_SECOND] {
                base.extend([0xacd0_0066, 32, register, QUARTER_TURN, register]);
            }
        }
        let mut cycle = Vec::new();
        let reset_index =
            || Event::PhaseCode(vec![0xacd0_0066, 31, step_index, step_index, step_index]);
        events.push(Event::PhaseCode(base));
        if !sam {
            events.push(Event::FinePower(self.power));
        }
        events.push(blank(0, false));
        if let Some(tilt) = self.tilt {
            cycle.extend([
                fine_phase(TILT_FIRST),
                tx(true),
                Event::Delay(tilt),
                tx(false),
            ]);
        } else {
            events.push(reset_index());
        }
        cycle.extend([
            blank(0, true),
            Event::ReceiverGate {
                on: true,
                ticks: self.recovery,
            },
            Event::Delay(self.acquisition_delay),
            Event::Acquire(self.sample),
            Event::ReceiverGate {
                on: false,
                ticks: 0,
            },
            blank(0, false),
            Event::Delay(self.before),
        ]);
        if let Some(tilt) = self.tilt {
            cycle.extend([
                reset_index(),
                fine_phase(TILT_SECOND),
                tx(true),
                Event::Delay(tilt),
            ]);
        } else {
            cycle.push(tx(true));
        }
        let mut steps_body = vec![
            Event::PhaseCode(table(steps, &self.phases)),
            Event::PhaseCode(vec![0xacd0_007f, steps, step_index, step_phase]),
        ];
        if let Some(amplitudes) = &self.amplitudes {
            steps_body.extend([
                Event::PhaseCode(table(steps - 1, amplitudes)),
                Event::PhaseCode(vec![0xacd0_007f, steps - 1, step_index, amplitude_register]),
            ]);
        }
        steps_body.extend([
            Event::PhaseCode(vec![
                0xacd0_0064,
                2,
                step_index,
                0xacd0_0066,
                30,
                base_phase,
                step_phase,
                step_phase,
            ]),
            fine_phase(step_phase),
        ]);
        if sam {
            steps_body.push(Event::VariableFinePower {
                channel: 0,
                register: amplitude_register,
                icat_step: 16,
            });
        }
        steps_body.push(Event::Delay(self.step));
        cycle.extend([
            counted_loop(inner_count, inner_counter, self.steps_per_cycle, steps_body),
            tx(false),
            Event::Delay(self.after),
        ]);
        events.extend([
            counted_loop(loop_count, loop_counter, self.count, cycle),
            blank(0, false),
            Event::EndAcquisition,
            blank(0, false),
            blank(1, false),
        ]);
        Element {
            events,
            phase_code: Vec::new(),
            initial_phase,
            solid: None,
        }
    }
}

pub(super) fn allocate(words: &mut Vec<u32>, register: u32) {
    words.extend([0xacd0_0065, 20, 26, register]);
}

pub(super) fn initial_value(
    words: &mut Vec<u32>,
    low_core: &mut Vec<(usize, u32)>,
    register: u32,
    counter: u32,
    value: u32,
) {
    allocate(words, register);
    allocate(words, counter);
    words.extend([0xacd0_0067, value, register]);
    low_core.push((register as usize, value));
}

fn pulse_train(
    events: &mut Vec<Event>,
    id: u32,
    definition: Vec<u32>,
    power: u32,
    waveform: Decoupling,
    elapsed: u64,
) {
    events.push(blank(0, false));
    if !definition.is_empty() {
        events.push(Event::PhaseCode(definition));
    }
    events.extend([
        phase(PHASE_TABLE, Some([id, CTSS])),
        tx(true),
        Event::FinePower(power),
        Event::ProgramStart {
            channel: 0,
            waveform,
        },
        Event::Delay(elapsed),
        Event::ProgramStop(0),
        tx(false),
        blank(0, false),
    ]);
}

fn pmlg_angles(q: f64) -> Vec<f64> {
    let steps = q.abs() as u32;
    let direction = q.signum();
    let delta = 360.0 / (3.0_f64.sqrt() * f64::from(steps));
    (0..2 * steps)
        .map(|index| {
            if index < steps {
                direction * (f64::from(index) * delta + delta / 2.0)
            } else {
                180.0 + direction * (f64::from(2 * steps - index) * delta - delta / 2.0)
            }
        })
        .collect()
}

pub(in super::super) fn fourier_angles(steps: u32, a: [f64; 6], b: [f64; 6]) -> Vec<f64> {
    let half = steps / 2;
    let mut angles: Vec<_> = (0..half)
        .map(|index| {
            let scale = std::f64::consts::TAU * f64::from(index) / f64::from(half);
            a.into_iter()
                .zip(b)
                .enumerate()
                .map(|(i, (cosine, sine))| {
                    let theta = (i + 1) as f64 * scale;
                    360.0 * sine * theta.sin() + 360.0 * cosine * theta.cos()
                })
                .sum::<f64>()
        })
        .collect();
    for index in (0..half as usize).rev() {
        angles.push(angles[index] + 180.0);
    }
    angles
}

pub(in super::super) fn phase_steps(angle: f64) -> u32 {
    (angle.rem_euclid(360.0) / PHASE_SCALE + 0.5 + 1e-14) as u32
}

pub(super) fn prep_pulse(id: u32, width: u64, definition: Vec<u32>) -> Event {
    Event::Pulse {
        channel: 0,
        width,
        before: 0,
        after: 0,
        phase: PHASE_TABLE,
        shape: None,
        table: Some(TablePhase {
            definition,
            lookup: [id, CTSS],
        }),
    }
}

pub(super) fn tx(on: bool) -> Event {
    Event::TransmitGate { channel: 0, on }
}

pub(super) fn counted_loop(count: u32, counter: u32, repetitions: u32, body: Vec<Event>) -> Event {
    Event::Loop(HardwareLoop {
        count,
        counter,
        repetitions: [repetitions; 2],
        body_ticks: body.iter().map(Event::ticks).sum(),
        body,
    })
}
