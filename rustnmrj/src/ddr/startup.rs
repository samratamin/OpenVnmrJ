// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Native startup for the standard 400-MR with two VARDDS RF controllers,
// one DDR receiver and the z-only PFG. See nvpsg/Console.cpp, ACode32.h,
// MasterController.cpp, RFController.cpp and DDRController.cpp.
use super::{CLOCK, ConsoleId, DLOAD, DURATION, Fifo, Record, Scan, delay_ticks};
use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};
use std::{fs, path::Path};

const SYNC: u32 = 0xacd0_0004;
const MSYNC: u32 = 0xacd0_0207;
pub(super) const FRTINIT: u32 = 0xacd0_0068;
const IL_MODE: u32 = 0xacd0_00cf;
const SETVT: u32 = 0xacd0_01fa;
const WAIT4VT: u32 = 0xacd0_01fb;
const TINFO: u32 = 0xacd0_0134;
const TEMPCOMP: u32 = 0xacd0_013b;
const AMPTBLS: u32 = 0xacd0_013a;
const SAFESTATE: u32 = 0xacd0_000c;
const AUX: u32 = 0xa400_0000;
const INITDDR: u32 = 0xacd0_00d2;
const NEXTSCANDDR: u32 = 0xacd0_00d4;
const SETACQ_DDR: u32 = 0xacd0_00d3;
const MIN_DELAY: u64 = 4;
const TUNING_WORDS: usize = 19;
pub(super) const OFFSET_TICKS: u64 = TUNING_WORDS as u64 * MIN_DELAY;
const RF_REGISTER_DEFAULTS: [u32; 3] = [0x1800_ffff, 0x1400_0000, 0x1000_0000];

pub(super) struct Startup {
    pub points: u32,
    pub receiver: Receiver,
    second_receiver: Option<Receiver>,
    pub pad: u64,
    pub channels: Vec<Rf>,
    pub(super) system: Parameters,
    lock: [u32; 8],
    vt: [u32; 5],
    vt_wait: Option<u32>,
    tune: [u32; 4],
    lock_interlock: u32,
    probe_interlock: u32,
    gain: u32,
    second_gain: u32,
    shared_rf: bool,
    pub rectangular_gradient: bool,
    pub mas_spinner: bool,
}

