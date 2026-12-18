// 400-MR RF waveform encoding from nvpsg/RFController.cpp.
use super::{Record, TIMER_LIMIT, delay_ticks};
use crate::psg::shape_source;
use anyhow::{Context, Result, ensure};
use std::path::Path;

const LATCH: u32 = 0x8000_0000;
const AMPLITUDE: u32 = 0x1800_0000;
const PHASE: u32 = 0x1000_0000;

#[derive(Default)]
pub(super) struct Patterns([Vec<NamedPattern>; 2]);

pub(super) struct Playback {
    pub id: u32,
    pub state_ticks: u32,
    pub ticks: u64,
}

struct NamedPattern {
    name: String,
    id: u32,
    pattern: RfPattern,
}

struct RfPattern {
    words: Vec<u32>,
    states: u32,
}

impl Patterns {
    pub fn playback(
        &mut self,
        channel: usize,
        runtime: &Path,
        name: &str,
        seconds: f64,
    ) -> Result<Playback> {
        // NVPSG allocates IDs in sequence order across RF controllers.
        let next_id = self.0.iter().map(Vec::len).sum::<usize>() as u32 + 1;
        let patterns = &mut self.0[channel];
        let index = match patterns.iter().position(|existing| existing.name == name) {
            Some(index) => index,
            None => {
                ensure!(
                    patterns.len() < 128,
                    "Too many 400-MR RF waveforms on channel {}",
                    channel + 1
                );
                patterns.push(NamedPattern {
                    name: name.into(),
                    id: next_id,
                    pattern: RfPattern::load(runtime, name)?,
                });
                patterns.len() - 1
            }
        };
        let entry = &patterns[index];
        let states = u64::from(entry.pattern.states);
        let state_ticks = delay_ticks(seconds / states as f64);
        ensure!(
            (4..TIMER_LIMIT).contains(&state_ticks),
            "400-MR waveform {name} state duration exceeds the firmware timer range"
        );
        Ok(Playback {
            id: entry.id,
            state_ticks: state_ticks as u32,
            ticks: state_ticks * states,
        })
    }

    pub fn into_records(self) -> [Vec<Record>; 2] {
        self.0.map(|patterns| {
            patterns
                .into_iter()
                .map(|entry| record(entry.id, entry.pattern.words))
                .collect()
        })
    }
}

pub(super) fn record(number: u32, words: Vec<u32>) -> Record {
    Record::from_words(3, number, words)
}

impl RfPattern {
    fn load(runtime: &Path, name: &str) -> Result<Self> {
        let (path, text) = shape_source(runtime, name, "RF")?;
        let mut words = Vec::new();
        let mut states = 0;
        let mut scale = 1023.0;
        let mut last_amplitude = None;
        let mut last_phase = None;
        for (index, line) in text.lines().enumerate() {
            let row = line.split('#').next().unwrap_or_default().trim();
            if row.is_empty() {
                continue;
            }
            let where_ = || format!("{} line {}", path.display(), index + 1);
            let fields = row
                .split_ascii_whitespace()
                .map(str::parse::<f64>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .with_context(where_)?;
            ensure!(
                (2..=5).contains(&fields.len()) && fields.iter().all(|field| field.is_finite()),
                "Invalid 400-MR RF waveform {}",
                where_()
            );
            let (phase, amplitude) = (fields[0], fields[1]);
            let repeats = fields.get(2).copied().unwrap_or(1.0);
            if repeats < 0.5 {
                ensure!(amplitude > 0.0, "Invalid 400-MR RF scale on {}", where_());
                scale = amplitude;
                continue;
            }
            ensure!(
                (0.0..=scale).contains(&amplitude)
                    && (1.0..=255.0).contains(&repeats)
                    && repeats.fract() == 0.0,
                "Out-of-range 400-MR RF amplitude or state count on {}",
                where_()
            );
            let repeats = repeats as u32;
            let amplitude_changed = last_amplitude != Some(amplitude);
            let phase_latch = !amplitude_changed || last_phase != Some(phase);
            if amplitude_changed {
                let bits = ((amplitude * 4095.0 / scale).min(4095.0) * (65535.0 / 4095.0)) as u32;
                words.push(AMPLITUDE | bits | if phase_latch { 0 } else { LATCH });
                last_amplitude = Some(amplitude);
            }
            if phase_latch {
                let bits = ((phase.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5) as u32) & 0xffff;
                words.push(LATCH | PHASE | bits);
                last_phase = Some(phase);
            }
            if repeats > 1 {
                words.push(LATCH | PHASE | (1 << 25) | ((repeats - 1) << 16));
            }
            states += repeats;
        }
        ensure!(states > 0, "400-MR RF waveform {name} has no states");
        Ok(Self { words, states })
    }
}
