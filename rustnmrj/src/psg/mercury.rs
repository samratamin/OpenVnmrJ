// Portions derived from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// SPDX-License-Identifier: Apache-2.0
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

//! Mercury 300 MHz analog RF and receiver instructions from kpsg.

use super::{CompiledPulse, bounded, integer, require_channel_power};
use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};

pub(crate) mod acqproc;

const APBCOUT: u16 = 30;
const AP_EVENT: u16 = 450;
const AP_WRITE: u16 = 0xba00;
const AP_SELECT: u16 = 0xaa00;
const AP_DATA: u16 = 0x9a00;
const LOW_RF: u8 = 0;
const HIGH_RF: u8 = 0x18;
const J_BOARD: u8 = 0x20;
const GROUP_DELAY: u16 = 0x4000;
const MASK_HSL: u16 = 12;
const UNMASK_HSL: u16 = 13;
const RECEIVER: u16 = 2;
const HIGH_GATE: u16 = 0x80;
const LOW_GATE: u16 = 0x10;
const SET_PHASE: u16 = 51;
const ZERO: u16 = 18;
const RECEIVER_PHASE: u16 = 6;
const V1: u16 = 22;
const V2: u16 = 23;
const V4: u16 = 25;
const V10: u16 = 31;
const SITE_H1_MHZ: f64 = 300.0;

#[derive(Clone, Copy)]
enum Sequence {
    S2pul,
    Cosy {
        multiplier: f64,
        sw1: f64,
        increments: u16,
    },
}

impl Sequence {
    fn read(params: &Parameters) -> Result<Self> {
        let array = params.text("array").unwrap_or_default().trim();
        match params.text("seqfil") {
            Some("s2pul") => {
                ensure!(
                    array.is_empty()
                        && ["ni", "arraydim", "acqcycles"]
                            .iter()
                            .all(|name| params.number(name).unwrap_or(1.0) <= 1.0),
                    "Mercury s2pul requires one FID"
                );
                Ok(Self::S2pul)
            }
            Some("COSY" | "cosy") => {
                let increments = super::indirect_points(params)? as u16;
                ensure!(
                    matches!(array, "" | "d2")
                        && params
                            .values("d2")
                            .is_some_and(|values| values.len() == 1
                                || values.len() == usize::from(increments)),
                    "Mercury COSY requires a single d2 axis"
                );
                ensure!(
                    params.number("phase").unwrap_or(1.0) == 1.0,
                    "Mercury COSY requires absolute-value phase=1"
                );
                for name in ["sspul", "satmode", "wet"] {
                    ensure!(
                        params.text(name).is_none_or(|flags| flags
                            .bytes()
                            .all(|flag| matches!(flag, b'n' | b'N'))),
                        "Native Mercury COSY requires {name} off"
                    );
                }
                Ok(Self::Cosy {
                    multiplier: bounded(params, "cmult", 0.01, 2.0)?,
                    sw1: bounded(params, "sw1", 1.0, 100_000.0)?,
                    increments,
                })
            }
            _ => bail!("Native Mercury PSG supports s2pul and absolute-value COSY"),
        }
    }

    fn tppi_phase(self, d2: f64) -> u16 {
        match self {
            Self::S2pul => 0,
            Self::Cosy { sw1, .. } => (2 * (((d2 * sw1 + 0.5) as u32) % 2)) as u16,
        }
    }

    fn elements(self) -> u16 {
        match self {
            Self::S2pul => 1,
            Self::Cosy { increments, .. } => increments,
        }
    }
}

struct Scan {
    sequence: Sequence,
    points: u32,
    transients: u32,
    block: u16,
    gain: u16,
    autogain: Option<[u16; 3]>,
    lock_interlock: Option<u16>,
    vt_interlock: u16,
    lock_power: u16,
    lock_gain: u16,
    z0: i16,
    observe: f64,
    standby: f64,
    observe_low: bool,
    observe_power: u16,
    standby_power: u16,
    observe_fine: u16,
    standby_fine: u16,
    sw: f64,
    fb: f64,
    modulation: f64,
    pad: f64,
    relay_delay: f64,
    d1: f64,
    d2: f64,
    p1: f64,
    pw: f64,
    rof1: f64,
    rof2: f64,
    alfa: f64,
    vt_cutoff: u16,
}

pub(super) fn compile(
    params: &Parameters,
    system: &Parameters,
    globals: &Parameters,
) -> Result<CompiledPulse> {
    let scan = Scan::read(params, system, globals)?;
    Ok(scan.emit())
}

