// 400-MR s2pul scan code for a calibrated two-channel, six-controller profile.
// Opcodes and FIFO word formats follow nvpsg/ACode32.h, Controller.cpp,
// RFController.cpp and nvacq/A32Interp.c. Startup calibration remains opaque.
use super::{COMBO_BYTES, Program, Record, acquisition_timeout, read};
use crate::fid::{Parameters, apply_numeric_overrides};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path};

const CONTROLLERS: [&str; 6] = ["ddr1", "lock1", "master1", "pfg1", "rf1", "rf2"];
const TIMING_PARAMETERS: [&str; 8] = ["d1", "d2", "p1", "pw", "rof1", "rof2", "nt", "bs"];
const PATH_PARAMETERS: [&str; 4] = ["goid", "exppath", "appdirs", "file"];
const CLOCK: f64 = 80_000_000.0;
const TIMER_LIMIT: u64 = 0x0400_0000;
const DURATION: u32 = 0x8400_0000;
const DLOAD: u32 = 0xacd0_0006;
const BIGDELAY: u32 = 0xacd0_000e;
const INITSCAN: u32 = 0xacd0_00c8;
const NEXTSCAN: u32 = 0xacd0_00c9;
const ENDOFSCAN: u32 = 0xacd0_00ca;
const INITDDR: u32 = 0xacd0_00d2;
const VPHASECQ: u32 = 0xacd0_0131;
const PHASE_OPH: u32 = 13;
const PHASE_ZERO: u32 = 26;
const DDR_DATA_BYTES: u32 = 0x0400_0000;
const DATA_DOUBLE: u32 = 2;
const DATA_PACK: u32 = 4;

impl Program {
    pub(super) fn from_mr_experiment(
        procpar: &Path,
        reference: &Path,
        edits: &BTreeMap<String, f64>,
    ) -> Result<Self> {
        let mut program = Self::open(reference).with_context(|| {
            format!(
                "Open the 400-MR s2pul calibration at {}",
                reference.display()
            )
        })?;
        let calibrated_params = Parameters::load_bytes(&program.procpar)?;
        let bytes = read(procpar, 8 * 1024 * 1024)?;
        let bytes = apply_numeric_overrides(bytes, edits)?;
        let params = Parameters::load_bytes(&bytes)?;
        ensure!(
            program
                .controllers
                .keys()
                .map(String::as_str)
                .eq(CONTROLLERS)
                && program.elements == 1
                && program.points == 1024
                && program.width == 4
                && calibrated_params.text("seqfil") == Some("s2pul")
                && calibrated_params.text("tn") == Some("H1")
                && calibrated_params.text("rfchannel") == Some("12")
                && calibrated_params.text("dm") == Some("nnn")
                && calibrated_params.text("hs") == Some("nn")
                && calibrated_params.text("rcvrs") == Some("y")
                && calibrated_params.text("array") == Some("")
                && calibrated_params.number("ss") == Some(0.0)
                && calibrated_params.number("p1") == Some(0.0)
                && calibrated_params.number("d2") == Some(0.0),
            "The Rust 400-MR compiler requires a six-controller H1 s2pul reference with one 1024-point float FID, no prep pulse, and no decoupling"
        );
        verify_parameters(&calibrated_params, &params)?;
        let calibrated = Scan::from_parameters(&calibrated_params)?;
        let scan = Scan::from_parameters(&params)?;
        ensure!(
            (4..TIMER_LIMIT).contains(&calibrated.d1),
            "Use a 400-MR s2pul calibration with a single FIFO delay word for d1"
        );

        for (node, records) in &mut program.controllers {
            for record in records {
                match (node.as_str(), record.kind, record.number) {
                    (_, 1, 0) => record.replace_words(|words| {
                        ensure!(
                            words.get(1) == Some(&calibrated.nt)
                                && words.get(14) == Some(&calibrated.active_bs),
                            "400-MR low-core scan counts differ from the calibration procpar"
                        );
                        words[1] = scan.nt;
                        words[14] = scan.active_bs;
                        Ok(())
                    }),
                    ("ddr1", 2, 0) => record.replace_words(|words| {
                        let init = opcode(words, INITDDR, 43)?;
                        let mode = words[init + 7];
                        let complex_points = program.points / 2;
                        let bytes_per_pair = if mode & DATA_DOUBLE == 0 { 8 } else { 16 };
                        let max_buffers = DDR_DATA_BYTES / bytes_per_pair / complex_points;
                        let buffers = calibrated.receiver_buffers(max_buffers);
                        ensure!(
                            words[init + 1] == 42
                                && words[init + 2] == 1
                                && words[init + 3] == buffers
                                && words[init + 4] == 8 * complex_points
                                && words[init + 5..init + 7] == [1, 1]
                                && mode & DATA_PACK == 0
                                && words[init + 10] == buffers
                                && words[init + 11] == complex_points,
                            "400-MR receiver layout disagrees with the calibrated buffers"
                        );
                        words[init + 3] = scan.receiver_buffers(max_buffers);
                        words[init + 10] = scan.receiver_buffers(max_buffers);
                        Ok(())
                    }),
                    (_, 2, 1) => record.replace_words(|words| {
                        scan.generate(node, words, &calibrated, program.points)
                    }),
                    (_, 2, 0) => Ok(()),
                    _ => anyhow::bail!("Unexpected 400-MR s2pul waveform, table, or array buffer"),
                }
                .with_context(|| {
                    format!("400-MR {node} buffer {}:{}", record.kind, record.number)
                })?;
            }
        }
        program.procpar = bytes;
        program.timeout = acquisition_timeout(&params, scan.nt);
        Ok(program)
    }
}

