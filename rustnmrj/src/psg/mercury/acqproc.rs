// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{HIGH_GATE, LOW_GATE, RECEIVER, Scan, Sequence, clear_dds, rf_mode};
use crate::fid::Parameters;
use crate::instrument::acqproc::{CodeBlock, acquire_pairs, encode_fresh_code, event_delay};
use crate::instrument::read_setup_parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(crate) fn inspect_experiment(
    experiment: &Path,
    runtime: &Path,
    globals: &Path,
) -> Result<String> {
    let procpar = if experiment.is_dir() {
        experiment.join("procpar")
    } else {
        experiment.to_owned()
    };
    let current = read_setup_parameters(&procpar).context("Read the saved Mercury experiment")?;
    let system = read_setup_parameters(&runtime.join("conpar"))
        .context("Read the Mercury system parameters")?;
    let global =
        read_setup_parameters(globals).context("Read the Mercury lock and shim settings")?;
    let (code, seconds) = compile_s2pul(&current, &system, &global)?;
    let block = CodeBlock::read_legacy_linux(&code)?;
    let (points, scans) = block.point_and_scan_counts()?;
    Ok(format!(
        "Rust PSG compiled first-generation Mercury s2pul offline: \
         {} instruction words, {points} samples per FID, {scans} scans, {seconds:.6} s queue estimate",
        block.instructions().len() / 2,
    ))
}

// This compiler is exercised offline. The original Acqproc daemon and its
// first-generation firmware protocol have a separate qualification path.
fn compile_s2pul(
    current: &Parameters,
    system: &Parameters,
    globals: &Parameters,
) -> Result<(Vec<u8>, f64)> {
    // The original parameter pipe converts ST_PULSE metadata from µs.
    for name in ["pw", "p1", "rof1", "rof2", "alfa"] {
        ensure!(
            current.is_pulse(name),
            "Mercury {name} needs pulse units (µs)"
        );
    }
    for name in ["d1", "d2", "dod", "pad"] {
        ensure!(!current.is_pulse(name), "Mercury {name} needs seconds");
    }
    let scan = Scan::read(current, system, globals)?;
    ensure!(
        matches!(scan.sequence, Sequence::S2pul),
        "First-generation Mercury compiler requires a fresh s2pul experiment"
    );
    ensure!(
        scan.p1 == 0.0 || scan.p1 >= 3e-7,
        "First-generation Mercury p1 requires the qualified pulse-width range"
    );
    // These write phase, acquisition count, or module state outside the
    // passive analog timeline below.
    for name in ["dqd", "com$string"] {
        ensure!(
            current
                .text(name)
                .is_none_or(|value| value.is_empty() || (name == "dqd" && value == "n")),
            "First-generation Mercury s2pul does not support {name} in this profile"
        );
    }
    // Old Acqproc uses the saved PADLY value even when pad is inactive.
    let pad = super::super::bounded(current, "pad", 0.0, 16.0)?;
    let mut code = Acodes::default();
    let idle_mode = scan.transmitter_mode();
    let pulse_mode = idle_mode | if scan.observe_low { 0x80 } else { 0x40 };
    let transmit = if scan.observe_low {
        LOW_GATE
    } else {
        HIGH_GATE
    };
    let settle = 2e-7;
    // INITIALIZE/CLEAR, passive analog calibration, and receiver controls.
    code.words.extend([1, 19, 5]); // CBEGIN, INIT, CLEAR
    code.ap(&scan.analog_setup().0);
    let reset = clear_dds();
    let modulation = scan.modulator();
    code.ap(&reset);
    code.ap(&modulation);
    code.ap(&rf_mode(idle_mode));
    code.delay(0, 2e-6)?;
    let receiver_mode = if scan.observe_low { 0 } else { 0x11 };
    code.words.extend([71, receiver_mode, 79]); // GAIN, LOADSHIM
    code.words
        .extend([63, 0, 440, 30000, scan.vt_cutoff, scan.vt_interlock]); // SETVT
    code.delay(0, scan.relay_delay)?;
    code.words.extend([4, 7, 9]); // HALT, STFIFO, SFIFO
    if pad > 0.0 {
        let length_offset = code.words.len() + 1;
        code.words.extend([95, 0]); // PADLY
        code.delay(0, pad)?;
        code.words.extend([4, 7, 9]);
        code.words[length_offset] = u16::try_from(code.words.len() - length_offset - 1)?;
    }
    code.words.push(75); // SHIMA
    if scan.autogain.is_some() {
        code.words.push(76); // AUTOGAIN
    }
    code.delay(0, settle)?;
    code.acquire(256, scan.sw, true)?;

    code.words.extend([19, 5]);
    let scan_start = u16::try_from(code.words.len())?;
    code.words.push(98); // NSC
    code.ap(&reset);
    if let Some(level) = scan.lock_interlock {
        code.words.extend([13, level]); // CKLOCK
    }

    // The observe override precedes status A. Its first status setting
    // rewrites the modulation and mode after the initialization reset.
    code.ap(&rf_mode(pulse_mode));
    code.ap(&modulation);
    code.ap(&rf_mode(pulse_mode));
    code.delay(0, 2e-6)?;
    code.delay(0, scan.d1)?;
    code.pulse(scan.p1, 75, transmit, scan.rof1, scan.rof2)?; // low-core zero
    code.delay(0, scan.d2)?;
    code.pulse(scan.pw, 39, transmit, scan.rof1, scan.rof2)?; // low-core oph
    code.ap(&rf_mode(idle_mode));
    code.delay(0, settle)?;
    code.phase(75);
    code.delay(0, scan.alfa + 1.0 / (2.0 * scan.fb))?;
    code.acquire(scan.points, scan.sw, false)?;
    code.words.extend([7, 97, 20, scan_start]); // STFIFO, HKEEP, BRANCH

    let instructions = code
        .words
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
    let acquisitions = f64::from(scan.transients);
    // The original foreground estimate includes 80 ms of housekeeping
    // per scan. Its scan term includes the initial noise acquisition.
    let seconds = (code.seconds - pad) * acquisitions + pad + 0.080 * acquisitions;
    Ok((
        encode_fresh_code(current, system, globals, &instructions)?,
        seconds,
    ))
}