impl Scan {
    fn read(params: &Parameters, system: &Parameters, globals: &Parameters) -> Result<Self> {
        let sequence = Sequence::read(params)?;
        for name in [
            "Console",
            "rftype",
            "amptype",
            "rfwg",
            "gradtype",
            "h1freq",
            "apinterface",
            "numrfch",
            "fifolpsize",
            "vttype",
            "numrcvrs",
            "iffreq",
            "fattn",
            "cattn",
        ] {
            if let Some(values) = globals.values(name) {
                let compatible = system.values(name).is_some_and(|configured| {
                    if globals.is_string(name) || system.is_string(name) {
                        globals.is_string(name) == system.is_string(name) && values == configured
                    } else {
                        values.len() == configured.len()
                            && values.iter().zip(configured).all(|(left, right)| {
                                left.parse::<f64>()
                                    .ok()
                                    .zip(right.parse::<f64>().ok())
                                    .is_some_and(|(left, right)| left == right)
                            })
                    }
                });
                ensure!(
                    compatible,
                    "Mercury global {name} conflicts with the calibrated site conpar"
                );
            }
        }
        for (name, value) in [
            ("rftype", "cc"),
            ("amptype", "aa"),
            ("rfwg", "nn"),
            ("gradtype", "nnc"),
        ] {
            ensure!(
                system.text(name) == Some(value),
                "Mercury native PSG needs {name}='{value}'"
            );
        }
        for (name, value) in [
            ("h1freq", SITE_H1_MHZ),
            ("apinterface", 2.0),
            ("numrfch", 2.0),
            ("fifolpsize", 63.0),
            ("vttype", 0.0),
        ] {
            ensure!(
                system.number(name) == Some(value),
                "Mercury native PSG needs {name}={value}"
            );
        }
        ensure!(
            system
                .text("Console")
                .is_some_and(|name| name.to_ascii_lowercase().starts_with("merc"))
                && system
                    .values("fattn")
                    .is_some_and(|values| values == ["0", "0"])
                && system.number("numrcvrs").unwrap_or(1.0) == 1.0
                && globals.text("homdec").or_else(|| system.text("homdec")) == Some("y"),
            "Mercury native PSG requires the validated Mercury analog attenuators and single receiver"
        );
        for (name, value) in [("dmm", "c"), ("cp", "y"), ("il", "n"), ("homo", "n")] {
            ensure!(
                params.text(name) == Some(value),
                "Mercury native PSG needs {name}='{value}'"
            );
        }
        ensure!(
            matches!(params.text("dp"), Some("y" | "n")),
            "Mercury native PSG requires a saved dp flag"
        );
        let observe = bounded(params, "sfrq", 73.0, 303.0)?;
        let standby = bounded(params, "dfrq", 73.0, 303.0)?;
        // kpsg/meat.c selects the RF path by the frequency relative to
        // xltype. The saved rfband letters do not select an analog board.
        let observe_low = (2.0 * observe).trunc() < SITE_H1_MHZ;
        let standby_low = (2.0 * standby).trunc() < SITE_H1_MHZ;
        let high = |frequency| (297.0..=303.0).contains(&frequency);
        let low = |frequency| (73.0..=78.0).contains(&frequency);
        let calibrated_route = match (
            observe_low,
            standby_low,
            params.text("tn"),
            params.text("dn"),
        ) {
            (false, true, Some("H1"), Some("H1" | "C13")) => high(observe) && low(standby),
            (true, false, Some("C13"), Some("H1")) => low(observe) && high(standby),
            _ => false,
        };
        ensure!(
            calibrated_route,
            "Mercury PSG requires calibrated high/low H1 observe or low/high C13 observe with H1 in standby"
        );
        for name in ["dm", "hs", "alock", "wshim", "load"] {
            ensure!(
                params
                    .text(name)
                    .is_none_or(|value| value.bytes().all(|flag| matches!(flag, b'n' | b'N'))),
                "Mercury native PSG requires {name} off"
            );
        }
        ensure!(
            ["ni2", "ni3", "nf", "oversamp"]
                .iter()
                .all(|name| params.number(name).unwrap_or(1.0) <= 1.0)
                && params.number("ss").unwrap_or(0.0) == 0.0
                && !params.is_active("spin")
                && !params.is_active("temp")
                && !globals.is_active("loc")
                && globals.text("dsp").is_none_or(|setting| setting == "n")
                && globals.text("auto").is_none_or(|setting| setting == "n"),
            "Mercury native PSG requires single-receiver runs with manual sample handling"
        );
        let interlocks = params.text("interLocks").unwrap_or_default().as_bytes();
        let interlock = |index| match interlocks.get(index).map(u8::to_ascii_lowercase) {
            Some(b'n') => Ok(None),
            Some(b'y') => Ok(Some(15)),
            Some(b'w') | None => Ok(Some(14)),
            _ => anyhow::bail!("Unknown Mercury interlock setting"),
        };
        let autogain = if params.is_active("gain") {
            None
        } else {
            let (minimum, maximum) = params
                .bounds("gain", system)
                .ok_or_else(|| anyhow::anyhow!("Missing Mercury autogain range"))?;
            let step = params
                .step("gain", system)
                .ok_or_else(|| anyhow::anyhow!("Missing Mercury autogain step"))?;
            ensure!(
                minimum >= 0.0 && maximum <= 60.0 && step >= 1.0 && step <= maximum - minimum,
                "Mercury autogain values are outside the receiver range"
            );
            Some([maximum as u16, minimum as u16, step as u16])
        };
        let sw = bounded(params, "sw", 1_000.0, 50_000.0)?;
        let points = integer(params, "np", 256, 128_000)?;
        ensure!(
            points.is_multiple_of(2),
            "Mercury np must contain real/imaginary pairs"
        );
        let observe_power = integer(params, "tpwr", 0, 63)? as u16;
        require_channel_power(globals, 1, "tpwr", observe_power)?;
        let standby_power = integer(params, "dpwr", 0, 63)? as u16;
        let site_power = globals
            .values("parmax")
            .or_else(|| system.values("parmax"))
            .and_then(|values| values.get(8))
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|maximum| maximum.is_finite() && *maximum >= 0.0)
            .context("Missing or invalid Mercury parmax[9] standby power limit")?;
        ensure!(
            f64::from(standby_power) <= site_power,
            "Mercury dpwr exceeds the site maximum"
        );
        let d1 = bounded(params, "d1", 0.0, 16.0)?;
        let d2 = bounded(params, "d2", 0.0, 16.0)?;
        let pw = bounded(params, "pw", 0.3, 100.0)? * 1e-6;
        let p1 = match sequence {
            Sequence::S2pul => bounded(params, "p1", 0.0, 100.0)? * 1e-6,
            Sequence::Cosy {
                multiplier,
                sw1,
                increments,
            } => {
                ensure!(
                    d2 + f64::from(increments - 1) / sw1 <= 16.0,
                    "Mercury COSY indirect delay exceeds the timer range"
                );
                ensure!(
                    pw * multiplier <= 100e-6,
                    "Mercury COSY mixing pulse exceeds the calibrated width"
                );
                pw * multiplier
            }
        };
        ensure!(
            d1 + d2 >= 9.0 * (p1 + pw),
            "Mercury PSG exceeds 10% transmit duty cycle"
        );
        let duration = |name| bounded(params, name, 0.0, 16.0);
        let fine = |name, fallback| {
            if params.values(name).is_some() {
                integer(params, name, 0, 255)
            } else if params.values(fallback).is_some() {
                integer(params, fallback, 0, 255)
            } else {
                Ok(255)
            }
            .map(|power| power as u16)
        };
        let transients = integer(params, "nt", 1, i32::MAX as u32)?;
        let block = if params.is_active("bs") {
            integer(params, "bs", 0, 32767)? as u16
        } else {
            0
        };
        let uploads = if block == 0 {
            1
        } else {
            transients.div_ceil(u32::from(block))
        };
        ensure!(
            uploads
                .checked_mul(u32::from(sequence.elements()))
                .is_some_and(|buffers| buffers < u32::MAX),
            "Mercury acquisition exceeds the firmware buffer count"
        );
        Ok(Self {
            sequence,
            points,
            transients,
            block,
            gain: integer(params, "gain", 0, 60)? as u16,
            autogain,
            lock_interlock: interlock(0)?,
            vt_interlock: interlock(2)?.unwrap_or(0),
            lock_power: integer(globals, "lockpower", 0, 48)? as u16,
            lock_gain: integer(globals, "lockgain", 0, 39)? as u16,
            z0: bounded(globals, "z0", i16::MIN as f64, i16::MAX as f64)?.round() as i16,
            observe,
            standby,
            observe_low,
            observe_power,
            standby_power,
            observe_fine: fine("tpwrm", "tpwrf")?,
            standby_fine: fine("dpwrm", "dpwrf")?,
            sw,
            fb: bounded(params, "fb", 1_000.0, 25_000.0)?,
            modulation: bounded(params, "dmf", 1.0, 100_000.0)?,
            pad: if params.is_active("pad") {
                duration("pad")?
            } else {
                0.0
            },
            relay_delay: duration("dod")?,
            d1,
            d2,
            p1,
            pw,
            rof1: bounded(params, "rof1", 0.2, 20_000.0)? * 1e-6,
            rof2: bounded(params, "rof2", 0.2, 20_000.0)? * 1e-6,
            alfa: bounded(params, "alfa", 0.0, 20_000.0)? * 1e-6,
            vt_cutoff: (bounded(params, "vtc", 0.0, 255.0)? * 10.0).round() as u16,
        })
    }

    fn emit(&self) -> CompiledPulse {
        let count = self.sequence.elements();
        let mut acodes = Vec::with_capacity(usize::from(count));
        let mut d2 = self.d2;
        let mut high_tuning = 0;
        for element in 1..=count {
            let (code, tuning) = self.emit_element(element, d2);
            acodes.push(code);
            high_tuning = tuning;
            if let Sequence::Cosy { sw1, .. } = self.sequence {
                d2 += 1.0 / sw1;
            }
        }
        let mut phase_tables = [(0x60, 0x20, 0x40, HIGH_RF), (0x0c, 0x04, 0x08, LOW_RF)];
        if self.observe_low {
            phase_tables.swap(0, 1);
        }
        let tables = phase_tables
            .into_iter()
            .map(|(mask, p90, p180, select)| {
                [
                    10,
                    4,
                    1,
                    0,
                    mask,
                    p90,
                    p180,
                    mask,
                    0,
                    0,
                    0x100,
                    u32::from(select) | 0xa00,
                    high_tuning,
                ]
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect()
            })
            .collect();
        CompiledPulse {
            acodes,
            rtpars: self.real_time_table(),
            tables,
            waveform: None,
        }
    }

    fn emit_element(&self, element: u16, d2: f64) -> (Vec<u8>, u32) {
        let mut code = Code::new();
        let high_tuning = self.initialize(&mut code, element, d2);
        let dwell = ((1.0 / self.sw) * 10_000_000.0 - 2.0).round() as u16;
        if element == 1 {
            code.emit(201, &[20, 18, 56]);
            code.emit(300, &[48, 18, 10, 19, 59, 18, 56, 127]);
            code.emit(301, &[48, 41, 19, 59, 18, 49, 18]);
            code.acquire(256, dwell);
            code.emit(302, &[18, 10, 19, 59, 18, 56]);
            code.emit(307, &[]);
            code.emit(309, &[]);
        }
        let fid_start = code.address();
        code.emit(300, &[0, 9, 10, 1, 2, 7, 8, 58]);
        code.emit(201, &[20, 2, 59]);
        let transient = code.address();
        code.emit(221, &[43, 19, 0, 7]);
        code.emit(201, &[22, 3, RECEIVER_PHASE]);
        code.emit(301, &[0, 41, 1, 2, 7, 49, 4]);
        code.emit(221, &[7, 18, 0, 23]);
        code.emit(221, &[73, 18, 0, 17]);
        code.emit(202, &[34, 2, 7, 56]);
        code.emit(224, &[56, 18, 0, 5]);
        code.emit(83, &[49]);
        code.ap(&clear_dds());
        code.ap(&rf_mode(
            self.transmitter_mode() | if self.observe_low { 0x80 } else { 0x40 },
        ));
        if let Sequence::Cosy { .. } = self.sequence {
            code.phase_table(&[0, 0, 1, 1, 2, 2, 3, 3], V1);
            code.phase_table(&[0, 1, 3, 0, 2, 3, 1, 2], V2);
            code.phase_table(&[0, 2, 1, 3, 2, 0, 3, 1], RECEIVER_PHASE);
            code.emit(202, &[30, V1, V10, V1]);
            code.emit(202, &[30, RECEIVER_PHASE, V10, RECEIVER_PHASE]);
            code.emit(201, &[20, V1, V4]);
        }
        code.ap(&self.modulator());
        code.ap(&rf_mode(
            self.transmitter_mode() | if self.observe_low { 0x80 } else { 0x40 },
        ));
        code.delay(2e-6);
        code.transmit_off();
        match self.sequence {
            Sequence::S2pul => {
                code.delay(self.d1);
                code.transmit_off();
                code.pulse(self.p1, ZERO, self.rof1, self.rof2, self.observe_low);
                code.delay(d2);
                code.transmit_off();
                code.pulse(
                    self.pw,
                    RECEIVER_PHASE,
                    self.rof1,
                    self.rof2,
                    self.observe_low,
                );
            }
            Sequence::Cosy { .. } => {
                code.delay(50e-6);
                code.delay(self.d1);
                code.transmit_off();
                code.pulse(self.pw, V1, self.rof1, self.rof1, self.observe_low);
                code.delay(d2);
                code.pulse(self.p1, V2, self.rof1, self.rof2, self.observe_low);
                code.transmit_off();
            }
        }
        code.ap(&rf_mode(self.transmitter_mode()));
        code.receiver_on();
        code.emit(SET_PHASE, &[1 + u16::from(self.observe_low), 0, 3, ZERO]);
        code.delay(self.alfa + 1.0 / (2.0 * self.fb));
        code.receiver_on();
        code.emit(44, &[RECEIVER_PHASE, 49]);
        code.acquire(self.points, dwell);
        code.emit(302, &[9, 10, 1, 2, 7, 8]);
        code.emit(200, &[2, 3]);
        code.emit(202, &[34, 3, 1, 3]);
        code.emit(231, &[2, 1, 0, transient]);
        code.emit(200, &[2, 4]);
        code.emit(304, &[57, 45]);
        code.emit(232, &[57, 18, 0, fid_start]);
        if element == self.sequence.elements() {
            code.emit(306, &[101]);
        }
        code.emit(303, &[53, 8, 1, 2]);
        code.patch_fid_start(fid_start);
        (
            code.words.into_iter().flat_map(u16::to_be_bytes).collect(),
            high_tuning,
        )
    }

    fn initialize(&self, code: &mut Code, element: u16, d2: f64) -> u32 {
        let first = element == 1;
        let nt = split(self.transients);
        let mut rtinit = vec![
            0, 0, 54, 0, 0, 55, 0, element, 4, 0, 0, 2, 0, 0, 9, 0, 0, 3, 0, 0, 15, nt[0], nt[1], 1,
        ];
        if !first || self.autogain.is_none() {
            rtinit.extend([0, self.gain, 47]);
        }
        rtinit.extend([0, 0, 8, 0, 0, 5]);
        if matches!(self.sequence, Sequence::Cosy { .. }) {
            rtinit.extend([0, self.sequence.tppi_phase(d2), V10]);
        }
        code.emit(203, &rtinit);
        if first {
            let skip_init = code.address();
            code.emit(232, &[60, 18, 0, 0]);
            code.emit(93, &[1, 0]);
            code.emit(91, &[0, 0]);
            code.emit(90, &[41, 0, 46, 0]);
            code.emit(92, &[0, 51, 9]);
            code.emit(405, &[self.lock_power]);
            code.emit(406, &[self.lock_gain]);
            code.emit(414, &[9, self.z0 as u16]);
            code.words[usize::from(skip_init) + 5] = code.address();
        }

        let (ap, high_tuning) = self.analog_setup();
        code.ap(&ap);
        code.ap(&clear_dds());
        code.ap(&self.modulator());
        code.ap(&rf_mode(self.transmitter_mode()));
        code.delay(2e-6);
        code.transmit_off();
        code.receiver_on();
        code.emit(11, &[0, 0]);
        code.emit(18, &[0, 0]);
        code.emit(70, &[0x0a28, if self.observe_low { 0 } else { 0x11 }, 47]);
        if first {
            code.emit(500, &[0, 440, 30000, self.vt_cutoff, self.vt_interlock]);
        }
        code.delay(self.relay_delay);
        if first {
            if self.pad >= 1e-7 {
                let mut pad = vec![2, AP_EVENT];
                let delay = timer(self.pad);
                pad.push(delay.len() as u16);
                pad.extend(delay);
                code.emit(17, &pad);
            }
            code.defer_fid_start(413, &[2, 0, 1, 0, 0, 1, 0, 41, 68, 48], 4);
            if let Some([maximum, minimum, step]) = self.autogain {
                code.defer_fid_start(
                    76,
                    &[1, 0, 41, 0xa28, 0, 47, maximum, minimum, step, 16, 0],
                    10,
                );
            }
        } else {
            code.defer_fid_start(413, &[2, 0, 0, 0, 0, 1, 0, 41, 68, 48], 4);
        }
        if let Some(lock) = self.lock_interlock {
            code.emit(416, &[lock]);
        }
        if first {
            code.defer_fid_start(232, &[60, 18, 0, 0], 3);
            code.emit(201, &[20, 19, 60]);
            code.receiver_on();
            code.receiver_on();
        }
        high_tuning
    }

    fn analog_setup(&self) -> (Vec<u16>, u32) {
        let filter = if self.fb > 3570.0 {
            137.5 - 262_500.0 / self.fb
        } else {
            87.5 - 87_500.0 / self.fb
        };
        let filter = ((filter as i32 + 1).clamp(0, 127)) as u8;
        let mut ap = Vec::new();
        register(&mut ap, 0x28, 0, filter);
        register(&mut ap, 0x28, 1, filter);
        let high_tuning = if self.observe_low {
            set_carrier(&mut ap, false, self.observe);
            analog_power(&mut ap, LOW_RF, self.observe_power, self.observe_fine);
            let tuning = set_carrier(&mut ap, true, self.standby);
            analog_power(&mut ap, HIGH_RF, self.standby_power, self.standby_fine);
            ap.extend(rf_mode(1));
            tuning
        } else {
            let tuning = set_carrier(&mut ap, true, self.observe);
            set_carrier(&mut ap, false, self.observe / 3.1);
            analog_power(&mut ap, HIGH_RF, self.observe_power, self.observe_fine);
            set_carrier(&mut ap, false, self.standby);
            analog_power(&mut ap, LOW_RF, self.standby_power, self.standby_fine);
            ap.extend(rf_mode(4));
            tuning
        };
        (ap, high_tuning)
    }

    fn transmitter_mode(&self) -> u8 {
        if self.observe_low { 1 } else { 6 }
    }

    fn modulator(&self) -> Vec<u16> {
        let [low, mid, high, _] = ((self.modulation / (78_125.0 / 16_384.0)) as u32).to_le_bytes();
        let mut words = Vec::new();
        for (reg, value) in [
            (0x22, low),
            (0x20, mid),
            (0x24, high),
            (0x10, if self.observe_low { 0x48 } else { 0x40 }),
        ] {
            register(&mut words, J_BOARD, reg, value);
        }
        words
    }

    fn real_time_table(&self) -> Vec<u8> {
        let mut slots = [0_u32; 76];
        let blocks = if self.block == 0 {
            1
        } else {
            self.transients.div_ceil(u32::from(self.block))
        };
        let elements = u32::from(self.sequence.elements());
        let buffers = blocks * elements + 1;
        for (index, value) in [
            (0, 74),
            (1, 0x00aa_aaaa),
            (2, self.points),
            (3, self.transients),
            (6, 1),
            (9, u32::from(self.block)),
            (21, 1),
            (22, 2),
            (23, 3),
            (
                usize::from(V10) + 2,
                u32::from(self.sequence.tppi_phase(self.d2)),
            ),
            (43, 4),
            (44, elements),
            (46, 58),
            (48, buffers),
            (49, u32::from(self.gain)),
            (50, 256),
            (53, 0x0015_0000),
            (60, 127),
        ] {
            slots[index] = value;
        }
        slots.into_iter().flat_map(u32::to_be_bytes).collect()
    }
}

