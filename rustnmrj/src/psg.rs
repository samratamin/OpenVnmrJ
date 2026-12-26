// Portions derived from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// SPDX-License-Identifier: Apache-2.0

//! Native PSG for single-receiver pulse sequences on INOVA.
//! A-code operands follow `vwacq/A_interp.c` and the original C PSG.
pub(crate) mod custom;
mod emit;
pub(crate) use mercury::acqproc::inspect_experiment as inspect_mercury_acqproc;
mod mercury;
mod waveform;
pub(crate) use waveform::shape_source;

use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};
use std::{fs, path::Path};

const MINIMUM_DELAY: f64 = 0.0995e-6;
const MINIMUM_PAD: f64 = 0.2000001e-6;

pub(crate) fn editable_parameter(name: &str) -> bool {
    matches!(
        name,
        "nt" | "np"
            | "sw"
            | "fb"
            | "gain"
            | "bs"
            | "ss"
            | "d1"
            | "d2"
            | "ni"
            | "sw1"
            | "cmult"
            | "satdly"
            | "satfrq"
            | "satpwr"
            | "cpmgpw"
            | "cpmglt"
            | "cpmgbt"
            | "p1"
            | "pw"
            | "rof1"
            | "rof2"
            | "alfa"
            | "pad"
            | "tpwr"
            | "dpwr"
    )
}

pub(crate) fn mercury_editable_parameter(name: &str) -> bool {
    matches!(
        name,
        "nt" | "np"
            | "sw"
            | "fb"
            | "gain"
            | "bs"
            | "d1"
            | "d2"
            | "p1"
            | "pw"
            | "rof1"
            | "rof2"
            | "alfa"
            | "pad"
            | "tpwr"
            | "dpwr"
            | "tpwrm"
            | "tpwrf"
            | "dpwrm"
            | "dpwrf"
            | "dmf"
    )
}

pub(crate) fn editable_flag(name: &str) -> bool {
    matches!(name, "satmode" | "cpmgflg")
}

pub(crate) fn validate_flag(name: &str, value: &str) -> Result<()> {
    let valid = match name {
        "satmode" => matches!(value, "y" | "n" | "yy" | "yn" | "ny" | "nn"),
        "cpmgflg" => matches!(value, "y" | "n"),
        _ => false,
    };
    ensure!(valid, "Invalid VNMR setting {name}='{value}'");
    Ok(())
}

pub(crate) struct CompiledPulse {
    pub acodes: Vec<Vec<u8>>,
    pub rtpars: Vec<u8>,
    pub tables: Vec<Vec<u8>>,
    pub waveform: Option<Vec<u8>>,
}

struct LockCalibration {
    power: u16,
    phase: u16,
    gain: u16,
    z0: i16,
    frequency: u32,
}

enum Sequence {
    S2pul,
    Cosy(Cosy),
    Custom(custom::Program),
}

struct Cosy {
    sw1: f64,
    multiplier: f64,
    preparation: Option<SteadyStateGradient>,
    saturation: Option<Saturation>,
    cpmg: Option<Cpmg>,
}

struct Saturation {
    duration: f64,
    power: u16,
    carrier_offset: f64,
}

impl Saturation {
    fn relaxation(&self, d1: f64) -> f64 {
        (d1 - self.duration).max(0.02)
    }
}

struct Cpmg {
    count: u16,
    width: f64,
    half_period: f64,
}

#[derive(Clone, Copy)]
struct SteadyStateGradient {
    level: i16,
    duration: f64,
}