impl Startup {
    pub fn read(
        params: &Parameters,
        runtime: &Path,
        site_globals: &Parameters,
        status_decoupling: bool,
        quadrupolar: bool,
        custom_adc: bool,
        console_id: ConsoleId,
    ) -> Result<Self> {
        let conpar = runtime.join("conpar");
        let system = Parameters::open(&conpar)
            .with_context(|| format!("Read the 400-MR conpar at {}", conpar.display()))?;

        let (rf, receivers) = (system.number("numrfch"), system.number("numrcvrs"));
        let requires_third_channel = matches!(
            params.text("seqfil"),
            Some(
                "trapdorycpx"
                    | "decorcptan2d"
                    | "dcptan"
                    | "redor1onepul"
                    | "redor1tancp"
                    | "redor2onepul"
                    | "redor2tancp"
                    | "ineptxyonepul"
                    | "ineptxyrefonepul"
                    | "ineptxytancp"
                    | "ineptxyreftancp"
                    | "jmasnca2d"
                    | "jmasnco2d"
                    | "fsredor"
            )
        ) || params
            .text("seqfil")
            .is_some_and(super::indirect_volume::is_volume_contact);
        let dual_sequence = matches!(
            params.text("seqfil"),
            Some("onepulxyr" | "tancpxyr" | "hetcorlgcp2dxyr")
        );
        let paired = dual_sequence
            && console_id == ConsoleId::Mr
            && rf == Some(3.0)
            && receivers == Some(2.0)
            && params.text("rfchannel") == Some("132")
            && params.text("rcvrs") == Some("yy")
            && params.text("tn") == Some("C13")
            && params.text("dn") == Some("N15")
            && params.text("dn2") == Some("H1")
            && params
                .text("dm2")
                .is_some_and(|flags| flags.bytes().all(|flag| flag == b'n'));
        ensure!(
            !dual_sequence || paired,
            "400-MR {} requires receivers on RF1 C13 and RF3 N15, with proton decoupling on RF2",
            params.text("seqfil").unwrap_or_default()
        );
        let third_channel_solids = matches!(
            params.text("seqfil"),
            Some(
                "trapdorycpx"
                    | "onepuldec2"
                    | "tancpxdec2"
                    | "decorcptan2d"
                    | "dcptan"
                    | "redor1onepul"
                    | "redor1tancp"
                    | "redor2onepul"
                    | "redor2tancp"
                    | "ineptxyonepul"
                    | "ineptxyrefonepul"
                    | "ineptxytancp"
                    | "ineptxyreftancp"
                    | "jmasnca2d"
                    | "jmasnco2d"
                    | "fsredor"
                    | "pboxonepul"
            )
        ) || params
            .text("seqfil")
            .is_some_and(super::indirect_volume::is_volume_contact);
        let mapping = (params.text("tn"), params.text("dn"));
        let third = rf == Some(3.0)
            && console_id == ConsoleId::Mr
            && params.text("rfchannel") == Some("123")
            && ((params.text("seqfil") == Some("s2pul") && mapping == (Some("H1"), Some("C13")))
                || ((third_channel_solids || custom_adc) && mapping == (Some("C13"), Some("H1"))))
            && params.text("dn2") == Some("N15")
            && params.text("dm2").is_some_and(|flags| {
                flags.bytes().all(|flag| flag == b'n') || custom_adc && flags == "nny"
            });
        let display_setting = |number: Option<f64>| {
            number.map_or_else(|| "missing or invalid".into(), |value| value.to_string())
        };
        ensure!(
            paired || (rf == Some(2.0) || third) && receivers == Some(1.0),
            "400-MR conpar at {} has numrfch={} and numrcvrs={}. Use a supported two-transmitter profile or a validated three-transmitter receiver route.",
            conpar.display(),
            display_setting(rf),
            display_setting(receivers)
        );
        ensure!(
            !requires_third_channel || third,
            "{} requires the three-transmitter RF1 C13 / RF2 H1 / RF3 N15 400-MR profile",
            params.text("seqfil").unwrap_or_default()
        );
        let site = Site {
            system: &system,
            globals: site_globals,
        };
        if third || paired {
            ensure!(
                (if paired {
                    site.text("rcvrstype") == Some("m")
                } else {
                    site.text("rcvrstype")
                        .is_none_or(|value| value.starts_with('s'))
                }) && site
                    .text("imgwlock")
                    .is_none_or(|value| !value.is_empty() && !value.starts_with('y')),
                "Three-transmitter 400-MR requires the standard receiver type for its route and the standard lock route"
            );
            ensure!(
                ["presig", "hblock"].into_iter().all(|name| params
                    .text(name)
                    .is_none_or(|value| !value.starts_with('h')))
                    && params
                        .text("volumercv")
                        .is_none_or(|value| value.is_empty() || value.starts_with('y')),
                "Three-transmitter 400-MR requires the standard pre-signal and receiver routing"
            );
            ensure!(
                params.text("ampmode").is_none_or(|mode| mode.len() >= 2),
                "Three-transmitter 400-MR ampmode must define RF1 and RF2 when present"
            );
            for name in ["probeConnect", "preAmpConfig"] {
                ensure!(
                    site.text(name).is_none_or(|value| value.trim().is_empty()),
                    "Three-transmitter 400-MR site has an unverified {name} routing override"
                );
            }
            ensure!(
                site.text("rfGroupMap")
                    .is_none_or(|value| value.trim().bytes().all(|byte| byte == b'0')),
                "Three-transmitter 400-MR site has an unverified rfGroupMap override"
            );
        }
        let family_name = system
            .text("consoletype")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let family_matches = match console_id {
            ConsoleId::Mr | ConsoleId::MrDd2 => {
                matches!(family_name.as_str(), "400-mr" | "400-mr dd2" | "400-mr_dd2")
            }
            ConsoleId::Vnmrs | ConsoleId::Dd2 => matches!(
                family_name.as_str(),
                "vnmrs" | "dd2" | "vnmrs dd2" | "vnmrs/dd2" | "vnmrsdd2"
            ),
        };
        let transmitter_codes = if third || paired { "ddd" } else { "dd" };
        let amplifier_codes = if third || paired { "aaa" } else { "aa" };
        let synthesizers = if third || paired { 3 } else { 2 };
        ensure!(
            family_matches
                && system.number("h1freq") == Some(400.0)
                && system.number("rfinterface") == Some(1.0)
                && system.text("rftype") == Some(transmitter_codes)
                && system.text("amptype") == Some(amplifier_codes)
                && system.text("gradtype") == Some("nnl")
                && system
                    .values("ptsval")
                    .is_some_and(|values| values.len() >= synthesizers
                        && values[..synthesizers].iter().all(|value| value == "600")),
            "Native console ID {} requires matching conpar, the supported RF and DDR topology and the standard z-only PFG",
            console_id as i16
        );
        ensure!(
            (paired
                || (third || params.text("rfchannel").is_none_or(|v| v == "12"))
                    && params.text("rcvrs").is_none_or(|v| v == "y"))
                && params.text("il").is_none_or(|v| v == "n")
                && params
                    .text("hs")
                    .is_none_or(|v| v.bytes().all(|x| x == b'n'))
                && params
                    .text("dm")
                    .is_none_or(|v| v.bytes().all(|x| x == b'n')
                        || status_decoupling && matches!(v, "nny" | "nns" | "nna"))
                && params.text("dp") == Some("y")
                && params.text("load").is_none_or(|v| v == "n")
                && params.text("wshim").is_none_or(|v| v == "n")
                && params.text("alock").is_none_or(|v| v == "n")
                && params.text("homo").is_none_or(|v| v == "n")
                && [
                    "ct", "celem", "ss", "ss2", "ni3", "loc", "psi", "phi", "theta"
                ]
                .into_iter()
                .all(|name| params.number(name).unwrap_or_default() == 0.0)
                && (params.number("ni2").unwrap_or_default() == 0.0
                    || params
                        .text("seqfil")
                        .is_some_and(super::indirect_volume::is_volume_contact))
                && (!params.is_active("spin") || params.number("spin") == Some(0.0))
                && site.number("loc").unwrap_or_default() == 0.0,
            "400-MR startup supports fresh float data with no shim, sample, spin or interleave changes"
        );
        ensure!(
            site.text("blankmode")
                .is_none_or(|mode| !mode.starts_with('u'))
                && site.text("PDDacquire").is_none_or(|mode| mode == "u")
                && site.text("hdwshim").is_none_or(|mode| mode == "n")
                && site
                    .text("hipwrampenable")
                    .is_none_or(|mode| mode.bytes().all(|v| v == b'n'))
                && site.text("pfgon").is_none_or(|mode| mode == "nny")
                && site.text("gradcorr").is_none_or(|mode| mode == "n")
                && params
                    .text("veripulse_gradcorr")
                    .is_none_or(|mode| mode == "n")
                && params.text("volumexmt").is_none_or(|mode| mode == "n")
                && params.text("volumercv").is_none_or(|mode| mode == "y")
                && params.text("rollcall").is_none()
                && params
                    .text("go_Options")
                    .is_none_or(|flags| flags.is_empty() || flags == "debug"),
            "The installation requests an unsupported 400-MR amplifier, PFG or automation mode"
        );
        let user_amptables =
            directories::UserDirs::new().map(|user| user.home_dir().join("vnmrsys/amptables"));
        let has_amp_tables = std::iter::once(runtime.join("amptables"))
            .chain(user_amptables)
            .any(|root| {
                ["rf1", "rf2", "rf3"][..synthesizers]
                    .iter()
                    .any(|channel| root.join(channel).is_dir())
            });
        ensure!(
            !has_amp_tables || (site.disabled("amptables") && site.disabled("pwrtables")),
            "This 400-MR uses measured amplifier correction tables. Native startup requires the original RF correction for those tables"
        );

        let points = integral(params, "np", 2, 8 * 1024 * 1024)?;
        ensure!(
            points.is_multiple_of(2),
            "400-MR acquisition requires an even np"
        );
        let observe = params.text("tn").context("Missing observe nucleus tn")?;
        let decouple = params.text("dn").context("Missing decoupler nucleus dn")?;
        ensure!(
            paired
                || matches!((observe, decouple), ("H1", "H1" | "C13") | ("C13", "H1"))
                || quadrupolar && decouple == "H1" && quadrupolar_frequency(observe).is_some()
                || super::solids::inverse_trapdor(params),
            "Unsupported 400-MR observe and decoupler nuclei {observe}/{decouple}"
        );
        let channels = if paired {
            vec![
                Rf::read(params, &site, 0, 0, "C13", true, console_id)?,
                Rf::read(params, &site, 1, 2, "H1", false, console_id)?,
                Rf::read(params, &site, 2, 1, "N15", true, console_id)?,
            ]
        } else {
            let mut channels = vec![
                Rf::read(params, &site, 0, 0, observe, true, console_id)?,
                Rf::read(params, &site, 1, 1, decouple, false, console_id)?,
            ];
            if third {
                channels.push(Rf::read(params, &site, 2, 2, "N15", false, console_id)?);
            }
            channels
        };
        let shared_rf = channels[1].high_amp;
        let gain = integral(params, "gain", 0, 60)?;
        ensure!(gain.is_multiple_of(2), "400-MR receiver gain must be even");
        let second_gain = if paired && params.is_active("gain2") {
            integral(params, "gain2", 0, 60)?
        } else {
            gain
        };
        ensure!(
            second_gain.is_multiple_of(2),
            "400-MR second receiver gain must be even"
        );
        let pad = if params.is_active("pad") {
            delay_ticks(bounded(params, "pad", 0.0, 600.0)?)
        } else {
            0
        };
        let interlocks = params.text("interLocks").unwrap_or_default().as_bytes();
        let vt_interlock = match interlocks.get(2) {
            Some(b'n' | b'N') => 0,
            Some(b'y' | b'Y') => 15,
            _ => 14,
        };
        let lock_interlock = match interlocks.first() {
            Some(b'y' | b'Y') => 15,
            Some(b'w' | b'W') => 14,
            _ => 0,
        };
        let probe_interlock = match params.text("pin") {
            Some("n") => 0,
            Some("w") => 14,
            Some("y") | None => 15,
            _ => bail!("Unsupported 400-MR probe interlock pin"),
        };
        let vt_type = site.range("vttype", 0.0, 2.0)?;
        ensure!(
            matches!(vt_type, 0.0 | 2.0),
            "400-MR startup supports no VT or Highland VT"
        );
        let temperature_active = params.is_active("temp");
        let vt = [
            vt_type as u32,
            if site
                .text("masvt")
                .is_some_and(|value| value.eq_ignore_ascii_case("y"))
            {
                171
            } else {
                440
            },
            if temperature_active {
                (10.0 * bounded(params, "temp", -150.0, 150.0)?).round() as i32 as u32
            } else {
                30_000
            },
            (10.0 * bounded(params, "vtc", 0.0, 150.0)?).round() as u32,
            vt_interlock,
        ];
        let vt_wait = if temperature_active && vt_type == 2.0 {
            Some(integral(params, "vtwait", 0, 3600)?)
        } else {
            None
        };
        let spinner = match site.text("spintype") {
            None | Some("liquids") => 1,
            Some("tach") => 2,
            Some("mas") => 3,
            Some("nano") => 4,
            Some("none") => 0,
            _ => bail!("Unsupported 400-MR spinner type"),
        };
        let flow_range = site.number("vtflowrange").unwrap_or(25.0);
        ensure!(
            (25.0..=50.0).contains(&flow_range),
            "Invalid 400-MR VT flow range"
        );
        let tune = [
            site.word_or("liqbear", 0xa000, 0xffff)?,
            site.word_or("vtairflow", 10, 50)? * 25 / flow_range.round() as u32,
            site.word_or(
                "vtairlimits",
                if matches!(spinner, 2 | 3) {
                    0x200
                } else if flow_range < 30.0 {
                    0x307
                } else {
                    0x201
                },
                0xffff,
            )?,
            spinner,
        ];
        let lock = site.lock(runtime, params)?;
        let receiver = Receiver::read(params, &site, points, custom_adc, 0, paired)?;
        let second_receiver = paired
            .then(|| Receiver::read(params, &site, points, custom_adc, 1, true))
            .transpose()?;
        Ok(Self {
            points,
            receiver,
            second_receiver,
            pad,
            channels,
            lock,
            vt,
            vt_wait,
            tune,
            lock_interlock,
            probe_interlock,
            gain,
            second_gain,
            shared_rf,
            mas_spinner: spinner == 3,
            rectangular_gradient: site.text("gradientdisable").is_none_or(|v| v != "y")
                && site.text("gradientshaping").is_none_or(|v| v != "y")
                && params.number("gradalt").is_none_or(|v| v == 1.0),
            system,
        })
    }

