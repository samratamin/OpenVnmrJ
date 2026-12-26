// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// 400-MR scan code for a calibrated two-channel, six-controller profile.
// Opcodes and FIFO word formats follow nvpsg/ACode32.h, Controller.cpp,
// RFController.cpp and nvacq/A32Interp.c.
use super::{COMBO_BYTES, ConsoleId, Program, Record, acquisition_timeout, read};
use crate::fid::{Parameters, apply_numeric_overrides, apply_scalar_overrides};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path};

#[path = "indirect_volume.rs"]
mod indirect_volume;
#[path = "native.rs"]
mod native;
#[path = "pattern.rs"]
mod pattern;
#[path = "power.rs"]
mod power;
#[path = "sequence.rs"]
mod sequence;
#[path = "solid_windows.rs"]
mod solid_windows;
#[path = "solids.rs"]
mod solids;
#[path = "startup.rs"]
mod startup;
use pattern::Patterns;
use sequence::{Element, Event, Sequence};
pub(crate) use solids::{PboxRsnob, PhasePulse};

const CONTROLLERS: [&str; 6] = ["ddr1", "lock1", "master1", "pfg1", "rf1", "rf2"];
const TIMING_PARAMETERS: [&str; 8] = ["d1", "d2", "p1", "pw", "rof1", "rof2", "nt", "bs"];
const PATH_PARAMETERS: [&str; 4] = ["goid", "exppath", "appdirs", "file"];
const PROCESSING_PARAMETERS: &[&str] = &[
    "pslabel", "proc", "proc1", "fn", "fn1", "rp", "rp1", "lp", "lp1", "lb", "lb1", "sb", "sb1",
    "sbs", "sbs1", "gf", "gf1", "gfs", "gfs1", "awc", "awc1", "wtfile", "wtfile1", "lsfid",
    "lsfid1", "phfid", "phfid1", "fpmult", "fpmult1", "lpalg1", "lpopt1", "lpfilt1", "lpnupts1",
    "strtlp1", "strtext1", "lpext1",
];
const CLOCK: f64 = 80_000_000.0;
const TIMER_LIMIT: u64 = 0x0400_0000;
const DURATION: u32 = 0x8400_0000;
const DLOAD: u32 = 0xacd0_0006;
const EXECUTEPATTERN: u32 = 0xacd0_0008;
const BIGDELAY: u32 = 0xacd0_000e;
const INITSCAN: u32 = 0xacd0_00c8;
const NEXTSCAN: u32 = 0xacd0_00c9;
const ENDOFSCAN: u32 = 0xacd0_00ca;
const INITDDR: u32 = 0xacd0_00d2;
const NEXTSCANDDR: u32 = 0xacd0_00d4;
const NEXTCODESET: u32 = 0xacd0_00cb;
const RTINIT: u32 = 0xacd0_0067;
const ID3: u32 = 24;
const ID2: u32 = 23;
const IFZERO: u32 = 0xacd0_0087;
const ENDIFZERO: u32 = 0xacd0_0089;
const VPHASECQ: u32 = 0xacd0_0131;
const PHASE_OPH: u32 = 13;
const PHASE_ZERO: u32 = 26;
const DDR_DATA_BYTES: u32 = 0x0400_0000;
const DATA_DOUBLE: u32 = 2;
const DATA_PACK: u32 = 4;

pub(crate) fn dumbo_fine_phases() -> [i32; 64] {
    let increment = 360.0 / 65536.0;
    solids::DUMBO_PHASES.map(|degrees| (degrees / increment + 0.5 + 1e-14) as i32)
}

pub(crate) fn dumbo_fourier_phases(
    steps: u32,
    supercycle: bool,
    cosine: [f64; 6],
    sine: [f64; 6],
) -> Vec<u32> {
    use solid_windows::phase_train::{fourier_angles, phase_steps};
    let angles = fourier_angles(steps, cosine, sine);
    let mut phases: Vec<_> = angles.iter().copied().map(phase_steps).collect();
    if supercycle {
        phases.extend(angles.into_iter().map(|angle| phase_steps(angle + 180.0)));
    }
    phases
}

pub(crate) fn coherent_train_details(
    params: &Parameters,
    name: &str,
    repeats: u32,
    supercycle: u32,
    initial_phase: f64,
    remainder: f64,
) -> Result<([f64; 3], u32)> {
    let train = solids::CoherentTrain::named(params, name)?;
    let mut phase = initial_phase + remainder;
    let wave = train.build(repeats, supercycle, &mut phase)?;
    let (seconds, states) =
        wave.map_or((0.0, 0), |wave| (wave.ticks() as f64 / CLOCK, wave.states));
    Ok(([seconds, phase, f64::from(train.supercycle())], states))
}

pub(crate) fn homonuclear_duration(params: &Parameters, index: u32) -> Result<f64> {
    Ok(solids::HomoProgram::waveform_on(params, &format!("Hhdec{index}"))?.ticks() as f64 / CLOCK)
}

pub(crate) fn quadrupolar_sequence(name: &str) -> bool {
    solids::is_quadrupolar(name)
}

pub(crate) fn quadrupolar_whole_echo(name: &str) -> bool {
    solids::whole_echo(name)
}

pub(crate) fn editable_parameter(name: &str) -> bool {
    crate::psg::editable_parameter(name)
        || solids::QUADRUPOLAR_PARAMETERS.contains(&name)
        || solids::CPMG_PARAMETERS.contains(&name)
        || matches!(
            name,
            "sfrq"
                | "dfrq"
                | "aX90"
                | "pwX90"
                | "aX180"
                | "pwX180"
                | "pwH90"
                | "aH90"
                | "tHX"
                | "aHhx"
                | "aXhx"
                | "aYramp"
                | "dHX"
                | "bHX"
                | "aXg"
                | "aYg"
                | "dbXg"
                | "dbYg"
                | "pwXg"
                | "pwYg"
                | "ofXg"
                | "ofYg"
                | "nRotor"
                | "aY180"
                | "pwY180"
                | "aRtppm"
                | "pwRtppm"
                | "phRtppm"
                | "aXecho"
                | "pwXecho"
                | "t1Xecho"
                | "t2Xecho"
                | "aHmix"
                | "tXmix"
                | "pwx"
                | "pwxlvl"
                | "j1xh"
                | "mult"
                | "cpmgpw"
                | "cpmgbt"
                | "cpmglt"
                | "dmf"
                | "dres"
                | "gzlvlE"
                | "gtE"
                | "EDratio"
                | "gstab"
                | "mixN"
                | "gt1"
                | "gzlvl1"
                | "zqfpw1"
                | "zqfpwr1"
                | "gzlvlzq1"
                | "hsglvl"
                | "hsgt"
                | "rd"
                | "ad"
                | "aHtppm"
                | "pwHtppm"
                | "phHtppm"
                | "aHspinal"
                | "pwHspinal"
                | "phHspinal"
                | "aAsft1"
                | "dbAsft1"
                | "pwAsft1"
                | "ofAsft1"
                | "phAsft1"
                | "aAsft2"
                | "dbAsft2"
                | "pwAsft2"
                | "ofAsft2"
                | "phAsft2"
                | "aAsft3"
                | "dbAsft3"
                | "pwAsft3"
                | "ofAsft3"
                | "phAsft3"
                | "phfX90"
                | "gaZgrad"
                | "gpwZgrad"
                | "gtZgrad"
                | "t1Gz"
                | "periods"
                | "xperiods"
                | "pwY90"
                | "aY90"
                | "tHY"
                | "aHhy"
                | "aYhy"
                | "ofHY"
                | "aXshca"
                | "dbXshca"
                | "pwXshca"
                | "ofXshca"
                | "phXshca"
                | "stXshca"
                | "aXshco"
                | "dbXshco"
                | "pwXshco"
                | "ofXshco"
                | "phXshco"
                | "stXshco"
                | "aYsh"
                | "dbYsh"
                | "pwYsh"
                | "ofYsh"
                | "phYsh"
                | "stYsh"
        )
}