impl Sequence {
    fn read(
        params: &Parameters,
        runtime: &Path,
        system: &Parameters,
        globals: &Parameters,
    ) -> Result<Self> {
        match params.text("seqfil") {
            Some("s2pul") => Ok(Self::S2pul),
            Some("COSY" | "cosy") => {
                ensure!(
                    params
                        .text("wet")
                        .is_none_or(|value| value.starts_with(['n', 'N'])),
                    "Native INOVA COSY WET suppression is pending"
                );
                let saturation = match params
                    .text("satmode")
                    .and_then(|mode| mode.as_bytes().first())
                {
                    Some(b'y') => {
                        for flag in ["slpsat", "prgflg"] {
                            ensure!(
                                params
                                    .text(flag)
                                    .is_none_or(|value| value.starts_with(['n', 'N'])),
                                "Native INOVA COSY hard presaturation requires {flag} to be off"
                            );
                        }
                        let carrier = bounded(params, "tof", -100_000.0, 100_000.0)?;
                        let frequency = bounded(params, "satfrq", -100_000.0, 100_000.0)?;
                        let channel = if params.text("dn") == Some("C13") {
                            2
                        } else {
                            1
                        };
                        let power = integer(params, "satpwr", 0, 63)? as u16;
                        require_channel_power(globals, channel, "satpwr", power)?;
                        Some(Saturation {
                            duration: bounded(params, "satdly", MINIMUM_DELAY, 8190.0)?,
                            power,
                            carrier_offset: frequency - carrier,
                        })
                    }
                    Some(b'n' | b'N' | b'Y') | None => None,
                    _ => bail!("Unknown COSY saturation setting"),
                };
                let cpmg = match params.text("cpmgflg") {
                    Some("y" | "Y") => {
                        // Chempack rounds the requested duration to an even count.
                        let interval = bounded(params, "cpmglt", 1e-6, 8190.0)?;
                        let duration = bounded(params, "cpmgbt", 1e-6, 8190.0)?;
                        let width = bounded(params, "cpmgpw", MINIMUM_DELAY, 1.0)?;
                        let rof2 = bounded(params, "rof2", 0.0, 1_000_000.0)? * 1e-6;
                        let half_period = interval - width / 2.0 - rof2;
                        let count = ((duration / (2.0 * interval)) / 2.0 + 0.5).trunc() * 2.0;
                        ensure!(
                            (2.0..=32766.0).contains(&count) && half_period >= MINIMUM_DELAY,
                            "The COSY CPMG train needs a valid even count and positive pulse spacing"
                        );
                        Some(Cpmg {
                            count: count as u16,
                            width,
                            half_period,
                        })
                    }
                    Some("n" | "N") | None => None,
                    _ => bail!("Unknown COSY CPMG setting"),
                };
                ensure!(
                    params.values("phase").is_none_or(|values| values == ["1"]),
                    "Native COSY uses the original absolute-value acquisition mode with phase=1"
                );
                let preparation = match params.text("sspul") {
                    Some("y" | "Y") => {
                        ensure!(
                            params.text("PFGflg") == Some("y"),
                            "Native COSY steady state requires the z-gradient preparation"
                        );
                        for flag in ["gradientshaping", "gradientdisable"] {
                            ensure!(
                                globals
                                    .text(flag)
                                    .or_else(|| system.text(flag))
                                    .is_none_or(|value| value == "n"),
                                "Native COSY uses enabled rectangular gradients"
                            );
                        }
                        ensure!(
                            params.number("gradalt").unwrap_or(1.0) == 1.0,
                            "Native COSY requires a constant preparation gradient polarity"
                        );
                        Some(SteadyStateGradient {
                            level: bounded(params, "hsglvl", -32767.0, 32767.0)? as i16,
                            duration: bounded(params, "hsgt", 0.201e-6, 8190.0)?,
                        })
                    }
                    Some("n" | "N") | None => None,
                    _ => bail!("Unknown COSY steady-state setting"),
                };
                Ok(Self::Cosy(Cosy {
                    sw1: bounded(params, "sw1", 1.0, 5_000_000.0)?,
                    multiplier: bounded(params, "cmult", 0.0, 2.0)?,
                    preparation,
                    saturation,
                    cpmg,
                }))
            }
            Some(name) => Ok(Self::Custom(custom::Program::open(name, runtime)?)),
            None => bail!("The experiment does not specify a pulse sequence"),
        }
    }
}

struct TemperatureControl {
    kind: u16,
    pid: u16,
    target: i16,
    cutoff: i16,
    interlock: u16,
    wait: Option<u16>,
}

impl TemperatureControl {
    fn read(params: &Parameters, system: &Parameters, globals: &Parameters) -> Result<Self> {
        let kind = integer(system, "vttype", 0, 2)? as u16;
        // Older saved files omit the transient interLocks parameter. VNMR go
        // builds it from the experiment's tin field when temp is controlled
        // by the experiment.
        let mode = params
            .text("interLocks")
            .and_then(|flags| flags.as_bytes().get(2).copied());
        let mode = if kind > 0 {
            mode.or_else(|| params.text("tin").and_then(|value| value.bytes().next()))
        } else {
            mode
        };
        let interlock = match mode.map(|flag| flag.to_ascii_lowercase()) {
            Some(b'n') => 0,
            Some(b'y') => 15,
            Some(b'w') | None => 14,
            _ => bail!("Unsupported INOVA VT interlock setting"),
        };
        let active = params.is_active("temp");
        let wait = if active && kind > 0 && interlock != 0 {
            Some(integer(params, "vtwait", 1, i16::MAX as u32)? as u16)
        } else {
            None
        };
        Ok(Self {
            kind,
            pid: if matches!(
                globals.text("masvt").or_else(|| system.text("masvt")),
                Some("y" | "Y")
            ) {
                171
            } else {
                440
            },
            target: if active {
                (bounded(params, "temp", -150.0, 200.0)? * 10.0).round() as i16
            } else {
                30_000
            },
            cutoff: (bounded(params, "vtc", 0.0, 255.0)? * 10.0).round() as i16,
            interlock,
            wait,
        })
    }
}

enum Decoupling {
    Off,
    Continuous,
    Programmed {
        name: String,
        frequency: f64,
        resolution: f64,
    },
}

struct DirectSynthesizer {
    carrier_hz: f64,
    intermediate_hz: f64,
    step_hz: f64,
}

impl DirectSynthesizer {
    fn read(
        params: &Parameters,
        system: &Parameters,
        name: &str,
        carrier_mhz: f64,
        intermediate_mhz: f64,
    ) -> Result<Self> {
        let step_hz = if params.values(name).is_some() {
            params
                .step(name, system)
                .with_context(|| format!("Missing INOVA {name} synthesizer step"))?
        } else {
            0.1
        };
        ensure!(
            step_hz <= 1000.0,
            "Unsupported INOVA {name} synthesizer step {step_hz} Hz"
        );
        Ok(Self {
            carrier_hz: carrier_mhz * 1e6,
            intermediate_hz: intermediate_mhz * 1e6,
            step_hz,
        })
    }

    fn frequency(&self, offset_hz: f64) -> f64 {
        // OpenVnmrJ round_freq and calc_nondbl_OffsetStorage. The saved
        // carrier already includes the initial offset. Apply only the change.
        const DOUBLE_EXACT_INTEGER: f64 = 4_503_599_627_370_496.0;
        let target = self.carrier_hz + offset_hz;
        let step = if self.step_hz <= target / DOUBLE_EXACT_INTEGER {
            0.1
        } else {
            self.step_hz
        };
        let rounded = (target / step + 0.5).floor() * (step * (1.0 + 2.0 / DOUBLE_EXACT_INTEGER));
        rounded + self.intermediate_hz
    }
}