    pub fn initialize(&self, node: &str, scan: Scan, elements: u32) -> Result<Record> {
        let mut fifo = Fifo {
            code: sync(node).to_vec(),
            ..Fifo::default()
        };
        fifo.code.extend([FRTINIT, 0, 76]);
        if node == "master1" {
            let controllers = if self.is_paired() {
                b"rf1 rf2 rf3 ddr1 ddr2 pfg1 \0".as_slice()
            } else if self.channels.len() == 3 {
                b"rf1 rf2 rf3 ddr1 pfg1 \0\0".as_slice()
            } else {
                b"rf1 rf2 ddr1 pfg1 \0\0".as_slice()
            };
            fifo.code.extend([
                0xacd0_0136,
                0,
                0,
                0xacd0_0208,
                (controllers.len() / 4) as u32,
            ]);
            for chunk in controllers.as_chunks::<4>().0 {
                fifo.code.push(u32::from_be_bytes(*chunk));
            }
            fifo.code.extend([
                DLOAD,
                4,
                0x0800_0000,
                DURATION | 4,
                AUX | 1,
                AUX | 0x301,
                0xacd0_0190,
            ]);
            fifo.code.extend(self.lock);
            // MasterController::TINFO carries a mixer-band word for each
            // logical RF channel before the shared tune and spinner settings.
            fifo.code.extend([TINFO, self.channels.len() as u32]);
            fifo.code.extend(
                self.channels
                    .iter()
                    .map(|channel| u32::from(channel.frequency_base <= 405.0)),
            );
            fifo.code.extend(self.tune);
            fifo.code.extend([0xacd0_0135, self.probe_interlock]);
        }
        fifo.code.push(SETVT);
        fifo.code.extend(self.vt);
        wait_segment(node, &mut fifo);
        if let Some(wait) = self.vt_wait {
            for policy in [0, self.vt[4]] {
                fifo.code.extend([WAIT4VT, policy, wait]);
                wait_segment(node, &mut fifo);
            }
        }
        match node {
            "master1" => {
                // MasterController::setRTGain and TR_INTERCONNECT::packOutputBuffer.
                if self.is_paired() {
                    fifo.code.extend([
                        0xacd0_0193,
                        (self.gain << 16) | 13,
                        0x1055,
                        0x1800 | (self.gain / 2),
                        0x2040 | (self.second_gain / 2),
                        0x2800,
                        0x3000,
                        0x4000,
                        0x5800,
                        0x6000,
                        0x7000,
                        0x0800_1000,
                        0x0800_1800,
                        0x0800_2000,
                        0x0800_5800,
                    ]);
                } else {
                    fifo.code.extend([
                        0xacd0_0193,
                        (self.gain << 16) | 10,
                        0x1011,
                        0x1800 | (self.gain / 2),
                        0x2000,
                        0x2800,
                        0x3000,
                        0x4000,
                        0x5800,
                        0x6000,
                        0x7000,
                        0x0800_1000,
                    ]);
                }
                fifo.code.extend([
                    DLOAD,
                    6,
                    AUX | 0x41e,
                    0x0800_0000,
                    AUX | 0x500,
                    DURATION | 4,
                    AUX | 0x600,
                    DURATION | 4,
                    0xacd0_01fe,
                    self.lock_interlock,
                ]);
            }
            "rf1" | "rf2" | "rf3" => {
                let index = (node.as_bytes()[2] - b'1') as usize;
                self.channels[index].initialize(index == 0, self.shared_rf, &mut fifo);
            }
            "pfg1" => fifo.code.extend([
                0xacd0_0155,
                4,
                0xacd0_0156,
                0x0800_0000,
                0xacd0_0156,
                0x0c00_0000,
                0xacd0_0156,
                0x1000_0000,
                DLOAD,
                4,
                0x1400_4000,
                0x1800_4000,
                0x1c00_4000,
                DURATION | 240,
                0xacd0_0186,
                0,
                0xffff_0000,
                0,
                0xffff_0000,
                0,
                0,
                0,
                0,
                0x0001_0000,
            ]),
            "ddr1" | "ddr2" => {
                self.receiver_for(node)
                    .initialize(scan, self.points, elements, &mut fifo)
            }
            "lock1" => {}
            _ => bail!("Unsupported 400-MR controller {node}"),
        }
        fifo.code.extend([IL_MODE, 0, super::NEXTCODESET]);
        Ok(Record::from_words(2, 0, fifo.code))
    }