impl Program {
    pub(super) fn from_mr_experiment(
        procpar: &Path,
        reference: &Path,
        runtime: &Path,
        edits: &BTreeMap<String, f64>,
        decoupling: Option<&str>,
    ) -> Result<Self> {
        let bytes = read(procpar, 8 * 1024 * 1024)?;
        let mut bytes =
            apply_scalar_overrides(bytes, edits, decoupling.map(|mode| ("Hseq", mode)))?;
        let mut params = Parameters::load_bytes(&bytes)?;
        let nucleus = params
            .text("tn")
            .filter(|name| matches!(*name, "H1" | "C13"))
            .context("400-MR requires an H1 or C13 observe calibration")?;
        let reference = if reference.join("procpar").is_file() {
            reference.to_path_buf()
        } else {
            reference.join(nucleus)
        };
        let mut program = Self::open(&reference).with_context(|| {
            format!(
                "Open the 400-MR s2pul calibration at {}",
                reference.display()
            )
        })?;
        let calibrated_params = Parameters::load_bytes(&program.procpar)?;
        let sequence = Sequence::open(&params, runtime)?;
        ensure!(
            sequence.phases() == 1,
            "Use --inspect-mr-site for phase-paired 400-MR sequences"
        );
        let count = sequence.count();
        if count > 1 {
            let dimensions =
                ["arraydim", "acqcycles"].map(|name| (name.to_owned(), f64::from(count)));
            bytes = apply_numeric_overrides(bytes, &BTreeMap::from(dimensions))?;
            params = Parameters::load_bytes(&bytes)?;
        }
        ensure!(
            program
                .controllers
                .keys()
                .map(String::as_str)
                .eq(CONTROLLERS)
                && program.elements == 1
                && program.width == 4
                && calibrated_params.text("seqfil") == Some("s2pul")
                && (calibrated_params.text("tn") == Some("H1")
                    || matches!(sequence, Sequence::Onepul)
                        && calibrated_params.text("tn") == Some("C13"))
                && calibrated_params.text("rfchannel") == Some("12")
                && calibrated_params.text("dm") == Some("nnn")
                && calibrated_params.text("hs") == Some("nn")
                && calibrated_params.text("rcvrs") == Some("y")
                && calibrated_params.text("array") == Some("")
                && calibrated_params.number("ss") == Some(0.0)
                && calibrated_params.number("p1") == Some(0.0)
                && calibrated_params.number("d2") == Some(0.0),
            "The Rust 400-MR compiler requires a six-controller s2pul calibration with one float FID, no prep pulse, and no decoupling"
        );
        verify_parameters(&calibrated_params, &params, &sequence)?;
        let calibrated = Scan::from_parameters(&calibrated_params, ConsoleId::Mr)?;
        let scan = Scan::from_parameters(&params, ConsoleId::Mr)?;
        ensure!(
            (4..TIMER_LIMIT).contains(&calibrated.d1),
            "Use a 400-MR s2pul calibration with a single FIFO delay word for d1"
        );
        let mut patterns = Patterns::default();
        let elements = sequence
            .elements(&params, scan, runtime, &mut patterns, 2, ConsoleId::Mr)?
            .elements;
        sequence.verify_legacy_timing(&elements)?;
        let mut code_bytes = 0;

        for (node, records) in &mut program.controllers {
            let mut compiled = Vec::with_capacity(elements.len());
            for record in records.iter_mut() {
                match (node.as_str(), record.kind, record.number) {
                    (_, 1, 0) => record.replace_words(|words| {
                        ensure!(
                            words.get(1) == Some(&calibrated.nt)
                                && words.get(14) == Some(&calibrated.active_bs)
                                && words.get(ID2 as usize) == Some(&0),
                            "400-MR low-core scan counts differ from the calibration procpar"
                        );
                        words[1] = scan.nt;
                        words[14] = scan.active_bs;
                        words[ID2 as usize] = count - 1;
                        for &(register, value) in
                            elements.iter().flat_map(|element| &element.initial_phase)
                        {
                            words[register] = value;
                        }
                        Ok(())
                    }),
                    ("ddr1", 2, 0) => record.replace_words(|words| {
                        let init = opcode(words, INITDDR, 43)?;
                        let mode = words[init + 7];
                        let complex_points = program.points / 2;
                        let bytes_per_pair = if mode & DATA_DOUBLE == 0 { 8 } else { 16 };
                        let max_buffers = DDR_DATA_BYTES / bytes_per_pair / complex_points;
                        let buffers = calibrated.receiver_buffers(max_buffers, 1);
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
                        words[init + 2] = count;
                        words[init + 3] = scan.receiver_buffers(max_buffers, count);
                        words[init + 10] = words[init + 3];
                        Ok(())
                    }),
                    (_, 2, 1) => {
                        for (index, element) in elements.iter().enumerate() {
                            let mut code = record.clone();
                            let number = index as u32 + 1;
                            code.number = number;
                            code.bytes[..4]
                                .copy_from_slice(&((code.kind << 28) | code.number).to_be_bytes());
                            code.replace_words(|words| {
                                scan.generate(
                                    node,
                                    words,
                                    &calibrated,
                                    program.points,
                                    ScanElement {
                                        number,
                                        count,
                                        element,
                                    },
                                )
                            })
                            .with_context(|| {
                                format!("Compile 400-MR controller {node}, FID {number}")
                            })?;
                            code_bytes += code.bytes.len();
                            ensure!(
                                code_bytes <= super::MAX_ASSET,
                                "400-MR controller code exceeds the download size limit"
                            );
                            compiled.push(code);
                        }
                        Ok(())
                    }
                    (_, 2, 0) => Ok(()),
                    _ => anyhow::bail!("Unexpected 400-MR s2pul waveform, table, or array buffer"),
                }
                .with_context(|| {
                    format!("400-MR {node} buffer {}:{}", record.kind, record.number)
                })?;
            }
            records.retain(|record| (record.kind, record.number) != (2, 1));
            records.extend(compiled);
        }
        let observe = program
            .controllers
            .get_mut("rf1")
            .context("Missing 400-MR observe controller")?;
        let start = observe
            .iter()
            .position(|record| (record.kind, record.number) == (2, 1))
            .context("Missing 400-MR observe scan code")?;
        let [waveforms, _, _] = patterns.into_records();
        observe.splice(start..start, waveforms);
        if let Some(pattern) = elements[0].solid.as_ref().and_then(solids::Onepul::pattern) {
            let decoupler = program
                .controllers
                .get_mut("rf2")
                .context("Missing 400-MR decoupler controller")?;
            let start = decoupler
                .iter()
                .position(|record| (record.kind, record.number) == (2, 1))
                .context("Missing 400-MR decoupler scan code")?;
            decoupler.insert(start, pattern);
        }
        program.procpar = bytes;
        program.elements = count;
        let scan_time: f64 = elements
            .iter()
            .map(|element| {
                element.solid.as_ref().map_or_else(
                    || element.events.iter().map(Event::seconds).sum(),
                    solids::Onepul::seconds,
                )
            })
            .sum();
        let receiver_time = f64::from(count) * params.number("at").unwrap_or_default();
        let estimate = std::time::Duration::from_secs_f64(
            (120.0 + f64::from(scan.nt) * (scan_time + receiver_time)).clamp(120.0, 86_400.0),
        );
        program.timeout = acquisition_timeout(&params, scan.nt).max(estimate);
        Ok(program)
    }
}

fn verify_parameters(
    reference: &Parameters,
    requested: &Parameters,
    sequence: &Sequence,
) -> Result<()> {
    let independent = |name: &str| {
        PATH_PARAMETERS.contains(&name)
            || PROCESSING_PARAMETERS.contains(&name)
            || sequence.allows_parameter(name)
    };
    for (name, expected) in reference.iter() {
        if independent(name) {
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
        .find(|(name, _)| !independent(name) && reference.values(name).is_none())
    {
        anyhow::bail!("400-MR setting {name} is missing from the s2pul calibration");
    }
    Ok(())
}

struct ScanElement<'a> {
    number: u32,
    count: u32,
    element: &'a Element,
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
    phase_cycle: u32,
}

impl Scan {
    fn from_parameters(params: &Parameters, console_id: ConsoleId) -> Result<Self> {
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
            Ok(console_delay_ticks(seconds, console_id))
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
            rof1: pulse("rof1", params.text("seqfil") == Some("repdfs"))?,
            rof2: pulse("rof2", false)?,
            nt: integer("nt", 1.0, 32_767.0)?,
            active_bs: if params.is_active("bs") { bs } else { 0 },
            phase_cycle: match params.text("cp") {
                Some("y") => 0,
                Some("n") => 1,
                _ => anyhow::bail!("Missing 400-MR phase cycle parameter cp"),
            },
        })
    }

    fn block(self) -> u32 {
        self.active_bs.min(self.nt)
    }

    fn receiver_buffers(self, max_buffers: u32, elements: u32) -> u32 {
        // DDRController::findMaxBufs for one FID, bounded by DDR_DATA_SIZE.
        let block = self.block();
        let per_element = if block == 0 {
            1
        } else {
            self.nt.div_ceil(block)
        };
        elements.saturating_mul(per_element).min(max_buffers)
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
        scan: ScanElement<'_>,
    ) -> Result<()> {
        let init = opcode(words, INITSCAN, 5)?;
        let next = opcode(words, NEXTSCAN, 5)?;
        let end = opcode(words, ENDOFSCAN, 8)?;
        ensure!(
            init < next
                && next + 6 <= end
                && words[init + 1..init + 6]
                    == [
                        points,
                        original.nt,
                        0,
                        original.block(),
                        original.phase_cycle
                    ]
                && words[next + 1..next + 6] == [points, original.nt, 0, original.block(), 1]
                && words[end + 1..end + 4] == [0, original.nt, original.block()],
            "400-MR scan operands differ from the calibration"
        );
        words[init + 2] = self.nt;
        words[init + 4] = self.block();
        words[next + 2] = self.nt;
        words[next + 4] = self.block();
        words[next + 5] = scan.number;
        words[end + 2] = self.nt;
        words[end + 3] = self.block();
        if scan.number < scan.count {
            words.splice(end + 9.., [NEXTCODESET]);
        }

        let start = next + 6;
        if let Some(solid) = &scan.element.solid {
            ensure!(
                words[end + 5..end + 9] == [0x206, 2, 2, 0],
                "Unexpected carbon controller enable mask"
            );
            words[end + 7] = 6;
            if matches!(node, "rf1" | "rf2") {
                let offset = end + 14;
                let gate = if node == "rf1" {
                    0x0802_9000
                } else {
                    0x0802_8000
                };
                ensure!(
                    words.get(offset) == Some(&gate),
                    "Unexpected 400-MR final amplifier gate"
                );
                words[offset] = gate & !0x0002_0000;
            }
            let instructions = solid.instructions(node, &words[start..end])?;
            words.splice(start..end, instructions);
            return Ok(());
        }
        if node == "lock1" {
            ensure!(start == end, "Unexpected timing instructions on the lock");
            words.splice(start..start, scan.element.phase_code.iter().copied());
        } else {
            let (reference, after) = dload(words, start)?;
            let mut fifo = Fifo {
                code: scan.element.phase_code.clone(),
                ..Fifo::default()
            };
            let after = if node == "rf1" {
                observe_rf(words, reference, after, original, scan.element, &mut fifo)?
            } else {
                passive_timing(node, reference, original, scan.element, &mut fifo)?;
                if node == "ddr1" {
                    ensure!(
                        words.get(after..after + 3) == Some(&[NEXTSCANDDR, 9, 1]),
                        "400-MR DDR scan receiver index differs from the calibration"
                    );
                    words[after + 2] = scan.number;
                }
                after
            };
            ensure!(after <= end, "400-MR timing overlaps the end of scan");
            fifo.flush();
            words.splice(start..after, fifo.code);
        }

        if scan.count > 1 {
            self.prepare_increment(node, words, init, next, scan.number, original.d1)?;
        }
        Ok(())
    }

    fn prepare_increment(
        self,
        node: &str,
        words: &mut Vec<u32>,
        init: usize,
        next: usize,
        number: u32,
        calibrated_d1: u64,
    ) -> Result<()> {
        if number > 1 {
            let sync: &[u32] = if node == "master1" {
                &[0xacd0_0207, 320, 0]
            } else {
                &[0xacd0_0004, 320]
            };
            ensure!(
                &words[..init] == sync,
                "Unexpected 400-MR first-FID system sync"
            );
            if node != "lock1" {
                // Subsequent array elements run the same calibrated setup,
                // without the first-element restore delay inside ifzero(5).
                let branch = opcode(&words[..next], IFZERO, 4)?;
                ensure!(
                    words[branch..next]
                        == [
                            IFZERO,
                            5,
                            0,
                            3,
                            3,
                            DLOAD,
                            1,
                            DURATION | calibrated_d1 as u32,
                            ENDIFZERO,
                            5
                        ],
                    "Unexpected 400-MR first-FID restore delay"
                );
                words.splice(branch + 3..branch + 8, [0, 0]);
            }
            words.drain(..init);
        }
        words.splice(..0, [RTINIT, number - 1, ID2]);
        Ok(())
    }
}