struct PsgParameters {
    points: u32,
    sample_bytes: u32,
    elements: u32,
    transients: u32,
    block_size: u32,
    buffers: u32,
    steady_scans: u32,
    observe: DirectSynthesizer,
    decoupler: DirectSynthesizer,
    observe_low_band: bool,
    observe_on_second: bool,
    standby_high_band: bool,
    observe_power: u16,
    decoupler_power: u16,
    decoupling: Decoupling,
    gain: u16,
    receiver_gain_bits: u16,
    receiver_filter: u16,
    lock: LockCalibration,
    lock_interlock: u16,
    vt: TemperatureControl,
    autogain: bool,
    pad: f64,
    p1: f64,
    pw: f64,
    rof1: f64,
    rof2: f64,
    acquisition_delay: f64,
    dwell: f64,
}

pub(crate) fn compile(
    params: &Parameters,
    runtime: &Path,
    globals: &Path,
    calibration: &[(&str, f64)],
) -> Result<CompiledPulse> {
    let conpar = Parameters::open(&runtime.join("conpar"))
        .context("Read the console's INOVA system parameters")?;
    let mut globals = Parameters::open(globals).context("Read the INOVA lock and shim settings")?;
    for (name, value) in calibration {
        globals.set(name, value.to_string());
    }
    let table = fs::read_to_string(runtime.join("nuctables/lockfreqtab"))
        .context("Read the INOVA lock-frequency table")?;
    let sequence = Sequence::read(params, runtime, &conpar, &globals)?;
    let delays = array_delays(params, &sequence)?;
    let recipe = PsgParameters::read(params, &conpar, &globals, &table, delays.len() as u32)?;
    recipe.compile(&sequence, params, &delays, runtime)
}

// Unarrayed acquisition uses the first saved value. This path also
// supports the VNMR form array='d1' or array='d2', in saved order.
pub(crate) fn compile_mercury(
    params: &Parameters,
    runtime: &Path,
    globals: &Path,
    calibration: &[(&str, f64)],
) -> Result<CompiledPulse> {
    let system =
        Parameters::open(&runtime.join("conpar")).context("Read the Mercury system parameters")?;
    let mut globals =
        Parameters::open(globals).context("Read the Mercury lock and shim settings")?;
    for (name, value) in calibration {
        globals.set(name, value.to_string());
    }
    mercury::compile(params, &system, &globals)
}

fn array_delays(params: &Parameters, sequence: &Sequence) -> Result<Vec<(f64, f64)>> {
    let d1 = bounded(params, "d1", 0.0, 8190.0)?;
    let d2 = bounded(params, "d2", 0.0, 8190.0)?;
    let name = params.text("array").unwrap_or_default().trim();
    if let Sequence::Cosy(cosy) = sequence {
        ensure!(
            matches!(name, "" | "d2"),
            "Native COSY supports a single explicit d2 axis"
        );
        let increments = indirect_points(params)?;
        if name == "d2" {
            ensure!(
                params.values("d2").is_some_and(|values| {
                    values.len() == 1 || values.len() == increments as usize
                }),
                "The explicit COSY d2 array must contain one starting value or ni values"
            );
        }
        let step = 1.0 / cosy.sw1;
        ensure!(
            d2 + f64::from(increments - 1) * step <= 8190.0,
            "COSY indirect delay exceeds the INOVA timer range"
        );
        // setup4D regenerates d2 from its first value and sw1, even when
        // d2 is already listed in the saved VNMR array expression.
        let mut delay = d2;
        return Ok((0..increments)
            .map(|_| {
                let current = delay;
                delay += step;
                (d1, current)
            })
            .collect());
    }
    if name.is_empty() {
        ensure!(
            params.number("arraydim") == Some(1.0),
            "Unarrayed INOVA experiments require arraydim=1"
        );
        return Ok(vec![(d1, d2)]);
    }
    ensure!(
        matches!(name, "d1" | "d2"),
        "This INOVA pulse sequence supports a single d1 or d2 array"
    );
    let values = params.values(name).context("Missing s2pul delay array")?;
    let elements = integer(params, "arraydim", 1, u16::MAX.into())?;
    ensure!(
        elements as usize == values.len()
            && params.number("acqcycles").unwrap_or(f64::from(elements)) == f64::from(elements),
        "s2pul delay count does not agree with arraydim and acqcycles"
    );
    values
        .iter()
        .map(|value| {
            let delay: f64 = value.parse().context("Invalid numeric s2pul array delay")?;
            ensure!(
                (0.0..=8190.0).contains(&delay),
                "s2pul array delay is out of range"
            );
            Ok(if name == "d1" {
                (delay, d2)
            } else {
                (d1, delay)
            })
        })
        .collect()
}

fn indirect_points(params: &Parameters) -> Result<u32> {
    integer(params, "ni", 2, u16::MAX.into())
}

pub(crate) fn update_sized_parameters(
    params: &Parameters,
    edits: &mut std::collections::BTreeMap<String, f64>,
) -> Result<()> {
    if matches!(params.text("seqfil"), Some("COSY" | "cosy")) {
        let count = f64::from(indirect_points(params)?);
        edits.insert("arraydim".into(), count);
        if params.number("acqcycles").is_some() {
            edits.insert("acqcycles".into(), count);
        }
    }
    Ok(())
}