    pub fn low_core(&self, scan: Scan, increments: u32, initial_phase: &[(usize, u32)]) -> Record {
        // nvpsg/lc.h. Acqparams has 93 words, followed by the autodata
        // structure initialized with the original acquisition sentinels.
        let mut words = vec![0; 104];
        for (index, value) in [
            (0, self.points * self.receiver.traces.per_block),
            (1, scan.nt),
            (10, 12),
            (11, 93),
            (12, 4),
            (14, scan.active_bs),
            (18, scan.phase_cycle),
            (23, increments - 1),
            (27, 1),
            (28, 2),
            (29, 3),
            (94, 0x21839),
            (95, 0x21839),
            (97, 0x21839),
            (99, 0x21839),
            (100, 0x21839),
            (101, 0x21839),
            (102, 0x21832),
            (103, 0x21833),
        ] {
            words[index] = value;
        }
        for &(index, value) in initial_phase {
            words[index] = value;
        }
        Record::from_words(1, 0, words)
    }

    pub(super) fn tuning_mixer_bit(&self, channel: usize) -> u32 {
        if self.channels[channel].mixer_high {
            0x40
        } else {
            0
        }
    }

    pub(super) fn receiver_for(&self, node: &str) -> &Receiver {
        if node == "ddr2" {
            self.second_receiver
                .as_ref()
                .expect("Validated second DDR route")
        } else {
            &self.receiver
        }
    }

    pub(super) fn coarse_parameters(&self) -> [&'static str; 3] {
        if self.is_paired() {
            ["tpwr", "dpwr2", "dpwr"]
        } else {
            ["tpwr", "dpwr", "dpwr2"]
        }
    }

    pub(super) fn is_paired(&self) -> bool {
        self.second_receiver.is_some()
    }

    pub fn is_shared_rf(&self) -> bool {
        self.shared_rf
    }
}

pub(super) fn sync(node: &str) -> &'static [u32] {
    if node == "master1" {
        &[MSYNC, 320, 0]
    } else {
        &[SYNC, 320]
    }
}

fn wait_segment(node: &str, fifo: &mut Fifo) {
    if node != "lock1" {
        fifo.code.extend([DLOAD, 1, DURATION | 8_000_000]);
    }
}

struct Site<'a> {
    system: &'a Parameters,
    globals: &'a Parameters,
}

impl Site<'_> {
    fn text(&self, name: &str) -> Option<&str> {
        self.globals.text(name).or_else(|| self.system.text(name))
    }

    fn number(&self, name: &str) -> Option<f64> {
        self.globals
            .number(name)
            .or_else(|| self.system.number(name))
    }

    fn disabled(&self, name: &str) -> bool {
        self.globals
            .values(name)
            .is_some_and(|_| !self.globals.is_active(name))
            || self.number(name) == Some(0.0)
    }

    fn range(&self, name: &str, min: f64, max: f64) -> Result<f64> {
        let value = self
            .number(name)
            .with_context(|| format!("Missing 400-MR site parameter {name}"))?;
        ensure!(
            (min..=max).contains(&value),
            "400-MR site {name}={value} is outside {min}–{max}"
        );
        Ok(value)
    }

    fn word_or(&self, name: &str, default: u32, max: u32) -> Result<u32> {
        self.number(name).map_or(Ok(default), |value| {
            ensure!(
                (0.0..=f64::from(max)).contains(&value),
                "400-MR site {name}={value} is outside the controller range"
            );
            Ok(value.round() as u32)
        })
    }

    fn lock(&self, runtime: &Path, params: &Parameters) -> Result<[u32; 8]> {
        let source = fs::read_to_string(runtime.join("nuctables/lockfreqtab"))
            .context("Read 400-MR nuctables/lockfreqtab")?;
        let [_, intermediate, sign, reference, ..] = source
            .lines()
            .map(|line| {
                line.split('#')
                    .next()
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .collect::<Vec<_>>()
            })
            .find(|fields| fields.first() == Some(&"400"))
            .context("No 400 MHz lock frequency table entry")?[..]
        else {
            bail!("Incomplete 400 MHz lock frequency table entry");
        };
        let intermediate: f64 = intermediate.parse()?;
        let reference: f64 = reference.parse()?;
        ensure!(
            intermediate.is_finite() && reference.is_finite(),
            "Invalid 400-MR lock frequency table"
        );
        let frequency = self.range("lockfreq", 60.0, 63.0)?;
        let frequency = match sign {
            "+" => frequency + intermediate,
            "-" => frequency - intermediate,
            _ => bail!("Invalid 400-MR lock mixing direction"),
        };
        let [high, low] = double((frequency - reference).abs());
        let time_constant = |name, default: u32| {
            params
                .number(name)
                .or_else(|| self.number(name))
                .map_or(default, |value| {
                    let rounded = value.round() as u32;
                    if (1..=4).contains(&rounded) {
                        rounded
                    } else {
                        default
                    }
                })
        };
        let fast = time_constant("locktc", 1) - 1;
        let slow = time_constant("lockacqtc", 4) - 1;
        let shimset = self.range("shimset", 1.0, 27.0)?;
        Ok([
            shimset as u32,
            self.range("z0", -0x80_0000 as f64, 0x7f_ffff as f64)?
                .round() as i32 as u32,
            self.range("lockgain", 0.0, 70.0)?.round() as u32,
            self.range("lockpower", 0.0, 63.0)?.round() as u32,
            self.range("lockphase", 0.0, 360.0)?.round() as u32,
            high,
            low,
            0xa500_0000 | slow << 16 | fast << 8 | slow,
        ])
    }
}

