// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// 400-MR RF waveform encoding from nvpsg/RFController.cpp.
use super::{Record, TIMER_LIMIT, delay_ticks};
use crate::{fid::Parameters, psg::shape_source};
use anyhow::{Context, Result, ensure};
use std::path::Path;

const LATCH: u32 = 0x8000_0000;
const AMPLITUDE: u32 = 0x1800_0000;
const PHASE: u32 = 0x1000_0000;

#[derive(Default)]
pub(super) struct Patterns([Vec<NamedPattern>; 3]);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Decoupling {
    pub id: u32,
    pub state_ticks: u32,
    pub cycle_ticks: u64,
    pub words_per_state: u32,
    pub async_scheme: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Playback {
    pub id: u32,
    pub state_ticks: u32,
    pub ticks: u64,
}

struct NamedPattern {
    name: String,
    id: u32,
    optimized_decoupling: Option<bool>,
    pattern: RfPattern,
}

struct RfPattern {
    words: Vec<u32>,
    states: u32,
    peak_power_fraction_squared: Option<f64>,
}

impl Patterns {
    pub fn rf_peak_power_fraction_squared(
        &self,
        channel: usize,
        playback: Playback,
    ) -> Result<f64> {
        self.0[channel]
            .iter()
            .find(|entry| entry.id == playback.id)
            .and_then(|entry| entry.pattern.peak_power_fraction_squared)
            .context("Missing RF waveform power calibration")
    }

    pub fn playback(
        &mut self,
        channel: usize,
        runtime: &Path,
        name: &str,
        seconds: f64,
    ) -> Result<Playback> {
        let entry = self.get(channel, runtime, name, None)?;
        entry.playback(seconds)
    }

    pub fn decoupling(
        &mut self,
        channel: usize,
        runtime: &Path,
        name: &str,
        time_base: [f64; 2],
    ) -> Result<Decoupling> {
        self.decoupling_with_scheme(channel, runtime, name, time_base, 0)
    }

    pub fn solid_decoupling(
        &mut self,
        channel: usize,
        settings: crate::psg::custom::SolidDseq,
        power: f64,
    ) -> Result<Decoupling> {
        let name = format!("\0solid/{}{}", settings.suffix, settings.mode);
        let (state_ticks, states, words) = super::solids::Decoupler::from_solid_dseq(
            &settings.mode,
            power,
            settings.width,
            settings.angle,
            settings.increment,
        )
        .into_waveform();
        self.generated_decoupling(channel, name, state_ticks, states, words)
    }

    pub fn generated_decoupling(
        &mut self,
        channel: usize,
        name: String,
        state_ticks: u32,
        states: u32,
        words: Vec<u32>,
    ) -> Result<Decoupling> {
        let words_per_state = words.len() as u32 / states;
        let id = self.insert_generated(channel, name, Some(true), states, words)?;
        Ok(Decoupling {
            id,
            state_ticks,
            cycle_ticks: u64::from(state_ticks) * u64::from(states),
            words_per_state,
            async_scheme: 0,
        })
    }

    pub fn pbox_rsnob(
        &mut self,
        channel: usize,
        name: &str,
        shape: &super::PboxRsnob,
        seconds: f64,
    ) -> Result<Playback> {
        let key = format!(
            "\0pbox/{name}/{:x}/{:x}/{:x}",
            shape.width.to_bits(),
            shape.offset.to_bits(),
            shape.phase.to_bits()
        );
        if let Some(entry) = self.0[channel].iter().find(|entry| entry.name == key) {
            return entry.playback(seconds);
        }
        self.generated_playback(channel, &key, &shape.waveform(), seconds)
    }

    pub fn generated_playback(
        &mut self,
        channel: usize,
        name: &str,
        text: &str,
        seconds: f64,
    ) -> Result<Playback> {
        let (state_ticks, ticks, words) = generated_rf(name, text, seconds)?;
        let states = (ticks / u64::from(state_ticks)) as u32;
        let id = self.insert_generated(channel, name.into(), None, states, words)?;
        Ok(Playback {
            id,
            state_ticks,
            ticks,
        })
    }