struct Code {
    words: Vec<u16>,
    fid_start_operands: Vec<usize>,
}

impl Code {
    fn new() -> Self {
        Self {
            words: vec![21839],
            fid_start_operands: Vec::new(),
        }
    }

    fn address(&self) -> u16 {
        self.words.len() as u16
    }

    fn emit(&mut self, opcode: u16, operands: &[u16]) {
        self.words.extend([opcode, operands.len() as u16]);
        self.words.extend(operands);
    }

    fn defer_fid_start(&mut self, opcode: u16, operands: &[u16], index: usize) {
        self.fid_start_operands.push(self.words.len() + 2 + index);
        self.emit(opcode, operands);
    }

    fn patch_fid_start(&mut self, start: u16) {
        for address in self.fid_start_operands.drain(..) {
            self.words[address] = start;
        }
    }

    fn ap(&mut self, words: &[u16]) {
        let mut operands = vec![words.len() as u16];
        operands.extend(words);
        self.emit(APBCOUT, &operands);
    }

    fn delay(&mut self, duration: f64) {
        if duration >= 1e-7 {
            self.emit(AP_EVENT, &timer(duration));
        }
    }

    fn transmit_off(&mut self) {
        self.emit(UNMASK_HSL, &[0, HIGH_GATE]);
        self.emit(UNMASK_HSL, &[0, LOW_GATE]);
    }