impl PsgParameters {
    fn read(
        params: &Parameters,
        system: &Parameters,
        globals: &Parameters,
        lock_table: &str,
        elements: u32,
    ) -> Result<Self> {
        // These values select the digital RF, amplifier, waveform and gradient
        // initialization emitted by this port. Other board layouts require
        // their own initialization routines.
        for (name, expected) in [
            ("Console", "inova"),
            ("rftype", "dd"),
            ("amptype", "aa"),
            ("rfwg", "yy"),
            ("gradtype", "nnc"),
            ("latch", "yy"),
        ] {
            require_text(system, name, expected)?;
        }
        for (name, expected) in [("numrfch", 2.0), ("fifolpsize", 2048.0)] {
            ensure!(
                system.number(name) == Some(expected),
                "Native INOVA setup requires {name}={expected}"
            );
        }
        for (name, expected) in [("cattn", ["79", "79"]), ("fattn", ["4095", "4095"])] {
            ensure!(
                system.values(name).is_some_and(|values| values == expected),
                "Unsupported INOVA {name} attenuator configuration"
            );
        }
        ensure!(
            system.number("numrcvrs").unwrap_or(1.0) == 1.0,
            "Native PSG requires a single INOVA receiver"
        );
        ensure!(
            globals
                .text("probeConnect")
                .is_none_or(|mapping| mapping.trim().len() < 3)
                && params
                    .text("rfchannel")
                    .is_none_or(|mapping| mapping.is_empty() || mapping == "12"),
            "Native INOVA s2pul currently supports the default observe-channel mapping"
        );
        ensure!(
            matches!(params.text("dn"), Some("H1" | "C13")),
            "Native INOVA requires H1 or C13 on the standby channel"
        );
        ensure!(
            !globals.is_active("loc"),
            "Sample changer control is pending in native INOVA PSG"
        );
        ensure!(
            globals.text("dsp").is_none_or(|dsp| dsp == "n"),
            "Host DSP is pending in native INOVA PSG"
        );
        // A serial CM MAS controller owns its rotor. The C PSG disables
        // console-side liquids spin regulation on a MAS profile.
        let external_mas =
            globals.text("spintype").or_else(|| system.text("spintype")) == Some("mas");
        for flags in [globals.text("interLocks"), params.text("interLocks")]
            .into_iter()
            .flatten()
        {
            ensure!(
                flags
                    .bytes()
                    .enumerate()
                    .all(|(index, flag)| matches!(index, 0 | 2)
                        || (index == 1 && external_mas)
                        || matches!(flag, b'n' | b'N')),
                "Configured spinner and pneumatic interlocks are pending in native INOVA PSG"
            );
        }
        for (name, expected) in [("cp", "y"), ("homo", "n"), ("il", "n")] {
            require_text(params, name, expected)?;
        }
        for name in ["hs", "alock", "wshim", "hdwshim", "load", "xm"] {
            ensure!(
                params
                    .text(name)
                    .is_none_or(|value| value.bytes().all(|byte| byte == b'n' || byte == b'N')),
                "Native s2pul requires {name} to be off"
            );
        }
        ensure!(
            external_mas || !params.is_active("spin"),
            "Automatic spinner control requires a serial MAS profile or an inactive experiment spin setting"
        );
        ensure!(
            !params.is_active("d0"),
            "An explicit d0 is pending in native INOVA PSG"
        );
        ensure!(
            ["ni2", "ni3", "nf", "oversamp"]
                .iter()
                .all(|name| params.number(name).unwrap_or(1.0) <= 1.0)
                && (matches!(params.text("seqfil"), Some("COSY" | "cosy"))
                    || params.number("ni").unwrap_or(1.0) <= 1.0),
            "This INOVA sequence configuration uses unsupported indirect dimensions or DSP decimation"
        );
        for name in ["tpwrm", "tpwrf", "dpwrm", "dpwrf"] {
            ensure!(
                params.number(name).unwrap_or(4095.0) == 4095.0,
                "Native s2pul currently supports full-scale {name}"
            );
        }
        let sample_bytes = match params.text("dp") {
            Some("y") => 4,
            Some("n") => 2,
            _ => bail!("Missing INOVA data precision dp"),
        };
        ensure!(
            system
                .values("ptsval")
                .is_some_and(|values| values == ["620", "0"]),
            "Unsupported INOVA PTS synthesizer configuration"
        );
        ensure!(
            globals
                .values("overrange")
                .or_else(|| system.values("overrange"))
                .is_none_or(|values| {
                    values
                        .iter()
                        .all(|value| value.parse::<f64>().is_ok_and(|level| level <= 0.5))
                }),
            "The native INOVA synthesizer calibration requires PTS overranging disabled"
        );
        ensure!(
            globals.text("qcomp").is_none_or(|value| value == "n"),
            "Acquisition quadrature compensation is pending in native INOVA PSG"
        );
        let field = bounded(system, "h1freq", 200.0, 950.0)?;
        let iff = bounded(system, "iffreq", 1.0, 40.0)?;
        let (observe_low_band, observe) = match (params.text("tn"), params.text("rfband")) {
            (Some("H1"), Some("hh" | "cc")) => {
                (false, bounded(params, "sfrq", field - 3.0, field + 3.0)?)
            }
            (Some("C13"), Some("lh")) => {
                let carbon = field * 0.25145;
                (true, bounded(params, "sfrq", carbon - 3.0, carbon + 3.0)?)
            }
            _ => bail!("Native INOVA requires H1 on rfband='hh' or C13 on rfband='lh'"),
        };
        let decoupler = bounded(params, "dfrq", 1.0, 950.0)?;
        let standby_high_band = (field - 3.0..=field + 3.0).contains(&decoupler);
        let observe_on_second = params.text("dn") == Some("C13");
        if observe_on_second {
            ensure!(
                params.text("tn") == Some("H1") && params.text("rfband") == Some("cc"),
                "The supported C13 standby configuration uses H1 observation and automatic RF-band selection"
            );
            let carbon = field * 0.25145;
            ensure!(
                (carbon - 3.0..=carbon + 3.0).contains(&decoupler),
                "dfrq does not match the calibrated C13 standby band"
            );
        }
        ensure!(
            standby_high_band || (!observe_low_band && decoupler <= 150.0),
            "Unsupported standby RF band for dfrq={decoupler}"
        );
        // Offsets affect the synthesizer's stored reference through C PSG's
        // initial offset handling, so the base frequencies come from sfrq/dfrq.
        let bandwidth = match system.text("audiofilter").unwrap_or("e") {
            "5" => (256_000.0, 1.29),
            "2" => (102_400.0, 3.8),
            "e" => (51_200.0, 1.29),
            "b" => (51_200.0, 2.0),
            other => bail!("Unsupported INOVA audiofilter {other}"),
        };
        let fb = bounded(params, "fb", bandwidth.0 / 256.0, bandwidth.0)?;
        let sw = bounded(
            params,
            "sw",
            10.0,
            system.number("maxsw_loband").unwrap_or(100_000.0),
        )?;
        let gain = integer(params, "gain", 0, 60)? as u16;
        let points = integer(params, "np", 2, 512_000)?;
        ensure!(
            points.is_multiple_of(2),
            "INOVA np must contain real/imaginary pairs"
        );
        let transients = integer(params, "nt", 1, i32::MAX as u32)?;
        let block_size = if params.is_active("bs") {
            integer(params, "bs", 0, 32767)?
        } else {
            0
        };
        let steady_scans = if params.is_active("ss") {
            integer(params, "ss", 0, 32767)?
        } else {
            0
        };
        let blocks_per_fid = if block_size > 0 {
            transients.div_ceil(block_size).max(1)
        } else {
            1
        };
        let buffers = blocks_per_fid
            .checked_mul(elements)
            .and_then(|blocks| blocks.checked_add(1))
            .filter(|&buffers| buffers <= i32::MAX as u32)
            .context("INOVA block count exceeds the firmware limit")?;
        let time = |name| bounded(params, name, 0.0, 8190.0);
        let pulse = |name| bounded(params, name, 0.0, 1_000_000.0).map(|value| value * 1e-6);
        let observe_power = integer(params, "tpwr", 0, 63)? as u16;
        let decoupler_power = integer(params, "dpwr", 0, 63)? as u16;
        let (observe_channel, decoupler_channel) = if observe_on_second { (2, 1) } else { (1, 2) };
        for (channel, name, power) in [
            (observe_channel, "tpwr", observe_power),
            (decoupler_channel, "dpwr", decoupler_power),
        ] {
            require_channel_power(globals, channel, name, power)?;
        }
        let flags = params.text("dm").unwrap_or("n").to_ascii_lowercase();
        let modulation = params.text("dmm").unwrap_or_default().to_ascii_lowercase();
        let compatible = !matches!(params.text("seqfil"), Some("COSY" | "cosy"))
            && observe_low_band
            && standby_high_band
            && params.text("dn") == Some("H1");
        let decoupling = match (flags.as_str(), modulation.as_str()) {
            (flags, "c") if flags.bytes().all(|flag| flag == b'n') => Decoupling::Off,
            ("nny", "c") if compatible => Decoupling::Continuous,
            ("nny", "p" | "ccp") if compatible => Decoupling::Programmed {
                name: params
                    .text("dseq")
                    .context("Missing INOVA decoupling waveform dseq")?
                    .into(),
                frequency: bounded(params, "dmf", 1.0, 99_900.0)?,
                resolution: bounded(params, "dres", 0.7, 90.0)?,
            },
            _ => bail!(
                "Native INOVA acquisition decoupling requires C13 observe, dn='H1', dm='nny', and dmm='c' or programmed 'p'"
            ),
        };
        if !matches!(decoupling, Decoupling::Programmed { .. }) {
            ensure!(
                params.number("dmf") == Some(200.0),
                "Native INOVA uses a 200 Hz modulator setting outside programmed acquisition decoupling"
            );
        }
        let [p1, pw, rof1, rof2] = [pulse("p1")?, pulse("pw")?, pulse("rof1")?, pulse("rof2")?];
        // The original PSG assigns the PTS resolutions in physical RF
        // channel order before applying the experiment's amplifier mapping.
        let (observe_step, decoupler_step) = if observe_on_second {
            ("dof", "tof")
        } else {
            ("tof", "dof")
        };
        Ok(Self {
            points,
            sample_bytes,
            elements,
            transients,
            block_size,
            buffers,
            steady_scans,
            observe: DirectSynthesizer::read(params, system, observe_step, observe, iff)?,
            decoupler: DirectSynthesizer::read(params, system, decoupler_step, decoupler, iff)?,
            observe_low_band,
            observe_on_second,
            standby_high_band,
            observe_power: (observe_power + 16) << 9,
            decoupler_power: (decoupler_power + 16) << 9,
            decoupling,
            gain,
            receiver_gain_bits: receiver_gain_bits(gain),
            receiver_filter: (fb / (bandwidth.0 / 256.0) - 1.0).round() as u16,
            lock: LockCalibration::read(system, globals, lock_table, field)?,
            lock_interlock: match params
                .text("interLocks")
                .and_then(|flags| flags.bytes().next())
            {
                Some(b'n' | b'N') => 0,
                Some(b'y' | b'Y') => 15,
                Some(b'w' | b'W') | None => 14,
                _ => bail!("Unsupported INOVA lock interlock"),
            },
            vt: TemperatureControl::read(params, system, globals)?,
            autogain: !params.is_active("gain"),
            pad: if params.is_active("pad") {
                time("pad")?
            } else {
                0.0
            },
            p1,
            pw,
            rof1,
            rof2,
            acquisition_delay: pulse("alfa")? + 1.0 / (bandwidth.1 * fb) - 1.0e-6,
            dwell: 1.0 / sw,
        })
    }
}