pub(super) struct Rf {
    index: usize,
    fine: u32,
    gate: u32,
    flags: u32,
    mixer_high: bool,
    high_amp: bool,
    tune_power: u32,
    temperature_compensation: u32,
    attenuator: u32,
    max_power: f64,
    console_id: ConsoleId,
    tuning: [u32; TUNING_WORDS],
    frequency_base: f64,
    band: [f64; 2],
    system_if: f64,
}

impl Rf {
    fn read(
        params: &Parameters,
        site: &Site<'_>,
        index: usize,
        logical: usize,
        nucleus: &str,
        observe: bool,
        console_id: ConsoleId,
    ) -> Result<Self> {
        let [freq, offset, power, fine, legacy_fine, tune] = match logical {
            0 => ["sfrq", "tof", "tpwr", "tpwrf", "tpwrm", "tupwr"],
            1 => ["dfrq", "dof", "dpwr", "dpwrf", "dpwrm", "dutupwr"],
            _ => ["dfrq2", "dof2", "dpwr2", "dpwrf2", "dpwrm2", "dpwrt2"],
        };
        let parked = !observe
            && params.text("tn") == Some("H1")
            && params
                .number(freq)
                .is_some_and(|frequency| (98.0..=103.0).contains(&frequency));
        let (low, high) = if nucleus == "H1" && !parked {
            (395.0, 405.0)
        } else if let Some(nominal) = if index == 2 && nucleus == "N15" {
            Some(40.5434)
        } else {
            quadrupolar_frequency(nucleus)
        } {
            (nominal * 0.9875, nominal * 1.0125)
        } else {
            (98.0, 103.0)
        };
        let frequency = bounded(params, freq, low, high)?;
        let offset = params.number(offset).unwrap_or(0.0);
        ensure!(
            offset.abs() <= 200_000.0,
            "400-MR {nucleus} offset is outside the supported band"
        );
        let frequency_base = frequency - offset / 1e6;
        let minimum = minimum_power(console_id);
        let coarse = bounded(params, power, minimum, 63.0)?;
        let limit_name = format!("maxattench{}", index + 1);
        let mut limit: f64 = 63.0;
        let saved = params
            .number(&limit_name)
            .filter(|_| params.is_active(&limit_name));
        for value in site.number(&limit_name).into_iter().chain(saved) {
            ensure!(
                (minimum..=63.0).contains(&value),
                "Invalid {limit_name} RF power limit"
            );
            limit = limit.min(value);
        }
        ensure!(
            coarse <= limit,
            "400-MR {power}={coarse} exceeds {limit_name}={limit}"
        );
        let fine = params
            .number(fine)
            .or_else(|| params.number(legacy_fine))
            .unwrap_or(4095.0);
        ensure!(
            (0.0..=4095.0).contains(&fine),
            "Invalid 400-MR {power} fine power"
        );
        let fine = (fine * (65535.0 / 4095.0)) as u32;
        let mixer_high = frequency_base > 150.0;
        let high_amp = frequency_base > site.number("amphbmin").unwrap_or(310.0);
        // NVPSG treats the terminator of a two-character value as pulse mode
        // for RF3. The all-default string is used only when ampmode is missing.
        let mode = match params.text("ampmode") {
            Some(modes) if index == 2 && modes.len() == 2 => b'p',
            Some(modes) => modes.as_bytes().get(index).copied().unwrap_or(b'd'),
            None => b'd',
        };
        ensure!(
            matches!(mode, b'd' | b'c' | b'p' | b'i'),
            "Unsupported 400-MR amplifier mode on RF{}",
            index + 1
        );
        let cw = mode == b'c' || !observe && matches!(mode, b'd' | b'i');
        let flags = if cw { 0x80 } else { 0 };
        let mask = if observe { 0xf6 } else { 0xf7 };
        let gate = 0x0800_0000
            | mask << 12
            | 0x10
            | if mixer_high { 0x40 } else { 0 }
            | if observe { 0 } else { 1 }
            | if !observe && cw { 0x20 } else { 0 }
            | flags;
        let temperature_compensation = match site.text("rftempcomp") {
            Some("y") => 1,
            Some("c") => 2,
            _ => 0,
        };
        let tune_power = params
            .number(tune)
            .map_or(u32::MAX, |power| power as i32 as u32);
        let system_if = site.range("iffreq", 20.0, 20.0)?;
        Ok(Self {
            index,
            fine: 0x1c00_0000 | fine,
            gate,
            flags,
            mixer_high,
            high_amp,
            tune_power,
            temperature_compensation,
            attenuator: AUX | 0x600 | attenuation_code(coarse, console_id),
            max_power: limit,
            console_id,
            tuning: tuning(frequency_base + offset / 1e6 + system_if)?,
            frequency_base,
            band: [low, high],
            system_if,
        })
    }