    fn insert_generated(
        &mut self,
        channel: usize,
        name: String,
        optimized_decoupling: Option<bool>,
        states: u32,
        words: Vec<u32>,
    ) -> Result<u32> {
        let next_id = self.0.iter().map(Vec::len).sum::<usize>() as u32 + 1;
        let patterns = &mut self.0[channel];
        Ok(
            if let Some(entry) = patterns.iter().find(|entry| {
                entry.name == name
                    && entry.optimized_decoupling == optimized_decoupling
                    && entry.pattern.states == states
                    && entry.pattern.words == words
            }) {
                entry.id
            } else {
                ensure!(
                    patterns.len() < 128,
                    "Too many 400-MR RF waveforms on channel {}",
                    channel + 1
                );
                patterns.push(NamedPattern {
                    name,
                    id: next_id,
                    optimized_decoupling,
                    pattern: RfPattern {
                        words,
                        states,
                        peak_power_fraction_squared: None,
                    },
                });
                next_id
            },
        )
    }

    pub fn acquisition_decoupling(
        &mut self,
        channel: usize,
        runtime: &Path,
        params: &Parameters,
    ) -> Result<Option<Decoupling>> {
        let suffix = if channel == 2 { "2" } else { "" };
        let dm = params
            .text(&format!("dm{suffix}"))
            .unwrap_or("n")
            .as_bytes();
        let status = dm.get(2).copied().unwrap_or(b'n');
        if status == b'n' {
            return Ok(None);
        }
        let modes = params
            .text(&format!("dmm{suffix}"))
            .with_context(|| format!("Missing 400-MR dmm{suffix} for acquisition decoupling"))?
            .as_bytes();
        let mode = modes.get(2).or_else(|| modes.last());
        ensure!(
            channel != 2 || matches!(mode, Some(b'c' | b'w')),
            "RF3 readout supports CW and WALTZ-16 status decoupling"
        );
        let name = match mode {
            Some(b'c') => "hard",
            Some(b'g') => "garp1",
            Some(b'm') => "mlev16",
            Some(b'p') => params
                .text(&format!("dseq{suffix}"))
                .context("Missing 400-MR acquisition dseq")?,
            Some(b'w') => "waltz16",
            Some(b'x') => "xy32",
            _ => anyhow::bail!("Unsupported 400-MR acquisition decoupling mode dmm"),
        };
        let frequency = params
            .number(&format!("dmf{suffix}"))
            .with_context(|| format!("Missing 400-MR dmf{suffix} for acquisition decoupling"))?;
        ensure!(
            (1.0..=1_000_000.0).contains(&frequency),
            "Invalid 400-MR dmf"
        );
        let resolution = params
            .number(&format!("dres{suffix}"))
            .with_context(|| format!("Missing 400-MR dres{suffix} for acquisition decoupling"))?;
        let scheme = if status == b's' {
            0
        } else {
            match params
                .text("decasynctype")
                .and_then(|value| value.bytes().next())
            {
                Some(b'r') => 2,
                Some(b'b') => 3,
                _ => 1,
            }
        };
        self.decoupling_with_scheme(
            channel,
            runtime,
            name,
            [1.0 / frequency, resolution],
            scheme,
        )
        .map(Some)
    }

    fn decoupling_with_scheme(
        &mut self,
        channel: usize,
        runtime: &Path,
        name: &str,
        [width, resolution]: [f64; 2],
        async_scheme: u32,
    ) -> Result<Decoupling> {
        ensure!(
            (1.0..=360.0).contains(&resolution) && (0.0..=1.0).contains(&width),
            "Invalid 400-MR programmable decoupling time base for {name}"
        );
        let state_ticks = delay_ticks(width * resolution / 90.0);
        ensure!(
            (4..TIMER_LIMIT).contains(&state_ticks),
            "400-MR programmable decoupling state for {name} requires 4–{} ticks",
            TIMER_LIMIT - 1
        );
        let entry = self.get(
            channel,
            runtime,
            name,
            Some((resolution as u32, async_scheme == 0)),
        )?;
        Ok(Decoupling {
            id: entry.id,
            state_ticks: state_ticks as u32,
            cycle_ticks: state_ticks * u64::from(entry.pattern.states),
            words_per_state: entry.pattern.words.len() as u32 / entry.pattern.states,
            async_scheme,
        })
    }