impl LockCalibration {
    fn read(system: &Parameters, globals: &Parameters, table: &str, field: f64) -> Result<Self> {
        let row = table
            .lines()
            .filter_map(|line| {
                let fields: Vec<_> = line.split_ascii_whitespace().collect();
                match fields.as_slice() {
                    [proton, lock_if, sign, reference]
                        if proton.parse::<f64>().ok() == Some(field) =>
                    {
                        Some((
                            lock_if.parse::<f64>().ok()?,
                            *sign,
                            reference.parse::<f64>().ok()?,
                        ))
                    }
                    _ => None,
                }
            })
            .next()
            .context("No entry for h1freq in the INOVA lock-frequency table")?;
        let offset = match row.1 {
            "+" => row.0,
            "-" => -row.0,
            _ => bail!("Invalid INOVA lock-frequency offset sign"),
        };
        let frequency =
            bounded(system, "lockfreq", 1.0, 160.0)? + globals.number("lkof").unwrap_or(0.0) * 1e-6;
        let tuning = (frequency + offset - row.2).abs();
        ensure!(
            tuning.is_finite() && tuning < 40.0,
            "INOVA lock synthesizer frequency is out of range"
        );
        Ok(Self {
            power: integer(globals, "lockpower", 0, 68)? as u16,
            phase: integer(globals, "lockphase", 0, 360)? as u16,
            gain: integer(globals, "lockgain", 0, 48)? as u16,
            z0: bounded(globals, "z0", i16::MIN as f64, i16::MAX as f64)?.round() as i16,
            frequency: (tuning * 16_777_216.0 + 0.5) as u32 / 40,
        })
    }
}