    fn receiver_on(&mut self) {
        self.emit(UNMASK_HSL, &[0, RECEIVER]);
        self.delay(2e-7);
    }

    fn pulse(&mut self, width: f64, phase: u16, before: f64, after: f64, low_band: bool) {
        if width <= 0.0 {
            return;
        }
        let (width, after) = if width >= 3e-7 {
            (width - 1e-7, after + 1e-7)
        } else {
            (width, after)
        };
        let (phase_mask, gate) = if low_band {
            (0x0c, LOW_GATE)
        } else {
            (0x60, HIGH_GATE)
        };
        self.emit(UNMASK_HSL, &[0, phase_mask]);
        self.emit(SET_PHASE, &[1 + u16::from(low_band), 0, 3, phase]);
        self.emit(MASK_HSL, &[0, RECEIVER]);
        self.delay(before);
        self.emit(MASK_HSL, &[0, gate]);
        self.delay(width);
        self.emit(UNMASK_HSL, &[0, gate]);
        self.delay(after);
        self.receiver_on();
    }

    fn phase_table(&mut self, phases: &[u16; 8], target: u16) {
        let location = self.address() + 2;
        let mut operands = vec![8, 0, 1, 0];
        operands.extend(phases);
        self.emit(114, &operands);
        self.emit(115, &[location, 2, target]);
    }