fn verify_parameters(reference: &Parameters, requested: &Parameters) -> Result<()> {
    for (name, expected) in reference.iter() {
        if PATH_PARAMETERS.contains(&name) {
            continue;
        }
        let actual = requested
            .values(name)
            .with_context(|| format!("400-MR calibration parameter {name} is missing"))?;
        if TIMING_PARAMETERS.contains(&name) {
            ensure!(
                !requested.is_string(name) && actual.len() == 1,
                "400-MR {name} must be scalar numeric"
            );
            continue;
        }
        let same_value = expected.len() == actual.len()
            && expected.iter().zip(actual).all(|(left, right)| {
                left == right
                    || (!reference.is_string(name)
                        && matches!((left.parse::<f64>(), right.parse::<f64>()),
                            (Ok(a), Ok(b)) if a.is_finite() && a == b))
            });
        ensure!(
            same_value
                && reference.is_active(name) == requested.is_active(name)
                && reference.is_string(name) == requested.is_string(name),
            "400-MR setting {name} differs from the s2pul calibration"
        );
    }
    if let Some((name, _)) = requested
        .iter()
        .find(|(name, _)| !PATH_PARAMETERS.contains(name) && reference.values(name).is_none())
    {
        anyhow::bail!("400-MR setting {name} is missing from the s2pul calibration");
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Scan {
    d1: u64,
    d2: u64,
    p1: u64,
    pw: u64,
    rof1: u64,
    rof2: u64,
    nt: u32,
    active_bs: u32,
}

impl Scan {
    fn from_parameters(params: &Parameters) -> Result<Self> {
        let value = |name| {
            params
                .number(name)
                .with_context(|| format!("Missing or invalid 400-MR parameter {name}"))
        };
        let delay = |name| {
            let seconds = value(name)?;
            ensure!(
                (0.0..=600.0).contains(&seconds),
                "400-MR {name} must be between 0 and 600 seconds"
            );
            Ok(delay_ticks(seconds))
        };
        let pulse = |name, optional| {
            ensure!(params.is_active(name), "400-MR {name} must be active");
            let microseconds = value(name)?;
            ensure!(
                (optional && microseconds == 0.0) || (1.0..=100.0).contains(&microseconds),
                "Unsupported 400-MR {name} pulse or recovery time ({microseconds} µs)"
            );
            Ok(delay_ticks(microseconds / 1_000_000.0))
        };
        let integer = |name, min, max| {
            let number = value(name)?;
            ensure!(
                (min..=max).contains(&number) && number.fract() == 0.0,
                "Unsupported 400-MR {name} scan count ({number})"
            );
            Ok(number as u32)
        };
        let bs = integer("bs", 0.0, 32_767.0)?;
        Ok(Self {
            d1: delay("d1")?,
            d2: delay("d2")?,
            p1: pulse("p1", true)?,
            pw: pulse("pw", false)?,
            rof1: pulse("rof1", false)?,
            rof2: pulse("rof2", false)?,
            nt: integer("nt", 1.0, 32_767.0)?,
            active_bs: if params.is_active("bs") { bs } else { 0 },
        })
    }

    fn block(self) -> u32 {
        self.active_bs.min(self.nt)
    }

    fn receiver_buffers(self, max_buffers: u32) -> u32 {
        // DDRController::findMaxBufs for one FID, bounded by DDR_DATA_SIZE.
        let block = self.block();
        if block == 0 {
            1
        } else {
            self.nt.div_ceil(block).min(max_buffers)
        }
    }

    fn pulse_window(self, pulse: u64) -> u64 {
        self.rof1 + pulse + self.rof2
    }

    fn generate(
        self,
        node: &str,
        words: &mut Vec<u32>,
        original: &Self,
        points: u32,
    ) -> Result<()> {
        let init = opcode(words, INITSCAN, 5)?;
        let next = opcode(words, NEXTSCAN, 5)?;
        let end = opcode(words, ENDOFSCAN, 5)?;
        ensure!(
            init < next
                && next + 6 <= end
                && words[init + 1..init + 6] == [points, original.nt, 0, original.block(), 0]
                && words[next + 1..next + 6] == [points, original.nt, 0, original.block(), 1]
                && words[end + 1..end + 4] == [0, original.nt, original.block()],
            "400-MR scan operands differ from the calibration"
        );
        words[init + 2] = self.nt;
        words[init + 4] = self.block();
        words[next + 2] = self.nt;
        words[next + 4] = self.block();
        words[end + 2] = self.nt;
        words[end + 3] = self.block();
        let mut fifo = Fifo::default();
        let start = next + 6;
        if node == "lock1" {
            ensure!(start == end, "Unexpected timing instructions on the lock");
            return Ok(());
        }
        let (reference, after) = dload(words, start)?;
        fifo.delay(self.d1);
        let after = if node == "rf1" {
            self.observe_rf(words, reference, after, original, &mut fifo)?
        } else {
            let reference_timing = [
                DURATION | original.d1 as u32,
                DURATION | original.pulse_window(original.pw) as u32,
            ];
            let expected = if node == "ddr1" { 2 } else { 3 };
            ensure!(
                reference.len() == expected && reference.starts_with(&reference_timing),
                "Unexpected 400-MR synchronized pulse timing"
            );
            if self.p1 > 0 {
                fifo.delay(self.pulse_window(self.p1));
            }
            fifo.delay(self.d2);
            fifo.delay(self.pulse_window(self.pw));
            fifo.pending.extend_from_slice(&reference[2..]);
            after
        };
        ensure!(after <= end, "400-MR timing overlaps the end of scan");
        fifo.flush();
        words.splice(start..after, fifo.code);
        Ok(())
    }

    fn observe_rf(
        self,
        words: &[u32],
        prefix: &[u32],
        phase: usize,
        original: &Self,
        fifo: &mut Fifo,
    ) -> Result<usize> {
        ensure!(
            prefix == [DURATION | original.d1 as u32, 0x0803_9039]
                && words.get(phase..phase + 2) == Some(&[VPHASECQ, PHASE_OPH]),
            "Unexpected 400-MR observe channel gate or phase setup"
        );
        let (pulse, after) = dload(words, phase + 2)?;
        ensure!(
            pulse.len() == 12
                && pulse[0] == DURATION | original.rof1 as u32
                && pulse[2] == DURATION | original.pw as u32
                && pulse[4] == DURATION | original.rof2 as u32
                && pulse[1] == 0x0800_6006
                && pulse[3] == 0x0800_6000
                && pulse[5..10]
                    == [
                        0x1000_0000,
                        0x1800_ffff,
                        0x0802_9000,
                        0x0802_f000,
                        0x0801_0000
                    ]
                && pulse[10] & 0xfc00_0000 == DURATION
                && pulse[11] == 0x0801_0010,
            "Unexpected 400-MR observe pulse or receiver gate layout"
        );
        let transmit = |width, fifo: &mut Fifo| {
            fifo.delay(self.rof1);
            fifo.pending.push(pulse[1]);
            fifo.delay(width);
            fifo.pending.push(pulse[3]);
            fifo.delay(self.rof2);
            fifo.pending.extend_from_slice(&pulse[5..8]);
        };
        if self.p1 > 0 {
            fifo.pending.push(prefix[1]);
            fifo.phase(PHASE_ZERO);
            transmit(self.p1, fifo);
        }
        fifo.delay(self.d2);
        fifo.pending.push(prefix[1]);
        fifo.phase(PHASE_OPH);
        transmit(self.pw, fifo);
        fifo.pending.extend_from_slice(&pulse[8..]);
        Ok(after)
    }
}

fn delay_ticks(seconds: f64) -> u64 {
    // The C timer multiplies the double input in long-double precision.
    // Recover the product's rounding error when it rounds onto a half tick.
    let scaled = seconds * CLOCK;
    let whole = scaled.floor();
    let fraction = scaled - whole;
    let round_up = fraction > 0.5 || (fraction == 0.5 && seconds.mul_add(CLOCK, -scaled) >= 0.0);
    let ticks = whole as u64 + u64::from(round_up);
    if ticks < 4 { 0 } else { ticks }
}

#[derive(Default)]
struct Fifo {
    pending: Vec<u32>,
    code: Vec<u32>,
}

impl Fifo {
    fn delay(&mut self, ticks: u64) {
        if ticks >= TIMER_LIMIT {
            self.flush();
            self.code
                .extend([BIGDELAY, (ticks >> 32) as u32, ticks as u32]);
        } else if ticks > 0 {
            self.pending.push(DURATION | ticks as u32);
        }
    }

    fn phase(&mut self, phase: u32) {
        self.flush();
        self.code.extend([VPHASECQ, phase]);
    }

    fn flush(&mut self) {
        if !self.pending.is_empty() {
            self.code.extend([DLOAD, self.pending.len() as u32]);
            self.code.append(&mut self.pending);
        }
    }
}

impl Record {
    fn replace_words(&mut self, edit: impl FnOnce(&mut Vec<u32>) -> Result<()>) -> Result<()> {
        let payload = &self.bytes[COMBO_BYTES..];
        ensure!(
            payload.len().is_multiple_of(4),
            "Unaligned 400-MR controller words"
        );
        let mut words: Vec<u32> = payload
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_be_bytes)
            .collect();
        edit(&mut words)?;
        self.bytes.truncate(COMBO_BYTES);
        self.bytes[4..8].copy_from_slice(&(words.len() as u32 * 4).to_be_bytes());
        self.bytes
            .extend(words.into_iter().flat_map(u32::to_be_bytes));
        Ok(())
    }
}

fn opcode(words: &[u32], code: u32, operands: usize) -> Result<usize> {
    let mut matches = words.iter().enumerate().filter(|&(_, &word)| word == code);
    let (offset, _) = matches
        .next()
        .with_context(|| format!("Missing opcode {code:#x}"))?;
    ensure!(
        matches.next().is_none() && offset + operands < words.len(),
        "Ambiguous or truncated 400-MR opcode {code:#x}"
    );
    Ok(offset)
}

fn dload(words: &[u32], offset: usize) -> Result<(&[u32], usize)> {
    ensure!(
        words.get(offset) == Some(&DLOAD),
        "Missing DDS FIFO load instruction"
    );
    let count = *words.get(offset + 1).context("Missing DDS FIFO count")? as usize;
    let start = offset + 2;
    let end = start
        .checked_add(count)
        .context("Invalid DDS FIFO length")?;
    Ok((
        words.get(start..end).context("Truncated DDS FIFO load")?,
        end,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ddr")
            .join(name)
    }

    #[test]
    fn compiles_400mr_scan_timing_and_receiver_counts_like_original_psg() {
        let calibration = fixture("400mr-s2pul.par");
        for case in [
            "400mr-s2pul.par",
            "400mr-s2pul-mixed.par",
            "400mr-s2pul-long.par",
        ] {
            let experiment = fixture(case);
            let original = Program::open(&experiment).unwrap();
            let compiled = Program::from_mr_experiment(
                &experiment.join("procpar"),
                &calibration,
                &BTreeMap::new(),
            )
            .unwrap();
            assert_eq!(original.procpar, compiled.procpar);
            for (node, records) in original.controllers {
                assert_eq!(records.len(), compiled.controllers[&node].len());
                for (original, compiled) in records.iter().zip(&compiled.controllers[&node]) {
                    let difference = original
                        .bytes
                        .iter()
                        .zip(&compiled.bytes)
                        .position(|(left, right)| left != right);
                    assert!(
                        difference.is_none() && original.bytes.len() == compiled.bytes.len(),
                        "{case} {node} {}:{} first differing byte {difference:?}, original length {}, Rust length {}",
                        original.kind,
                        original.number,
                        original.bytes.len(),
                        compiled.bytes.len()
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_uncalibrated_400mr_rf_receiver_and_array_settings() {
        let calibration = fixture("400mr-s2pul.par");
        let procpar = calibration.join("procpar");
        for (parameter, value) in [("tpwr", 46.0), ("gain", 2.0), ("arraydim", 3.0)] {
            let changes = BTreeMap::from([(parameter.to_owned(), value)]);
            let error = Program::from_mr_experiment(&procpar, &calibration, &changes)
                .err()
                .expect("acquisition with changed calibration should fail");
            assert!(
                error
                    .to_string()
                    .contains(&format!("setting {parameter} differs")),
                "{error:#}"
            );
        }
    }
}