fn require_channel_power(globals: &Parameters, channel: u16, name: &str, power: u16) -> Result<()> {
    let limit_name = format!("maxattench{channel}");
    if globals.is_active(&limit_name) {
        let limit = globals
            .number(&limit_name)
            .with_context(|| format!("Invalid {limit_name} calibration"))?;
        ensure!(
            limit.is_finite() && f64::from(power) <= limit,
            "{name}={power} exceeds the active {limit_name}={limit} limit on physical RF channel {channel}"
        );
    }
    Ok(())
}

// Apply the INOVA probe model from miscfuncs.c across scans, using the
// shortest programmed recovery and the native acquisition decoupler limit.
fn check_cw_power(power: u16, on: f64, off: f64, scans: u64) -> Result<()> {
    ensure!(
        power <= 49,
        "INOVA acquisition decoupler power exceeds 49 dB"
    );
    let watts = 2.0 * 10_f64.powf((f64::from(power) - 47.0) / 10.0);
    let attenuation = |duration: f64| 10_f64.powf(-duration / 10.0);
    let steps = (on / 0.2).floor();
    let tail = on - steps * 0.2;
    let per_step = attenuation(0.2);
    let added =
        watts * (0.2 * (1.0 - per_step.powf(steps)) / (1.0 - per_step) * attenuation(tail) + tail);
    let ln_decay = -(on + off) * std::f64::consts::LN_10 / 10.0;
    let energy = added * (ln_decay * scans as f64).exp_m1() / ln_decay.exp_m1();
    ensure!(
        energy <= 15.0,
        "INOVA probe power limit exceeded at dpwr={power} for {on:.4} s per scan"
    );
    Ok(())
}

// Probe model from miscfuncs.c. An RF event adds energy, and energy
// decays exponentially during both RF events and intervening delays.
fn check_probe_power(power: u16, pulses: &[(f64, f64)]) -> Result<()> {
    let watts = 2.0 * 10_f64.powf((f64::from(power) - 47.0) / 10.0);
    let mut energy = 0.0;
    for &(pulse, recovery) in pulses {
        if pulse < MINIMUM_DELAY {
            continue;
        }
        let mut remaining = pulse;
        while remaining > 0.0 {
            let interval = remaining.min(0.2);
            energy = energy * 10_f64.powf(-interval / 10.0) + interval * watts;
            ensure!(
                energy <= 15.0,
                "INOVA probe power limit exceeded at tpwr={power}"
            );
            remaining -= interval;
        }
        energy *= 10_f64.powf(-recovery / 10.0);
    }
    Ok(())
}

fn receiver_gain_bits(gain: u16) -> u16 {
    let mut remaining = if gain < 18 { gain % 6 } else { gain - 18 };
    let mut bits = 0x3e;
    for (db, mask) in [(14, 2), (14, 4), (8, 8), (4, 16), (2, 32)] {
        if remaining >= db {
            remaining -= db;
            bits &= !mask;
        }
    }
    bits
}