    fn acquire(&mut self, points: u32, dwell: u16) {
        let [high, low] = split(points);
        self.emit(40, &[2, high, low, dwell, 0]);
    }
}

fn split(value: u32) -> [u16; 2] {
    [(value >> 16) as u16, value as u16]
}

fn timer(duration: f64) -> Vec<u16> {
    let mut remaining = duration.max(2e-7);
    let mut words = vec![0];
    if remaining > 1.6e-3 {
        remaining -= 2e-7;
        let milliseconds = remaining * 1e3;
        words.push((milliseconds - 1.0) as u16 | GROUP_DELAY);
        remaining = (milliseconds - milliseconds.trunc()) / 1e3;
    }
    if remaining > 1.5e-7 {
        words.push(((remaining - 2e-7) * 1e7 + 0.50000001) as u16);
    }
    words[0] = (words.len() - 1) as u16;
    words
}

fn register(words: &mut Vec<u16>, select: u8, register: u8, value: u8) {
    words.extend([
        AP_SELECT | u16::from(select),
        AP_WRITE | u16::from(register),
        AP_DATA | u16::from(value),
    ]);
}

fn set_carrier(words: &mut Vec<u16>, high_band: bool, frequency: f64) -> u32 {
    let mut best = (f64::INFINITY, 0, 0);
    let range = if high_band { 86_u16..=310 } else { 29..=110 };
    for r in (9..=16).rev() {
        for v in range.clone().rev() {
            let distance = (20.0 * f64::from(v) / f64::from(r) - frequency - 10.65).abs();
            if distance < best.0 {
                best = (distance, r, v);
            }
        }
    }
    let (_, r, v) = best;
    let address = if high_band {
        register(words, 0x10, 0x80, (v / 10 - 1) as u8);
        register(words, 0x10, 0x10, ((r - 1) * 16 + v % 10) as u8);
        register(words, 0x10, 0x50, 0);
        HIGH_RF
    } else {
        register(words, 0x10, 0x22, (v + 127) as u8);
        register(words, 0x10, 0x2e, ((r - 1) * 16) as u8);
        register(words, 0x10, 0x20, 0);
        words.extend([AP_SELECT | 0x12, AP_WRITE | u16::from(frequency >= 100.0)]);
        LOW_RF
    };
    let offset = (20.0 * f64::from(v) / f64::from(r) - frequency) * 1e6;
    let tuning = (offset * (1_073_741_824.0 / 10e6)) as i32;
    for (reg, value) in [(0x0a, 0x8f), (0x08, 0)] {
        register(words, address, reg, value);
    }
    for (reg, value) in (0..8).zip(tuning.to_le_bytes().into_iter().chain([0; 4])) {
        register(words, address, reg, value);
    }
    for (reg, value) in [(0x1a, 0xaf), (0x18, 0x0a)] {
        register(words, address, reg, value);
    }
    for (reg, value) in (0x10..0x18).zip(tuning.to_le_bytes().into_iter().chain([0; 4])) {
        register(words, address, reg, value);
    }
    for reg in [0x1e, 0x0e] {
        register(words, address, reg, 0);
    }
    tuning as u32
}