    pub(super) fn offset_words(&self, offset: f64) -> Result<[u32; TUNING_WORDS]> {
        let actual = self.frequency_base + offset / 1e6;
        ensure!(
            offset.abs() <= 200_000.0 && (self.band[0]..=self.band[1]).contains(&actual),
            "400-MR offset {offset} Hz puts {actual} MHz outside the supported RF profile"
        );
        tuning(actual + self.system_if)
    }

    pub(super) fn initial_fine_word(&self) -> u32 {
        self.fine & 0xffff
    }

    pub fn uses_icat(&self) -> bool {
        self.console_id.uses_icat()
    }

    pub fn coarse_word(&self, power: f64) -> Result<u32> {
        let minimum = minimum_power(self.console_id);
        ensure!(
            (minimum..=self.max_power).contains(&power),
            "400-MR pulse sequence coarse power {power} is outside {minimum} to {}",
            self.max_power
        );
        Ok(AUX | 0x600 | attenuation_code(power, self.console_id))
    }

    pub(super) fn upper_coarse_power(&self, power: f64) -> Result<f64> {
        self.coarse_word(power)?;
        let programmed = if self.uses_icat() {
            63.0 - f64::from(icat_attenuation_index(power)) / 2.0
        } else {
            power.trunc()
        };
        let upper = power.max(programmed);
        ensure!(
            upper <= self.max_power,
            "RF{} coarse power {power} programs {programmed} dB, above the site limit {}",
            self.index + 1,
            self.max_power
        );
        Ok(upper)
    }

    fn initialize(&self, observe: bool, shared: bool, fifo: &mut Fifo) {
        fifo.code
            .extend([TEMPCOMP, self.temperature_compensation, DLOAD, 4, self.fine]);
        fifo.code.extend(RF_REGISTER_DEFAULTS);

        // RFController::initAmpLinearization, the identity-map case. Supply
        // three complete 256-entry maps even when linearization is inactive.
        fifo.code.extend([AMPTBLS, 1, 64, 1]);
        fifo.code.extend(std::iter::repeat_n(0, 256));
        fifo.code.extend(0..256);
        fifo.code.extend(std::iter::repeat_n(0x1_0000, 256));
        let scale = 65534.0 / 65535.0 / 64.0;
        fifo.code
            .extend((1..=64).map(|index| (((f64::from(index) * scale) * 65535.0) as u32) << 16));

        fifo.pending.extend(if observe && shared {
            Some(0x0802_9029)
        } else {
            None
        });
        fifo.pending.extend([self.gate, DURATION | 4]);
        fifo.flush();
        fifo.code.extend([SAFESTATE, self.flags]);
        fifo.pending.extend(self.tuning);
        // The shared low-band receive route uses the RF2 auxiliary state.
        // RF3 is independently routed on this profile.
        fifo.pending.extend([
            self.attenuator,
            AUX | 0x700 | u32::from(self.index == 1 && shared),
        ]);
        fifo.flush();
        fifo.code.extend([
            0xacd0_0137,
            0,
            TINFO,
            u32::from(self.high_amp),
            u32::from(self.mixer_high),
            self.tune_power,
            DLOAD,
            1,
            DURATION | 4,
        ]);
    }

    pub fn increment(&self, fifo: &mut Fifo) {
        fifo.pending.extend([DURATION | 13, self.fine]);
        fifo.pending.extend(RF_REGISTER_DEFAULTS);
        fifo.pending.extend([self.gate, DURATION | 4]);
        fifo.pending.extend(self.tuning);
        fifo.pending
            .extend([self.attenuator, DURATION | 4, DURATION | 223]);
    }

    pub fn default_gate(&self) -> u32 {
        self.gate
    }
}

// RFController::AttenuatorCodesICAT. The 0.5 dB entries are hardware
// codes, including the nonuniform range below the VARDDS floor.
const ICAT_ATTENUATION: [u8; 201] = [
    0xff, 0xfe, 0xbf, 0xbe, 0xdf, 0xde, 0x9f, 0x9e, 0xef, 0xee, 0xaf, 0xae, 0xcf, 0xce, 0x8f, 0x8e,
    0xf7, 0xf6, 0xb7, 0xb6, 0xd7, 0xd6, 0x97, 0x96, 0xe7, 0xe6, 0xa7, 0xa6, 0xc7, 0xc6, 0x87, 0x86,
    0xfb, 0xfa, 0xbb, 0xba, 0xdb, 0xda, 0x9b, 0x9a, 0xeb, 0xea, 0xab, 0xaa, 0xcb, 0xca, 0x8b, 0x8a,
    0xf3, 0xf2, 0xb3, 0xb2, 0xd3, 0xd2, 0x93, 0x92, 0xe3, 0xe2, 0xa3, 0xa2, 0xc3, 0xc2, 0x83, 0x82,
    0xfd, 0xfc, 0xbd, 0xbc, 0xdd, 0xdc, 0x9d, 0x9c, 0xed, 0xec, 0xad, 0xac, 0xcd, 0xcc, 0x8d, 0x8c,
    0xf5, 0xf4, 0xb5, 0xb4, 0xd5, 0xd4, 0x95, 0x94, 0xe5, 0xe4, 0xa5, 0xa4, 0xc5, 0xc4, 0x85, 0x84,
    0xf9, 0xf8, 0xb9, 0xb8, 0xd9, 0xd8, 0x99, 0x98, 0xe9, 0xe8, 0xa9, 0xa8, 0xc9, 0xc8, 0x89, 0x88,
    0xf1, 0xf0, 0xb1, 0xb0, 0xd1, 0xd0, 0x91, 0x90, 0xe1, 0xe0, 0xa1, 0xa0, 0xc1, 0xc0, 0x81, 0x80,
    0x79, 0x78, 0x39, 0x38, 0x59, 0x58, 0x19, 0x18, 0x69, 0x68, 0x29, 0x28, 0x49, 0x48, 0x09, 0x08,
    0x71, 0x70, 0x31, 0x30, 0x51, 0x50, 0x11, 0x10, 0x61, 0x60, 0x21, 0x20, 0x41, 0x40, 0x01, 0x43,
    0x42, 0x35, 0x34, 0x33, 0x32, 0x3d, 0x3c, 0x2d, 0x2c, 0x2b, 0x2a, 0x4d, 0x4c, 0x25, 0x24, 0x23,
    0x22, 0x75, 0x74, 0x1d, 0x1c, 0x1b, 0x1a, 0x55, 0x54, 0x15, 0x14, 0x13, 0x12, 0x65, 0x64, 0x0d,
    0x0c, 0x0b, 0x0a, 0x45, 0x44, 0x05, 0x04, 0x03, 0x02,
];