fn require_text(params: &Parameters, name: &str, expected: &str) -> Result<()> {
    ensure!(
        params.text(name) == Some(expected),
        "Native INOVA s2pul currently requires {name}={expected}"
    );
    Ok(())
}

fn bounded(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing or invalid INOVA parameter {name}"))?;
    ensure!(
        (min..=max).contains(&value),
        "INOVA {name} is outside {min} to {max}"
    );
    Ok(value)
}

fn integer(params: &Parameters, name: &str, min: u32, max: u32) -> Result<u32> {
    let value = bounded(params, name, f64::from(min), f64::from(max))?;
    ensure!(value.fract() == 0.0, "INOVA {name} must be a whole number");
    Ok(value as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rf_limits_follow_the_physical_channel_mapping() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let params = Parameters::open(&root.join("13C-cw.par/procpar")).unwrap();
        let system = Parameters::open(&root.join("conpar")).unwrap();
        let mut globals = Parameters::open(&root.join("global")).unwrap();
        let lock = fs::read_to_string(root.join("nuctables/lockfreqtab")).unwrap();
        globals.set("maxattench2", "17".into());
        globals.set_active("maxattench2", true);
        let error = match PsgParameters::read(&params, &system, &globals, &lock, 1) {
            Ok(_) => panic!("An active channel power limit was ignored"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("dpwr=18"));
        assert!(error.to_string().contains("physical RF channel 2"));
        globals.set_active("maxattench2", false);
        assert!(PsgParameters::read(&params, &system, &globals, &lock, 1).is_ok());

        let mut swapped = Parameters::open(&root.join("COSY.par/procpar")).unwrap();
        swapped.set("dn", "C13".into());
        swapped.set("rfband", "cc".into());
        swapped.set("dfrq", "125.7".into());
        globals.set("maxattench2", "1".into());
        globals.set_active("maxattench2", true);
        let error = match PsgParameters::read(&swapped, &system, &globals, &lock, 3) {
            Ok(_) => panic!("The observe-channel limit followed the wrong RF channel"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("tpwr="), "{error:#}");
        assert!(error.to_string().contains("physical RF channel 2"));
    }

    #[test]
    fn s2pul_matches_the_c_psg_byte_for_byte() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let saved = Parameters::open(&root.join("s2pul.par/procpar")).unwrap();
        for (variant, edits) in [
            ("base", &[] as &[(&str, f64)]),
            ("h1-standby", &[("dfrq", 499.7)]),
            (
                "long-delays",
                &[("d1", 4.1), ("d2", 2.6), ("pad", 3.4), ("np", 64.0)],
            ),
            (
                "timings",
                &[
                    ("d1", 1.25),
                    ("d2", 0.0),
                    ("p1", 0.0),
                    ("pw", 11.11),
                    ("rof1", 7.5),
                    ("rof2", 24.875),
                    ("pad", 0.1),
                ],
            ),
            (
                "acq",
                &[
                    ("nt", 24.0),
                    ("np", 2048.0),
                    ("sw", 4777.4),
                    ("ss", 4.0),
                    ("bs", 6.0),
                ],
            ),
            (
                "power",
                &[
                    ("gain", 34.0),
                    ("tpwr", 58.0),
                    ("dpwr", 25.0),
                    ("fb", 4000.0),
                ],
            ),
            (
                "frequency",
                &[
                    ("sfrq", 499.6961869),
                    ("tof", 700.25),
                    ("dfrq", 125.6598603),
                    ("dof", -120.5),
                ],
            ),
            (
                "no-pad",
                &[("pad", 0.0), ("p1", 0.0), ("rof1", 0.0), ("rof2", 0.0)],
            ),
        ] {
            let mut params = saved.clone();
            for (name, value) in edits {
                params.set(name, value.to_string());
                params.set_active(name, saved.is_active(name));
            }
            let output = compile(&params, &root, &root.join("global"), &[])
                .unwrap_or_else(|error| panic!("{variant}: {error:#}"));
            let expected = std::fs::read(root.join(variant).join("run.Code")).unwrap();
            let length = u32::from_le_bytes(expected[..4].try_into().unwrap()) as usize;
            assert_bytes(variant, &expected[8..8 + length], &output.acodes[0]);
            let rtpars = std::fs::read(root.join(variant).join("run.RTpars")).unwrap();
            assert_bytes(variant, &rtpars, &output.rtpars);
            let tables = std::fs::read(root.join("base/run.Tables")).unwrap();
            assert_bytes(variant, &tables[12..], &output.tables.concat());
        }
    }

    #[test]
    fn s2pul_preserves_saved_16_bit_precision() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let mut params = Parameters::open(&root.join("s2pul.par/procpar")).unwrap();
        let original = compile(&params, &root, &root.join("global"), &[]).unwrap();
        params.set("dp", "n".into());
        let short = compile(&params, &root, &root.join("global"), &[]).unwrap();
        assert_eq!(original.acodes, short.acodes);
        assert_bytes(
            "16-bit",
            &std::fs::read(root.join("16-bit/run.RTpars")).unwrap(),
            &short.rtpars,
        );
    }

    #[test]
    fn s2pul_keeps_the_saved_d2_array_in_firmware_order() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let params = Parameters::open(&root.join("d2-array.par/procpar")).unwrap();
        let result = compile(&params, &root, &root.join("global"), &[]).unwrap();
        let files = root.join("d2-array");
        let expected = std::fs::read(files.join("run.Code")).unwrap();
        assert_eq!(result.acodes.len(), 2);
        let mut offset = 0;
        for code in &result.acodes {
            let len = u32::from_le_bytes(expected[offset..offset + 4].try_into().unwrap()) as usize;
            let start = offset + 8;
            assert_bytes("d2 array", &expected[start..start + len], code);
            offset = start + len;
        }
        assert_bytes(
            "d2 array",
            &std::fs::read(files.join("run.RTpars")).unwrap(),
            &result.rtpars,
        );
    }

    #[test]
    fn oxford_vt_setup_and_regulation_wait_match_the_reference() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let reference = root.join("vt-oxford");
        let parameters = Parameters::open(&reference.join("procpar")).unwrap();
        let pulse = PsgParameters::read(
            &parameters,
            &Parameters::open(&reference.join("conpar")).unwrap(),
            &Parameters::open(&root.join("global")).unwrap(),
            &fs::read_to_string(root.join("nuctables/lockfreqtab")).unwrap(),
            1,
        )
        .unwrap()
        .compile(
            &Sequence::S2pul,
            &parameters,
            &array_delays(&parameters, &Sequence::S2pul).unwrap(),
            &root,
        )
        .unwrap();
        let code = fs::read(reference.join("run.Code")).unwrap();
        let len = u32::from_le_bytes(code[..4].try_into().unwrap()) as usize;
        assert_bytes("Oxford VT A-code", &code[8..8 + len], &pulse.acodes[0]);
        assert_bytes(
            "Oxford VT RTpars",
            &fs::read(reference.join("run.RTpars")).unwrap(),
            &pulse.rtpars,
        );
    }

    #[test]
    fn c13_direct_excitation_matches_the_inova_low_band_reference() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let directory = root.join("13C-direct.par");
        let params = Parameters::open(&directory.join("procpar")).unwrap();
        let pulse = compile(&params, &root, &root.join("global"), &[]).unwrap();
        let code = fs::read(directory.join("run.Code")).unwrap();
        let len = u32::from_le_bytes(code[..4].try_into().unwrap()) as usize;
        assert_bytes("13C A-code", &code[8..8 + len], &pulse.acodes[0]);
        assert_bytes(
            "13C RTpars",
            &fs::read(directory.join("run.RTpars")).unwrap(),
            &pulse.rtpars,
        );
        let tables = fs::read(directory.join("run.Tables")).unwrap();
        assert_bytes("13C firmware tables", &tables[12..], &pulse.tables.concat());
    }

    #[test]
    fn saved_mas_spin_stays_under_the_external_controller() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let directory = root.join("13C-direct.par");
        let mut params = Parameters::open(&directory.join("procpar")).unwrap();
        let mut globals = Parameters::open(&root.join("global")).unwrap();
        let system = Parameters::open(&root.join("conpar")).unwrap();
        let lock_table = fs::read_to_string(root.join("nuctables/lockfreqtab")).unwrap();
        let plain = PsgParameters::read(&params, &system, &globals, &lock_table, 1)
            .unwrap()
            .compile(
                &Sequence::S2pul,
                &params,
                &array_delays(&params, &Sequence::S2pul).unwrap(),
                &root,
            )
            .unwrap();
        params.set("spin", "6000".into());
        assert!(PsgParameters::read(&params, &system, &globals, &lock_table, 1).is_err());
        globals.set("spintype", "mas".into());
        let mas = PsgParameters::read(&params, &system, &globals, &lock_table, 1)
            .unwrap()
            .compile(
                &Sequence::S2pul,
                &params,
                &array_delays(&params, &Sequence::S2pul).unwrap(),
                &root,
            )
            .unwrap();
        assert_eq!(plain.acodes, mas.acodes);
    }

    #[test]
    fn cosy_matches_the_reference_across_the_indirect_dimension() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        for name in ["COSY.par", "COSY-gradient.par"] {
            compare_cosy(&root, &root.join(name));
        }
    }

    fn compare_cosy(root: &Path, directory: &Path) {
        let parameters = Parameters::open(&directory.join("procpar")).unwrap();
        let pulse = compile(&parameters, root, &root.join("global"), &[]).unwrap();
        let expected = fs::read(directory.join("run.Code")).unwrap();
        let mut offset = 0;
        assert_eq!(pulse.acodes.len(), 3);
        for (increment, acode) in pulse.acodes.iter().enumerate() {
            let length =
                u32::from_le_bytes(expected[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 8;
            assert_bytes(
                &format!("COSY increment {}", increment + 1),
                &expected[offset..offset + length],
                acode,
            );
            offset += length;
        }
        assert_bytes(
            "COSY RTpars",
            &fs::read(directory.join("run.RTpars")).unwrap(),
            &pulse.rtpars,
        );
        let expected = fs::read(directory.join("run.Tables")).unwrap();
        assert_bytes(
            "COSY firmware tables",
            &expected[12..],
            &pulse.tables.concat(),
        );
    }

    fn assert_bytes(variant: &str, expected: &[u8], actual: &[u8]) {
        let offset = expected
            .iter()
            .zip(actual)
            .position(|(want, got)| want != got);
        assert!(
            offset.is_none() && expected.len() == actual.len(),
            "{variant}: first different byte {offset:?}, expected length {}, actual length {}{}",
            expected.len(),
            actual.len(),
            offset
                .map(|index| format!(
                    " (expected {:02x}, actual {:02x})",
                    expected[index], actual[index]
                ))
                .unwrap_or_default()
        );
    }
}