fn passive_timing(
    node: &str,
    reference: &[u32],
    original: &Scan,
    element: &Element,
    fifo: &mut Fifo,
) -> Result<()> {
    let reference_timing = [
        DURATION | original.d1 as u32,
        DURATION | original.pulse_window(original.pw) as u32,
    ];
    let expected = if node == "ddr1" { 2 } else { 3 };
    ensure!(
        reference.len() == expected && reference.starts_with(&reference_timing),
        "Unexpected 400-MR synchronized pulse timing"
    );
    for event in &element.events {
        fifo.delay(event.ticks());
    }
    fifo.pending.extend_from_slice(&reference[2..]);
    Ok(())
}

fn observe_rf(
    words: &[u32],
    prefix: &[u32],
    phase: usize,
    original: &Scan,
    element: &Element,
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
    emit_observe_events(element, fifo, &pulse[5..8]);
    fifo.pending.extend_from_slice(&pulse[8..]);
    Ok(after)
}

fn emit_observe_events(element: &Element, fifo: &mut Fifo, restore: &[u32]) {
    for event in &element.events {
        match *event {
            Event::FinePower(bits) => fifo.pending.push(0x1c00_0000 | bits),
            Event::Pulse {
                channel: 0,
                width,
                before,
                after,
                phase,
                ref shape,
                ..
            } => {
                emit_rf_pulse(
                    fifo,
                    phase,
                    [before, width, after],
                    shape.as_ref(),
                    None,
                    [0x0803_9039, restore[2]],
                );
            }
            _ => fifo.delay(event.ticks()),
        }
    }
}

fn emit_rf_pulse(
    fifo: &mut Fifo,
    phase: u32,
    [before, width, after]: [u64; 3],
    shape: Option<&pattern::Playback>,
    table: Option<&crate::psg::custom::TablePhase>,
    [pre_gate, post_gate]: [u32; 2],
) {
    fifo.pending.push(pre_gate);
    if let Some(table) = table {
        fifo.flush();
        fifo.code.extend_from_slice(&table.definition);
        let [id, index] = table.lookup;
        fifo.code.extend([0xacd0_007f, id, index, phase]);
    }
    fifo.phase(phase);
    fifo.delay(before);
    fifo.pending.push(0x0800_6006);
    if let Some(shape) = shape {
        // Latch on the first waveform state rather than its duration word.
        fifo.pending.push(0x0400_0000 | shape.state_ticks);
        fifo.flush();
        fifo.code.extend([EXECUTEPATTERN, shape.id]);
    } else {
        fifo.delay(width);
    }
    fifo.pending.push(0x0800_6000);
    fifo.delay(after);
    fifo.pending.extend([0x1000_0000, 0x1800_ffff, post_gate]);
}

fn ensure_external_gate_profile(console_id: ConsoleId) -> Result<()> {
    ensure!(
        !console_id.uses_icat(),
        "400-MR external triggers require the VARDDS controller profile"
    );
    Ok(())
}

pub(crate) fn delay_ticks(seconds: f64) -> u64 {
    console_delay_ticks(seconds, ConsoleId::Mr)
}

fn console_delay_ticks(seconds: f64, console_id: ConsoleId) -> u64 {
    // Console.cpp selects MinTimeEventTicks by controller subtype.
    let minimum = if console_id.uses_icat() { 2 } else { 4 };
    let ticks = controller_ticks(seconds);
    if ticks < minimum { 0 } else { ticks }
}

