// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::delay_ticks;
use super::phase_train::{allocate, counted_loop, initial_value};
use super::{CTSS, Element, Event, PHASE_TABLE, RAW_DWELL, blank, fine_phase, phase, table};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const FIRST_PHASE: u32 = 59;
const SECOND_PHASE: u32 = 58;
const COUNT: u32 = 57;
const COUNTER: u32 = 56;
const BASE: u32 = 55;
const QUADRANT: u32 = 54;
const INDEX: u32 = 53;
const QUADRANTS: [u32; 8] = [0, 1, 1, 0, 0, 1, 1, 0];

pub(in super::super) const PARAMETERS: &[&str] = &[
    "aXhssmall",
    "pwXhssmall",
    "ph1Xhssmall",
    "ph2Xhssmall",
    "tauXhssmall",
    "npaXhssmall",
    "r1Xhssmall",
    "r2Xhssmall",
    "r3Xhssmall",
    "rof3",
    "pwXprep",
];

pub(in super::super) fn element(params: &Parameters) -> Result<Element> {
    let number = |name: &str, low, high| {
        let value = params
            .number(name)
            .with_context(|| format!("Missing HSSMALL {name}"))?;
        ensure!(
            (low..=high).contains(&value),
            "400-MR HSSMALL {name} is outside {low}–{high}"
        );
        Ok(value)
    };
    let time = |name: &str, min, max| {
        let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
        number(name, min / scale, max / scale).map(|value| scale * value)
    };
    let period = time("tauXhssmall", 0.05e-6, 1e-3)?;
    let pulse = time("pwXhssmall", 0.05e-6, 100e-6)?;
    let before = time("r1Xhssmall", 0.0, 1e-3)?;
    let after = time("r2Xhssmall", 0.0, 1e-3)?;
    let recovery = time("rof3", 0.05e-6, 5e-6)?;
    let r3 = time("r3Xhssmall", 0.0, 5e-6)?;
    let raw = number("npaXhssmall", 2.0, 8192.0)?;
    ensure!(
        raw % 2.0 == 0.0 && delay_ticks(recovery) == delay_ticks(r3),
        "400-MR HSSMALL requires an even sample count and matching rof3 and r3"
    );
    let sample = raw * RAW_DWELL / 2.0;
    let gap = period - pulse - before - after;
    let wait = gap - r3 - sample;
    ensure!(
        wait >= 0.05e-6,
        "400-MR HSSMALL pulse and receiver recovery do not fit in tau"
    );
    let points = number("np", 64.0, 8_388_608.0)?;
    let sweep = number("sw", 1_000.0, 50_000.0)?;
    let at = number("at", 1e-6, 0.82)?;
    let count = (points / (8.0 * period * 2.0 * sweep)) as u32;
    ensure!(
        count > 0 && (at - 8.0 * period * f64::from(count)).abs() <= 8.0 * period,
        "400-MR HSSMALL cycles do not match the saved acquisition duration"
    );
    let angle = number("ph1Xhssmall", -360.0, 360.0)? * 65536.0 / 360.0;
    let added = number("ph2Xhssmall", -360.0, 360.0)? * 65536.0 / 360.0;
    let [first, second] =
        [angle, angle + added].map(|value| (value + value.signum() * 0.5005) as i32 as u32);
    let level = number("aXhssmall", 0.01, 4095.0)?;
    let power = (level * (65535.0 / 4095.0)) as u32;
    let recycle = number("d1", 0.0, 600.0)?;
    let legacy_prep = time("pwXprep", 0.0, 100e-6)?;
    ensure!(
        delay_ticks(legacy_prep) + 8 * delay_ticks(pulse) * u64::from(count)
            <= delay_ticks(recycle + 9e-6 + before + after + at) / 10,
        "400-MR HSSMALL exceeds the original 10% RF duty limit"
    );

    let mut setup = Vec::new();
    allocate(&mut setup, FIRST_PHASE);
    setup.extend([0xacd0_0067, first, FIRST_PHASE]);
    allocate(&mut setup, SECOND_PHASE);
    setup.extend([0xacd0_0067, second, SECOND_PHASE]);
    let mut initial_phase = vec![
        (FIRST_PHASE as usize, first),
        (SECOND_PHASE as usize, second),
    ];
    initial_value(&mut setup, &mut initial_phase, COUNT, COUNTER, count);
    for register in [BASE, QUADRANT, INDEX] {
        allocate(&mut setup, register);
    }
    setup.extend([0xacd0_0067, 0, INDEX]);
    setup.extend(table(1, &[0; 4]));
    setup.extend([0xacd0_007f, 1, CTSS, 13]);

    let mut body = vec![
        Event::PhaseCode(vec![0xacd0_0066, 31, INDEX, INDEX, INDEX]),
        Event::PhaseCode(table(10, &QUADRANTS)),
    ];
    for index in 0..QUADRANTS.len() {
        body.extend([
            Event::PhaseCode(vec![
                0xacd0_007f,
                10,
                INDEX,
                QUADRANT,
                0xacd0_0064,
                2,
                INDEX,
                0xacd0_0066,
                30,
                BASE,
                QUADRANT,
                QUADRANT,
            ]),
            Event::WindowPulse {
                width: delay_ticks(pulse),
                before: delay_ticks(before),
                after: delay_ticks(after),
                phase: QUADRANT,
            },
        ]);
        if matches!(index, 0 | 4) {
            body.push(fine_phase(SECOND_PHASE));
        }
        if matches!(index, 2 | 6) {
            body.push(fine_phase(FIRST_PHASE));
        }
        if index + 1 < QUADRANTS.len() {
            body.push(Event::Delay(delay_ticks(gap)));
        }
    }
    body.extend([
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
    ]);
    let events = vec![
        Event::PhaseCode(setup),
        Event::PhaseCode(table(0, &[0; 4])),
        phase(PHASE_TABLE, Some([0, CTSS])),
        Event::FinePower(power),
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
        blank(1, true),
        Event::PhaseCode(vec![0xacd0_007f, 0, 2, BASE]),
        fine_phase(FIRST_PHASE),
        Event::FinePower(power),
        counted_loop(COUNT, COUNTER, count, body),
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
