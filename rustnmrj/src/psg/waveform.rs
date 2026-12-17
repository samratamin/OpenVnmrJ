// RF waveform-generator format and instruction words from psg/wg.c.
use anyhow::{Context, Result, ensure};
use std::{fs::File, io::Read, path::Path};

const MAX_FILE: u64 = 1024 * 1024;
const RF_BOARD: u16 = 0x0c10;
const LAST_PATTERN_WORD: u16 = 0xfff0;

pub(super) struct Waveforms<'a> {
    runtime: &'a Path,
    instructions: Vec<u8>,
    shapes: Vec<(String, Pattern)>,
    blocks: Vec<(usize, u32)>,
    pattern_address: u16,
}

struct Pattern {
    address: u16,
    ticks: u32,
    words: Vec<u32>,
}

impl<'a> Waveforms<'a> {
    pub fn new(runtime: &'a Path) -> Self {
        Self {
            runtime,
            instructions: Vec::new(),
            shapes: Vec::new(),
            blocks: Vec::new(),
            pattern_address: LAST_PATTERN_WORD,
        }
    }

    pub fn pulse(&mut self, name: &str, width: f64) -> Result<u16> {
        let shape = match self.shapes.iter().position(|(known, _)| known == name) {
            Some(index) => index,
            None => {
                let mut pattern = Pattern::load(self.runtime, name)?;
                self.pattern_address = self
                    .pattern_address
                    .checked_sub(pattern.words.len() as u16)
                    .context("INOVA RF waveform patterns exceed board memory")?;
                pattern.address = self.pattern_address;
                self.shapes.push((name.into(), pattern));
                self.shapes.len() - 1
            }
        };
        let pattern = &self.shapes[shape].1;
        let target = width * 20_000_000.0;
        let counts = ((target + 0.49) / f64::from(pattern.ticks)) as u32;
        ensure!(
            counts >= 4,
            "Shape {name} is too short for its waveform tick count"
        );
        let actual = f64::from(counts) * f64::from(pattern.ticks);
        ensure!(
            (target - actual).abs() <= 0.02 * target,
            "Shape {name} exceeds the INOVA 2% timing tolerance at {:.3} µs",
            width * 1e6
        );
        if let Some(index) = self
            .blocks
            .iter()
            .position(|&block| block == (shape, counts))
        {
            return Ok((index * 6) as u16);
        }
        let address = self.blocks.len() * 6;
        ensure!(
            address + 11 < usize::from(self.pattern_address),
            "INOVA waveform instructions and patterns exceed board memory"
        );
        self.blocks.push((shape, counts));
        let start = u32::from(pattern.address);
        let end = start + pattern.words.len() as u32;
        write_block(
            &mut self.instructions,
            address as u16,
            0xabcd,
            &[
                0x08000000 | (start << 8),
                0x20000001 | (end << 8),
                0x40017fff,
                0x80000000,
                0xb0000000 | (counts - 1),
                0xe0000000,
            ],
        );
        Ok(address as u16)
    }

    pub fn finish(self) -> Option<Vec<u8>> {
        if self.instructions.is_empty() {
            return None;
        }
        let mut file = self.instructions;
        for (_, pattern) in self.shapes.into_iter().rev() {
            write_block(&mut file, pattern.address, 0xfedc, &pattern.words);
        }
        file.extend(0xa5b6c7d8_u32.to_be_bytes());
        Some(file)
    }
}

impl Pattern {
    fn load(runtime: &Path, name: &str) -> Result<Self> {
        ensure!(
            (1..=96).contains(&name.len())
                && name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.'))
                && !name.starts_with('.'),
            "Invalid VNMR RF shape name {name:?}"
        );
        let filename = format!("{name}.RF");
        let path = directories::UserDirs::new()
            .map(|user| user.home_dir().join("vnmrsys/shapelib").join(&filename))
            .into_iter()
            .chain([runtime.join("shapelib").join(&filename)])
            .find(|path| path.is_file())
            .with_context(|| format!("RF shape {filename} was not found in shapelib"))?;
        let mut source = String::new();
        File::open(&path)?
            .take(MAX_FILE + 1)
            .read_to_string(&mut source)?;
        ensure!(
            source.len() as u64 <= MAX_FILE,
            "RF shape {filename} exceeds {MAX_FILE} bytes"
        );
        let mut steps = Vec::new();
        let mut maximum = 0_f64;
        for (index, line) in source.lines().enumerate() {
            let row = line.split('#').next().unwrap_or_default().trim();
            if row.is_empty() {
                continue;
            }
            // The C PSG reads decimal fields as floats before encoding.
            let fields = row
                .split_ascii_whitespace()
                .map(|field| field.parse::<f32>().map(f64::from))
                .collect::<std::result::Result<Vec<_>, _>>()
                .with_context(|| {
                    format!("Invalid RF shape {} line {}", path.display(), index + 1)
                })?;
            let [phase, ..] = fields.as_slice() else {
                unreachable!()
            };
            let amplitude = fields.get(1).copied().unwrap_or(1023.0);
            let dwell = fields.get(2).copied().unwrap_or(1.0);
            let gate = fields.get(3).copied().unwrap_or(1.0);
            ensure!(
                fields.len() <= 4
                    && phase.is_finite()
                    && (0.0..=4095.0).contains(&amplitude)
                    && (0.0..256.0).contains(&dwell)
                    && (0.0..=7.0).contains(&gate)
                    && gate.fract() == 0.0,
                "Invalid RF shape {} line {}",
                path.display(),
                index + 1
            );
            maximum = maximum.max(amplitude);
            if dwell >= 0.5 {
                steps.push((*phase, amplitude, dwell, gate, fields.len()));
            }
        }
        ensure!(
            maximum > 0.0 && !steps.is_empty() && steps.len() <= 65500,
            "Invalid or empty RF shape {filename}"
        );
        let mut ticks = 0;
        let mut words = Vec::with_capacity(steps.len() + 1);
        for (phase, amplitude, dwell, gate, fields) in steps {
            let phase = (((phase + 0.125) * 100.0) as i32).rem_euclid(36_000) as u32;
            let bits = phase / 9000 * 512 + phase % 9000 / 25;
            let amplitude = if fields == 1 {
                1023
            } else {
                (amplitude * (1023.0 / maximum)) as u32
            };
            let dwell = (dwell as u32).max(1);
            ticks += dwell;
            words.push((gate as u32) << 29 | bits << 18 | amplitude << 8 | dwell);
        }
        words.push(words.last().unwrap() & !0xe00400ff);
        Ok(Self {
            address: 0,
            ticks,
            words,
        })
    }
}

fn write_block(bytes: &mut Vec<u8>, address: u16, tag: u16, words: &[u32]) {
    for value in [RF_BOARD, address, words.len() as u16, tag] {
        bytes.extend(value.to_be_bytes());
    }
    for word in words {
        bytes.extend(word.to_be_bytes());
    }
}