    fn get(
        &mut self,
        channel: usize,
        runtime: &Path,
        name: &str,
        decoupling: Option<(u32, bool)>,
    ) -> Result<&NamedPattern> {
        // NVPSG allocates IDs in sequence order across RF controllers.
        let next_id = self.0.iter().map(Vec::len).sum::<usize>() as u32 + 1;
        let patterns = &mut self.0[channel];
        // NVPSG's cPatternEntry::match compares the name, which includes
        // the encoding mode. First use sets resolution; each call sets its timer.
        let optimized_decoupling = decoupling.map(|(_, optimized)| optimized);
        let index = match patterns.iter().position(|entry| {
            entry.name == name && entry.optimized_decoupling == optimized_decoupling
        }) {
            Some(index) => index,
            None => {
                ensure!(
                    patterns.len() < 128,
                    "Too many 400-MR RF waveforms on channel {}",
                    channel + 1
                );
                let pattern = match decoupling {
                    Some((degrees, optimized)) => {
                        RfPattern::decoupling(runtime, name, degrees, optimized)?
                    }
                    None => RfPattern::load(runtime, name)?,
                };
                patterns.push(NamedPattern {
                    name: name.into(),
                    optimized_decoupling,
                    id: next_id,
                    pattern,
                });
                patterns.len() - 1
            }
        };
        Ok(&patterns[index])
    }

