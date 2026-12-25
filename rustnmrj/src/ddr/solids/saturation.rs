// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// The on-resonance, RF-gated train from solidspack's getsat() and _mpseq().
use super::{DECPROGOFF, DECPROGON, Fifo, Record, delay_ticks, ramp};
use anyhow::{Result, ensure};

const PATTERN: u32 = 1;
const STEP: u32 = ramp::STEP_TICKS;
const GATED_OFF: u32 = 0x8800_4000;
const GATED_ON: u32 = 0x8800_4004;

pub(super) struct Saturation {
    width: u32,
    gap: u32,
    count: u32,
    word_count: u32,
}

impl Saturation {
    pub fn new(width: f64, cycle: f64, count: u32) -> Result<Self> {
        let step = ramp::TICK * f64::from(STEP);
        let quantize = |seconds: f64| delay_ticks((seconds / step + 0.5_f64).floor() * step) as u32;
        let width = quantize(width);
        let cycle = quantize(cycle);
        ensure!(
            cycle > width && width >= STEP,
            "400-MR satrec1d needs a positive gap and pulse width"
        );
        ensure!(
            u64::from(cycle) * u64::from(count) <= u64::from(u32::MAX),
            "400-MR satrec1d train exceeds the supported duration"
        );
        let gap = cycle - width;
        let repeats = |ticks: u32| (ticks / STEP - 1).div_ceil(255);
        let word_count = 2 + u64::from(count) * u64::from(2 + repeats(gap) + repeats(width));
        ensure!(
            word_count * 4 <= 8 * 1024 * 1024,
            "400-MR satrec1d waveform exceeds 8 MiB"
        );
        Ok(Self {
            width,
            gap,
            count,
            word_count: word_count as u32,
        })
    }

    pub fn ticks(&self) -> u64 {
        u64::from(self.width + self.gap) * u64::from(self.count)
    }

    pub fn rf_ticks(&self) -> u64 {
        u64::from(self.width) * u64::from(self.count)
    }

    pub fn record(&self) -> Record {
        let mut words = Vec::with_capacity(self.word_count as usize);
        words.extend([0x0800_4000, 0x1800_ffff, 0x9000_0000]);
        let repeat = |words: &mut Vec<u32>, ticks: u32| {
            let mut rest = ticks / STEP - 1;
            while rest > 0 {
                let count = rest.min(255);
                words.push(0x9200_0000 | (count << 16));
                rest -= count;
            }
        };
        for pulse in 0..self.count {
            if pulse > 0 {
                words.push(GATED_OFF);
            }
            repeat(&mut words, self.gap);
            words.push(GATED_ON);
            repeat(&mut words, self.width);
        }
        super::super::pattern::record(PATTERN, words)
    }

    pub fn play(&self, fifo: &mut Fifo, power: u32, scans: u32) {
        let ticks = self.ticks() as u32;
        let states = ticks / STEP;
        fifo.pending.extend([0x0802_9029, 0x1c00_0000 | power]);
        fifo.flush();
        fifo.code.extend([
            DECPROGON,
            PATTERN,
            0,
            ticks,
            0,
            STEP,
            self.word_count / states,
            0,
            0,
            ticks / scans,
            1,
            0,
            0,
        ]);
        fifo.pending.extend([0x0803_f03f, 0x0400_0000 | STEP]);
        fifo.flush();
        fifo.code.extend([DECPROGOFF, PATTERN, 2, 0, ticks, 1, 0]);
        fifo.pending
            .extend([0x0800_f000, 0x1800_ffff, 0x0800_6000, 0x0802_9029]);
    }
}