fn minimum_power(console_id: ConsoleId) -> f64 {
    if console_id.uses_icat() { -37.0 } else { -16.0 }
}

fn attenuation_code(power: f64, console_id: ConsoleId) -> u32 {
    if console_id.uses_icat() {
        return u32::from(ICAT_ATTENUATION[icat_attenuation_index(power) as usize]);
    }
    let code = vardds_attenuator(power);
    code & 0xff
}

fn icat_attenuation_index(power: f64) -> i32 {
    (630 - (power * 10.0) as i32) / 5
}

fn vardds_attenuator(power: f64) -> u32 {
    let loss = 63 - power as i32;
    let (loss, pad) = if loss > 63 {
        (loss - 16, 0x80)
    } else {
        (loss, 0)
    };
    !(pad | ((loss as u8 & 63).reverse_bits() >> 1)) as u32
}

// Nominal low-band 400 MHz frequencies from common/nuctables/nuctab4e.
pub(super) fn quadrupolar_frequency(nucleus: &str) -> Option<f64> {
    Some(match nucleus {
        "B11" => 128.317,
        "O17" => 54.2187,
        "Na23" => 105.8,
        "Al27" => 104.214,
        "Sc45" => 97.1526,
        "V51" => 105.1154,
        "Mn55" => 99.1436,
        "Co59" => 94.446,
        "Cu63" => 106.0071,
        "Cu65" => 113.558,
        "Ga69" => 96.0011,
        "Ga71" => 121.9646,
        "As75" => 68.4963,
        "Br79" => 100.208,
        "Br81" => 107.984,
        "Rb85" => 38.6124,
        "Rb87" => 130.859,
        "Nb93" => 97.7564,
        "In113" => 87.4366,
        "In115" => 87.6245,
        "Sb121" => 95.7072,
        "Sb123" => 51.827,
        "I127" => 80.0196,
        "Cs133" => 52.4627,
        "Ba135" => 39.7279,
        "Ba137" => 44.44,
        "La139" => 56.4991,
        _ => return None,
    })
}

fn tuning(mhz: f64) -> Result<[u32; TUNING_WORDS]> {
    // Synthesizer.cpp VARDDS breakpoints, ftw1_base, ftw2_base, format_dds.
    let hz = mhz * 1e6;
    let high = hz as f32 > 325e6_f32;
    let folded = if high { 720e6 - hz } else { hz };
    let rf_switch: u32 = if high { 0x0355_5555 } else { 0x00aa_aaaa };
    let mut word2 = (65536.0 * folded / 782.5e6) as u32 & 0xff00;
    let clk = |word| 65536.0 * folded / f64::from(word);
    for _ in 0..15 {
        if clk(word2) <= 819e6 {
            break;
        }
        word2 += 16;
    }
    ensure!(
        clk(word2) <= 819e6,
        "400-MR DDS tuning word is out of range"
    );
    let word1 = ((((clk(word2) / 3.0) - 240e6) / 240e6) * 4294967296.0) as i32;
    let [a, b, c, d] = word1.to_le_bytes().map(u32::from);
    let rounded = mhz.round() as u32;
    Ok([
        18,
        1,
        0,
        0,
        a,
        b,
        c,
        d,
        0,
        0,
        word2 & 255,
        word2 >> 8,
        rf_switch & 255,
        (rf_switch >> 8) & 255,
        (rf_switch >> 16) & 255,
        0,
        rounded & 255,
        rounded >> 8,
        0x1ff,
    ]
    .map(|word| AUX | word))
}

pub(super) struct Receiver {
    pub traces: super::super::TraceLayout,
    pub acquire: u64,
    pub alfa: u64,
    recovery: u64,
    sample_rate: f64,
    sw1: f64,
    sw2: f64,
    oversample1: f64,
    oversample2: f64,
    xs1: f64,
    data_first: u32,
    data_block: u32,
    corrections: [f64; 4],
    sample_offset: f64,
    phase_correction: f64,
}