    pub fn into_records(self) -> [Vec<Record>; 3] {
        self.0.map(|patterns| {
            patterns
                .into_iter()
                .map(|entry| record(entry.id, entry.pattern.words))
                .collect()
        })
    }
}

pub(super) fn generated_rf(name: &str, text: &str, seconds: f64) -> Result<(u32, u64, Vec<u32>)> {
    let pattern = RfPattern::parse_rf(Path::new(name), name, text)?;
    let state_ticks = delay_ticks(seconds / f64::from(pattern.states));
    ensure!(
        (4..TIMER_LIMIT).contains(&state_ticks),
        "Invalid generated 400-MR RF state period"
    );
    Ok((
        state_ticks as u32,
        state_ticks * u64::from(pattern.states),
        pattern.words,
    ))
}

pub(super) fn record(number: u32, words: Vec<u32>) -> Record {
    Record::from_words(3, number, words)
}

impl NamedPattern {
    fn playback(&self, seconds: f64) -> Result<Playback> {
        let states = u64::from(self.pattern.states);
        let state_ticks = delay_ticks(seconds / states as f64);
        ensure!(
            (4..TIMER_LIMIT).contains(&state_ticks),
            "400-MR waveform {} state duration exceeds the firmware timer range",
            self.name
        );
        Ok(Playback {
            id: self.id,
            state_ticks: state_ticks as u32,
            ticks: state_ticks * states,
        })
    }
}

impl RfPattern {
    fn decoupling(runtime: &Path, name: &str, resolution: u32, optimized: bool) -> Result<Self> {
        // RFController::resolveDecPattern in optimized mode.
        let (path, text) = shape_source(runtime, name, "DEC")?;
        let mut words = Vec::new();
        let mut states = 0_u32;
        let mut last_phase = None;
        let mut last_amplitude = None;
        let mut last_gate = None;
        for (index, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let location = || format!("{} line {}", path.display(), index + 1);
            let fields = line
                .split_ascii_whitespace()
                .map(str::parse::<f64>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .with_context(location)?;
            ensure!(
                (2..=4).contains(&fields.len()) && fields.iter().all(|value| value.is_finite()),
                "Invalid 400-MR DEC waveform {}",
                location()
            );
            let [tip, phase] = [fields[0], fields[1]];
            if (0.0..1.0).contains(&tip) && fields.len() >= 3 {
                continue;
            }
            let repeats = (tip / f64::from(resolution) + 0.5).floor();
            ensure!(
                (0.0..=65535.0).contains(&repeats) && tip > 0.0,
                "Invalid 400-MR DEC tip angle on {}",
                location()
            );

            let mut row = Vec::with_capacity(3);
            if let Some(&gate) = fields.get(3) {
                ensure!(
                    matches!(gate, 0.0 | 1.0),
                    "Invalid 400-MR DEC gate on {}",
                    location()
                );
                let value = 0x0800_4000 | if gate == 1.0 { 4 } else { 0 };
                if !optimized || last_gate != Some(value) {
                    row.push(value);
                    last_gate = Some(value);
                }
            }
            if let Some(&amplitude) = fields.get(2) {
                ensure!(
                    (0.0..=1023.0).contains(&amplitude),
                    "Invalid 400-MR DEC amplitude on {}",
                    location()
                );
                let value = AMPLITUDE | (amplitude * (4095.0 / 1023.0) * (65535.0 / 4095.0)) as u32;
                if !optimized || last_amplitude != Some(value) {
                    row.push(value);
                    last_amplitude = Some(value);
                }
            }
            let phase =
                PHASE | (((phase.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5) as u32) & 0xffff);
            if !optimized || last_phase != Some(phase) || row.is_empty() {
                row.push(phase);
            }
            last_phase = Some(phase);
            *row.last_mut().unwrap() |= LATCH;
            let count = (repeats as u32).max(1);
            if optimized {
                words.extend(row);
                let mut extra = count - 1;
                while extra > 0 {
                    let clipped = extra.min(255);
                    words.push(LATCH | PHASE | (1 << 25) | (clipped << 16));
                    extra -= clipped;
                }
            } else {
                ensure!(
                    words.len() + count as usize * row.len() <= 1_048_576,
                    "400-MR DEC waveform exceeds the download size limit"
                );
                for _ in 0..count {
                    words.extend(&row);
                }
            }
            states = states
                .checked_add(count)
                .context("400-MR DEC waveform exceeds the state limit")?;
        }
        ensure!(states > 0, "400-MR DEC waveform {name} has no states");
        Ok(Self {
            words,
            states,
            peak_power_fraction_squared: None,
        })
    }

    fn load(runtime: &Path, name: &str) -> Result<Self> {
        let (path, text) = shape_source(runtime, name, "RF")?;
        Self::parse_rf(&path, name, &text)
    }

    fn parse_rf(path: &Path, name: &str, text: &str) -> Result<Self> {
        let mut words = Vec::new();
        let mut states = 0;
        let mut scale = 1023.0;
        let mut peak_amplitude_fraction = 0.0_f64;
        let mut last_amplitude = None;
        let mut latched_amplitude_fraction = 0.0_f64;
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
            let amplitude_fraction = amplitude / scale;
            let amplitude_changed = last_amplitude != Some(amplitude);
            let phase_latch = !amplitude_changed || last_phase != Some(phase);
            if amplitude_changed {
                let bits = ((amplitude * 4095.0 / scale).min(4095.0) * (65535.0 / 4095.0)) as u32;
                words.push(AMPLITUDE | bits | if phase_latch { 0 } else { LATCH });
                last_amplitude = Some(amplitude);
                latched_amplitude_fraction = f64::from(bits) / 65535.0;
            }
            // A scale header changes the nominal fraction without updating the
            // waveform's latched amplitude if the next raw amplitude is equal.
            peak_amplitude_fraction = peak_amplitude_fraction
                .max(amplitude_fraction)
                .max(latched_amplitude_fraction);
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
        Ok(Self {
            words,
            states,
            peak_power_fraction_squared: Some(peak_amplitude_fraction.powi(2)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rf_thermal_fraction_bounds_scale_changes_and_bursts() {
        let waveform = RfPattern::parse_rf(
            Path::new("scale.RF"),
            "scale",
            "0 4092 0\n0 1023 2\n0 1023 0\n90 1023 100\n180 0 2\n",
        )
        .unwrap();
        assert_eq!(waveform.states, 104);
        assert_eq!(waveform.peak_power_fraction_squared, Some(1.0));
        let low =
            RfPattern::parse_rf(Path::new("low.RF"), "low", "0 511.5 100\n90 0 100\n").unwrap();
        assert_eq!(low.peak_power_fraction_squared, Some(0.25));
    }
}
