// The 400-MR contact envelopes from solidchoppers.h and RFController.cpp.
use super::{DECPROGOFF, DECPROGON, Fifo, Record};
use anyhow::{Result, ensure};

const LATCH: u32 = 0x8000_0000;
const AMPLITUDE: u32 = 0x1800_0000;
const PHASE: u32 = 0x1000_0000;
const REPEAT: u32 = 0x9200_0000;
pub(super) const STEP_TICKS: u32 = 16;
pub(super) const TICK: f64 = 12.5e-9;
const MAX_SEGMENT_STEPS: u32 = 5;
const AMP_CHANGE: f64 = 0.87 * 1023.0 / 1024.0;

pub(super) struct Ramp {
    pub observe: bool,
    pub fine: u32,
    duration: u32,
    words: Vec<u32>,
}

impl Ramp {
    pub fn build(observe: bool, mean: f64, width: f64, slope: f64, ticks: u32) -> Result<Self> {
        let peak = mean + width.abs();
        ensure!(
            mean >= width.abs()
                && (0.01..=4095.0).contains(&peak)
                && slope.is_finite()
                && slope > 0.0,
            "400-MR CP ramp requires fine amplitudes in 0–4095 and a positive bHX"
        );
        let duration = f64::from(ticks) * TICK;
        let scale = 1023.0 / peak;
        let angle = (width / slope).atan();
        let amplitude = |elapsed: f64| {
            scale * (mean - slope * (angle * (1.0 - 2.0 * elapsed / duration)).tan())
        };
        let mut words = Vec::new();
        let mut elapsed = 0.0;
        let mut previous = amplitude(0.0);
        let mut previous_bits = None;
        let mut segment_steps = 0;
        for step in 1..=ticks / STEP_TICKS {
            for _ in 0..STEP_TICKS {
                elapsed += TICK;
            }
            segment_steps += 1;
            let next = amplitude(elapsed);
            if (next - previous).abs() < AMP_CHANGE
                && segment_steps < MAX_SEGMENT_STEPS
                && step != ticks / STEP_TICKS
            {
                continue;
            }
            let midpoint = ((next + previous) / 2.0).clamp(0.0, 1023.0);
            let snapped = (midpoint * 64.0 + 0.5 + 1e-14).floor() / 64.0;
            let bits = ((snapped * (4095.0 / 1023.0)) * (65535.0 / 4095.0)) as u32;
            match previous_bits {
                None => words.extend([AMPLITUDE | bits, LATCH | PHASE]),
                Some(value) if bits != value => words.push(LATCH | AMPLITUDE | bits),
                Some(_) => words.push(LATCH | PHASE),
            }
            if segment_steps > 1 {
                words.push(REPEAT | ((segment_steps - 1) << 16));
            }
            previous_bits = Some(bits);
            previous = next;
            segment_steps = 0;
        }
        Ok(Self {
            observe,
            fine: (peak * (65535.0 / 4095.0)) as u32,
            duration: ticks,
            words,
        })
    }

    pub fn record(&self, id: u32) -> Record {
        super::super::pattern::record(id, self.words.clone())
    }

    pub fn play(&self, fifo: &mut Fifo, scans: u32, id: u32) {
        fifo.flush();
        let states = self.duration / STEP_TICKS;
        fifo.code.extend([
            DECPROGON,
            id,
            0,
            self.duration,
            0,
            STEP_TICKS,
            self.words.len() as u32 / states,
            0,
            0,
            self.duration / scans,
            1,
            0,
            0,
        ]);
        let (gate, restore) = if self.observe {
            (0x0803_f03f, 0x0800_f000)
        } else {
            (0x0803_e03e, 0x0800_e000)
        };
        fifo.pending.extend([gate, 0x0400_0000 | STEP_TICKS]);
        fifo.flush();
        fifo.code
            .extend([DECPROGOFF, id, 2, 0, self.duration, 1, 0]);
        fifo.pending.extend([restore, 0x1800_ffff]);
    }
}