impl Receiver {
    fn read(
        params: &Parameters,
        site: &Site<'_>,
        points: u32,
        custom_adc: bool,
        board: usize,
        paired: bool,
    ) -> Result<Self> {
        let explicit_recovery = params
            .text("seqfil")
            .is_some_and(super::solid_windows::uses_raw_receiver)
            || custom_adc && params.is_active("rof3");
        ensure!(
            [
                "ddrsr",
                "ddrcr",
                "ddrstages",
                "ddrm1",
                "ddrm2",
                "ddro1",
                "ddro2",
                "ddrx1",
                "ddrx2",
                "ddrfw1",
                "ddrfw2",
                "ddrsd",
                "ascale",
            ]
            .into_iter()
            .all(|name| !params.is_active(name))
                && params
                    .values("ddrtc")
                    .is_none_or(|_| params.is_active("ddrtc"))
                && params.text("interp").is_none_or(|value| value == "n")
                && params.text("expargs").is_none_or(str::is_empty)
                && site.text("clr_at_blksize").is_none_or(|value| value == "n")
                && (!params.is_active("rof3") || explicit_recovery),
            "Unsupported custom 400-MR DDR filtering or receiver timing setup"
        );
        let traces = super::super::TraceLayout::read(params, points, 4)?;
        ensure!(
            traces.per_block == 1 || params.text("seqfil") == Some("repdfs"),
            "Native multi-trace DDR sampling requires a sequence with an explicit trace loop"
        );
        let sweep = bounded(params, "sw", 1_000.0, 50_000.0)?;
        let at = bounded(params, "at", 1e-6, 0.82)?;
        ensure!(
            (at - f64::from(points) / (2.0 * sweep)).abs() <= 0.5 / CLOCK,
            "400-MR at does not match np / (2 * sw)"
        );
        let alfa = if params.is_active("alfa") {
            bounded(params, "alfa", 2.0, 1000.0)? * 1e-6
        } else {
            6e-6
        };
        let sample_rate = 5.0e6;
        let decimation2 = if sweep > 5000.0 { 4.0 } else { 8.0 };
        let decimation1 = (sample_rate / decimation2 / sweep + 0.5) as u32;
        let raw_sw1 = sample_rate / f64::from(decimation1);
        let raw_sw2 = raw_sw1 / decimation2;
        let sw1 = raw_sw1 + 0.5;
        let sw2 = raw_sw2 + 0.5;
        let max_correction = if decimation1 > 50 {
            3.6 * f64::from(decimation1) + 100.0
        } else {
            6.8 * f64::from(decimation1) - 80.0
        };
        let oversample2 = if params.values("ddrmaxcr").is_some() && !params.is_active("ddrmaxcr") {
            75.0
        } else {
            max_correction.min(75.0)
        };
        let group_delay = if params.is_active("ddrtc") {
            bounded(params, "ddrtc", 0.0, 1000.0)? * 1e-6
        } else {
            alfa
        };
        let acquired = ((f64::from(points) / 2.0) * sample_rate / sweep) as u32;
        let block = if acquired > 5000 { 1000 } else { 500 };
        let (data_first, data_block) = if block >= acquired {
            (acquired, acquired)
        } else {
            let expected = block + (acquired % block) / (acquired / block);
            (expected + acquired % expected, expected)
        };
        let rcvr = |name, min: f64, max: f64, default| -> Result<f64> {
            let value = if paired {
                let tree = if site.globals.values(name).is_some() {
                    site.globals
                } else {
                    site.system
                };
                tree.values(name)
                    .filter(|_| tree.is_active(name))
                    .and_then(|values| values.get(board))
                    .map(|value| value.parse::<f64>())
                    .transpose()
                    .with_context(|| format!("Invalid 400-MR receiver correction {name}"))?
            } else {
                site.number(name)
            }
            .unwrap_or(default);
            ensure!(
                (min..=max).contains(&value),
                "400-MR receiver correction {name} is out of range"
            );
            Ok(value)
        };
        let corrections = [
            rcvr("rcvrp", -360.0, 360.0, 0.0)?,
            rcvr("rcvra", 0.0, 10.0, 1.0)?,
            0.0,
            0.0,
        ];
        let sample_offset =
            params.number("roff").unwrap_or(0.0) + rcvr("rcvrf", -50000.0, 50000.0, 0.0)?;
        ensure!(
            sample_offset.abs() <= 50_000.0,
            "400-MR receiver offset is outside supported range"
        );
        let phase_correction = rcvr("rcvrp1", -360.0, 360.0, 0.0)?;
        Ok(Self {
            traces,
            acquire: delay_ticks(at),
            alfa: delay_ticks(alfa),
            recovery: if explicit_recovery {
                let scale = if params.is_pulse("rof3") { 1e-6 } else { 1.0 };
                delay_ticks(bounded(params, "rof3", 0.05e-6 / scale, 5e-6 / scale)? * scale)
            } else {
                160
            },
            sample_rate,
            sw1,
            sw2,
            oversample1: 7.0,
            oversample2,
            xs1: -group_delay * sample_rate,
            data_first,
            data_block,
            corrections,
            sample_offset,
            phase_correction,
        })
    }

    fn initialize(&self, scan: Scan, points: u32, elements: u32, fifo: &mut Fifo) {
        let pairs = points / 2;
        let bytes = 8 * pairs * self.traces.per_upload;
        let buffers = scan.receiver_buffers(
            super::DDR_DATA_BYTES / bytes,
            elements * self.traces.uploads(),
        );
        fifo.code.extend([
            INITDDR,
            42,
            elements,
            buffers,
            bytes,
            self.traces.per_block,
            self.traces.per_upload,
            0x0880_0380,
            self.data_first,
            self.data_block,
            buffers,
            pairs,
            pairs,
            0,
            8,
            200,
            200,
        ]);
        for value in self.corrections.into_iter().chain([
            self.sample_rate * 1e-6,
            self.sw1,
            self.oversample1,
            self.xs1,
            1.0,
            self.sw2,
            self.oversample2,
            0.0,
            1.0,
        ]) {
            fifo.code.extend(double(value));
        }
        fifo.code.extend([DLOAD, 2, 0x0807_f001, DURATION | 4]);
    }

    pub fn sample(&self, fifo: &mut Fifo, index: u32, delay: u64, explicit: bool) {
        self.sample_with_phase_step(fifo, index, delay, explicit, 1.0);
    }

    pub fn sample_with_phase_step(
        &self,
        fifo: &mut Fifo,
        index: u32,
        delay: u64,
        explicit: bool,
        phase_step: f64,
    ) {
        self.begin_with_phase_step(fifo, index, delay, phase_step);

        if explicit {
            self.explicit_segment(fifo, self.acquire, true);
        } else {
            fifo.pending.push(0x0800_9009);
            fifo.flush();
            fifo.code.extend([SETACQ_DDR, 1]);
            fifo.delay(self.acquire);
        }
        self.end(fifo);
    }

    pub fn begin(&self, fifo: &mut Fifo, index: u32, delay: u64) {
        self.begin_with_phase_step(fifo, index, delay, 1.0);
    }

    pub fn begin_with_phase_step(&self, fifo: &mut Fifo, index: u32, delay: u64, phase_step: f64) {
        fifo.flush();
        fifo.code
            .extend([NEXTSCANDDR, 9, index, 0, 0x42, MIN_DELAY as u32]);
        fifo.code.extend(double(self.sample_offset));
        fifo.code.extend(double(phase_step + self.phase_correction));
        fifo.pending.push(0x0804_7000);
        fifo.delay(self.recovery.saturating_sub(MIN_DELAY));
        fifo.pending.push(0x0800_9009);
        fifo.delay(delay.saturating_sub(self.recovery));
    }

    pub fn explicit_segment(&self, fifo: &mut Fifo, ticks: u64, first: bool) {
        fifo.pending.push(0x0800_1001);
        if first {
            fifo.flush();
            fifo.code.extend([SETACQ_DDR, 1]);
        }
        fifo.delay(ticks);
        fifo.pending.push(0x0800_1000);
    }

    pub fn end(&self, fifo: &mut Fifo) {
        fifo.pending.push(0x0800_d000);
    }
}

fn double(value: f64) -> [u32; 2] {
    let value = value.to_bits();
    [(value >> 32) as u32, value as u32]
}

pub(super) fn integral(params: &Parameters, name: &str, min: u32, max: u32) -> Result<u32> {
    let number = bounded(params, name, f64::from(min), f64::from(max))?;
    ensure!(
        number.fract() == 0.0,
        "400-MR {name} must be a whole number"
    );
    Ok(number as u32)
}

pub(super) fn bounded(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing 400-MR parameter {name}"))?;
    ensure!(
        (min..=max).contains(&value),
        "400-MR {name}={value} is outside {min}–{max}"
    );
    Ok(value)
}