#[derive(Default)]
struct Acodes {
    words: Vec<u16>,
    seconds: f64,
}

impl Acodes {
    fn ap(&mut self, payload: &[u16]) {
        debug_assert!(!payload.is_empty());
        self.words.extend([6, payload.len() as u16 - 1]); // APBOUT
        self.words.extend_from_slice(payload);
    }

    fn delay(&mut self, gates: u16, seconds: f64) -> Result<()> {
        let words = event_delay(gates, seconds)?;
        if !words.is_empty() {
            self.seconds += seconds;
            self.words.extend(words);
        }
        Ok(())
    }

    fn phase(&mut self, phase: u16) {
        self.words.extend([16, 1, phase]); // SETPHAS90, TODEV, low-core offset
    }

    fn pulse(&mut self, width: f64, phase: u16, transmit: u16, pre: f64, post: f64) -> Result<()> {
        if width == 0.0 {
            return Ok(());
        }
        self.phase(phase);
        self.delay(RECEIVER, pre)?;
        self.delay(RECEIVER | transmit, width - 1e-7)?;
        self.delay(RECEIVER, post + 1e-7)?;
        self.delay(0, 2e-7)
    }

    fn acquire(&mut self, points: u32, sweep: f64, noise: bool) -> Result<()> {
        self.delay(0, 2e-7)?;
        self.words.extend(acquire_pairs(0, points, sweep, noise)?);
        let ticks = (1.0 / sweep * 1.0e3) * 1.0e4 - 2.0;
        self.seconds += f64::from(points) * ticks * 1.0e-7 / 2.0;
        Ok(())
    }
}