fn controller_ticks(seconds: f64) -> u64 {
    // The C timer multiplies the double input in long-double precision.
    // Recover the product's rounding error when it rounds onto a half tick.
    let scaled = seconds * CLOCK;
    let whole = scaled.floor();
    let fraction = scaled - whole;
    let round_up = fraction > 0.5 || (fraction == 0.5 && seconds.mul_add(CLOCK, -scaled) >= 0.0);
    whole as u64 + u64::from(round_up)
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

    fn external_gate(&mut self, node: &str, count: u32) {
        if count == 0 || node == "lock1" {
            return;
        }
        if node == "master1" {
            self.flush();
            self.code.extend([0xacd0_0033, count, 0]);
            self.pending.extend([
                0x0c00_0001,
                DURATION | count,
                0x0c00_0000,
                DURATION | 4,
                0x0400_0004,
                0x8808_0080,
                0x0400_0004,
                0x8808_0000,
            ]);
        } else {
            // A latched zero-duration word halts this FIFO until the master resumes it.
            self.pending.extend([DURATION, DURATION | 12]);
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
    fn from_words(kind: u32, number: u32, words: Vec<u32>) -> Self {
        let header = [kind << 28 | number, words.len() as u32 * 4, 0, 0, 0, 0];
        let bytes = header
            .into_iter()
            .chain(words)
            .flat_map(u32::to_be_bytes)
            .collect();
        Self {
            kind,
            number,
            bytes,
        }
    }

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
        for case in [
            "400mr-s2pul.par",
            "400mr-s2pul-mixed.par",
            "400mr-s2pul-long.par",
            "400mr-cosy-native.par",
            "400mr-cosy.par",
            "400mr-cosy-five.par",
            "400mr-hostecho.par",
            "400mr-hostshape.par",
            "400mr-onepul-tppm.par",
            "400mr-onepul-spinal.par",
        ] {
            let calibration = fixture(match case {
                "400mr-cosy.par" => "400mr-128-cal.par",
                "400mr-onepul-tppm.par" | "400mr-onepul-spinal.par" => "400mr-carbon-cal.par",
                _ => "400mr-s2pul.par",
            });
            let experiment = fixture(case);
            let original = Program::open(&experiment).unwrap();
            let compiled = Program::from_mr_experiment(
                &experiment.join("procpar"),
                &calibration,
                &fixture(""),
                &BTreeMap::new(),
                None,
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
    fn compiles_400mr_site_settings_without_controller_assets() {
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostecho.c",
            "psglib/hostgroupedarray.c",
            "psglib/hostshape.c",
            "psglib/hostloop.c",
            "psglib/hostadvance.c",
            "psglib/hostadvance.h",
            "psglib/hosttable.c",
            "psglib/hosttabmath.c",
            "psglib/hostbranch.c",
            "psglib/hostphases.c",
            "psglib/hoststep.c",
            "psglib/hostretune.c",
            "psglib/hostoffsetdelay.c",
            "psglib/hostfslg.c",
            "psglib/hostsweep.c",
            "psglib/hostoffset.c",
            "psglib/hostoffsetmodules.c",
            "psglib/hostmpseq.c",
            "psglib/hostsolidrecouple.c",
            "psglib/hostpboxmodules.c",
            "psglib/hostplaintrains.c",
            "psglib/hostinept.c",
            "psglib/hostineptdec.c",
            "psglib/hosthmqc.c",
            "psglib/hostcpmg.c",
            "psglib/hostmrevmodule.c",
            "psglib/hostcustomwdumbo.c",
            "psglib/hostcustomdumbogen.c",
            "psglib/hostcustomwdumbot.c",
            "psglib/hostwindowpmlg.c",
            "psglib/hostsmallangle.c",
            "psglib/hostwindowbr24.c",
            "psglib/hostwindowswwhh4.c",
            "psglib/hostwindowxx.c",
            "psglib/hostwindowxmx.c",
            "psglib/hostidrefmodule.c",
            "psglib/hosttoss.c",
            "psglib/homodec.c",
            "psglib/homopair.c",
            "psglib/hostsimshape.c",
            "psglib/hostptable.c",
            "psglib/hostrotor.c",
            "psglib/hostxgate.c",
            "psglib/hostduplex.c",
            "psglib/hostduplex2d.c",
            "psglib/hostelements.c",
            "psglib/hostcontact.c",
            "psglib/hostvdelay.c",
            "psglib/hostgradient2d.c",
            "psglib/hostdecshape.c",
            "psglib/hosthwloop.c",
            "psglib/hostprogloop.c",
            "psglib/hostprog2d.c",
            "psglib/hostloadtable.c",
            "psglib/hosttableops.c",
            "psglib/hostpairtab.c",
            "psglib/hostgates.c",
            "psglib/hostpbox.c",
            "psglib/hostparam.c",
            "psglib/hostquad.c",
            "psglib/hostquadduplex.c",
            "psglib/hostquadprog.c",
            "psglib/hostinterleave.c",
            "psglib/hostdseq.c",
            "psglib/hostrepeatacq.c",
            "psglib/hostnestedacq.c",
            "psglib/hostvartxpower.c",
            "shapelib/MRSaved.RF",
            "shapelib/phtran.RF",
            "shapelib/MRCarbon.RF",
            "shapelib/MRSavedDec.DEC",
            "tablib/MRReadback",
            "psglib/hostspinlock.c",
            "psglib/hostrtacq.c",
            "psglib/hostwinacq.c",
            "shapelib/waltz16.DEC",
            "shapelib/MRMod.DEC",
            "shapelib/MRExcite.RF",
            "shapelib/hard.RF",
            "shapelib/sech90.RF",
            "shapelib/sech180.RF",
        ] {
            let dest = site.path().join(file);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), dest).unwrap();
        }
        let fixtures = [
            "400mr-cosy-streaming.par",
            "400mr-s2pul.par",
            "400mr-site-edited.par",
            "400mr-hahnecho1d.par",
            "400mr-tancpxhahnecho.par",
            "400mr-noesy.par",
            "400mr-noesy-zq.par",
            "400mr-noesy-cpmg.par",
            "400mr-ghsqc.par",
            "400mr-ghsqcad.par",
            "400mr-ghsqcad-edit.par",
            "400mr-homo2dj.par",
            "400mr-hetero2dj.par",
            "400mr-onepulcpm-0.par",
            "400mr-onepulcpm-1.par",
            "400mr-onepulcpm-2.par",
            "400mr-tancpxcpm-0.par",
            "400mr-tancpxtoss5.par",
            "400mr-tancpxedit-tppm.par",
            "400mr-tancpxedit-spinal.par",
            "400mr-tancpxcpm-1.par",
            "400mr-tancpxcpm-2.par",
            "400mr-gdqcosy.par",
            "400mr-gdqcosy-prep.par",
            "400mr-gdqcosy-wetc13.par",
            "400mr-hmqc-wetc13.par",
            "400mr-gdqcosy-pfg.par",
            "400mr-ghmbcad.par",
            "400mr-cpinad2d-tppm.par",
            "400mr-cpinad2d-spinal.par",
            "400mr-hetcorlgcp2d.par",
            "400mr-hetcorlgcp2d-lg-fr.par",
            "400mr-hetcorlgcp2d-lg-to.par",
            "400mr-onepulcpm-offset.par",
            "400mr-hmqc.par",
            "400mr-hmqc-bird.par",
            "400mr-hmqc-wet.par",
            "400mr-noesy-wet.par",
            "400mr-noesy-sat-both.par",
            "400mr-noesy-sat-mix.par",
            "400mr-ghmqc.par",
            "400mr-ghmbc.par",
            "400mr-twopul.par",
            "400mr-tancpht1.par",
            "400mr-satrec1d.par",
            "400mr-onepulhrr.par",
            "400mr-onepult1rho.par",
            "400mr-tancpxt1rho.par",
            "400mr-tancpht1rho.par",
            "400mr-tancpxfslg-fr.par",
            "400mr-tancpxflip.par",
            "400mr-tancpxfslg-to.par",
            "400mr-hetcor.par",
            "400mr-hetcor-observe.par",
            "400mr-roesy-cw.par",
            "400mr-roesy-troesy.par",
            "400mr-roesy-flip.par",
            "400mr-roesy-dante.par",
            "400mr-tocsy-mlev17c.par",
            "400mr-tocsy-mlev17.par",
            "400mr-tocsy-dipsi2.par",
            "400mr-tocsy-dipsi3.par",
            "400mr-ztocsy.par",
            "400mr-tocsy-sat.par",
            "400mr-roesy-sat.par",
            "400mr-onepultoss.par",
            "400mr-tancpxtoss.par",
            "400mr-hsqc.par",
            "400mr-wise.par",
            "400mr-tancpxt1.par",
            "400mr-ghsqc-tango.par",
            "400mr-ssecho1d.par",
            "400mr-onepuldpth.par",
            "400mr-tancpxecho.par",
            "400mr-exsy-spinal.par",
            "400mr-exsy-tppm.par",
            "400mr-dqcosy.par",
            "400mr-dqcosy-states.par",
            "400mr-dqcosy-pfg.par",
            "400mr-gcosy.par",
            "400mr-tancpx.par",
            "400mr-tancpx-linear.par",
            "400mr-tancpx-tangent.par",
            "400mr-hostloop.par",
            "400mr-s2pul-mixed.par",
            "400mr-s2pul-long.par",
            "400mr-cosy-native.par",
            "400mr-cosy.par",
            "400mr-cosy-five.par",
            "400mr-hostecho.par",
            "400mr-hostshape.par",
            "400mr-onepul-tppm.par",
            "400mr-onepul-spinal.par",
        ];
        let with_c = crate::psg::custom::compiler_available()
            .then_some(())
            .into_iter()
            .flat_map(|_| {
                [
                    "400mr-hostadvance.par",
                    "400mr-hosttable.par",
                    "400mr-hostloadtable.par",
                    "400mr-hosttableops.par",
                    "400mr-hostpairtab.par",
                    "400mr-hostgates.par",
                    "400mr-hostpbox.par",
                    "400mr-hostparam.par",
                    "400mr-hostquad.par",
                    "400mr-hostquad-carbon.par",
                    "400mr-hostquadduplex.par",
                    "400mr-hostquadprog.par",
                    "400mr-hostinterleave.par",
                    "400mr-hostdseq.par",
                    "400mr-hostrepeatacq.par",
                    "400mr-hostrepeatacq-off.par",
                    "400mr-hostnestedacq.par",
                    "400mr-hostvartxpower.par",
                    "400mr-hostdseq-spinal.par",
                    "400mr-hostdseq-cw.par",
                    "400mr-hostdseq-off.par",
                    "400mr-hosttabmath.par",
                    "400mr-hostbranch.par",
                    "400mr-hostphases.par",
                    "400mr-hoststep.par",
                    "400mr-hostretune.par",
                    "400mr-hostoffsetdelay.par",
                    "400mr-hostfslg.par",
                    "400mr-hostsweep.par",
                    "400mr-hostoffset.par",
                    "400mr-hostoffsetmodules.par",
                    "400mr-hostoffsetmodules-static.par",
                    "400mr-hostmpseq.par",
                    "400mr-hostsolidrecouple.par",
                    "400mr-hostsolidrecouple-static.par",
                    "400mr-hostpboxmodules.par",
                    "400mr-hostpboxmodules-off.par",
                    "400mr-hostplaintrains.par",
                    "400mr-hostgroupedarray.par",
                    "400mr-hostplaintrains-static.par",
                    "400mr-hostinept.par",
                    "400mr-hostineptdec.par",
                    "400mr-hostineptdec-refocused.par",
                    "400mr-hosthmqc.par",
                    "400mr-hosthmqc-states.par",
                    "400mr-hostcpmg.par",
                    "400mr-hostmrevmodule.par",
                    "400mr-hostcustomwdumbo.par",
                    "400mr-hostcustomdumbogen.par",
                    "400mr-hostcustomdumbogen-super.par",
                    "400mr-hostcustomwdumbot.par",
                    "400mr-hostwindowpmlg.par",
                    "400mr-hostwindowpmlg-positive.par",
                    "400mr-hostsmallangle.par",
                    "400mr-hostsmallangle-second.par",
                    "400mr-hostwindowbr24.par",
                    "400mr-hostwindowswwhh4.par",
                    "400mr-hostwindowxx.par",
                    "400mr-hostwindowxmx.par",
                    "400mr-hostmrevmodule-wide.par",
                    "400mr-hostidrefmodule.par",
                    "400mr-hostidrefmodule-cw.par",
                    "400mr-hostidrefmodule-off.par",
                    "400mr-hosttoss.par",
                    "400mr-hosttoss-five.par",
                    "400mr-hostcpmg-off.par",
                    "400mr-hostinept-refocused.par",
                    "400mr-hostmpseq-static.par",
                    "400mr-hostoffset-static.par",
                    "400mr-homodec.par",
                    "400mr-homopair.par",
                    "400mr-homodec-sam.par",
                    "400mr-hostsweep-offset.par",
                    "400mr-hostsimshape.par",
                    "400mr-hostptable.par",
                    "400mr-hostrotor.par",
                    "400mr-hostxgate.par",
                    "400mr-hostduplex.par",
                    "400mr-hostduplex2d.par",
                    "400mr-hostelements.par",
                    "400mr-hostcontact-constant.par",
                    "400mr-hostcontact-observe.par",
                    "400mr-hostcontact-proton.par",
                    "400mr-hostvdelay.par",
                    "400mr-hostgradient2d.par",
                    "400mr-hostdecshape.par",
                    "400mr-hosthwloop.par",
                    "400mr-hostprogloop.par",
                    "400mr-hostprog2d.par",
                    "400mr-hostspinlock.par",
                    "400mr-hostrtacq.par",
                    "400mr-hostwinacq.par",
                ]
            });
        let solids = super::super::SOLIDS_FIXTURES.iter().map(|&(case, _)| case);
        for case in solids.chain(fixtures).chain(with_c) {
            let folder = fixture(case);
            let source = tempfile::tempdir().unwrap();
            let procpar = source.path().join("procpar");
            std::fs::copy(folder.join("procpar"), &procpar).unwrap();
            let globals =
                super::super::fixture_globals(case, &site.path().join("global"), source.path());
            let rf3_site = fixture("sites/400mr-rf3");
            let dual_site = fixture("sites/400mr-dual");
            let runtime = if case.starts_with("400mr-rf3-") {
                rf3_site.as_path()
            } else if case.starts_with("400mr-dual-") {
                dual_site.as_path()
            } else {
                site.path()
            };
            let native = Program::from_mr_site(&procpar, runtime, &globals, &BTreeMap::new(), None)
                .unwrap_or_else(|error| panic!("{case}: {error:#}"));
            let original = Program::open(&folder).unwrap();
            for (node, records) in original.controllers {
                assert_eq!(
                    records.len(),
                    native.controllers[&node].len(),
                    "{case} {node} record count"
                );
                for (expected, actual) in records.iter().zip(&native.controllers[&node]) {
                    let prefix = format!("{case} {node} {}:{}", expected.kind, expected.number);
                    let mut expected_bytes = expected.bytes.clone();
                    super::super::adjust_original_zero_loop(case, &node, &mut expected_bytes);
                    assert_eq!(expected_bytes.len(), actual.bytes.len(), "{prefix}");
                    for (index, (left, right)) in expected_bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(actual.bytes.as_chunks::<4>().0)
                        .enumerate()
                    {
                        assert_eq!(left, right, "{prefix} word {index}");
                    }
                }
            }
        }
    }

    #[test]
    fn custom_vdelay_checks_register_limits() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "global",
            "conpar",
            "nuctables/lockfreqtab",
            "psglib/hostvdelay.c",
        ] {
            let destination = site.path().join(file);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), destination).unwrap();
        }
        let source = site.path().join("psglib/hostvdelay.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (bad, expected) in [
            (
                "vdelay(NSEC, v8);",
                "requires a known nonnegative real-time register",
            ),
            ("vdelay(0, v4);", "needs NSEC, USEC, MSEC, or SEC"),
            ("initval(86401, v4); vdelay(SEC, v4);", "can exceed one day"),
        ] {
            std::fs::write(&source, original.replace("vdelay(NSEC, v4);", bad)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostvdelay.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid delay must fail before controller download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_contact_rejects_overpower_and_excessive_duty() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        let input = std::fs::read(fixture("400mr-hostcontact-observe.par/procpar")).unwrap();
        let procpar = site.path().join("procpar");
        for (name, value, expected) in [
            ("dHX", 4095.0, "fine power is outside"),
            ("d1", 0.0001, "custom CP exceeds the 10% duty limit"),
        ] {
            let mut changes = BTreeMap::from([(name.to_owned(), value)]);
            if name == "d1" {
                changes.extend([("tHX".to_owned(), 4000.0)]);
            }
            std::fs::write(
                &procpar,
                apply_numeric_overrides(input.clone(), &changes).unwrap(),
            )
            .unwrap();
            let error = Program::from_mr_site(
                &procpar,
                &fixture(""),
                &fixture("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("unsafe cross-polarization should fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn rejects_custom_400mr_rof3_without_adc_windows() {
        let directory = tempfile::tempdir().unwrap();
        let procpar = directory.path().join("procpar");
        let mut saved = std::fs::read(fixture("400mr-hostecho.par/procpar")).unwrap();
        saved.extend_from_slice(b"\nrof3 6 1 8192 0 0.0125 2 1 0 1 64\n1 0.2\n0\n");
        std::fs::write(&procpar, saved).unwrap();
        let error = Program::from_mr_site(
            &procpar,
            &fixture(""),
            &fixture("global"),
            &BTreeMap::new(),
            None,
        )
        .err()
        .expect("a custom experiment needs ADC windows to select receiver recovery");
        assert!(
            format!("{error:#}")
                .contains("Custom 400-MR rof3 requires a validated ADC acquisition window"),
            "{error:#}"
        );
    }

    #[test]
    fn custom_receiver_loops_reject_runtime_counts_unbalanced_gates_and_extra_samples() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostrepeatacq.c",
        ] {
            let target = site.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let source = site.path().join("psglib/hostrepeatacq.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (find, replace, expected) in [
            (
                "initval(count, v1);",
                "mod2(ct, v1); incr(v1);",
                "fixed positive count",
            ),
            (
                "endloop(v2);",
                "rcvroff(); endloop(v2);",
                "restore its receiver gate state",
            ),
            ("np / (count + 1)", "np / 2", "more than saved np"),
        ] {
            std::fs::write(&source, original.replace(find, replace)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostrepeatacq.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid acquisition loop must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_real_time_rf_power_requires_bounded_values_on_every_iteration() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostvartxpower.c",
        ] {
            let target = site.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let source = site.path().join("psglib/hostvartxpower.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (find, replace, expected) in [
            (
                "1460, 1800",
                "4096, 1800",
                "proven register range of 0–4095",
            ),
            ("370, 480", "-1, 480", "proven register range of 0–4095"),
            (
                "vdecpwrf(v4);",
                "vdecpwrf(v4); incr(v4);",
                "cannot change a fine-power register after using it",
            ),
            (
                "endloop(v2);",
                "endloop(v2); vobspwrf(v3);",
                "proven register range of 0–4095",
            ),
        ] {
            std::fs::write(&source, original.replace(find, replace)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostvartxpower.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("unsafe real-time fine power must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_nested_receiver_loops_reject_variable_counts_and_unbalanced_windows() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostnestedacq.c",
        ] {
            let target = site.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let source = site.path().join("psglib/hostnestedacq.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (find, replace, expected) in [
            (
                "initval(inner, v3);",
                "mod2(ct, v3); incr(v3);",
                "fixed positive count",
            ),
            (
                "endloop(v4);",
                "rcvroff(); endloop(v4);",
                "restore its receiver gate state",
            ),
            ("np / (1 + outer * inner)", "np / 8", "more than saved np"),
        ] {
            std::fs::write(&source, original.replace(find, replace)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostnestedacq.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid nested receiver loop must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_solid_decoupling_rejects_unmatched_gates_and_overpower() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostdseq.c",
        ] {
            let target = site.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let source = site.path().join("psglib/hostdseq.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (statement, replacement, expected) in [
            (
                "_dseqon(dec);",
                "dec.t.a = 4096; _dseqon(dec);",
                "Invalid parameter",
            ),
            ("_dseqon(dec);", "", "No Solidspack decoupling is active"),
            ("_dseqoff(dec);", "", "must turn off programmed decoupling"),
        ] {
            std::fs::write(&source, original.replace(statement, replacement)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostdseq.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid Solidspack decoupling must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_400mr_receiver_windows_require_safe_gate_transitions() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostinterleave.c",
        ] {
            let target = site.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let source = site.path().join("psglib/hostinterleave.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (command, expected) in [
            ("rcvroff();", "requires rcvroff before RF1 operations"),
            ("rcvron();", "Use rcvron before collecting another"),
        ] {
            std::fs::write(&source, original.replace(command, "")).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostinterleave.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid receiver gate sequence must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_400mr_solids_duty_rejects_before_download() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let error = Program::from_mr_site(
            &fixture("400mr-hostquad.par").join("procpar"),
            &fixture(""),
            &fixture("global"),
            &BTreeMap::from([("d1".to_owned(), 0.0)]),
            None,
        )
        .err()
        .expect("the declared duty cycle must fail before download");
        assert!(
            format!("{error:#}").contains("duty cycle exceeds the limit"),
            "{error:#}"
        );
    }

    #[test]
    fn native_400mr_rejects_unsafe_rf_settings_before_download() {
        for (case, name, value, reason) in [
            ("400mr-onepultoss.par", "aXtoss", 4096.0, "solids aXtoss"),
            (
                "400mr-tancpxtoss.par",
                "srate",
                20_000.0,
                "pwXtoss overlaps",
            ),
            ("400mr-hmqc-wet.par", "wetpwr", 58.1, "WET wetpwr"),
            ("400mr-ghmbc.par", "pwxlvlS6", 64.0, "gHMBC pwxlvlS6"),
            ("400mr-tancpht1.par", "aH180", 4096.0, "solids aH180"),
            ("400mr-satrec1d.par", "tXsat", 4.0, "positive gap"),
            ("400mr-roesy-cw.par", "slpwrR", 64.0, "ROESY slpwrR"),
            ("400mr-tocsy-mlev17c.par", "slpwrT", 64.0, "TOCSY slpwrT"),
            (
                "400mr-tocsy-sat.par",
                "satpwr",
                64.0,
                "presaturation satpwr",
            ),
            ("400mr-hetcor.par", "aHfslg", 4096.0, "HETCOR aHfslg"),
            ("400mr-onepulcpm-2.par", "aHcpm", 4096.0, "solids aHcpm"),
            (
                "400mr-tancpxcpm-2.par",
                "decmode",
                1.5,
                "decmode must be a whole number",
            ),
            (
                "400mr-hetcorlgcp2d-lg-fr.par",
                "ofHX",
                50_001.0,
                "solids ofHX",
            ),
            ("400mr-gdqcosy.par", "gstab2", -0.1, "gDQCOSY gstab2"),
            ("400mr-mqmas3q2d.par", "sfrq", 100.4, "sfrq=100.4"),
            (
                "400mr-qcpmg1d.par",
                "tauXcpmg",
                10.0,
                "leaves less than 1 µs",
            ),
            ("400mr-qcpmg1d.par", "aXcpmg", 4096.0, "aXcpmg=4096"),
            ("400mr-lgcp.par", "pwHtilt", 101.0, "solids pwHtilt"),
            ("400mr-tancp2drad.par", "srate", 400.0, "srate=400"),
            (
                "400mr-jmascaco2d.par",
                "taua",
                10.0,
                "ni exceeds the saved first refocusing delay",
            ),
            (
                "400mr-jmascaco2d.par",
                "aHmixspinal",
                4096.0,
                "aHmixspinal=4096",
            ),
            (
                "400mr-jmascacoipap2d-ap.par",
                "aHmixtppm",
                0.0,
                "matching mixing and acquisition gate modes",
            ),
            (
                "400mr-grad_profile.par",
                "sw",
                20_000.0,
                "gradient during acquisition",
            ),
            ("400mr-grad_rec.par", "gaZgrad", 3000.0, "solids gaZgrad"),
            ("400mr-onepulhspl.par", "gzlvl1", -3000.0, "solids gzlvl1"),
            ("400mr-lgcp2d.par", "ofHlg", 200_001.0, "lgcp2d ofHlg"),
            ("400mr-lgcp2d.par", "sw1", 10.0, "lgcp2d contact waveform"),
            ("400mr-wiselgcp2d.par", "aXtppm", 4096.0, "WISE aXtppm"),
            (
                "400mr-wiselgcp2d.par",
                "d1",
                0.01,
                "above the original 10% limit",
            ),
            (
                "400mr-rotorsynctest.par",
                "periods",
                0.0,
                "rotorsynctest periods",
            ),
            (
                "400mr-rotorsynctest.par",
                "srate",
                200.0,
                "rotorsynctest srate",
            ),
            ("400mr-spsmall-cw.par", "aHtppm", 4096.0, "aHtppm"),
            (
                "400mr-qcpmg1d.par",
                "d1",
                0.01,
                "above the original 10% limit",
            ),
            ("400mr-trapdor1d-inverse.par", "dfrq", 399.95, "dfrq=399.95"),
            (
                "400mr-trapdor1d.par",
                "d1",
                0.04,
                "above the original 10% limit",
            ),
            (
                "400mr-mqmas3qspltse2d.par",
                "dbXechsel",
                64.0,
                "dbXechsel is outside",
            ),
            (
                "400mr-mqmas3qfam2spltse2d.par",
                "nXfam2",
                1.5,
                "whole number of conversion cycles",
            ),
            (
                "400mr-stmas2d-waltz.par",
                "d1",
                0.01,
                "above the original 10% limit",
            ),
            ("400mr-gdqcosy-wetc13.par", "dpwrwet", 64.0, "WET dpwrwet"),
            ("400mr-onepulhrr.par", "aHrr", 4096.0, "solids aHrr"),
            ("400mr-onepult1rho.par", "aXlock", 4096.0, "solids aXlock"),
            ("400mr-tancpxt1rho.par", "aXlock", 4096.0, "solids aXlock"),
            ("400mr-tancpht1rho.par", "aHlock", 4096.0, "solids aHlock"),
            ("400mr-tancpxfslg-fr.par", "aHfslg", 4096.0, "aHfslg"),
            ("400mr-ghsqcad.par", "pwxlvl180", 64.0, "gHSQCAD pwxlvl180"),
            ("400mr-roesy-flip.par", "fbpwr", 64.0, "ROESY fbpwr"),
            (
                "400mr-roesy-troesy.par",
                "mixR",
                0.5,
                "spin-lock window exceeds 10%",
            ),
            ("400mr-s2pul.par", "tpwr", 64.0, "tpwr=64"),
            ("400mr-onepul-tppm.par", "aHtppm", 4096.0, "solids aHtppm"),
            ("400mr-hahnecho1d.par", "aXecho", 4096.0, "solids aXecho"),
            ("400mr-tancpx.par", "aHhx", 4096.0, "solids aHhx"),
            (
                "400mr-tancpxedit-spinal.par",
                "aHhxedit",
                4096.0,
                "solids aHhxedit",
            ),
            (
                "400mr-tancpxtoss5.par",
                "srate",
                40_000.0,
                "TOSS5 pwXtoss overlaps",
            ),
            ("400mr-onepuldpth.par", "aX180", 4096.0, "solids aX180"),
            ("400mr-ghsqc.par", "pwxlvl", 64.0, "gHSQC pwxlvl is outside"),
            (
                "400mr-tancpx-tangent.par",
                "dHX",
                4000.0,
                "CP ramp requires",
            ),
            ("400mr-gcosy.par", "gzlvlE", 2400.0, "gzlvlE is outside"),
            (
                "400mr-noesy-zq.par",
                "zqfpwr1",
                64.0,
                "NOESY zqfpwr1 is outside",
            ),
            (
                "400mr-exsy-spinal.par",
                "d1",
                0.68,
                "EXSY RF duty with the proton mixing gate on",
            ),
            (
                "400mr-hahnecho1d.par",
                "d1",
                0.1,
                "above the original 10% limit",
            ),
        ] {
            let work = tempfile::tempdir().unwrap();
            let globals = super::super::fixture_globals(case, &fixture("global"), work.path());
            let error = Program::from_mr_site(
                &fixture(case).join("procpar"),
                &fixture(""),
                &globals,
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe RF settings must fail before download");
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }

    #[test]
    fn saved_400mr_fid_counts_restart_on_go() {
        let original = fixture("400mr-ghsqc.par");
        let saved = read(&original.join("procpar"), 8 * 1024 * 1024).unwrap();
        let saved = apply_numeric_overrides(
            saved,
            &BTreeMap::from([("ct".to_owned(), 16.0), ("celem".to_owned(), 6.0)]),
        )
        .unwrap();
        let archive = tempfile::tempdir().unwrap();
        let procpar = archive.path().join("procpar");
        std::fs::write(&procpar, &saved).unwrap();
        let program = Program::from_mr_site(
            &procpar,
            &fixture(""),
            &fixture("global"),
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let fresh = Parameters::load_bytes(&program.procpar).unwrap();
        assert_eq!(fresh.number("ct"), Some(0.0));
        assert_eq!(fresh.number("celem"), Some(0.0));
        assert_eq!(std::fs::read(procpar).unwrap(), saved);
        for (node, original) in Program::open(&original).unwrap().controllers {
            assert!(
                program.controllers[&node]
                    .iter()
                    .map(|record| &record.bytes)
                    .eq(original.iter().map(|record| &record.bytes)),
                "{node}"
            );
        }
    }

    #[test]
    fn rejects_custom_400mr_invalid_loop_and_decoupler_states() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("psglib");
        std::fs::create_dir(&src).unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "shapelib/waltz16.DEC",
            "shapelib/MRMod.DEC",
        ] {
            let target = work.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let path = fixture("400mr-hostprogloop.par/procpar");
        let original = std::fs::read_to_string(fixture("psglib/hostprogloop.c")).unwrap();
        for (before, after, expected) in [
            ("endhardloop();", "", "left a hardware loop open"),
            (
                "obsprgoff();",
                "",
                "Cannot pulse RF1 during its programmed decoupling",
            ),
            (
                "delay(25e-6);",
                "incr(v1);",
                "cannot modify an active hardware loop count",
            ),
            ("24e-6, 90.0", "1e-9, 90.0", "requires 4–"),
        ] {
            let source = original.replace(before, after);
            assert_ne!(source, original);
            std::fs::write(src.join("hostprogloop.c"), source).unwrap();
            let error = Program::from_mr_site(
                &path,
                work.path(),
                &work.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid PSG must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
        std::fs::write(src.join("hostprogloop.c"), original).unwrap();
        let globals = work.path().join("global");
        let mut limited = std::fs::read(&globals).unwrap();
        limited.extend(b"\nmaxattench2 1 1 63 -16 1 2 1 0 1 64\n1 19\n0\n");
        std::fs::write(&globals, limited).unwrap();
        let error = Program::from_mr_site(&path, work.path(), &globals, &BTreeMap::new(), None)
            .err()
            .expect("programmed RF must respect site coarse power");
        assert!(
            format!("{error:#}").contains("coarse power 20 is outside -16 to 19"),
            "{error:#}"
        );
    }

    #[test]
    fn rejects_unbounded_rf_loop_and_invalid_explicit_sampling_before_download() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "shapelib/waltz16.DEC",
            "psglib/hostrtacq.c",
        ] {
            let target = work.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let path = fixture("400mr-hostrtacq.par/procpar");
        let source = work.path().join("psglib/hostrtacq.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (before, after, expected) in [
            ("incr(v1);", "", "positive count on every scan"),
            (
                "mod2(ct, v1);",
                "sub(three, oph, v1);",
                "positive count on every scan",
            ),
            ("incr(v1);", "divn(one, v1, v1);", "unsafe divisor"),
            ("delay(25e-6);", "startacq(4e-6);", "outside hardware loops"),
            (
                "acquire(np, 1.0/sw);",
                "acquire(np, 1.01/sw);",
                "dwell must match 1/sw",
            ),
            (
                "acquire(np, 1.0/sw);",
                "acquire(np / 2.0, 1.0/sw);",
                "collect all saved points",
            ),
            (
                "endacq();",
                "delay(5e-6); endacq();",
                "segments must be contiguous",
            ),
        ] {
            let changed = original.replace(before, after);
            assert_ne!(changed, original);
            std::fs::write(&source, changed).unwrap();
            let error = Program::from_mr_site(
                &path,
                work.path(),
                &work.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid explicit acquisition must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_carrier_changes_require_idle_rf_and_restore_the_saved_offset() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostretune.c",
        ] {
            let dest = site.path().join(file);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), dest).unwrap();
        }
        let stored = site.path().join("psglib/hostretune.c");
        let original = std::fs::read_to_string(&stored).unwrap();
        for (before, after, expected) in [
            (
                "obsoffset(1385.0);",
                "xmtron(); obsoffset(1385.0);",
                "carrier changes require idle RF",
            ),
            (
                "obsoffset(1385.0);",
                "obsoffset(300000.0);",
                "within ±200 kHz",
            ),
            (
                "obsoffset(tof);",
                "",
                "Restore saved RF offsets before acquisition",
            ),
        ] {
            std::fs::write(&stored, original.replace(before, after)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostretune.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("unsafe retune must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_offset_delay_rejects_unsafe_hops_before_download() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostoffsetdelay.c",
            "shapelib/waltz16.DEC",
        ] {
            let dest = site.path().join(file);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), dest).unwrap();
        }
        let stored = site.path().join("psglib/hostoffsetdelay.c");
        let original = std::fs::read_to_string(&stored).unwrap();
        for (before, after, expected) in [
            (
                "_decdoffset(9e-6, -400);",
                "_decdoffset(9e-6, 50001);",
                "±50 kHz",
            ),
            (
                "decoffset(dof);",
                "",
                "Restore saved RF offsets before acquisition",
            ),
        ] {
            std::fs::write(&stored, original.replace(before, after)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostoffsetdelay.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("unsafe offset delay must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_conditionals_reject_incomplete_phase_and_rf_paths() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostbranch.c",
        ] {
            let dest = site.path().join(file);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), dest).unwrap();
        }
        let source = site.path().join("psglib/hostbranch.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (from, to, expected) in [
            (
                "delay(8e-6);",
                "assign(one, v2);",
                "configured real-time phase",
            ),
            (
                "delay(8e-6);",
                "xmtron();",
                "must end with RF and gradients idle",
            ),
            ("delay(8e-6);", "status(C);", "cannot change status"),
        ] {
            let mut code = original.replace(from, to);
            if to == "assign(one, v2);" {
                code = code.replace(
                    "rgpulse(pw, oph, rof1, rof2);",
                    "rgpulse(pw, v2, rof1, rof2);",
                );
            } else if to == "status(C);" {
                code = code.replace("\n    status(C);\n}", "\n}");
            }
            std::fs::write(&source, code).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostbranch.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid conditional must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_receiver_and_spare_lines_require_safe_rf_transitions() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostgates.c",
        ] {
            let destination = site.path().join(file);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), destination).unwrap();
        }
        let source = site.path().join("psglib/hostgates.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (old, new, diagnostic) in [
            ("    sp1off();", "", "Clear the 400-MR RF spare lines"),
            (
                "    rcvroff();",
                "    rcvron();",
                "Use rcvroff before pulsing RF1",
            ),
            (
                "    sp1on();",
                "    splineon(7);",
                "400-MR has six RF spare lines",
            ),
        ] {
            let edited = original.replacen(old, new, 1);
            assert_ne!(edited, original);
            std::fs::write(&source, edited).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostgates.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid receiver or spare-line commands must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn custom_xgate_checks_the_count_and_rf_state() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let site = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostxgate.c",
        ] {
            let target = site.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), target).unwrap();
        }
        let source = site.path().join("psglib/hostxgate.c");
        let original = std::fs::read_to_string(&source).unwrap();
        for (command, expected) in [
            ("xgate(67108864.0);", "count does not fit"),
            ("xmtron(); xgate(1.0); xmtroff();", "requires idle RF"),
            ("xgate(-2.0);", "count does not fit"),
        ] {
            std::fs::write(&source, original.replace("xgate(1.0);", command)).unwrap();
            let error = Program::from_mr_site(
                &fixture("400mr-hostxgate.par/procpar"),
                site.path(),
                &site.path().join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("invalid external trigger must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn stock_rotorsynctest_requires_the_mas_site() {
        let error = Program::from_mr_site(
            &fixture("400mr-rotorsynctest.par/procpar"),
            &fixture(""),
            &fixture("global"),
            &BTreeMap::new(),
            None,
        )
        .err()
        .expect("liquid spinner configuration must reject the rotor diagnostic");
        assert!(format!("{error:#}").contains("spintype='mas'"), "{error:#}");
    }

    #[test]
    fn custom_rotor_wait_checks_the_site_and_rf_state() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        const CASE: &str = "400mr-hostrotor.par";
        let work = tempfile::tempdir().unwrap();
        for file in [
            "conpar",
            "global",
            "nuctables/lockfreqtab",
            "psglib/hostrotor.c",
        ] {
            let dest = work.path().join(file);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::copy(fixture(file), dest).unwrap();
        }
        let procpar = fixture(CASE).join("procpar");
        let original_globals = work.path().join("global");
        let compile = |globals| {
            Program::from_mr_site(&procpar, work.path(), globals, &BTreeMap::new(), None)
                .err()
                .expect("unsafe rotor wait should fail before download")
        };
        let error = compile(&original_globals);
        assert!(format!("{error:#}").contains("spintype='mas'"), "{error:#}");
        let globals = super::super::fixture_globals(CASE, &original_globals, work.path());
        let source = work.path().join("psglib/hostrotor.c");
        let changed = std::fs::read_to_string(&source)
            .unwrap()
            .replace("rotorsync(v1);", "xmtron(); rotorsync(v1); xmtroff();");
        std::fs::write(&source, changed).unwrap();
        let error = compile(&globals);
        assert!(
            format!("{error:#}").contains("rotorsync requires RF and gradients off"),
            "{error:#}"
        );
    }

    #[test]
    fn sequence_power_changes_cannot_exceed_the_site_limit() {
        let site = tempfile::tempdir().unwrap();
        let mut globals = std::fs::read(fixture("global")).unwrap();
        globals.extend(b"\nmaxattench1 1 1 63 -16 1 2 1 0 1 64\n1 40\n0\n");
        let site_globals = site.path().join("global");
        std::fs::write(&site_globals, globals).unwrap();
        let mut saved = std::fs::read(fixture("400mr-noesy-zq.par/procpar")).unwrap();
        saved.extend(b"\nmaxattench1 1 1 63 -16 1 2 1 0 1 64\n1 63\n0\n");
        let procpar = site.path().join("procpar");
        std::fs::write(&procpar, saved).unwrap();

        let edits = BTreeMap::from([("tpwr".to_owned(), 39.0), ("zqfpwr1".to_owned(), 41.0)]);
        let error = Program::from_mr_site(&procpar, &fixture(""), &site_globals, &edits, None)
            .err()
            .expect("the sequence's shaped pulse must respect the site power limit");
        assert!(
            format!("{error:#}").contains("coarse power 41 is outside -16 to 40"),
            "{error:#}"
        );
    }

    #[test]
    fn rejects_uncalibrated_400mr_rf_receiver_and_array_settings() {
        let calibration = fixture("400mr-s2pul.par");
        let procpar = calibration.join("procpar");
        for (parameter, value) in [("tpwr", 46.0), ("gain", 2.0), ("arraydim", 3.0)] {
            let changes = BTreeMap::from([(parameter.to_owned(), value)]);
            let error =
                Program::from_mr_experiment(&procpar, &calibration, &fixture(""), &changes, None)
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

    #[test]
    fn rejects_400mr_dipshift_overdrive_and_invalid_waveform_counts() {
        let globals = fixture("global");
        for (case, name, value, diagnostic) in [
            (
                "400mr-dipshftr12dfs.par",
                "aHr12",
                4096.0,
                "quadrupolar aHr12",
            ),
            ("400mr-dipshftsr4dfs.par", "qHsr4", 0.0, "quadrupolar qHsr4"),
        ] {
            let error = Program::from_mr_site(
                &fixture(case).join("procpar"),
                &fixture(""),
                &globals,
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe DIPSHIFT setting must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_hssmall_unsafe_power_and_recovery() {
        for (name, value, diagnostic) in [
            ("aXhssmall", 4096.0, "aXhssmall is outside"),
            ("pwXhssmall", 13e-6, "do not fit in tau"),
            ("npaXhssmall", 9.0, "requires an even sample count"),
        ] {
            let error = Program::from_mr_site(
                &fixture("400mr-hssmall.par/procpar"),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe HSSMALL settings must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_windowed_receiver_and_rf_timing_errors() {
        let globals = fixture("global");
        for (name, value, diagnostic) in [
            ("rof3", 0.4, "matching rof3 and r3 recovery"),
            ("pwXxx", 0.000011, "timings do not fit"),
            ("npaXxx", 9.0, "even raw sample count"),
        ] {
            let error = Program::from_mr_site(
                &fixture("400mr-xx.par/procpar"),
                &fixture(""),
                &globals,
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe windowed acquisition must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_windowed_dumbo_overdrive_and_mismatched_timers() {
        for (case, name, value, diagnostic) in [
            ("wdumbo1d", "aXwdumbo", 4096.0, "wdumbo1d aXwdumbo"),
            (
                "wdumbo1d",
                "pwXwdumbo",
                0.6e-6,
                "RF steps and receiver recovery",
            ),
            ("wdumbot1d", "pw2Xwdumbot", 0.0, "tilt pulse is below"),
            ("wdumbot1d", "rof3", 0.4, "matching rof3 and r3"),
            ("wdumbot1d", "d1", 0.0, "10% RF duty limit"),
        ] {
            let error = Program::from_mr_site(
                &fixture(&format!("400mr-{case}.par/procpar")),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe windowed DUMBO must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_c7_windowed_dumbo_overdrive_and_invalid_storage() {
        for (case, name, value, diagnostic) in [
            ("c7inadwdumbot2d", "tXzf", 1.0e-6, "Z filter must fit"),
            (
                "c7inadwdumbogen2d",
                "qXdcf1",
                47.0,
                "qXdcf1 must be an even integer",
            ),
            ("c7inadwdumbogen2d", "aXdumbo", 4096.0, "aXdumbo=4096"),
        ] {
            let error = Program::from_mr_site(
                &fixture(&format!("400mr-{case}.par/procpar")),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe C7 DUMBO must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_c7_windowed_pmlg_invalid_power_and_cycle_settings() {
        for (name, value, diagnostic) in [
            ("aXc7", 4096.0, "aXc7=4096"),
            ("qXc7", 0.0, "qXc7=0"),
            ("pwXtilt", 0.0, "pwXtilt=0"),
        ] {
            let error = Program::from_mr_site(
                &fixture("400mr-c7inadwpmlg2d.par/procpar"),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe C7 PMLG must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_pmlg_2d_rf_overdrive_and_excessive_duty() {
        for (name, value, diagnostic) in [
            ("aXpmlg", 4096.0, "aXpmlg=4096"),
            ("qXpmlg", 0.0, "nonzero integer"),
            ("d1", 0.0, "10% RF duty limit"),
            ("tXmix", -0.0001, "mixing delay is out of range"),
        ] {
            let error = Program::from_mr_site(
                &fixture("400mr-wpmlg2d.par/procpar"),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe windowed PMLG 2D must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_interrupted_decoupling_outside_rotor_timing_and_power() {
        for (name, value, diagnostic) in [
            ("t1Xidref", 100e-6, "fit one rotor period"),
            ("srate", 400.0, "srate=400"),
            ("aXidref", 4096.0, "aXidref=4096"),
        ] {
            let error = Program::from_mr_site(
                &fixture("400mr-tancpxidref.par/procpar"),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe interrupted refocusing must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_invalid_400mr_windowed_phase_train_settings() {
        for (case, name, value, diagnostic) in [
            (
                "wpmlgxmx1d1",
                "nXwpmlg",
                2.0,
                "waveform and receiver recovery do not fit",
            ),
            ("wpmlgxmx1d1", "aXwpmlg", 4096.0, "aXwpmlg=4096"),
            ("wsam1d", "aXwsam", 4096.0, "wsam1d aXwsam"),
            ("wsam1d", "qXwsam", 3.5, "must be an integer"),
            ("wsam1d", "pwXwsam", 0.0, "count is outside 2–4096"),
            ("wpmlg1d", "qXwpmlg", 0.0, "must be a nonzero integer"),
            ("wpmlgxmx1d", "qXwpmlg", 129.0, "outside"),
            ("wdumbogen1d", "qXdcf", 47.0, "even phase count"),
            ("wdumbogen1d", "scXdcf", 0.5, "scXdcf of 0 or 1"),
            (
                "wpmlg1d",
                "pwXwpmlg",
                20e-6,
                "RF steps and receiver recovery",
            ),
        ] {
            let error = Program::from_mr_site(
                &fixture(&format!("400mr-{case}.par/procpar")),
                &fixture(""),
                &fixture("global"),
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe windowed phase setting must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_presto_overdrive_negative_delays_and_double_start() {
        let globals = fixture("global");
        let procpar = fixture("400mr-presto2cp.par").join("procpar");
        for (name, value, diagnostic) in [
            ("aHr18", 4096.0, "PRESTO aHr18"),
            ("t2HXpto2", 0.0, "exceed the saved transfer interval"),
            ("phHtppm", 15.0, "starts decoupling twice"),
        ] {
            // Read the changed saved setting before the same controller build
            // used by plain go.
            let edited = tempfile::tempdir().unwrap();
            let input = std::fs::read(&procpar).unwrap();
            let bytes = apply_numeric_overrides(input, &BTreeMap::from([(name.to_owned(), value)]))
                .unwrap();
            let saved = edited.path().join("procpar");
            std::fs::write(&saved, bytes).unwrap();
            let error =
                Program::from_mr_site(&saved, &fixture(""), &globals, &BTreeMap::new(), None)
                    .err()
                    .expect("unsafe PRESTO setting must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_super_and_rfdr_unsafe_timing_and_power() {
        let globals = fixture("global");
        for (case, name, value, diagnostic) in [
            ("400mr-super2d.par", "aXsuper", 4096.0, "SUPER aXsuper"),
            (
                "400mr-super2d.par",
                "t1Xsuper",
                0.0000125,
                "refocusing pulses do not fit",
            ),
            (
                "400mr-tancp1dptrfdr.par",
                "tXtotal",
                0.0,
                "tXtotal is shorter",
            ),
            (
                "400mr-tancp1dfprfdr.par",
                "aXfprfdr",
                4096.0,
                "RFDR aXfprfdr",
            ),
        ] {
            let error = Program::from_mr_site(
                &fixture(case).join("procpar"),
                &fixture(""),
                &globals,
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe solids setting must fail before download");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_recoupling_power_and_cycle_violations_before_dds() {
        let globals = fixture("global");
        for (case, name, value) in [
            ("400mr-babainad2d.par", "aXbaba", 4096.0),
            ("400mr-c7inad2d.par", "qXc7", 0.0),
            ("400mr-c7inad2d.par", "qXc7", 1.5),
        ] {
            let error = Program::from_mr_site(
                &fixture(case).join("procpar"),
                &fixture(""),
                &globals,
                &BTreeMap::from([(name.to_owned(), value)]),
                None,
            )
            .err()
            .expect("unsafe recoupling should fail");
            assert!(
                format!("{error:#}").contains("400-MR recoupling"),
                "{error:#}"
            );
        }
    }

    #[test]
    fn reports_unsupported_400mr_site_topology_before_download() {
        let site = tempfile::tempdir().unwrap();
        let procpar = fixture("400mr-s2pul.par/procpar");
        let calibration = std::fs::read(fixture("conpar")).unwrap();
        let edits = BTreeMap::from([("numrfch".to_owned(), 3.0), ("numrcvrs".to_owned(), 2.0)]);
        let conpar = super::apply_numeric_overrides(calibration, &edits).unwrap();
        let path = site.path().join("conpar");
        std::fs::write(&path, conpar).unwrap();
        let error = Program::from_mr_site(
            &procpar,
            site.path(),
            &fixture("global"),
            &BTreeMap::new(),
            None,
        )
        .err()
        .expect("RF3 and a second receiver require a different calibrated profile");
        let text = format!("{error:#}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(text.contains("numrfch=3 and numrcvrs=2"), "{text}");

        for (experiment, diagnostic) in [
            ("400mr-rf3-dcptan-tppm.par", "three-transmitter"),
            ("400mr-dual-onepulxyr.par", "receiver"),
        ] {
            let source = fixture(experiment).join("procpar");
            let error = Program::from_mr_site(
                &source,
                &fixture(""),
                &fixture("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("an RF3 experiment cannot acquire with two transmitters");
            let text = format!("{error:#}");
            let sequence = Parameters::open(&source).unwrap();
            assert!(
                text.contains(sequence.text("seqfil").unwrap()) && text.contains(diagnostic),
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_400mr_pboxonepul_overdrive_before_download() {
        let site = fixture("");
        let procpar = fixture("400mr-pboxonepul.par").join("procpar");
        for (name, value, expected) in [
            ("d1", 0.001, "original 10% duty-cycle limit"),
            ("aAsft1", 4096.0, "aAsft1"),
            ("dbAsft2", 64.0, "dbAsft2"),
        ] {
            let edits = BTreeMap::from([(name.to_owned(), value)]);
            let error = Program::from_mr_site(&procpar, &site, &site.join("global"), &edits, None)
                .err()
                .expect("unsafe Pbox power or duty must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn rejects_400mr_solids_power_and_duty_violations_before_dds() {
        let calibration = fixture("400mr-carbon-cal.par");
        let procpar = fixture("400mr-onepul-tppm.par").join("procpar");
        for (name, value, message) in [
            ("d1", 0.1, "above the original 10% limit"),
            ("aHtppm", 4096.0, "solids aHtppm"),
            ("tpwr", 46.0, "setting tpwr differs"),
        ] {
            let edits = BTreeMap::from([(name.to_owned(), value)]);
            let error =
                Program::from_mr_experiment(&procpar, &calibration, &fixture(""), &edits, None)
                    .err()
                    .expect("unsafe or uncalibrated solids setting should fail");
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }
    }
}