fn clear_dds() -> Vec<u16> {
    let mut words = Vec::new();
    for reg in 0x14..=0x17 {
        register(&mut words, HIGH_RF, reg, 0);
    }
    for select in [HIGH_RF, LOW_RF, 0x50] {
        for reg in [0x0c, 0x1c, 0x1e, 0x0e] {
            register(&mut words, select, reg, 0);
        }
    }
    words
}

fn rf_mode(value: u8) -> [u16; 3] {
    [
        AP_SELECT | u16::from(J_BOARD),
        AP_WRITE | 0x50,
        AP_DATA | u16::from(value),
    ]
}

fn analog_power(words: &mut Vec<u16>, address: u8, power: u16, fine: u16) {
    const LINEAR: [u16; 48] = [
        1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 11, 12, 14, 16, 17, 20, 22,
        25, 28, 31, 35, 39, 44, 49, 56, 62, 70, 79, 89, 100, 112, 126, 142, 160, 180, 202, 227,
        255,
    ];
    let (linear, pads) = if address == HIGH_RF {
        let coarse = power + 15;
        let steps = coarse.saturating_sub(48).div_ceil(10);
        (coarse - 10 * steps, !(8 >> steps) & 0xf)
    } else {
        let coarse = power + 5;
        if coarse > 47 {
            (coarse - 20, 1)
        } else {
            (coarse, 0)
        }
    };
    let base = LINEAR[usize::from(linear - 1)];
    let level = base - (255 - fine) * base / 255;
    register(words, address, 0x50, level as u8);
    words.push(AP_DATA | pads);
}