#[test]
fn complete_first_generation_mercury_s2pul_matches_original_code_and_queue_time() -> Result<()> {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury");
    let site = fixtures.join("native");
    let system = Parameters::open(&site.join("conpar"))?;
    let globals = Parameters::open(&site.join("global"))?;
    let base = Parameters::open(&site.join("base.par/procpar"))?;
    let compare = |current: &Parameters, name: &str| -> Result<()> {
        let (code, seconds) = compile_s2pul(current, &system, &globals)?;
        let expected = std::fs::read(fixtures.join(format!("acqproc/{name}.Code")))?;
        assert_eq!(code.len(), expected.len(), "{name}");
        if let Some(byte) = code.iter().zip(&expected).position(|(a, b)| a != b) {
            let word = byte & !1;
            panic!(
                "{name}: first differing word at byte {word}: native {:02x?}, original {:02x?}",
                &code[word..word + 2],
                &expected[word..word + 2],
            );
        }
        let queue = std::fs::read_to_string(fixtures.join(format!("acqproc/{name}.queue")))?;
        assert_eq!(
            format!("{seconds:.6}"),
            queue.split(',').nth(3).unwrap(),
            "{name}"
        );
        Ok(())
    };
    for (name, changes) in [
        (
            "baseline",
            [
                ("p1", "3"),
                ("pw", "7"),
                ("d2", "0.003"),
                ("sw", "10000"),
                ("np", "1024"),
                ("nt", "8"),
            ],
        ),
        (
            "timing",
            [
                ("p1", "7"),
                ("pw", "11"),
                ("d2", "0.005"),
                ("sw", "20000"),
                ("np", "2048"),
                ("nt", "4"),
            ],
        ),
    ] {
        let mut current = base.clone();
        current.set_active("spin", false);
        for (parameter, value) in changes.into_iter().chain([("interLocks", "nnn")]) {
            current.set(parameter, value.to_owned());
        }
        compare(&current, name)?;
    }
    for name in [
        "shifted-h1",
        "carbon",
        "fixed-gain",
        "wait-below-tick",
        "shims",
    ] {
        let input = fixtures.join(format!("acqproc/{name}.procpar"));
        let current = Parameters::open(&input)?;
        compare(&current, name)?;
    }
    Ok(())
}

#[test]
fn old_mercury_compiler_rejects_unqualified_receiver_power_and_timing_cases() -> Result<()> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury");
    let site = fixtures.join("native");
    let system = Parameters::open(&site.join("conpar"))?;
    let globals = Parameters::open(&site.join("global"))?;
    let current = Parameters::open(&fixtures.join("acqproc/fixed-gain.procpar"))?;
    for (name, value, expected) in [
        ("dm", "yyy", "requires dm off"),
        ("p1", "0.2", "qualified pulse-width"),
        ("d1", "0", "duty cycle"),
        ("np", "1026", "multiple of 32"),
        ("dpwr", "64", "dpwr"),
        ("dqd", "y", "does not support dqd"),
        ("load", "y", "requires load off"),
        ("z1", "32768", "Invalid Mercury shim z1"),
    ] {
        let mut edited = current.clone();
        edited.set(name, value.to_owned());
        if name == "d1" {
            edited.set("d2", "0".to_owned());
        }
        let err = compile_s2pul(&edited, &system, &globals).unwrap_err();
        assert!(err.to_string().contains(expected), "{name}: {err:#}");
    }
    let mut vt = current.clone();
    vt.set_active("temp", true);
    assert!(compile_s2pul(&vt, &system, &globals).is_err());
    let mut invalid_power = globals.clone();
    invalid_power.set("parmax", "63".to_owned());
    assert!(
        compile_s2pul(&current, &system, &invalid_power)
            .unwrap_err()
            .to_string()
            .contains("parmax[9]")
    );
    let mut limited = globals.clone();
    limited.set("maxattench1", "1".to_owned());
    limited.set_active("maxattench1", true);
    assert!(
        compile_s2pul(&current, &system, &limited)
            .unwrap_err()
            .to_string()
            .contains("maxattench1")
    );
    Ok(())
}
