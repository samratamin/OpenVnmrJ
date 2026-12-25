// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::{CLOCK, delay_ticks, pattern::Patterns, solids};
use super::phase_train::{allocate, counted_loop, initial_value, phase_steps, prep_pulse, tx};
use super::{CTSS, Element, Event, PHASE_TABLE, RAW_DWELL, blank, fine_phase, phase, table};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const COUNT: u32 = 59;
const COUNTER: u32 = 58;
const RF_PHASE: u32 = 57;
const XMX_SHIFT: u32 = 56;
const FULL_TURN: u32 = 55;
const OFFSET_STEP: u32 = 54;
const PREP_PHASE: u32 = 53;
const ZERO_PHASE: u32 = 52;

pub(in super::super) fn element(params: &Parameters, patterns: &mut Patterns) -> Result<Element> {
    let number = |name: &str, minimum, maximum| {
        let value = params
            .number(name)
            .with_context(|| format!("Missing shaped PMLG {name}"))?;
        ensure!(
            (minimum..=maximum).contains(&value),
            "400-MR shaped PMLG {name} is outside {minimum}–{maximum}"
        );
        Ok(value)
    };
    let time = |name: &str, min, max| {
        let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
        number(name, min / scale, max / scale).map(|value| scale * value)
    };
    let (power, waveform) = solids::windowed_pmlg_waveform(params, patterns)?;
    let period = time("tauXwpmlg", 0.05e-6, 1e-3)?;
    let before = time("r1Xwpmlg", 0.0, 1e-3)?;
    let after = time("r2Xwpmlg", 0.0, 1e-3)?;
    let recovery = time("rof3", 0.05e-6, 5e-6)?;
    let r3 = time("r3Xwpmlg", 0.05e-6, 5e-6)?;
    let raw = number("npaXwpmlg", 2.0, 8192.0)?;
    ensure!(
        raw % 2.0 == 0.0 && delay_ticks(recovery) == delay_ticks(r3),
        "400-MR shaped PMLG requires an even sample count and matching rof3 and r3"
    );
    let sample = raw * RAW_DWELL / 2.0;
    let wave_time = waveform.cycle_ticks as f64 / CLOCK;
    let wait = period - wave_time - before - after - r3 - sample;
    ensure!(
        wait >= 0.05e-6,
        "400-MR shaped PMLG waveform and receiver recovery do not fit in tau"
    );
    let points = number("np", 64.0, 8_388_608.0)?;
    let sweep = number("sw", 1_000.0, 50_000.0)?;
    let at = number("at", 1e-6, 0.82)?;
    let count = (points / (period * 2.0 * sweep)) as u32;
    ensure!(
        count > 0 && (at - period * f64::from(count)).abs() <= period,
        "400-MR shaped PMLG cycles do not match the saved acquisition duration"
    );
    let prep = time("pwXprep", 0.05e-6, 100e-6)?;
    let prep_power = number("aXprep", 0.01, 4095.0)?;
    let prep_phase = number("phXprep", -360.0, 360.0)?;
    let offset = number("ofXwpmlg", -200_000.0, 200_000.0)?;
    let recycle = number("d1", 0.0, 600.0)?;
    ensure!(
        delay_ticks(prep) + waveform.cycle_ticks * u64::from(count)
            <= delay_ticks(recycle + 9e-6 + before + after + at) / 10,
        "400-MR shaped PMLG exceeds the original 10% RF duty limit"
    );
    let phases = [2, 0, 3, 1];
    let initial_prep = (prep_phase.rem_euclid(360.0) * 65536.0 / 360.0 + 0.1) as u32;
    let offset_step = phase_steps(offset * period * 360.0);
    let mut setup = Vec::new();
    let mut initial_phase = Vec::new();
    initial_value(&mut setup, &mut initial_phase, COUNT, COUNTER, count);
    for register in [RF_PHASE, XMX_SHIFT, FULL_TURN] {
        allocate(&mut setup, register);
    }
    setup.extend([
        0xacd0_0067,
        0,
        RF_PHASE,
        0xacd0_0067,
        32768,
        XMX_SHIFT,
        0xacd0_0067,
        65536,
        FULL_TURN,
    ]);
    allocate(&mut setup, OFFSET_STEP);
    setup.extend([0xacd0_0067, offset_step, OFFSET_STEP]);
    setup.extend(table(2, &phases));
    setup.extend([0xacd0_007f, 2, CTSS, 13]);
    allocate(&mut setup, PREP_PHASE);
    setup.extend([0xacd0_0067, initial_prep, PREP_PHASE]);
    allocate(&mut setup, ZERO_PHASE);
    setup.extend([0xacd0_0067, 0, ZERO_PHASE]);
    initial_phase.extend([
        (XMX_SHIFT as usize, 32768),
        (FULL_TURN as usize, 65536),
        (OFFSET_STEP as usize, offset_step),
        (PREP_PHASE as usize, initial_prep),
    ]);
    let body = vec![
        blank(0, true),
        Event::ReceiverGate {
            on: true,
            ticks: delay_ticks(recovery),
        },
        Event::Delay(delay_ticks(wait)),
        Event::Acquire(delay_ticks(sample)),
        Event::ReceiverGate {
            on: false,
            ticks: 0,
        },
        blank(0, false),
        Event::Delay(delay_ticks(before)),
        fine_phase(RF_PHASE),
        blank(0, false),
        Event::PhaseCode(table(1, &[0; 4])),
        phase(PHASE_TABLE, Some([1, CTSS])),
        tx(true),
        Event::FinePower(power),
        Event::ProgramStart {
            channel: 0,
            waveform,
        },
        Event::Delay(waveform.cycle_ticks),
        Event::ProgramStop(0),
        tx(false),
        blank(0, false),
        Event::Delay(delay_ticks(after)),
        Event::PhaseCode(vec![
            0xacd0_0066,
            34,
            RF_PHASE,
            FULL_TURN,
            RF_PHASE,
            0xacd0_0066,
            30,
            RF_PHASE,
            OFFSET_STEP,
            RF_PHASE,
            0xacd0_0066,
            30,
            RF_PHASE,
            XMX_SHIFT,
            RF_PHASE,
        ]),
    ];
    let events = vec![
        Event::PhaseCode(setup),
        fine_phase(PREP_PHASE),
        Event::PhaseCode(table(0, &phases)),
        phase(PHASE_TABLE, Some([0, CTSS])),
        Event::FinePower((prep_power * (65535.0 / 4095.0)) as u32),
        blank(0, false),
        blank(1, false),
        Event::Delay(delay_ticks(recycle)),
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
        Event::StartAcquisition(400),
        Event::ReceiverGate {
            on: false,
            ticks: 0,
        },
        Event::Delay(delay_ticks(before)),
        prep_pulse(0, delay_ticks(prep), Vec::new()),
        fine_phase(ZERO_PHASE),
        Event::Delay(delay_ticks(after)),
        blank(1, true),
        Event::FinePower(power),
        blank(0, false),
        counted_loop(COUNT, COUNTER, count, body),
        blank(0, false),
        Event::EndAcquisition,
        blank(0, false),
        blank(1, false),
    ];
    Ok(Element {
        events,
        phase_code: Vec::new(),
        initial_phase,
        solid: None,
    })
}