#[cfg(test)]
mod legacy_code_tests {
    use super::*;
    use crate::instrument::acqproc::CodeBlock;

    #[test]
    fn original_mercury_generations_share_the_calibrated_analog_setup_words() -> Result<()> {
        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury");
        let site = fixtures.join("native");
        let system = Parameters::open(&site.join("conpar"))?;
        let global = Parameters::open(&site.join("global"))?;
        type AnalogFixture = (
            &'static str,
            &'static [(&'static str, &'static str)],
            &'static [u8],
        );
        let cases: [AnalogFixture; 3] = [
            (
                "base",
                &[],
                include_bytes!("../../tests/fixtures/mercury/acqproc/baseline.Code"),
            ),
            (
                "base",
                &[
                    ("tpwr", "31"),
                    ("tpwrm", "197"),
                    ("dpwr", "26"),
                    ("dpwrm", "202"),
                    ("sfrq", "299.8023"),
                    ("dfrq", "75.638"),
                    ("fb", "6500"),
                ],
                include_bytes!("../../tests/fixtures/mercury/acqproc/shifted-h1.Code"),
            ),
            (
                "carbon-direct",
                &[
                    ("tpwr", "28"),
                    ("tpwrm", "180"),
                    ("dpwr", "29"),
                    ("dpwrm", "200"),
                    ("sfrq", "75.7812"),
                    ("dfrq", "299.7721"),
                    ("fb", "20000"),
                ],
                include_bytes!("../../tests/fixtures/mercury/acqproc/carbon.Code"),
            ),
        ];
        for (archive, overrides, code) in cases {
            let mut current = Parameters::open(&site.join(format!("{archive}.par/procpar")))?;
            current.set_active("spin", false);
            for (name, value) in [("p1", "3"), ("pw", "7"), ("d2", "0.003")]
                .into_iter()
                .chain(overrides.iter().copied())
            {
                current.set(name, value.to_owned());
            }
            let scan = Scan::read(&current, &system, &global)?;
            let (setup, _frequency) = scan.analog_setup();
            let original = CodeBlock::read_legacy_linux(code)?;
            let words: Vec<_> = original
                .instructions()
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_be_bytes)
                .collect();
            let start = 3;
            assert_eq!(words[start], 6); // APBOUT
            let count = usize::from(words[start + 1]) + 1;
            let expected = &words[start + 2..start + 2 + count];
            let first_diff = setup
                .iter()
                .zip(expected)
                .position(|(left, right)| left != right);
            assert_eq!(setup.len(), expected.len(), "{archive}");
            if let Some(index) = first_diff {
                panic!(
                    "{archive}: analog AP word {index}: native {:#06x}, original {:#06x}",
                    setup[index], expected[index]
                );
            }
        }
        let current = Parameters::open(&site.join("base.par/procpar"))?;
        for (key, value) in [("rftype", "fc"), ("fattn", "256")] {
            let mut conflicting = global.clone();
            conflicting.set(key, value.to_owned());
            let error = Scan::read(&current, &system, &conflicting).err().unwrap();
            assert!(format!("{error:#}").contains(&format!("Mercury global {key} conflicts")));
        }
        Ok(())
    }
}
