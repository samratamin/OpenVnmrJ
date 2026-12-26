// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Stock solidspack direct excitation, echo and contact with NVPSG decoupling.
use super::{
    ConsoleId, DURATION, Fifo, NEXTSCANDDR, PHASE_OPH, PHASE_ZERO, Record, TIMER_LIMIT,
    console_delay_ticks, delay_ticks, dload, opcode,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

#[path = "solids/cpm.rs"]
mod cpm;
#[path = "solids/cpmg.rs"]
mod cpmg;
pub(super) const CPMG_PARAMETERS: &[&str] = cpmg::PARAMETERS;
#[path = "solids/coherent_train.rs"]
mod coherent_train;
pub(super) use coherent_train::Train as CoherentTrain;
#[path = "solids/codex.rs"]
mod codex;
#[path = "solids/dcptan.rs"]
mod dcptan;
#[path = "solids/dcptan_rad.rs"]
mod dcptan_rad;
#[path = "solids/decorcptan2d.rs"]
mod decorcptan2d;
#[path = "solids/decoupling.rs"]
mod decoupling;
#[path = "solids/tuning.rs"]
mod tuning;
pub(super) use tuning::NAMES as TUNING_NAMES;
#[path = "solids/detected_hetcor.rs"]
mod detected_hetcor;
#[path = "solids/offset_hetcor.rs"]
mod offset_hetcor;
pub(super) use offset_hetcor::NAMES as OFFSET_HETCOR;
#[path = "solids/phase_pulse.rs"]
mod phase_pulse;
pub(crate) use phase_pulse::PhasePulse;
#[path = "solids/gradients.rs"]
mod gradients;

pub(super) fn is_gradient_experiment(name: &str) -> bool {
    gradients::NAMES.contains(&name)
}

#[path = "solids/spin.rs"]
mod spin;
pub(super) use decoupling::Decoupler;

pub(super) fn sweep_waveform(params: &Parameters, suffix: &str) -> Result<(u32, u32, Vec<u32>)> {
    Ok(qmas::Sweep::read(params, suffix)?.into_waveform())
}
pub(super) use spin::rotary_duration;
#[path = "solids/depth.rs"]
mod depth;
#[path = "solids/diagnostics.rs"]
mod diagnostics;
#[path = "solids/exsy.rs"]
mod exsy;
#[path = "solids/hetcor.rs"]
mod hetcor;
#[path = "solids/hh2dhdec.rs"]
mod hh2dhdec;
#[path = "solids/homoecho.rs"]
mod homoecho;
#[path = "solids/mas_hmqc.rs"]
mod mas_hmqc;
#[path = "solids/mas_hsqc.rs"]
mod mas_hsqc;
pub(super) use homoecho::HomoProgram;
#[path = "solids/lgcp.rs"]
mod lgcp;
#[path = "solids/masapt.rs"]
mod masapt;
#[path = "solids/moist.rs"]
mod moist;
#[path = "solids/onepulxyr.rs"]
mod onepulxyr;
#[path = "solids/pboxpulse.rs"]
mod pboxpulse;
pub(super) use pboxpulse::PboxOnepul;
pub(crate) use pboxpulse::PboxRsnob;
#[path = "solids/pisema.rs"]
mod pisema;
pub(super) use hetcor::Fslg;
use lgcp::{OffsetPattern as LgOffsetPattern, programs as lg_programs};
#[path = "solids/idref.rs"]
mod idref;
#[path = "solids/inad.rs"]
mod inad;
#[path = "solids/ineptxy.rs"]
mod ineptxy;
#[path = "solids/inversion.rs"]
mod inversion;
#[path = "solids/multipulse.rs"]
mod multipulse;
#[path = "solids/trapdorycpx.rs"]
mod trapdorycpx;
pub(super) const DUMBO_PHASES: [f64; 64] = multipulse::DUMBO;

pub(super) fn windowed_c7(
    params: &Parameters,
    patterns: &mut super::pattern::Patterns,
    kind: super::solid_windows::phase_train::C7Kind,
) -> Result<super::solid_windows::phase_train::C7Evolution> {
    recoupling::windowed(params, patterns, kind)
}

pub(super) fn pmlg_evolution(
    params: &Parameters,
    patterns: &mut super::pattern::Patterns,
) -> Result<(u32, super::pattern::Decoupling)> {
    multipulse::Acquisition::read_on(params, multipulse::Method::Pmlg, "X")?
        .evolution(patterns, "pmlgX")
}

pub(super) fn windowed_pmlg_waveform(
    params: &Parameters,
    patterns: &mut super::pattern::Patterns,
) -> Result<(u32, super::pattern::Decoupling)> {
    multipulse::Acquisition::read_on(params, multipulse::Method::WindowedPmlg, "X")?
        .evolution(patterns, "wpmlgX")
}

#[path = "solids/qmas.rs"]
mod qmas;
use qmas::Sweeps as QuadrupolarSweeps;
pub(super) fn inverse_trapdor(params: &Parameters) -> bool {
    params.text("seqfil") == Some("trapdor1d")
        && params.text("tn") == Some("H1")
        && params
            .text("dn")
            .and_then(super::startup::quadrupolar_frequency)
            .is_some()
}

pub(super) fn proton_homodecoupling(params: &Parameters) -> bool {
    matches!(
        params.text("seqfil"),
        Some("ssecho1dhdec" | "hh2dhdec" | "idHetcor" | "idInept")
    ) && params.text("tn") == Some("H1")
        && params.text("dn") == Some("C13")
}

pub(super) fn is_quadrupolar(name: &str) -> bool {
    qmas::supports(name)
}
pub(super) fn supports_quadrupolar_observe(name: &str) -> bool {
    is_quadrupolar(name) || matches!(name, "qcpmg1d" | "repdfs" | "qcpmgsh1d") || is_presto(name)
}

pub(super) fn whole_echo(name: &str) -> bool {
    qmas::supports_whole_echo(name)
}
#[path = "solids/hetcorxyr.rs"]
mod hetcorxyr;
#[path = "solids/presto.rs"]
mod presto;
#[path = "solids/ramp.rs"]
pub(super) mod ramp;
#[path = "solids/recoupling.rs"]
mod recoupling;
pub(super) use recoupling::Programs as VolumePrograms;

pub(super) fn volume_spc5(params: &Parameters) -> Result<Option<Arc<VolumePrograms>>> {
    (params.text("seqfil") == Some("dcptan3dspc5"))
        .then(|| recoupling::build(params, "spc5").map(Arc::new))
        .transpose()
}
#[path = "solids/redor.rs"]
mod redor;
#[path = "solids/redor2.rs"]
mod redor2;
#[path = "solids/relaxation.rs"]
mod relaxation;
#[path = "solids/rfdr.rs"]
mod rfdr;
#[path = "solids/saturation.rs"]
mod saturation;
#[path = "solids/seac7.rs"]
mod seac7;
#[path = "solids/tancpxhdec.rs"]
mod tancpxhdec;
#[path = "solids/tancpxyr.rs"]
mod tancpxyr;
#[path = "solids/toss.rs"]
mod toss;
#[path = "solids/toss5.rs"]
mod toss5;
use recoupling::{Programs as RecouplingPrograms, programs as recoupling_programs};
#[path = "solids/super2d.rs"]
mod super2d;
#[path = "solids/transfers.rs"]
mod transfers;

pub(super) fn is_presto(name: &str) -> bool {
    presto::NAMES.contains(&name)
}

pub(super) fn is_rfdr(name: &str) -> bool {
    rfdr::NAMES.contains(&name)
}

pub(super) fn is_carbon_transfer(name: &str) -> bool {
    transfers::NAMES.contains(&name) || recoupling::NAMES.contains(&name) || name == "super2d"
}

#[path = "solids/wise.rs"]
mod wise;
use ramp::Ramp;
use std::sync::Arc;

const RT_TABLE: u32 = 0xacd0_0081;
const TASSIGN: u32 = 0xacd0_007f;
const DECPROGON: u32 = 0xacd0_0132;
const DECPROGOFF: u32 = 0xacd0_0133;
const SETACQ_DDR: u32 = 0xacd0_00d3;
const SPARE_LINE: u32 = 0xacd0_0137;
const PHASE_TABLE: u32 = 74;
const CTSS: u32 = 9;
const TICKS_2US: u64 = 160;
const DEC_STATES: u32 = 64;

pub(super) const QUADRUPOLAR_PARAMETERS: &[&str] = &[
    "aXmqmas",
    "pw1Xmqmas",
    "pw2Xmqmas",
    "aXstmas",
    "pw1Xstmas",
    "pw2Xstmas",
    "aXechsel",
    "dbXechsel",
    "pwXechsel",
    "tXechsel",
    "aXzfsel",
    "dbXzfsel",
    "pwXzfsel",
    "tXzfsel",
    "ival",
    "mval",
    "pwXdfs",
    "pwXdfsp",
    "aXdfs",
    "aXdfsp",
    "ofXdfs",
    "ofXdfsp",
    "of1Xdfs",
    "of1Xdfsp",
    "of2Xdfs",
    "of2Xdfsp",
    "pwXsfs",
    "aXsfs",
    "ofXsfs",
    "of1Xsfs",
    "of2Xsfs",
    "pwX901",
    "pwX902",
    "aX901",
    "aX902",
    "pw1Xxhtrap",
    "pw2Xxhtrap",
    "aXxhtrap",
    "aHxhtrap",
    "t1XHtrap",
    "t2XHtrap",
    "nXfam1",
    "nXfam2",
    "pwXfam1",
    "pw1Xfam2",
    "pw2Xfam2",
    "pw3Xfam2",
    "pw4Xfam2",
    "aXfam1",
    "aXfam2",
    "aHspinal2",
    "pwHspinal2",
    "phHspinal2",
    "alpHspinal2",
    "aHwaltz",
    "pwHwaltz",
    "aHparis",
    "pwHparis",
];

pub(super) const PARAMETERS: &[&str] = &[
    "decmode",
    "aHcpm",
    "pwHcpm",
    "phHcpm",
    "ofHcpm",
    "qHcpm",
    "Hseq",
    "aXhxedit",
    "aHhxedit",
    "t1HXedit",
    "t2HXedit",
    "aXinad",
    "pw1Xinad",
    "pw2Xinad",
    "t1Xinad",
    "t2Xinad",
    "aHtppm",
    "pwHtppm",
    "phHtppm",
    "chHtppm",
    "aHspinal",
    "pwHspinal",
    "phHspinal",
    "chHspinal",
    "aX90",
    "pwX90",
    "aX180",
    "pwX180",
    "pwH90",
    "aH90",
    "pwH180",
    "aH180",
    "pwXsat",
    "tXsat",
    "qXsat",
    "aXsat",
    "tHX",
    "aHhx",
    "aXhx",
    "aYramp",
    "dHX",
    "ofHX",
    "pwHtilt",
    "bHX",
    "aXecho",
    "pwXecho",
    "t1Xecho",
    "t2Xecho",
    "aHmix",
    "tXmix",
    "tHmix",
    "taua",
    "taub",
    "tZF",
    "aXbaba",
    "pwXbaba",
    "qXbaba",
    "ofXbaba",
    "aXc7",
    "pwXc7",
    "qXc7",
    "ofXc7",
    "aXr14",
    "pwXr14",
    "qXr14",
    "ofXr14",
    "aXsc14",
    "pwXsc14",
    "qXsc14",
    "ofXsc14",
    "aXspc5",
    "pwXspc5",
    "qXspc5",
    "ofXspc5",
    "aXsuper",
    "pwXsuper",
    "qXsuper",
    "ofXsuper",
    "t1Xsuper",
    "t2Xsuper",
    "aXfprfdr",
    "pwXfprfdr",
    "ofXfprfdr",
    "qXfprfdr",
    "aXptrfdr",
    "pwXptrfdr",
    "ofXptrfdr",
    "qXptrfdr",
    "tXtotal",
    "aHr18",
    "pwHr18",
    "qHr18",
    "ofHr18",
    "aHr12",
    "pwHr12",
    "qHr12",
    "ofHr12",
    "aHsr4",
    "pwHsr4",
    "qHsr4",
    "ofHsr4",
    "aXhxpto1",
    "pwXhxpto1",
    "t1HXpto1",
    "t2HXpto1",
    "aXhxpto2",
    "pw1Xhxpto2",
    "pw2Xhxpto2",
    "t1HXpto2",
    "t2HXpto2",
    "t3HXpto2",
    "aXhxpto3",
    "pw1Xhxpto3",
    "pw2Xhxpto3",
    "t1HXpto3",
    "t2HXpto3",
    "ipap",
    "aHmixspinal",
    "pwHmixspinal",
    "phHmixspinal",
    "aHmixtppm",
    "pwHmixtppm",
    "phHmixtppm",
    "aXtppm",
    "pwXtppm",
    "phXtppm",
    "aXspinal",
    "aHlg",
    "aXlg",
    "ofHlg",
    "ofXlg",
    "pwXspinal",
    "phXspinal",
    "srate",
    "nHrr",
    "tlock",
    "aXlock",
    "aHlock",
    "aHrr",
    "aHblew",
    "pwHblew",
    "ofHblew",
    "nHblew",
    "aHdumbo",
    "pwHdumbo",
    "ofHdumbo",
    "nHdumbo",
    "phHdumbo",
    "aHpmlg",
    "aXfslg",
    "pwXfslg",
    "nXfslg",
    "ofXfslg",
    "ofdXfslg",
    "pwHpmlg",
    "ofHpmlg",
    "nHpmlg",
    "qHpmlg",
    "aHpips",
    "pwHpips",
    "ofHpips",
    "nHpips",
    "qHpips",
    "pwXtoss",
    "pwXidref",
    "aXidref",
    "t1Xidref",
    "aXtoss",
    "rd",
    "ad",
];

pub(super) struct Onepul {
    pub d1: u64,
    observe_power: u32,
    observe_width: u64,
    decoupling: AcquisitionDecoupling,
    third_decoupling: Option<AcquisitionDecoupling>,
    decor: Option<decorcptan2d::Decor>,
    rad: Option<dcptan_rad::Rad>,
    double_contact: Option<dcptan::DoubleContact>,
    dual_pulse: Option<onepulxyr::DualPulse>,
    ineptxy: Option<ineptxy::Inept>,
    paired_contact: Option<tancpxyr::PairedContact>,
    paired_hetcor: Option<hetcorxyr::PairedHetcor>,
    redor: Option<redor::Redor>,
    redor2: Option<redor2::Symmetric>,
    spin: Option<spin::Spin>,
    receiver_delay: u64,
    acquisition_delay: u64,
    acquisition: u64,
    scans: u32,
    echo: Option<Echo>,
    contact: Option<Contact>,
    trapdor: Option<trapdorycpx::Trapdor>,
    contact_lock: Option<ContactLock>,
    contact_edit: Option<ContactEdit>,
    flipback: Option<Flipback>,
    exsy: Option<exsy::Exsy>,
    wise: Option<wise::Wise>,
    hetcor: Option<hetcor::Hetcor>,
    inad: Option<inad::Inad>,
    relaxation: Option<relaxation::Relaxation>,
    inversion: Option<inversion::Inversion>,
    toss: Option<toss::Toss>,
    toss5: Option<toss5::Toss5>,
    idref: Option<idref::InterruptedRefocusing>,
    optional_dec2: bool,
    contact_trigger: bool,
    depth: Option<depth::Depth>,
    quadrupole_echo: bool,
    quadrupolar: Option<qmas::Quadrupolar>,
    cpmg: Option<cpmg::Train>,
    repeated_sweep: Option<qmas::RepeatedSweep>,
    diagnostic: Option<diagnostics::Diagnostic>,
    lg_tilt: Option<u64>,
    lg_fm: Option<lgcp::FmContact>,
    lg_evolution: Option<lgcp::Evolution>,
    gradient: Option<gradients::Experiment>,
    transfer: Option<transfers::Transfer>,
    recoupling: Option<recoupling::Recoupling>,
    super2d: Option<super2d::Super>,
    pisema: Option<pisema::Pisema>,
    masapt: Option<masapt::MasApt>,
    homoecho: Option<homoecho::HomoEcho>,
    shaped_onepul: Option<pboxpulse::ShapedOnepul>,
    shaped_two: Option<pboxpulse::ShapedTwoPul>,
    shaped_refocused: Option<pboxpulse::Refocused>,
    shaped_jmas: Option<pboxpulse::Jmas>,
    jmas_xy: Option<pboxpulse::JmasXy>,
    fsredor: Option<pboxpulse::FrequencySelective>,
    seac7: Option<seac7::Seac7>,
    tancpxhdec: Option<tancpxhdec::HeteronuclearDecoupling>,
    proton_correlation: Option<hh2dhdec::ProtonCorrelation>,
    mas_hmqc: Option<mas_hmqc::MasHmqc>,
    mas_hsqc: Option<mas_hsqc::MasHsqc>,
    offset_hetcor: Option<offset_hetcor::OffsetHetcor>,
    detected_hetcor: Option<detected_hetcor::DetectedHetcor>,
    codex: Option<codex::Codex>,
    tuning: Option<tuning::Tuning>,
    rotational_resonance: Option<pboxpulse::RotationalResonance>,
    moist: Option<moist::Moist>,
    rfdr: Option<rfdr::Rfdr>,
    presto: Option<presto::Presto>,
}

enum AcquisitionDecoupling {
    PhaseModulated(Decoupler),
    Fslg(Fslg),
    Multipulse(multipulse::Acquisition),
    Cpm(cpm::Cpm),
}

impl AcquisitionDecoupling {
    fn bounded_dseq_power(&self) -> Option<u32> {
        match self {
            Self::PhaseModulated(decoupler) => Some(decoupler.power_word()),
            Self::Cpm(cpm::Cpm::Cw(power)) => Some(*power),
            _ => None,
        }
    }

    fn emit_dseq_window(&self, fifo: &mut Fifo, pattern: u32, scans: u32, durations: &[u64]) {
        match self {
            Self::PhaseModulated(decoupler) => {
                decoupler.start(fifo, pattern, scans);
                decoupler.stop(fifo, pattern, durations.iter().sum());
            }
            Self::Cpm(cpm::Cpm::Cw(power)) => {
                fifo.pending
                    .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
                for &ticks in durations {
                    fifo.delay(ticks);
                }
                fifo.pending.extend([0x0800_6000, 0x0802_8028]);
            }
            Self::Cpm(cpm::Cpm::Off) => {
                for &ticks in durations {
                    fifo.delay(ticks);
                }
            }
            _ => unreachable!("Only bounded TPPM and SPINAL are used for RF3 DSEQ"),
        }
    }
}

struct ContactEdit {
    power: [u32; 2],
    delay: [u64; 2],
}

impl ContactEdit {
    fn ticks(&self) -> u64 {
        self.delay.iter().sum()
    }

    fn emit(&self, fifo: &mut Fifo, node: &str) {
        let channel = match node {
            "rf1" => Some(0),
            "rf2" => Some(1),
            _ => None,
        };
        if channel.is_some() {
            fifo.pending.push(0x0800_6006);
        }
        fifo.flush();
        table(fifo, 3, &[3; 4]);
        if channel == Some(0) {
            observe_phase(fifo, 3);
        }
        table(fifo, 4, &[2; 4]);
        if channel == Some(1) {
            observe_phase(fifo, 4);
        }
        if let Some(channel) = channel {
            fifo.pending.push(0x1c00_0000 | self.power[channel]);
        }
        if node != "lock1" {
            fifo.delay(self.delay[0]);
        }
        fifo.flush();
        binary_table(fifo, 5, 4, 0);
        if node == "rf2" {
            observe_phase(fifo, 5);
        }
        if node != "lock1" {
            fifo.delay(self.delay[1]);
        }
        if channel.is_some() {
            fifo.pending.push(0x0800_6000);
        }
    }
}

enum ContactLock {
    Proton {
        power: u32,
        ticks: u64,
    },
    Carbon {
        observe_power: u32,
        proton_power: u32,
        ticks: u64,
    },
}

impl ContactLock {
    fn ticks(&self) -> u64 {
        match *self {
            Self::Proton { ticks, .. } | Self::Carbon { ticks, .. } => ticks,
        }
    }
}

struct Flipback {
    width: u64,
    power: u32,
}

struct Contact {
    proton_width: u64,
    excitation_power: u32,
    proton_power: u32,
    ticks: u64,
    ramp: Option<Ramp>,
}

struct Echo {
    phases: &'static [u32],
    power: u32,
    before: u64,
    width: u64,
    after: u64,
}

impl Echo {
    fn ticks(&self) -> u64 {
        self.before + self.width + self.after
    }
}

fn table(fifo: &mut Fifo, index: u32, phases: &[u32]) {
    let size = phases.len() as u32;
    fifo.code
        .extend([RT_TABLE, 0x4000_0000 | index, size, 0, 1, 0, 32, size + 7]);
    fifo.code.extend_from_slice(phases);
}

fn binary_table(fifo: &mut Fifo, index: u32, size: u32, bits: u32) {
    fifo.code
        .extend([RT_TABLE, 0x4000_0000 | index, size, 0, 1, 0, 1, 8, bits]);
}

fn observe_phase(fifo: &mut Fifo, table: u32) {
    fifo.flush();
    fifo.code.extend([TASSIGN, table, CTSS, PHASE_TABLE]);
    fifo.phase(PHASE_TABLE);
}

fn echo_table(fifo: &mut Fifo, index: u32, echo: &Echo) {
    fifo.flush();
    table(fifo, index, echo.phases);
}

#[derive(Clone, Default)]
pub(super) struct IndirectAssets {
    fslg: Option<Arc<Fslg>>,
    sweeps: Option<Arc<QuadrupolarSweeps>>,
    lg_programs: Option<Arc<[LgOffsetPattern; 2]>>,
    recoupling_programs: Option<Arc<RecouplingPrograms>>,
    super2d: Option<Arc<super2d::Settings>>,
    pisema: Option<Arc<pisema::Settings>>,
    shaped_jmas: Option<Arc<pboxpulse::JmasSettings>>,
    jmas_xy: Option<Arc<pboxpulse::JmasXySettings>>,
    tancpxhdec: Option<Arc<tancpxhdec::Settings>>,
    proton_correlation: Option<Arc<hh2dhdec::Settings>>,
    mas_hmqc: Option<Arc<mas_hmqc::Settings>>,
    mas_hsqc: Option<Arc<mas_hsqc::Settings>>,
    offset_hetcor: Option<Arc<offset_hetcor::Settings>>,
    detected_hetcor: Option<Arc<detected_hetcor::Settings>>,
    paired_hetcor: Option<Arc<hetcorxyr::Settings>>,
}

impl IndirectAssets {
    pub fn read(params: &Parameters, maximum: f64, fslg: Option<Arc<Fslg>>) -> Result<Self> {
        Ok(Self {
            fslg,
            sweeps: params
                .text("seqfil")
                .filter(|name| is_quadrupolar(name))
                .map(|_| QuadrupolarSweeps::read(params))
                .transpose()?,
            lg_programs: lg_programs(params, maximum)?,
            recoupling_programs: recoupling_programs(params)?,
            pisema: params
                .text("seqfil")
                .filter(|name| {
                    matches!(
                        *name,
                        "pisema2d" | "pisematest1" | "pisematest2" | "sammy2d" | "sammymstlk2d"
                    )
                })
                .map(|name| pisema::Settings::read(params, name).map(Arc::new))
                .transpose()?,
            mas_hmqc: (params.text("seqfil") == Some("mashmqc2d"))
                .then(|| mas_hmqc::Settings::read(params).map(Arc::new))
                .transpose()?,
            mas_hsqc: (params.text("seqfil") == Some("mashsqc2d"))
                .then(|| mas_hsqc::Settings::read(params).map(Arc::new))
                .transpose()?,
            offset_hetcor: params
                .text("seqfil")
                .filter(|name| OFFSET_HETCOR.contains(name))
                .map(|name| offset_hetcor::Settings::read(params, name).map(Arc::new))
                .transpose()?,
            paired_hetcor: (params.text("seqfil") == Some("hetcorlgcp2dxyr"))
                .then(|| hetcorxyr::Settings::read(params, maximum).map(Arc::new))
                .transpose()?,
            detected_hetcor: matches!(params.text("seqfil"), Some("idHetcor" | "idInept"))
                .then(|| detected_hetcor::Settings::read(params).map(Arc::new))
                .transpose()?,
            proton_correlation: (params.text("seqfil") == Some("hh2dhdec"))
                .then(|| hh2dhdec::Settings::read(params).map(Arc::new))
                .transpose()?,
            tancpxhdec: matches!(params.text("seqfil"), Some("tancpxhdec" | "tancpxhdeccpmg"))
                .then(|| tancpxhdec::Settings::read(params, maximum).map(Arc::new))
                .transpose()?,
            shaped_jmas: (params.text("seqfil") == Some("jmascacosh2d"))
                .then(|| pboxpulse::JmasSettings::read(params).map(Arc::new))
                .transpose()?,
            jmas_xy: matches!(params.text("seqfil"), Some("jmasnca2d" | "jmasnco2d"))
                .then(|| pboxpulse::JmasXySettings::read(params, maximum).map(Arc::new))
                .transpose()?,
            super2d: (params.text("seqfil") == Some("super2d"))
                .then(|| super2d::Settings::read(params).map(Arc::new))
                .transpose()?,
        })
    }
}

impl Onepul {
    pub fn read(params: &Parameters, console_id: ConsoleId) -> Result<Self> {
        let sweeps = params
            .text("seqfil")
            .filter(|name| is_quadrupolar(name))
            .map(|_| QuadrupolarSweeps::read(params))
            .transpose()?;
        Self::read_for_scan(
            params,
            None,
            None,
            None,
            IndirectAssets {
                sweeps,
                ..IndirectAssets::default()
            },
            console_id,
        )
    }

    pub fn read_indirect(
        params: &Parameters,
        evolution: f64,
        maximum: f64,
        increment: u32,
        quadrature: bool,
        assets: IndirectAssets,
        console_id: ConsoleId,
    ) -> Result<Self> {
        Self::read_for_scan(
            params,
            Some((evolution, maximum, increment, quadrature)),
            None,
            None,
            assets,
            console_id,
        )
    }

    pub fn read_relaxation(params: &Parameters, delay: f64, console_id: ConsoleId) -> Result<Self> {
        Self::read_for_scan(
            params,
            None,
            Some(delay),
            None,
            IndirectAssets::default(),
            console_id,
        )
    }

    pub fn read_rad(
        params: &Parameters,
        element: super::indirect_volume::VolumeElement,
        programs: Option<Arc<VolumePrograms>>,
        console_id: ConsoleId,
    ) -> Result<Self> {
        Self::read_for_scan(
            params,
            None,
            None,
            Some((element, programs)),
            IndirectAssets::default(),
            console_id,
        )
    }

    fn read_for_scan(
        params: &Parameters,
        indirect: Option<(f64, f64, u32, bool)>,
        relaxation: Option<f64>,
        volume: Option<(
            super::indirect_volume::VolumeElement,
            Option<Arc<VolumePrograms>>,
        )>,
        assets: IndirectAssets,
        console_id: ConsoleId,
    ) -> Result<Self> {
        let IndirectAssets {
            fslg,
            sweeps,
            lg_programs,
            recoupling_programs,
            super2d: super_settings,
            pisema: pisema_settings,
            shaped_jmas: jmas_settings,
            jmas_xy: jmas_xy_settings,
            tancpxhdec: hdec_settings,
            proton_correlation: hh_settings,
            mas_hmqc: hmqc_settings,
            mas_hsqc: hsqc_settings,
            offset_hetcor: offset_hetcor_settings,
            detected_hetcor: detected_hetcor_settings,
            paired_hetcor: paired_hetcor_settings,
        } = assets;
        let sequence = params.text("seqfil");
        let quadrupolar_sequence = sequence.is_some_and(is_quadrupolar);
        let presto_name = sequence.filter(|name| is_presto(name));
        let cpmg_sequence = matches!(
            sequence,
            Some("qcpmg1d" | "qcpmgsh1d" | "cpcpmg1d" | "tancpechocpmg1d")
        );
        ensure!(
            ((params.text("tn") == Some("C13")
                || sequence.is_some_and(supports_quadrupolar_observe)
                    && params
                        .text("tn")
                        .and_then(super::startup::quadrupolar_frequency)
                        .is_some())
                && params.text("dn") == Some("H1")
                || (matches!(sequence, Some("onepulxyr" | "tancpxyr" | "hetcorlgcp2dxyr"))
                    && params.text("tn") == Some("C13")
                    && params.text("dn") == Some("N15")
                    && params.text("dn2") == Some("H1"))
                || inverse_trapdor(params)
                || proton_homodecoupling(params)
                || (sequence.is_some_and(|name| TUNING_NAMES.contains(&name))
                    && params.text("tn") == Some("H1")
                    && params.text("dn") == Some("C13")))
                && params.text("homo") == Some("n")
                && matches!(params.text("dm"), Some("n" | "nnn"))
                && (!params.is_active("rof3") || sequence == Some("qcpmgsh1d")),
            "400-MR solids requires a supported observe nucleus, proton decoupling, and standard receiver gating"
        );
        let bounded = |name: &str, min, max| -> Result<f64> {
            let number = params
                .number(name)
                .with_context(|| format!("Missing solids parameter {name}"))?;
            ensure!(
                (min..=max).contains(&number),
                "400-MR solids {name}={number} is outside {min}–{max}"
            );
            Ok(number)
        };
        let microseconds = |name: &str, min, max| bounded(name, min, max).map(|value| value * 1e-6);
        let power = |name: &str| {
            bounded(name, 0.01, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32)
        };
        let seconds = |name: &str, min, max| {
            if params.is_pulse(name) {
                microseconds(name, min * 1e6, max * 1e6)
            } else {
                bounded(name, min, max)
            }
        };
        let d1 = bounded("d1", 0.0, 600.0)?;
        let trapdor = (sequence == Some("trapdorycpx"))
            .then(|| trapdorycpx::Trapdor::read(params))
            .transpose()?;
        ensure!(
            trapdor.is_none() || matches!(params.text("Hseq"), Some("tppm" | "spinal")),
            "400-MR trapdorycpx supports RF2 TPPM or SPINAL decoupling"
        );
        let rad = volume
            .map(|(element, programs)| dcptan_rad::Rad::read(params, element, programs))
            .transpose()?;
        let double_contact = (sequence == Some("dcptan"))
            .then(|| dcptan::DoubleContact::read(params))
            .transpose()?;
        let dual_pulse = (sequence == Some("onepulxyr"))
            .then(|| onepulxyr::DualPulse::read(params))
            .transpose()?;
        let ineptxy = matches!(
            sequence,
            Some("ineptxyonepul" | "ineptxyrefonepul" | "ineptxytancp" | "ineptxyreftancp")
        )
        .then(|| ineptxy::Inept::read(params))
        .transpose()?;
        let paired_contact = (sequence == Some("tancpxyr"))
            .then(|| tancpxyr::PairedContact::read(params))
            .transpose()?;
        let paired_hetcor =
            paired_hetcor_settings
                .zip(indirect)
                .map(|(settings, (_, _, increment, second))| {
                    hetcorxyr::PairedHetcor::new(settings, increment, second)
                });
        let redor = matches!(sequence, Some("redor1onepul" | "redor1tancp"))
            .then(|| redor::Redor::read(params))
            .transpose()?;
        let redor2 = matches!(sequence, Some("redor2onepul" | "redor2tancp"))
            .then(|| redor2::Symmetric::read(params))
            .transpose()?;
        let diagnostic = diagnostics::Diagnostic::read(params, console_id)?;
        let tuning = sequence
            .filter(|name| TUNING_NAMES.contains(name))
            .map(|_| tuning::Tuning::read(params))
            .transpose()?;
        let codex = (sequence == Some("codex1d"))
            .then(|| codex::Codex::read(params, relaxation, console_id))
            .transpose()?;
        let gradient_name = sequence.filter(|name| is_gradient_experiment(name));
        let transfer_name = sequence.filter(|name| transfers::NAMES.contains(name));
        let uses_recoupling = recoupling_programs.is_some();
        let lg_fm = (sequence == Some("lgfmcp1d"))
            .then(|| lgcp::FmContact::read(params))
            .transpose()?;
        let rfdr_name = sequence.filter(|name| is_rfdr(name));
        let interrupted = sequence == Some("tancpxidref");
        let shaped_two = (sequence == Some("shapedtwopul1d"))
            .then(|| {
                pboxpulse::ShapedTwoPul::read(
                    params,
                    relaxation.context("Missing shaped pulse d2")?,
                )
            })
            .transpose()?;
        let rotational_resonance = (sequence == Some("r2inv1d"))
            .then(|| {
                pboxpulse::RotationalResonance::read(
                    params,
                    relaxation.context("Missing rotational-resonance mixing delay")?,
                )
            })
            .transpose()?;
        let seac7 = (sequence == Some("seac71d"))
            .then(|| seac7::Seac7::read(params))
            .transpose()?;
        let shaped_refocused = matches!(sequence, Some("onepulref" | "tancpxref"))
            .then(|| pboxpulse::Refocused::read(params))
            .transpose()?;
        let shaped_onepul = (sequence == Some("onepulhs"))
            .then(|| pboxpulse::ShapedOnepul::read(params))
            .transpose()?;
        let homoecho = (sequence == Some("ssecho1dhdec"))
            .then(|| homoecho::HomoEcho::read(params))
            .transpose()?;
        let moist = (sequence == Some("moistlkcp"))
            .then(|| moist::Moist::read(params))
            .transpose()?;
        let masapt = (sequence == Some("masapt1d"))
            .then(|| masapt::MasApt::read(params))
            .transpose()?;
        let optional_dec2 = matches!(sequence, Some("onepuldec2" | "tancpxdec2"));
        let with_third_decoupling = (optional_dec2 || sequence == Some("decorcptan2d"))
            && params.text("rfchannel") == Some("123");
        let third_decoupling = if with_third_decoupling {
            ensure!(
                matches!(params.text("Hseq"), Some("tppm" | "spinal"))
                    && matches!(params.text("Yseq"), Some("tppm" | "spinal")),
                "Three-channel solids require TPPM or SPINAL selections on RF2 and RF3"
            );
            Some(qmas::decoupling_on(params, "Y")?)
        } else {
            None
        };
        let decor = if sequence == Some("decorcptan2d") {
            let (evolution, _, _, quadrature) =
                indirect.context("decorcptan2d requires a paired indirect dimension")?;
            Some(decorcptan2d::Decor::read(params, evolution, quadrature)?)
        } else {
            None
        };
        if interrupted {
            ensure!(
                matches!(params.text("Hseq"), Some("tppm" | "spinal")),
                "400-MR interrupted refocusing requires saved TPPM or SPINAL decoupling"
            );
        }
        let fsredor = (sequence == Some("fsredor"))
            .then(|| pboxpulse::FrequencySelective::read(params))
            .transpose()?;
        let decoupling = if sequence == Some("rotorsynctest") {
            AcquisitionDecoupling::Cpm(cpm::Cpm::Off)
        } else if homoecho.is_some() || hh_settings.is_some() {
            qmas::decoupling_on(params, "X")?
        } else if detected_hetcor_settings.is_some() || tuning.is_some() {
            AcquisitionDecoupling::Cpm(cpm::Cpm::Off)
        } else if quadrupolar_sequence
            || cpmg_sequence
            || sequence == Some("repdfs")
            || sequence == Some("spsmall")
            || gradient_name.is_some()
            || transfer_name.is_some()
            || uses_recoupling
            || super_settings.is_some()
            || pisema_settings.is_some()
            || jmas_settings.is_some()
            || jmas_xy_settings.is_some()
            || fsredor.is_some()
            || hmqc_settings.is_some()
            || hsqc_settings.is_some()
            || offset_hetcor_settings.is_some()
            || codex.is_some()
            || hdec_settings.is_some()
            || rfdr_name.is_some()
            || presto_name.is_some()
            || interrupted
            || optional_dec2
            || with_third_decoupling
            || lg_fm.is_some()
            || moist.is_some()
            || shaped_onepul.is_some()
            || shaped_two.is_some()
            || shaped_refocused.is_some()
            || seac7.is_some()
            || rotational_resonance.is_some()
            || masapt.is_some()
            || trapdor.is_some()
            || rad.is_some()
            || double_contact.is_some()
            || redor.is_some()
            || redor2.is_some()
            || dual_pulse.is_some()
            || ineptxy.is_some()
            || paired_contact.is_some()
            || paired_hetcor.is_some()
        {
            qmas::decoupling(params)?
        } else if let Some(name) = sequence.and_then(multipulse::method) {
            AcquisitionDecoupling::Multipulse(multipulse::Acquisition::read(params, name)?)
        } else if sequence == Some("tancpxfslg") {
            AcquisitionDecoupling::Fslg(Fslg::read(params)?)
        } else if matches!(sequence, Some("onepulcpm" | "tancpxcpm")) {
            AcquisitionDecoupling::Cpm(cpm::Cpm::read(params)?)
        } else {
            AcquisitionDecoupling::PhaseModulated(Decoupler::read(params, "H")?)
        };
        let cross_polarization = matches!(
            sequence,
            Some("tancpxref" | "r2inv1d" | "seac71d" | "fsredor")
        ) || matches!(sequence, Some("redor1tancp" | "redor2tancp"))
            || trapdor.is_some()
            || moist.is_some()
            || masapt.is_some()
            || transfer_name.is_some()
            || uses_recoupling
            || super_settings.is_some()
            || pisema_settings.is_some()
            || jmas_settings.is_some()
            || hmqc_settings.is_some()
            || hsqc_settings.is_some()
            || offset_hetcor_settings.is_some()
            || codex.is_some()
            || hdec_settings.is_some()
            || rfdr_name.is_some()
            || sequence.and_then(multipulse::method).is_some()
            || matches!(
                sequence,
                Some(
                    "tancpx"
                        | "tancpxidref"
                        | "tancpxdec2"
                        | "tancpxcpm"
                        | "cpcpmg1d"
                        | "tancpechocpmg1d"
                        | "tancpxecho"
                        | "lgcp"
                        | "tancpxhahnecho"
                        | "wisetancp2d"
                        | "wiselgcp2d"
                        | "hetcortancp2d"
                        | "hetcorlgcp2d"
                        | "cpinad2d"
                        | "tancpxt1"
                        | "tancpht1"
                        | "tancpxt1rho"
                        | "tancpht1rho"
                        | "tancpxfslg"
                        | "tancpxflip"
                        | "tancpxedit"
                        | "tancpxtoss"
                        | "tancpxtoss5"
                )
            );
        let contact_trigger = sequence == Some("tancpxhahnecho");
        let quadrupole_echo = sequence == Some("ssecho1d");
        let (observe_power, observe_width) = if presto_name.is_some()
            || lg_fm.is_some()
            || homoecho.is_some()
            || hh_settings.is_some()
            || detected_hetcor_settings.is_some()
            || tuning.is_some()
            || shaped_two.is_some()
        {
            (0, 0.0)
        } else if let Some(experiment) = &ineptxy {
            (experiment.x_power, 0.0)
        } else if jmas_xy_settings.is_some() {
            (0, 0.0)
        } else if let Some(experiment) = &rad {
            (experiment.contact.x_yx, 0.0)
        } else if let Some(contact) = &double_contact {
            (contact.x_yx, 0.0)
        } else if let Some(contact) = &paired_contact {
            (contact.x_power, 0.0)
        } else if paired_hetcor.is_some() {
            (power("aXhx")?, 0.0)
        } else if let Some(pulse) = &dual_pulse {
            (pulse.x_power, microseconds("pwX90", 0.05, 100.0)?)
        } else if decor.is_some() {
            (power("aXyx")?, 0.0)
        } else if cross_polarization {
            (power("aXhx")?, 0.0)
        } else if quadrupolar_sequence || sequence == Some("lgcp2d") {
            (0, 0.0)
        } else {
            (power("aX90")?, microseconds("pwX90", 0.05, 100.0)?)
        };
        let rfdr = rfdr_name
            .map(|name| rfdr::Rfdr::read(params, name == "tancp1dptrfdr"))
            .transpose()?;
        let presto = presto_name
            .map(|name| presto::Presto::read(params, name, &decoupling))
            .transpose()?;
        let receiver_delay = microseconds("rd", 0.05, 1000.0)?;
        let acquisition_delay = microseconds("ad", 2.05, 1000.0)?;
        let acquisition = bounded("at", 1e-6, (TIMER_LIMIT - 1) as f64 / super::CLOCK)?;
        // The stock solidspack sequence calls abort_dutycycle(d,10.0).
        let cpmg = cpmg_sequence
            .then(|| cpmg::Train::read(params, acquisition_delay))
            .transpose()?;
        let repeated_sweep = (sequence == Some("repdfs"))
            .then(|| qmas::RepeatedSweep::read(params))
            .transpose()?;
        let mut off = d1 + 4e-6;
        let mut tx = observe_width;
        if let Some(pulse) = &dual_pulse {
            let realized = delay_ticks(observe_width).max(pulse.y_width);
            tx = tx.max(realized as f64 / super::CLOCK);
        }
        if let Some(contact) = &paired_contact {
            tx += contact.duty_seconds;
        }
        if let Some(experiment) = &paired_hetcor {
            tx += experiment.duty();
        }
        if let Some(experiment) = &fsredor {
            tx += experiment.duty();
        }
        if let Some(decor) = &decor {
            let (_, maximum, _, _) = indirect.expect("Checked 2D timing");
            tx += (decor.excitation_ticks + decor.contact_ticks) as f64 / super::CLOCK;
            if decoupling.bounded_dseq_power().is_some() {
                tx += maximum;
            } else {
                off += decor.evolution as f64 / super::CLOCK;
            }
        }
        if let Some(trapdor) = &trapdor {
            tx += trapdor.duty_ticks() as f64 / super::CLOCK;
            off += trapdor.recovery as f64 / super::CLOCK;
        }
        if let Some(experiment) = &ineptxy {
            tx += experiment.duty(decoupling.bounded_dseq_power().is_some()) as f64 / super::CLOCK;
        }
        if let Some(experiment) = &rad {
            let (active, idle) = experiment.duty(decoupling.bounded_dseq_power().is_some());
            tx += active;
            off += idle;
        }
        if let Some(contact) = &double_contact {
            tx += contact.duty_seconds;
        }
        if let Some(experiment) = &redor {
            tx += experiment.duty();
        }
        if let Some(experiment) = &redor2 {
            tx += experiment.duty();
        }
        if let Some(tuning) = &tuning {
            tx += tuning.seconds();
        }
        if let Some(experiment) = &codex {
            let (active, inactive) = experiment.duty(&decoupling);
            tx += active as f64 / super::CLOCK;
            off += inactive as f64 / super::CLOCK;
        }
        if let Some(experiment) = &shaped_two {
            let enabled = !matches!(decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off));
            tx += experiment.duty_ticks(enabled) as f64 / super::CLOCK;
        }
        if let Some(experiment) = &rotational_resonance {
            tx += experiment.duty_ticks() as f64 / super::CLOCK;
        }
        if let Some(experiment) = &seac7 {
            tx += experiment.duty_time();
        }
        if let Some(experiment) = &shaped_refocused {
            tx += experiment.duty_ticks() as f64 / super::CLOCK;
        }
        if let Some(experiment) = &shaped_onepul {
            let decoupling_enabled =
                !matches!(decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off));
            tx += experiment.duty_ticks(decoupling_enabled) as f64 / super::CLOCK;
        }
        if let Some(experiment) = &homoecho {
            tx += experiment.active_ticks() as f64 / super::CLOCK;
        }
        if let Some(experiment) = &lg_fm {
            tx += experiment.duty_ticks() as f64 / super::CLOCK;
        }
        if let Some(experiment) = &masapt {
            tx += experiment.ticks() as f64 / super::CLOCK;
        }
        if let Some(presto) = &presto {
            tx += presto.ticks() as f64 / super::CLOCK;
        }
        if let Some(rfdr) = &rfdr {
            tx += rfdr.ticks() as f64 / super::CLOCK;
        }
        if let Some(repeat) = &repeated_sweep {
            let [hard, rd, sampling] =
                [observe_width, receiver_delay, acquisition].map(delay_ticks);
            let active = repeat.active(&decoupling, hard, rd, sampling);
            let elapsed = repeat.duration(hard, rd, sampling);
            tx = active as f64 / super::CLOCK;
            off += (elapsed - active) as f64 / super::CLOCK;
        } else if let Some(train) = &cpmg {
            let observed = train.observe_ticks() as f64 / super::CLOCK;
            let elapsed = train.ticks() as f64 / super::CLOCK;
            if matches!(decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off)) {
                tx += observed;
                off += elapsed - observed;
            } else {
                tx += elapsed;
            }
        } else if detected_hetcor_settings.is_none() {
            let sampling = receiver_delay + acquisition_delay + acquisition;
            if matches!(decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off))
                || matches!(&decoupling, AcquisitionDecoupling::Multipulse(program) if !program.enabled())
            {
                off += sampling;
            } else {
                tx += sampling;
            }
        }
        let gradient = gradient_name
            .map(|name| {
                let (gradient, active, idle) = gradients::Experiment::read(
                    name,
                    bounded,
                    seconds,
                    power,
                    receiver_delay + acquisition_delay + acquisition,
                    !matches!(decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off)),
                )?;
                tx += active;
                off += idle;
                Ok::<_, anyhow::Error>(gradient)
            })
            .transpose()?;
        let quadrupolar = if quadrupolar_sequence {
            let (evolution, maximum, _, quadrature) = indirect.unwrap_or((0.0, 0.0, 0, false));
            let enabled = !matches!(&decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off));
            let (quad, active, idle) = qmas::Quadrupolar::read(
                params,
                evolution,
                maximum,
                quadrature,
                enabled,
                sweeps.context("Missing quadrupolar pulse waveforms")?,
            )?;
            tx += active;
            off += idle;
            Some(quad)
        } else {
            None
        };
        let echo = if matches!(
            sequence,
            Some("hahnecho1d" | "ssecho1d" | "tancpxecho" | "tancpxhahnecho")
        ) {
            let width = seconds("pwXecho", 0.05e-6, 100e-6)?;
            let before = (seconds("t1Xecho", 0.0, 1.0)? - width / 2.0).max(0.0);
            let after = (seconds("t2Xecho", 0.0, 1.0)? - width / 2.0 - receiver_delay).max(0.0);
            tx += width;
            if !contact_trigger {
                tx += before + after;
            }
            let phases: &[u32] = match sequence {
                Some("tancpxecho") => &[0, 2, 1, 3, 2, 0, 3, 1],
                Some("ssecho1d") => &[0, 1, 2, 3, 2, 3, 0, 1],
                _ => &[0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3],
            };
            Some(Echo {
                phases,
                power: power("aXecho")?,
                before: delay_ticks(before),
                width: delay_ticks(width),
                after: delay_ticks(after),
            })
        } else {
            None
        };
        let contact = if matches!(sequence, Some("sammymstlk2d" | "moistlkcp")) {
            let duration = seconds("tHX", 0.2e-6, 0.05)?;
            let proton_width = seconds("pwH90", 0.05e-6, 100e-6)?;
            tx += duration + proton_width;
            if let Some(experiment) = &moist {
                tx += experiment.prelock_ticks() as f64 / super::CLOCK;
            }
            Some(Contact {
                proton_width: delay_ticks(proton_width),
                excitation_power: power("aH90")?,
                proton_power: power("aHhx")?,
                ticks: delay_ticks(duration / 3.0),
                ramp: None,
            })
        } else if cross_polarization {
            let shape = params.text("shHX").context("Missing 400-MR shHX")?;
            let observe_ramp = match params.text("chHX") {
                Some("fr") => false,
                Some("to") => true,
                _ => anyhow::bail!("400-MR tancpx chHX must be fr or to"),
            };
            ensure!(
                matches!(shape, "c" | "l" | "t"),
                "400-MR contact shape must be c, l, or t"
            );
            let offset = bounded("ofHX", -50_000.0, 50_000.0)?;
            ensure!(
                (trapdor.is_none()
                    && !with_third_decoupling
                    && redor.is_none()
                    && redor2.is_none())
                    || shape == "c" && offset == 0.0,
                "400-MR three-channel solids require a constant on-carrier contact"
            );
            let duration = seconds("tHX", 0.2e-6, 0.05)?;
            let (proton_width, excitation_power) = if let Some(trapdor) = &trapdor {
                (0.0, trapdor.proton_fine)
            } else {
                (seconds("pwH90", 0.05e-6, 100e-6)?, power("aH90")?)
            };
            tx += proton_width + duration;
            let step = f64::from(ramp::STEP_TICKS) * ramp::TICK;
            let ticks = delay_ticks((duration / step + 0.5).floor() * step);
            let ramp = if shape == "c" && offset.abs() < 1.0 {
                None
            } else {
                let channel = if observe_ramp { "aXhx" } else { "aHhx" };
                let mean = bounded(channel, 0.01, 4095.0)?;
                let width = if shape == "c" {
                    0.0
                } else {
                    bounded("dHX", -4095.0, 4095.0)?
                };
                let slope = if shape != "t" {
                    1e12
                } else {
                    bounded("bHX", 1e-6, 1e6)?
                };
                Some(Ramp::build(
                    observe_ramp,
                    mean,
                    width,
                    slope,
                    offset,
                    ticks as u32,
                )?)
            };
            Some(Contact {
                proton_width: delay_ticks(proton_width),
                excitation_power,
                proton_power: power("aHhx")?,
                ticks,
                ramp,
            })
        } else {
            None
        };
        let toss = if matches!(sequence, Some("onepultoss" | "tancpxtoss")) {
            let rate = bounded("srate", 500.0, f64::MAX)?;
            let width = seconds("pwXtoss", 0.05e-6, 100e-6)?;
            let train = toss::Toss::new(rate, width, power("aXtoss")?)?;
            // Proton decoupling is on for the entire emitted TOSS pulse train.
            tx += train.ticks() as f64 / super::CLOCK;
            Some(train)
        } else {
            None
        };
        let toss5 = if sequence == Some("tancpxtoss5") {
            let rate = bounded("srate", 500.0, f64::MAX)?;
            let width = seconds("pwXtoss", 0.05e-6, 100e-6)?;
            let train = toss5::Toss5::new(rate, width, power("aXtoss")?)?;
            tx += train.ticks() as f64 / super::CLOCK;
            Some(train)
        } else {
            None
        };
        let idref = if interrupted {
            let rate = bounded("srate", 500.0, f64::MAX)?;
            let width = seconds("pwXidref", 0.05e-6, 100e-6)?;
            let gap = seconds("t1Xidref", 0.05e-6, 2e-3)?;
            let refocusing =
                idref::InterruptedRefocusing::new(rate, width, gap, power("aXidref")?)?;
            let [transmit, idle] = refocusing.duty(&decoupling);
            tx += transmit;
            off += idle;
            Some(refocusing)
        } else {
            None
        };
        let mut exsy = None;
        let mut wise = None;
        let mut hetcor = None;
        let mut inad = None;
        let mut lg_evolution = None;
        let mut transfer = None;
        let mut recoupling = None;
        let mut super2d = None;
        let mut pisema = None;
        let mut shaped_jmas = None;
        let mut jmas_xy = None;
        let mut tancpxhdec = None;
        let mut proton_correlation = None;
        let mut mas_hmqc = None;
        let mut mas_hsqc = None;
        let mut offset_hetcor = None;
        let mut detected_hetcor = None;
        if let Some((evolution, maximum, increment, quadrature)) =
            indirect.filter(|_| !quadrupolar_sequence)
        {
            if let Some(settings) = hmqc_settings {
                let experiment = mas_hmqc::MasHmqc::new(settings, evolution, increment, quadrature);
                tx += experiment.ticks() as f64 / super::CLOCK;
                mas_hmqc = Some(experiment);
            } else if let Some(settings) = hsqc_settings {
                let experiment = mas_hsqc::MasHsqc::new(settings, evolution, increment, quadrature);
                tx += experiment.ticks() as f64 / super::CLOCK;
                mas_hsqc = Some(experiment);
            } else if let Some(settings) = offset_hetcor_settings {
                let experiment = offset_hetcor::OffsetHetcor::new(settings, increment, quadrature);
                let (active, inactive) = experiment.duty_ticks();
                tx += active as f64 / super::CLOCK;
                off += inactive as f64 / super::CLOCK;
                offset_hetcor = Some(experiment);
            } else if let Some(settings) = detected_hetcor_settings {
                let experiment = detected_hetcor::DetectedHetcor::new(
                    settings, evolution, maximum, increment, quadrature,
                );
                let (active, inactive) = experiment.duty_times(
                    delay_ticks(receiver_delay)
                        + delay_ticks(acquisition_delay)
                        + delay_ticks(acquisition),
                );
                tx += active as f64 / super::CLOCK;
                off += inactive as f64 / super::CLOCK;
                detected_hetcor = Some(experiment);
            } else if let Some(settings) = hh_settings {
                let experiment =
                    hh2dhdec::ProtonCorrelation::new(settings, evolution, increment, quadrature);
                let (active, inactive) = experiment.duty_times();
                tx += active;
                off += inactive;
                proton_correlation = Some(experiment);
            } else if let Some(settings) = hdec_settings {
                let experiment = tancpxhdec::HeteronuclearDecoupling::new(
                    settings, evolution, maximum, increment, quadrature,
                );
                tx += experiment.duty_time(&decoupling);
                tancpxhdec = Some(experiment);
            } else if let Some(settings) = jmas_xy_settings {
                let experiment = pboxpulse::JmasXy::new(settings, evolution, quadrature)?;
                tx += experiment.duty(&decoupling);
                jmas_xy = Some(experiment);
            } else if let Some(settings) = jmas_settings {
                let experiment = pboxpulse::Jmas::new(settings, evolution, quadrature)?;
                tx += experiment.duty_time(&decoupling);
                shaped_jmas = Some(experiment);
            } else if let Some(settings) = pisema_settings {
                let tilt = if settings.tilt_count() == 0 {
                    0
                } else {
                    delay_ticks(seconds("pwHtilt", 0.05e-6, 100e-6)?)
                };
                tx += settings.duty_time(maximum, tilt);
                pisema = Some(pisema::Pisema::new(
                    settings,
                    delay_ticks(evolution),
                    tilt,
                    increment == 0 && !quadrature,
                ));
            } else if let Some(settings) = super_settings {
                let experiment = super2d::Super::new(settings, evolution, quadrature);
                let active = !matches!(&decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off));
                tx += experiment.duty_time(maximum, active);
                super2d = Some(experiment);
            } else if let Some(programs) = recoupling_programs {
                let decoupled = !matches!(&decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off));
                let (program, active, inactive) = recoupling::Recoupling::read(
                    params, programs, evolution, maximum, quadrature, increment, decoupled,
                )?;
                tx += active;
                off += inactive;
                recoupling = Some(program);
            } else if let Some(name) = transfer_name {
                let (experiment, active) = transfers::Transfer::read(
                    params,
                    name,
                    evolution,
                    maximum,
                    quadrature,
                    &decoupling,
                )?;
                tx += active;
                transfer = Some(experiment);
            } else if let Some(fslg) = fslg {
                let tilt = seconds("pwHtilt", 0.05e-6, 100e-6)?;
                let (evolution, refocused) = if sequence == Some("hetcorlgcp2d") {
                    let carbon = seconds("pwX90", 0.05e-6, 50e-6)?;
                    let half = delay_ticks((evolution / 2.0 - carbon).max(0.0));
                    let carbon_pulse = delay_ticks(2.0 * carbon);
                    tx += 3.0 * tilt + maximum.max(2.0 * carbon);
                    (
                        2 * half + carbon_pulse,
                        Some(hetcor::Refocused {
                            half,
                            carbon_pulse,
                            tppi: 2 * (increment % 2),
                        }),
                    )
                } else {
                    let width = seconds("pwH90", 0.05e-6, 100e-6)?;
                    ensure!(
                        width - tilt >= 0.05e-6,
                        "400-MR HETCOR pwH90 must exceed pwHtilt by at least four ticks"
                    );
                    tx += tilt + maximum;
                    (delay_ticks(evolution), None)
                };
                hetcor = Some(hetcor::Hetcor {
                    evolution,
                    tilt: delay_ticks(tilt),
                    quadrature,
                    refocused,
                    fslg,
                });
            } else if sequence == Some("cpinad2d") {
                let (experiment, rf_window) =
                    inad::Inad::read(params, evolution, maximum, increment, quadrature)?;
                tx += rf_window;
                inad = Some(experiment);
            } else if sequence == Some("lgcp2d") {
                let width = seconds("pwH90", 0.05e-6, 100e-6)?;
                let tilt = seconds("pwHtilt", 0.0, 100e-6)?;
                ensure!(
                    tilt == 0.0 || tilt >= 0.05e-6,
                    "400-MR lgcp2d tilt must reach four ticks"
                );
                lg_evolution = Some(lgcp::Evolution {
                    excitation: power("aH90")?,
                    proton_width: delay_ticks(width),
                    tilt: delay_ticks(tilt),
                    contact: delay_ticks(evolution),
                    program: lg_programs.context("Missing 400-MR lgcp2d phase patterns")?,
                });
                tx += width + tilt + maximum + seconds("tHX", 0.0, 0.05)?;
            } else if matches!(sequence, Some("wisetancp2d" | "wiselgcp2d")) {
                let mixing = seconds("tHmix", 0.0, 600.0)?;
                tx += 2.0 * seconds("pwH90", 0.05e-6, 100e-6)?;
                off += mixing;
                let lg = if sequence == Some("wiselgcp2d") {
                    let tilt = seconds("pwHtilt", 0.0, 100e-6)?;
                    ensure!(
                        tilt == 0.0 || tilt >= 0.05e-6,
                        "400-MR wiselgcp2d tilt must reach four ticks"
                    );
                    let decoupling = wise::ObserveDecoupling::read(params)?;
                    tx += tilt;
                    if decoupling.active() {
                        tx += maximum;
                    } else {
                        off += evolution;
                    }
                    Some(wise::LeeGoldburg {
                        tilt: delay_ticks(tilt),
                        decoupling,
                    })
                } else {
                    off += evolution;
                    None
                };
                wise = Some(wise::Wise {
                    evolution: delay_ticks(evolution),
                    mixing: delay_ticks(mixing),
                    quadrature,
                    lg,
                });
            } else {
                let mixing = seconds("tXmix", 0.0, 600.0)?;
                let proton_mix = bounded("aHmix", 0.0, 4095.0)?;
                tx += 2.0 * observe_width + maximum;
                off += mixing;
                // The solidspack duty calculation counts the mixing delay as off.
                // Count the actual CW gate window as well when mixing uses proton RF.
                if proton_mix > 0.0 {
                    let duty = duty_percent(tx + mixing, off - mixing);
                    ensure!(
                        duty <= 10.0,
                        "400-MR EXSY RF duty with the proton mixing gate on is {duty:.2}%, above 10%"
                    );
                }
                exsy = Some(exsy::Exsy {
                    evolution: delay_ticks(evolution),
                    mixing: delay_ticks(mixing),
                    proton_mix_power: (proton_mix > 0.0)
                        .then_some((proton_mix * (65535.0 / 4095.0)) as u32),
                    quadrature,
                });
            }
        }
        let spin = match sequence {
            Some("onepult1rho") => {
                let duration = relaxation.context("Missing onepult1rho tlock")?;
                let spin = spin::Spin::lock(params, duration, power("aXlock")?)?;
                tx += spin.ticks() as f64 / super::CLOCK;
                Some(spin)
            }
            Some("onepulHrr" | "onepulhrr") => {
                let spin =
                    spin::Spin::rotary(rotary_duration(params)?, bounded("aHrr", 0.0, 4095.0)?)?;
                tx += spin.ticks() as f64 / super::CLOCK;
                Some(spin)
            }
            _ => None,
        };
        let flipback = if sequence == Some("tancpxflip") {
            let width = seconds("pwX90", 0.05e-6, 100e-6)?;
            tx += width;
            Some(Flipback {
                width: delay_ticks(width),
                power: power("aX90")?,
            })
        } else {
            None
        };
        let contact_lock = if matches!(sequence, Some("tancpxt1rho" | "tancpht1rho")) {
            let duration = relaxation.context("Missing CP spin-lock tlock")?;
            let ticks = delay_ticks(duration);
            ensure!(
                duration == 0.0 || ticks >= 4,
                "400-MR CP tlock must be zero or at least four ticks"
            );
            tx += ticks as f64 / super::CLOCK;
            let lock_power =
                |name| bounded(name, 0.0, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
            let proton_power = lock_power("aHlock")?;
            Some(if sequence == Some("tancpxt1rho") {
                ContactLock::Carbon {
                    observe_power: lock_power("aXlock")?,
                    proton_power,
                    ticks,
                }
            } else {
                ContactLock::Proton {
                    power: proton_power,
                    ticks,
                }
            })
        } else {
            None
        };
        let contact_edit = if sequence == Some("tancpxedit") {
            let duration = [
                bounded("t1HXedit", 0.0, 1.0)?,
                bounded("t2HXedit", 0.0, 1.0)?,
            ];
            tx += duration.iter().sum::<f64>();
            Some(ContactEdit {
                power: [power("aXhxedit")?, power("aHhxedit")?],
                delay: duration.map(delay_ticks),
            })
        } else {
            None
        };
        let mut cp_relaxation = None;
        let mut inversion = None;
        if let Some(delay) = relaxation.filter(|_| {
            codex.is_none()
                && spin.is_none()
                && contact_lock.is_none()
                && shaped_two.is_none()
                && rotational_resonance.is_none()
        }) {
            if sequence != Some("satrec1d") {
                off += delay;
            }
            if sequence == Some("tancpxt1") {
                let width = seconds("pwX90", 0.05e-6, 100e-6)?;
                tx += 2.0 * width;
                cp_relaxation = Some(relaxation::Relaxation {
                    delay: delay_ticks(delay),
                    width: delay_ticks(width),
                    power: power("aX90")?,
                });
            } else if sequence == Some("satrec1d") {
                ensure!(
                    params.number("ofXsat") == Some(0.0),
                    "400-MR satrec1d requires on-resonance saturation"
                );
                let count = bounded("qXsat", 1.0, 32_767.0)?;
                ensure!(
                    count.fract() == 0.0,
                    "400-MR satrec1d qXsat must be an integer"
                );
                let width = seconds("pwXsat", 0.2e-6, 100e-6)?;
                let cycle = seconds("tXsat", 0.4e-6, 0.1)?;
                let saturation = saturation::Saturation::new(width, cycle, count as u32)?;
                tx += saturation.rf_ticks() as f64 / super::CLOCK;
                inversion = Some(inversion::Inversion {
                    delay: delay_ticks(delay),
                    preparation: inversion::Preparation::Saturation(saturation),
                    power: power("aXsat")?,
                });
            } else {
                let (width_name, power_name) = if cross_polarization {
                    ("pwH180", "aH180")
                } else {
                    ("pwX180", "aX180")
                };
                let width = seconds(width_name, 0.05e-6, 100e-6)?;
                tx += width;
                inversion = Some(inversion::Inversion {
                    delay: delay_ticks(delay),
                    preparation: inversion::Preparation::Pulse(delay_ticks(width)),
                    power: power(power_name)?,
                });
            }
        }
        let depth = if sequence == Some("onepuldpth") {
            let width = seconds("pwX180", 0.0, 100e-6)?;
            ensure!(
                width == 0.0 || width >= 0.05e-6,
                "400-MR DEPTH pulse must reach four ticks"
            );
            tx += 2.0 * width;
            Some(depth::Depth {
                width: delay_ticks(width),
                power: power("aX180")?,
            })
        } else {
            None
        };
        let lg_tilt = if sequence == Some("lgcp") {
            let tilt = seconds("pwHtilt", 0.0, 100e-6)?;
            ensure!(
                tilt == 0.0 || tilt >= 0.05e-6,
                "400-MR lgcp tilt must reach four ticks"
            );
            tx += tilt;
            Some(delay_ticks(tilt))
        } else {
            None
        };
        if diagnostic
            .as_ref()
            .is_some_and(diagnostics::Diagnostic::requires_mas)
        {
            // External triggers can arrive immediately. Count only guaranteed off time.
            tx += 3.0 * observe_width;
            off += 10e-6;
        }
        if third_decoupling
            .as_ref()
            .and_then(AcquisitionDecoupling::bounded_dseq_power)
            .is_some()
            && decoupling.bounded_dseq_power().is_none()
        {
            // H and Y overlap during readout. Include Y when H is off.
            let window = receiver_delay + acquisition_delay + acquisition;
            tx += window;
            off -= window;
        }
        check_duty(tx, off)?;
        Ok(Self {
            d1: console_delay_ticks(d1, console_id),
            observe_power,
            observe_width: delay_ticks(observe_width),
            decoupling,
            third_decoupling,
            decor,
            rad,
            double_contact,
            dual_pulse,
            ineptxy,
            paired_contact,
            paired_hetcor,
            redor,
            redor2,
            spin,
            receiver_delay: console_delay_ticks(receiver_delay, console_id),
            acquisition_delay: console_delay_ticks(acquisition_delay, console_id),
            acquisition: delay_ticks(acquisition),
            scans: bounded("nt", 1.0, 32_767.0)? as u32,
            echo,
            contact,
            trapdor,
            contact_lock,
            contact_edit,
            flipback,
            exsy,
            wise,
            hetcor,
            inad,
            relaxation: cp_relaxation,
            inversion,
            toss,
            toss5,
            idref,
            optional_dec2,
            contact_trigger,
            depth,
            quadrupole_echo,
            quadrupolar,
            cpmg,
            repeated_sweep,
            diagnostic,
            lg_tilt,
            lg_fm,
            lg_evolution,
            gradient,
            transfer,
            recoupling,
            super2d,
            pisema,
            masapt,
            homoecho,
            shaped_onepul,
            shaped_two,
            shaped_refocused,
            shaped_jmas,
            jmas_xy,
            fsredor,
            seac7,
            tancpxhdec,
            proton_correlation,
            mas_hmqc,
            mas_hsqc,
            offset_hetcor,
            detected_hetcor,
            codex,
            tuning,
            rotational_resonance,
            moist,
            rfdr,
            presto,
        })
    }

    pub fn uses_gradient(&self) -> bool {
        self.gradient.is_some()
    }

    pub(super) fn final_rf_gate(&self, node: &str, gate: u32) -> u32 {
        if node == "rf1" && (self.repeated_sweep.is_some() || self.tuning.is_some()) {
            gate
        } else {
            gate & !0x0002_0000
        }
    }

    pub fn activates_gradient(&self) -> bool {
        self.gradient
            .as_ref()
            .is_some_and(gradients::Experiment::activates_gradient)
    }

    pub fn uses_decoupler(&self) -> bool {
        self.jmas_xy.is_some()
            || self.contact.is_some()
            || self.rad.is_some()
            || self.double_contact.is_some()
            || self.ineptxy.as_ref().is_some_and(ineptxy::Inept::mixes)
            || self.paired_contact.is_some()
            || self.paired_hetcor.is_some()
            || self.redor.as_ref().is_some_and(|experiment| {
                experiment.cycles != 0 && experiment.mixing_power.is_some()
            })
            || self
                .redor2
                .as_ref()
                .is_some_and(|experiment| experiment.count >= 0 && experiment.mixing.is_some())
            || self.detected_hetcor.is_some()
            || self
                .shaped_refocused
                .as_ref()
                .is_some_and(pboxpulse::Refocused::mixing_rf)
            || self.presto.is_some()
            || self.lg_evolution.is_some()
            || self.lg_fm.is_some()
            || self
                .quadrupolar
                .as_ref()
                .is_some_and(qmas::Quadrupolar::drives_decoupler)
            || !matches!(self.decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Off))
    }

    pub(super) fn uses_third_transmitter(&self) -> bool {
        self.fsredor
            .as_ref()
            .is_some_and(pboxpulse::FrequencySelective::starts_rf3)
            || self.jmas_xy.is_some()
            || self.trapdor.is_some()
            || self.rad.is_some()
            || self.double_contact.is_some()
            || self.dual_pulse.is_some()
            || self.ineptxy.is_some()
            || self.paired_contact.is_some()
            || self.paired_hetcor.is_some()
            || self
                .redor
                .as_ref()
                .is_some_and(|experiment| experiment.cycles != 0 && experiment.y_active)
            || self
                .redor2
                .as_ref()
                .is_some_and(|experiment| experiment.count > 0 && experiment.y_active)
            || self.decor.is_some()
            || self
                .third_decoupling
                .as_ref()
                .and_then(AcquisitionDecoupling::bounded_dseq_power)
                .is_some()
    }

    pub(super) fn additional_coarse_power(&self) -> Option<[f64; 3]> {
        self.jmas_xy
            .as_ref()
            .map(pboxpulse::JmasXy::coarse)
            .or_else(|| {
                self.fsredor
                    .as_ref()
                    .map(pboxpulse::FrequencySelective::coarse)
            })
    }

    pub(super) fn three_channel_power(&self) -> Option<[(u32, u64); 3]> {
        let window = self.acquisition_durations().iter().sum();
        let h_acq = self
            .decoupling
            .bounded_dseq_power()
            .map_or((0, 0), |power| (power, window));
        if let (Some(trapdor), Some(contact)) = (&self.trapdor, &self.contact) {
            return Some([
                (self.observe_power, contact.ticks),
                (
                    trapdor.proton_fine.max(contact.proton_power).max(h_acq.0),
                    trapdor.proton_ticks() + contact.ticks + h_acq.1,
                ),
                (trapdor.third_fine, trapdor.evolution),
            ]);
        }
        if let Some(experiment) = &self.jmas_xy {
            return Some(experiment.power(h_acq));
        }
        if let Some(experiment) = &self.fsredor {
            return Some(experiment.power(self, self.contact.as_ref()?, h_acq));
        }
        if let Some(experiment) = &self.rad {
            return Some(experiment.power(h_acq, self.decoupling.bounded_dseq_power().is_some()));
        }
        if let Some(contact) = &self.double_contact {
            return Some([
                (self.observe_power, contact.yx_ticks),
                (
                    contact
                        .h_excitation
                        .max(contact.h_hy)
                        .max(contact.h_yx)
                        .max(h_acq.0),
                    contact.h_width + contact.hy_ticks + contact.yx_ticks + h_acq.1,
                ),
                (
                    contact.y_excitation.max(contact.y_hy).max(contact.y_yx),
                    contact.y_width + contact.hy_ticks + contact.yx_ticks,
                ),
            ]);
        }
        if let Some(pulse) = &self.dual_pulse {
            return Some([
                (self.observe_power, self.observe_width),
                h_acq,
                (pulse.y_power, pulse.y_width),
            ]);
        }
        if let Some(experiment) = &self.ineptxy {
            return Some(experiment.power(h_acq));
        }
        if let Some(contact) = &self.paired_contact {
            return Some(contact.power(h_acq));
        }
        if let Some(experiment) = &self.paired_hetcor {
            return Some(experiment.power(h_acq));
        }
        if let Some(experiment) = &self.redor {
            let count = u64::from(experiment.cycles);
            let (x_preparation, h_contact) =
                self.contact
                    .as_ref()
                    .map_or((self.observe_width, (0, 0)), |contact| {
                        (
                            contact.ticks,
                            (
                                contact.excitation_power.max(contact.proton_power),
                                contact.proton_width + contact.ticks,
                            ),
                        )
                    });
            let h_mixing = experiment
                .mixing_power
                .map_or((0, 0), |power| (power, experiment.ticks()));
            return Some([
                (
                    self.observe_power.max(experiment.x_power),
                    x_preparation + count * experiment.x_width,
                ),
                (
                    h_contact.0.max(h_mixing.0).max(h_acq.0),
                    h_contact.1 + h_mixing.1 + h_acq.1,
                ),
                (
                    experiment.y_power,
                    if experiment.y_active {
                        count * experiment.y_width
                    } else {
                        0
                    },
                ),
            ]);
        }
        if let Some(experiment) = &self.redor2 {
            let (x_preparation, h_contact) =
                self.contact
                    .as_ref()
                    .map_or((self.observe_width, (0, 0)), |contact| {
                        (
                            contact.ticks,
                            (
                                contact.excitation_power.max(contact.proton_power),
                                contact.proton_width + contact.ticks,
                            ),
                        )
                    });
            let h_mixing = experiment
                .mixing
                .map_or((0, 0), |power| (power, experiment.ticks()));
            return Some([
                (
                    self.observe_power.max(experiment.x_power),
                    x_preparation
                        + if experiment.count >= 0 {
                            experiment.x_width
                        } else {
                            0
                        },
                ),
                (
                    h_contact.0.max(h_mixing.0).max(h_acq.0),
                    h_contact.1 + h_mixing.1 + h_acq.1,
                ),
                (
                    experiment.y_power,
                    if experiment.y_active {
                        2 * u64::from(experiment.count.max(0) as u32) * experiment.y_width
                    } else {
                        0
                    },
                ),
            ]);
        }
        let y_acq = self
            .third_decoupling
            .as_ref()?
            .bounded_dseq_power()
            .map_or((0, 0), |power| (power, window));
        if let Some(decor) = &self.decor {
            let h_window = self
                .decoupling
                .bounded_dseq_power()
                .map_or((0, 0), |power| {
                    (power, decor.evolution + decor.contact_ticks + window)
                });
            return Some([
                (self.observe_power, decor.contact_ticks),
                h_window,
                (
                    decor.excitation_power.max(decor.contact_power).max(y_acq.0),
                    decor.excitation_ticks + decor.contact_ticks + y_acq.1,
                ),
            ]);
        }
        let (observe, h_window) = self
            .contact
            .as_ref()
            .map_or((self.observe_width, h_acq), |cp| {
                (
                    cp.ticks,
                    (
                        cp.excitation_power.max(cp.proton_power).max(h_acq.0),
                        cp.proton_width + cp.ticks + h_acq.1,
                    ),
                )
            });
        Some([(self.observe_power, observe), h_window, y_acq])
    }

    pub fn seconds(&self) -> f64 {
        if let Some(tuning) = &self.tuning {
            return self.d1 as f64 / super::CLOCK + tuning.seconds();
        }
        if let Some(repeat) = &self.repeated_sweep {
            return (self.d1
                + 2 * TICKS_2US
                + repeat.duration(self.observe_width, self.receiver_delay, self.acquisition))
                as f64
                / super::CLOCK;
        }
        if let Some(train) = &self.cpmg {
            let excitation = self
                .contact
                .as_ref()
                .map_or(self.observe_width, |cp| cp.proton_width + cp.ticks);
            return (self.d1 + 2 * TICKS_2US + excitation + train.ticks()) as f64 / super::CLOCK;
        }
        let trigger_time = if self.contact_trigger {
            0
        } else {
            2 * TICKS_2US
        };
        (self.d1
            + trigger_time
            + self
                .dual_pulse
                .as_ref()
                .map_or(self.observe_width, |pulse| {
                    self.observe_width.max(pulse.y_width)
                })
            + self.decor.as_ref().map_or(0, |decor| {
                decor.excitation_ticks + decor.evolution + decor.contact_ticks
            })
            + self.transfer.as_ref().map_or(0, transfers::Transfer::ticks)
            + self.seac7.as_ref().map_or(0, seac7::Seac7::ticks)
            + self.mas_hmqc.as_ref().map_or(0, mas_hmqc::MasHmqc::ticks)
            + self.mas_hsqc.as_ref().map_or(0, mas_hsqc::MasHsqc::ticks)
            + self.codex.as_ref().map_or(0, |experiment| {
                let (active, inactive) = experiment.duty(&self.decoupling);
                active + inactive
            })
            + self.detected_hetcor.as_ref().map_or(0, |experiment| {
                let (active, inactive) = experiment.duty_times(0);
                active + inactive
            })
            + self.offset_hetcor.as_ref().map_or(0, |experiment| {
                let (active, inactive) = experiment.duty_ticks();
                active + inactive
            })
            + self
                .proton_correlation
                .as_ref()
                .map_or(0, hh2dhdec::ProtonCorrelation::ticks)
            + self
                .tancpxhdec
                .as_ref()
                .map_or(0, |experiment| experiment.ticks(self))
            + self.shaped_jmas.as_ref().map_or(0, pboxpulse::Jmas::ticks)
            + self.jmas_xy.as_ref().map_or(0, pboxpulse::JmasXy::ticks)
            + self
                .fsredor
                .as_ref()
                .map_or(0, pboxpulse::FrequencySelective::ticks)
            + self
                .rotational_resonance
                .as_ref()
                .map_or(0, pboxpulse::RotationalResonance::ticks)
            + self
                .recoupling
                .as_ref()
                .map_or(0, recoupling::Recoupling::ticks)
            + self.super2d.as_ref().map_or(0, super2d::Super::ticks)
            + self.rfdr.as_ref().map_or(0, rfdr::Rfdr::ticks)
            + self.presto.as_ref().map_or(0, presto::Presto::ticks)
            + self
                .shaped_onepul
                .as_ref()
                .map_or(0, pboxpulse::ShapedOnepul::ticks)
            + self
                .shaped_two
                .as_ref()
                .map_or(0, pboxpulse::ShapedTwoPul::ticks)
            + self
                .shaped_refocused
                .as_ref()
                .map_or(0, pboxpulse::Refocused::ticks)
            + self.masapt.as_ref().map_or(0, masapt::MasApt::ticks)
            + self.homoecho.as_ref().map_or(0, homoecho::HomoEcho::ticks)
            + self
                .moist
                .as_ref()
                .map_or(0, |experiment| experiment.extra_ticks(self))
            + self.lg_fm.as_ref().map_or(0, lgcp::FmContact::ticks)
            + self.lg_tilt.unwrap_or(0)
            + self
                .gradient
                .as_ref()
                .map_or(0, gradients::Experiment::ticks)
            + self.lg_evolution.as_ref().map_or(0, lgcp::Evolution::ticks)
            + self.diagnostic.as_ref().map_or(0, |diagnostic| {
                diagnostic.estimated_ticks(self.observe_width)
            })
            + self.spin.as_ref().map_or(0, spin::Spin::ticks)
            + self.contact_lock.as_ref().map_or(0, ContactLock::ticks)
            + self.contact_edit.as_ref().map_or(0, ContactEdit::ticks)
            + self
                .trapdor
                .as_ref()
                .map_or(0, |trapdor| trapdor.duty_ticks() + trapdor.recovery)
            + self.rad.as_ref().map_or(0, dcptan_rad::Rad::elapsed)
            + self
                .double_contact
                .as_ref()
                .map_or(0, dcptan::DoubleContact::preparation_ticks)
            + self.ineptxy.as_ref().map_or(0, ineptxy::Inept::ticks)
            + self
                .paired_contact
                .as_ref()
                .map_or(0, tancpxyr::PairedContact::ticks)
            + self
                .paired_hetcor
                .as_ref()
                .map_or(0, hetcorxyr::PairedHetcor::ticks)
            + self.redor.as_ref().map_or(0, redor::Redor::ticks)
            + self.redor2.as_ref().map_or(0, redor2::Symmetric::ticks)
            + self.flipback.as_ref().map_or(0, |flipback| flipback.width)
            + self.hetcor.as_ref().map_or(0, hetcor::Hetcor::extra_ticks)
            + self.inad.as_ref().map_or(0, inad::Inad::ticks)
            + self.echo.as_ref().map_or(0, Echo::ticks)
            + self
                .contact
                .as_ref()
                .map_or(0, |contact| contact.proton_width + contact.ticks)
            + self.exsy.as_ref().map_or(0, |exsy| {
                2 * self.observe_width + exsy.evolution + exsy.mixing
            })
            + self
                .wise
                .as_ref()
                .zip(self.contact.as_ref())
                .map_or(0, |(wise, contact)| {
                    2 * contact.proton_width
                        + wise.evolution
                        + wise.mixing
                        + wise.lg.as_ref().map_or(0, |lg| lg.tilt)
                })
            + self
                .relaxation
                .as_ref()
                .map_or(0, |cycle| 2 * cycle.width + cycle.delay)
            + self
                .inversion
                .as_ref()
                .map_or(0, |cycle| cycle.preparation.ticks() + cycle.delay)
            + self.depth.as_ref().map_or(0, |depth| 2 * depth.width)
            + self.toss.as_ref().map_or(0, toss::Toss::ticks)
            + self.toss5.as_ref().map_or(0, toss5::Toss5::ticks)
            + self
                .pisema
                .as_ref()
                .map_or(0, |spinlocks| spinlocks.ticks(self))
            + self
                .idref
                .as_ref()
                .map_or(0, idref::InterruptedRefocusing::ticks)
            + self
                .quadrupolar
                .as_ref()
                .map_or(0, qmas::Quadrupolar::ticks)
            + self.moist.as_ref().map_or_else(
                || {
                    self.pisema
                        .as_ref()
                        .map_or(self.receiver_delay, |spinlocks| {
                            spinlocks.receiver_ticks(self)
                        })
                },
                |experiment| experiment.sampling_delay(self),
            )
            + self.acquisition_delay) as f64
            / super::CLOCK
    }

    pub fn initial_phase(&self) -> Vec<(usize, u32)> {
        self.inad
            .as_ref()
            .map(inad::Inad::initial_phase)
            .into_iter()
            .chain(
                self.fsredor
                    .as_ref()
                    .map(pboxpulse::FrequencySelective::count_register),
            )
            .chain(
                self.quadrupolar
                    .as_ref()
                    .and_then(qmas::Quadrupolar::initial_phase),
            )
            .chain(self.cpmg.as_ref().map(cpmg::Train::initial_phase))
            .chain(self.redor.as_ref().map(redor::Redor::initial_phase))
            .chain(self.redor2.as_ref().map(redor2::Symmetric::initial_phase))
            .chain(self.codex.as_ref().map(codex::Codex::initial_phase))
            .chain(
                self.tancpxhdec
                    .as_ref()
                    .and_then(tancpxhdec::HeteronuclearDecoupling::initial_phase),
            )
            .chain(
                self.repeated_sweep
                    .as_ref()
                    .map(qmas::RepeatedSweep::initial_phase),
            )
            .chain(
                self.recoupling
                    .as_ref()
                    .and_then(recoupling::Recoupling::initial_phase)
                    .into_iter()
                    .flatten(),
            )
            .chain(
                self.diagnostic
                    .as_ref()
                    .map(diagnostics::Diagnostic::initial_phase),
            )
            .collect()
    }

    pub fn pattern(&self) -> Option<Record> {
        if self.detected_hetcor.is_some() {
            return None;
        }
        if self
            .transfer
            .as_ref()
            .is_some_and(|transfer| !transfer.uses_acquisition_pattern())
        {
            return None;
        }
        let id = self.decoupler_pattern_id();
        match &self.decoupling {
            AcquisitionDecoupling::PhaseModulated(decoupler) => Some(decoupler.record(id)),
            AcquisitionDecoupling::Fslg(fslg) => Some(fslg.record(id)),
            AcquisitionDecoupling::Multipulse(program) => program.record(id),
            AcquisitionDecoupling::Cpm(cpm) => cpm.record(id),
        }
    }

    pub(super) fn order_patterns(&self, records: &mut [Record]) {
        if self.tancpxhdec.is_some() || self.offset_hetcor.is_some() {
            records.sort_unstable_by_key(|record| record.number);
        }
    }

    pub fn preparation_patterns(&self, node: &str, records: &mut Vec<Record>) {
        if node == "rf1"
            && let Some(rad) = &self.rad
        {
            rad.patterns(self, records);
        }

        if node == "rf3"
            && let Some(AcquisitionDecoupling::PhaseModulated(program)) = &self.third_decoupling
        {
            records.push(program.record(self.third_decoupler_pattern_id()));
        }
        if let Some(experiment) = &self.detected_hetcor {
            experiment.settings.records(node, records);
        }
        if node == "rf3"
            && let Some(experiment) = &self.paired_hetcor
        {
            records.extend(experiment.records());
        }
        if node == "rf2"
            && let Some(experiment) = &self.offset_hetcor
        {
            records.extend_from_slice(experiment.records());
        }
        if let Some(experiment) = &self.tancpxhdec {
            records.extend(experiment.pattern(self, node));
        }
        if node == "rf1" {
            if let Some(experiment) = &self.proton_correlation {
                records.extend(experiment.pattern());
            }
            if let Some(repeat) = &self.repeated_sweep {
                records.push(repeat.pattern(self));
            }
            if let Some(train) = &self.cpmg {
                records.extend(train.pattern(self));
            }
        }
        if let Some(experiment) = &self.lg_evolution {
            records.extend(experiment.pattern(node));
        }
        if let Some(experiment) = &self.lg_fm {
            records.extend(experiment.pattern(node));
        }
        if node == "rf1"
            && let Some(experiment) = &self.homoecho
        {
            records.extend(experiment.pattern());
        }
        if node == "rf1" {
            if let Some(experiment) = &self.shaped_onepul {
                records.push(experiment.pattern(self));
            }
            if let Some(experiment) = &self.shaped_two {
                records.extend(experiment.patterns(self));
            }
            records.extend(self.wise.as_ref().and_then(wise::Wise::pattern));
        }
        if node == "rf2"
            && let Some(quadrupolar) = &self.quadrupolar
        {
            records.extend(quadrupolar.dipolar_record());
        }
        if node == "rf1"
            && let Some(quadrupolar) = &self.quadrupolar
        {
            quadrupolar.records(qmas::first_sweep(self), records);
        }
        if node == "rf1"
            && let Some(inversion::Inversion {
                preparation: inversion::Preparation::Saturation(saturation),
                ..
            }) = &self.inversion
        {
            records.push(saturation.record());
        }
        if node == "rf2" {
            if let Some(spin) = &self.spin {
                records.extend(spin.pattern());
            }
            if let Some(hetcor) = &self.hetcor {
                records.push(hetcor.fslg.record(hetcor::PATTERN));
            }
        }
        if let Some(pisema) = &self.pisema {
            records.extend(pisema.pre_contact_pattern(node));
        }
        if let Some(ramp) = self
            .contact
            .as_ref()
            .and_then(|contact| contact.ramp.as_ref())
            && ((ramp.observe && node == "rf1") || (!ramp.observe && node == "rf2"))
        {
            records.push(ramp.record(self.contact_pattern_id()));
        }
        if node == "rf2"
            && let Some(experiment) = &self.codex
        {
            records.extend(experiment.record(self));
        }
        if let Some(experiment) = &self.shaped_refocused {
            records.extend(experiment.pattern(self, node));
        }
        if let Some(experiment) = &self.jmas_xy {
            records.extend(experiment.patterns(node));
        }
        if let Some(experiment) = &self.fsredor {
            records.extend(experiment.patterns(node));
        }
        if let Some(experiment) = &self.shaped_jmas {
            records.extend(experiment.pattern(self, node));
        }
        if node == "rf2"
            && let Some(experiment) = &self.mas_hmqc
        {
            records.push(experiment.pattern(self));
        }
        if node == "rf2"
            && let Some(experiment) = &self.mas_hsqc
        {
            records.push(experiment.pattern(self));
        }
        if node == "rf1"
            && let Some(experiment) = &self.seac7
        {
            records.extend(experiment.patterns(self));
        }
        if let Some(experiment) = &self.rotational_resonance {
            records.extend(experiment.pattern(self, node));
        }
        if let Some(pisema) = &self.pisema {
            records.extend(pisema.pattern(self, node));
        }
        if node == "rf2"
            && let Some(masapt) = &self.masapt
        {
            records.push(masapt.pattern(self));
        }
        if let Some(super2d) = &self.super2d {
            let base = self.contact_pattern_id()
                + u32::from(
                    self.contact
                        .as_ref()
                        .is_some_and(|contact| contact.ramp.is_some()),
                );
            super2d.patterns(node, base, records);
        }
        if let Some(rfdr) = &self.rfdr {
            let base = self.contact_pattern_id()
                + u32::from(
                    self.contact
                        .as_ref()
                        .is_some_and(|contact| contact.ramp.is_some()),
                );
            rfdr.patterns(node, base, records);
        }
        if node == "rf1"
            && let Some(recoupling) = &self.recoupling
        {
            records.extend(recoupling.records(self));
        }
        if node == "rf2"
            && let Some(presto) = &self.presto
        {
            presto.records(records);
        }
        if node == "rf2"
            && let Some(transfer) = &self.transfer
        {
            records.extend(
                transfer.mix_pattern(
                    self.contact_pattern_id()
                        + u32::from(
                            self.contact
                                .as_ref()
                                .is_some_and(|contact| contact.ramp.is_some()),
                        ),
                ),
            );
        }
        if node == "rf2"
            && let Some(inad) = &self.inad
        {
            records.push(inad.decoupling.record(self.decoupler_pattern_id() - 1));
        }
    }

    fn contact_pattern_id(&self) -> u32 {
        if let Some(experiment) = &self.offset_hetcor {
            return experiment.settings.contact_id;
        }
        if let Some(experiment) = &self.tancpxhdec {
            return experiment.contact_id();
        }
        if let Some(pisema) = &self.pisema {
            return pisema.contact_pattern_id();
        }
        1 + u32::from(
            self.hetcor.is_some() || self.wise.as_ref().is_some_and(wise::Wise::has_program),
        )
    }

    fn decoupler_pattern_id(&self) -> u32 {
        if self.paired_hetcor.is_some() {
            return hetcorxyr::ACQUISITION_PATTERN;
        }
        if let Some(experiment) = &self.codex {
            return experiment.acquisition_id(self);
        }
        if let Some(experiment) = &self.offset_hetcor {
            return experiment.settings.acquisition_id;
        }
        if self.mas_hmqc.is_some() || self.mas_hsqc.is_some() {
            return mas_hmqc::MasHmqc::acquisition_id(self);
        }
        if let Some(experiment) = &self.proton_correlation {
            return experiment.acquisition_id();
        }
        if let Some(experiment) = &self.tancpxhdec {
            return experiment.acquisition_id(self);
        }
        if let Some(pisema) = &self.pisema {
            return pisema.acquisition_pattern_id(self);
        }
        if self.masapt.is_some() {
            return masapt::MasApt::pattern_id(self) + 1;
        }
        if let Some(id) = self
            .quadrupolar
            .as_ref()
            .and_then(qmas::Quadrupolar::dipolar_decoupling_id)
        {
            return id;
        }
        if let Some(presto) = &self.presto {
            return presto.acquisition_id();
        }
        if let Some(experiment) = &self.homoecho {
            return 1 + u32::from(experiment.enabled());
        }
        if let Some(experiment) = &self.shaped_refocused {
            return experiment.acquisition_id(self);
        }
        if self.jmas_xy.is_some() {
            return 3;
        }
        if let Some(experiment) = &self.fsredor {
            return experiment.acquisition_id();
        }
        if let Some(experiment) = &self.shaped_jmas {
            return experiment.acquisition_id(self);
        }
        if self.seac7.is_some() {
            return seac7::Seac7::acquisition_id(self);
        }
        if let Some(experiment) = &self.rotational_resonance {
            return experiment.acquisition_id(self);
        }
        if self.lg_evolution.is_some() || self.lg_fm.is_some() {
            return 3;
        }
        let ramp = self
            .contact
            .as_ref()
            .is_some_and(|contact| contact.ramp.is_some());
        let saturation = self.inversion.as_ref().is_some_and(|inversion| {
            matches!(inversion.preparation, inversion::Preparation::Saturation(_))
        });
        let first =
            1 + u32::from(ramp || saturation || matches!(self.spin, Some(spin::Spin::Lock { .. })));
        if let Some(super2d) = &self.super2d {
            return super2d.acquisition_id(first);
        }
        if let Some(rfdr) = &self.rfdr {
            return rfdr.acquisition_id(first);
        }
        if let Some(recoupling) = &self.recoupling {
            return recoupling.decoupler_pattern_id(first);
        }
        first
            + u32::from(
                self.hetcor.is_some()
                    || self.inad.is_some()
                    || self.wise.as_ref().is_some_and(wise::Wise::has_program)
                    || self
                        .transfer
                        .as_ref()
                        .is_some_and(transfers::Transfer::reserves_mix_pattern),
            )
    }

    pub(super) fn prepare_tuning(
        &mut self,
        runtime: &std::path::Path,
        patterns: &mut super::Patterns,
    ) -> Result<()> {
        if let Some(tuning) = &mut self.tuning {
            tuning.prepare(runtime, patterns)?;
        }
        Ok(())
    }

    pub(super) fn tuning_reported_at(&self) -> Option<f64> {
        self.tuning.as_ref().and_then(tuning::Tuning::reported_at)
    }

    pub fn instructions(&self, node: &str, reference: &[u32]) -> Result<Vec<u32>> {
        ensure!(
            self.cpmg.is_none()
                && self.repeated_sweep.is_none()
                && self.diagnostic.is_none()
                && self.lg_tilt.is_none()
                && self.lg_evolution.is_none()
                && self.gradient.is_none()
                && self.transfer.is_none()
                && self.recoupling.is_none()
                && self.super2d.is_none()
                && self.rfdr.is_none()
                && self.presto.is_none()
                && self.homoecho.is_none()
                && self.shaped_onepul.is_none()
                && self.shaped_two.is_none()
                && self.shaped_refocused.is_none()
                && self.shaped_jmas.is_none()
                && self.jmas_xy.is_none()
                && self.fsredor.is_none()
                && self.seac7.is_none()
                && self.mas_hmqc.is_none()
                && self.mas_hsqc.is_none()
                && self.offset_hetcor.is_none()
                && self.detected_hetcor.is_none()
                && self.codex.is_none()
                && self.tuning.is_none()
                && self.tancpxhdec.is_none()
                && self.proton_correlation.is_none()
                && self.rotational_resonance.is_none(),
            "This 400-MR solids sequence requires --inspect-mr-site"
        );

        ensure!(
            self.contact
                .as_ref()
                .is_none_or(|contact| contact.ramp.is_none()),
            "Use --inspect-mr-site for a ramped 400-MR contact"
        );
        if node == "rf1" {
            ensure!(
                dload(reference, 0)?.0.first() == Some(&0x0802_9029),
                "The calibrated 400-MR carbon observe amplifier gate differs from onepul"
            );
        }
        if node == "lock1" {
            ensure!(
                reference.is_empty(),
                "Unexpected carbon lock scan instructions"
            );
        }
        self.emit(node, None, |fifo| self.receive(fifo, reference))
    }

    pub(super) fn native_instructions(
        &self,
        node: &str,
        startup: &super::startup::Startup,
        index: u32,
    ) -> Result<Vec<u32>> {
        ensure!(
            startup.mas_spinner
                || !self
                    .diagnostic
                    .as_ref()
                    .is_some_and(diagnostics::Diagnostic::requires_mas),
            "400-MR rotorsynctest requires spintype='mas' in the configured VNMR globals"
        );
        if let Some(tuning) = &self.tuning {
            return tuning.instructions(self, node, startup, index);
        }
        let receiver = startup.receiver_for(node);
        ensure!(
            self.acquisition == receiver.acquire,
            "400-MR solids receiver timing disagrees with at"
        );
        if let Some(train) = &self.cpmg {
            return Ok(train.emit(self, node, receiver, index));
        }
        if let Some(repeat) = &self.repeated_sweep {
            return Ok(repeat.emit(self, node, receiver, index));
        }
        if let (Some(experiment), Some(contact)) = (&self.tancpxhdec, &self.contact) {
            return Ok(experiment.instructions(self, contact, node, receiver, index));
        }
        self.emit(node, Some(startup), |fifo| {
            receiver.sample(fifo, index, self.acquisition_delay, true);
            Ok(())
        })
    }

    fn emit(
        &self,
        node: &str,
        startup: Option<&super::startup::Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<Vec<u32>> {
        let mut fifo = Fifo::default();
        if node == "rf1" && startup.is_none_or(super::startup::Startup::is_shared_rf) {
            fifo.pending.push(0x0802_9029);
            fifo.flush();
        }
        if let (Some(trapdor), Some(contact)) = (&self.trapdor, &self.contact) {
            trapdor.emit(self, contact, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.rad {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(contact) = &self.double_contact {
            contact.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(pulse) = &self.dual_pulse {
            pulse.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.ineptxy {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(contact) = &self.paired_contact {
            contact.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.paired_hetcor {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.redor {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.redor2 {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(decor) = &self.decor {
            decor.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.proton_correlation {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.gradient {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.lg_evolution {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.shaped_two {
            experiment.emit(self, &mut fifo, node, startup, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let (Some(experiment), Some(contact)) = (&self.fsredor, &self.contact) {
            experiment.emit(self, contact, &mut fifo, node, startup, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.jmas_xy {
            experiment.emit(self, &mut fifo, node, startup, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.shaped_refocused {
            experiment.emit(self, &mut fifo, node, startup, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.shaped_onepul {
            experiment.emit(self, &mut fifo, node, startup, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.homoecho {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.lg_fm {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(diagnostic) = &self.diagnostic {
            diagnostic.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(quadrupolar) = &self.quadrupolar {
            quadrupolar.emit(
                self,
                &mut fifo,
                node,
                &startup
                    .context("Use --inspect-mr-site for 400-MR quadrupolar acquisition")?
                    .channels[0],
                receive,
            )?;
            return Ok(fifo.code);
        }
        if let Some(spin) = &self.spin {
            spin.prepare(self, &mut fifo, node);
            match node {
                "rf1" => self.observe_acquire(&mut fifo),
                "rf2" => self.program_decoupler(&mut fifo),
                "lock1" => {}
                _ => {
                    fifo.delay(self.receiver_delay);
                    if node == "ddr1" {
                        fifo.flush();
                        receive(&mut fifo)?;
                    } else {
                        fifo.delay(self.acquisition_delay);
                        fifo.delay(self.acquisition);
                    }
                }
            }
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(depth) = &self.depth {
            depth.emit(self, &mut fifo, node);
            if node == "ddr1" {
                receive(&mut fifo)?;
            }
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(exsy) = &self.exsy {
            exsy.emit(self, &mut fifo, node);
            if node == "ddr1" {
                receive(&mut fifo)?;
            }
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(toss) = &self.toss {
            toss.initialize(&mut fifo);
            if self.contact.is_none() {
                toss.direct(self, &mut fifo, node);
                toss.play(self, &mut fifo, node);
                self.finish_toss(&mut fifo, node, toss.ticks(), receive)?;
                fifo.flush();
                return Ok(fifo.code);
            }
        }
        if let Some(inversion) = &self.inversion {
            if let Some(contact) = &self.contact {
                inversion.prepare(self, &mut fifo, node, Some(contact));
                self.finish_contact(&mut fifo, node, contact, [2, 3], receive)?;
            } else {
                inversion.prepare(self, &mut fifo, node, None);
                match node {
                    "rf1" => self.observe_acquire(&mut fifo),
                    "rf2" => self.program_decoupler(&mut fifo),
                    "lock1" => {}
                    "ddr1" => {
                        fifo.delay(self.receiver_delay);
                        fifo.flush();
                        receive(&mut fifo)?;
                    }
                    _ => {
                        fifo.delay(self.receiver_delay);
                        fifo.delay(self.acquisition_delay);
                        fifo.delay(self.acquisition);
                    }
                }
            }
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(experiment) = &self.detected_hetcor {
            experiment.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(presto) = &self.presto {
            presto.emit(self, &mut fifo, node, receive)?;
            fifo.flush();
            return Ok(fifo.code);
        }
        if let Some(contact) = &self.contact {
            if let Some(experiment) = &self.moist {
                experiment.standalone(self, contact, &mut fifo, node, startup, receive)?;
            } else if let Some(experiment) = &self.mas_hmqc {
                experiment.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(experiment) = &self.mas_hsqc {
                experiment.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(experiment) = &self.offset_hetcor {
                experiment.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(experiment) = &self.codex {
                experiment.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(experiment) = &self.seac7 {
                experiment.emit(self, contact, &mut fifo, node, startup, receive)?;
            } else if let Some(experiment) = &self.rotational_resonance {
                experiment.emit(self, contact, &mut fifo, node, startup, receive)?;
            } else if let Some(experiment) = &self.shaped_jmas {
                experiment.emit(self, contact, &mut fifo, node, startup, receive)?;
            } else if let Some(pisema) = &self.pisema {
                pisema.emit(self, contact, &mut fifo, node, startup, receive)?;
            } else if let Some(masapt) = &self.masapt {
                masapt.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(super2d) = &self.super2d {
                super2d.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(rfdr) = &self.rfdr {
                rfdr.emit(self, contact, &mut fifo, node, receive)?;
            } else if let Some(recoupling) = &self.recoupling {
                recoupling.emit(self, contact, &mut fifo, node);
                match node {
                    "rf1" => self.observe_acquire(&mut fifo),
                    "rf2" => recoupling.acquire(self, &mut fifo),
                    "lock1" => {}
                    "ddr1" => {
                        fifo.delay(self.receiver_delay);
                        fifo.flush();
                        receive(&mut fifo)?;
                    }
                    _ => {
                        fifo.delay(self.receiver_delay);
                        fifo.delay(self.acquisition_delay);
                        fifo.delay(self.acquisition);
                    }
                }
            } else if let Some(transfer) = &self.transfer {
                let phase = transfer.prepare(self, &mut fifo, node, contact);
                self.contact_window(&mut fifo, node, contact, phase);
                transfer.emit(self, &mut fifo, node);
                match node {
                    "rf1" => self.observe_acquire(&mut fifo),
                    "rf2" => fifo.pending.push(0x0802_8028),
                    "lock1" => {}
                    "ddr1" => {
                        fifo.delay(self.receiver_delay);
                        fifo.flush();
                        receive(&mut fifo)?;
                    }
                    _ => {
                        fifo.delay(self.receiver_delay);
                        fifo.delay(self.acquisition_delay);
                        fifo.delay(self.acquisition);
                    }
                }
            } else if let Some(tilt) = self.lg_tilt {
                lgcp::emit(self, contact, tilt, &mut fifo, node, receive)?;
            } else if let Some(toss) = &self.toss5 {
                toss.prepare(self, &mut fifo, node, contact);
                self.finish_contact(&mut fifo, node, contact, [2, 3], receive)?;
            } else if let Some(hetcor) = &self.hetcor {
                hetcor.prepare(self, contact, &mut fifo, node);
                self.finish_contact(&mut fifo, node, contact, hetcor.contact_tables(), receive)?;
            } else if let Some(wise) = &self.wise {
                wise.prepare(self, &mut fifo, node, contact);
                self.finish_contact(&mut fifo, node, contact, wise.contact_tables(), receive)?;
            } else {
                self.emit_contact(&mut fifo, node, contact, receive)?;
            }
            fifo.flush();
            return Ok(fifo.code);
        }
        if self.echo.is_some() {
            if self.quadrupole_echo {
                table(&mut fifo, 2, &[0, 1, 2, 3]);
            } else {
                table(&mut fifo, 2, &[1, 0, 3, 2, 3, 2, 1, 0]);
            }
            fifo.code.extend([TASSIGN, 2, CTSS, PHASE_OPH]);
            table(&mut fifo, 0, &[1, 2, 3, 0]);
        } else {
            let receiver_table = if !self.optional_dec2
                && matches!(self.decoupling, AcquisitionDecoupling::Cpm(_))
            {
                2
            } else {
                1
            };
            table(&mut fifo, receiver_table, &[0, 2, 1, 3]);
            fifo.code.extend([TASSIGN, receiver_table, CTSS, PHASE_OPH]);
            table(&mut fifo, 0, &[0, 2, 1, 3]);
        }
        match node {
            "rf1" => self.observe(&mut fifo),
            "rf2" => self.decouple(&mut fifo),
            "rf3" if self.third_decoupling.is_some() => {
                self.prepare_third_readout(&mut fifo, self.observe_width);
                self.third_readout(&mut fifo);
            }
            "lock1" => {
                self.prepare_cpm(&mut fifo, node, 1);
                if let Some(echo) = &self.echo {
                    echo_table(&mut fifo, 1, echo);
                }
            }
            _ => {
                fifo.delay(self.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.delay(self.observe_width);
                self.prepare_cpm(&mut fifo, node, 1);
                if let Some(echo) = &self.echo {
                    echo_table(&mut fifo, 1, echo);
                    fifo.delay(echo.before);
                    fifo.delay(echo.width);
                    fifo.delay(echo.after);
                }
                fifo.delay(self.receiver_delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(&mut fifo)?;
                } else {
                    fifo.delay(self.acquisition_delay);
                    fifo.delay(self.acquisition);
                }
            }
        }
        fifo.flush();
        Ok(fifo.code)
    }

    fn emit_contact(
        &self,
        fifo: &mut Fifo,
        node: &str,
        contact: &Contact,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let (count, proton_bits, excite): (u32, u32, &[u32]) = if let Some(inad) = &self.inad {
            inad.receiver(fifo, node == "rf1");
            (4, 0, &[1, 3, 1, 3])
        } else if self.contact_edit.is_some() {
            table(fifo, 6, &[0, 0, 2, 2]);
            fifo.code.extend([TASSIGN, 6, CTSS, PHASE_OPH]);
            table(fifo, 1, &[3; 4]);
            (4, 0, &[1, 1, 3, 3])
        } else {
            let receiver_table = if self.relaxation.is_some() {
                table(fifo, 5, &[0, 2, 2, 0, 1, 3, 3, 1]);
                5
            } else if self.toss.is_some() {
                table(fifo, 5, &[0, 2, 1, 3]);
                5
            } else if self.idref.is_some()
                || self.flipback.is_some()
                || !self.optional_dec2 && matches!(self.decoupling, AcquisitionDecoupling::Cpm(_))
            {
                table(fifo, 4, &[0, 2, 1, 3]);
                4
            } else if self.echo.is_some() {
                let phases: &[u32] = if self.contact_trigger {
                    &[2, 0, 1, 3, 0, 2, 3, 1]
                } else {
                    &[0, 2, 1, 3]
                };
                table(fifo, 4, phases);
                4
            } else {
                table(fifo, 3, &[0, 2, 1, 3]);
                3
            };
            fifo.code.extend([TASSIGN, receiver_table, CTSS, PHASE_OPH]);
            let (count, observe_bits, proton_bits, excite): (u32, u32, u32, &[u32]) =
                if self.relaxation.is_some() {
                    (8, 0b1111_0000, 0b1111_1111, &[0, 2, 2, 0, 0, 2, 2, 0])
                } else {
                    (4, 0b1100, 0b1111, &[0, 2, 0, 2])
                };
            binary_table(fifo, 1, count, observe_bits);
            (count, proton_bits, excite)
        };
        if node == "rf1" {
            observe_phase(fifo, 1);
        }
        table(fifo, 0, excite);
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | self.observe_power, 0x0802_9029]);
                if self.contact_trigger {
                    fifo.delay(self.d1);
                } else {
                    self.probe_trigger(fifo);
                }
                fifo.delay(contact.proton_width);
            }
            "rf2" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
                fifo.delay(self.d1);
                if !self.contact_trigger {
                    fifo.delay(TICKS_2US);
                    fifo.delay(TICKS_2US);
                }
                fifo.pending.push(0x0803_8038);
                observe_phase(fifo, 0);
                self.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
                if let Some(ContactLock::Proton { power, ticks }) = self.contact_lock {
                    fifo.pending.push(0x1c00_0000 | power);
                    if ticks > 0 {
                        fifo.pending.push(0x0803_8038);
                    }
                }
            }
            "rf3" if self.third_decoupling.is_some() => {
                self.prepare_third_readout(fifo, contact.proton_width)
            }
            "lock1" => {}
            _ => {
                fifo.delay(self.d1);
                if !self.contact_trigger {
                    fifo.delay(TICKS_2US);
                    fifo.delay(TICKS_2US);
                }
                fifo.delay(contact.proton_width);
            }
        }
        fifo.flush();
        binary_table(fifo, 2, count, proton_bits);
        if let Some(ContactLock::Proton { ticks, .. }) = self.contact_lock {
            match node {
                "rf2" if ticks > 0 => {
                    observe_phase(fifo, 2);
                    self.hard_pulse(fifo, ticks, 0x0800_8000);
                }
                "rf2" | "lock1" => {}
                _ => fifo.delay(ticks),
            }
        }
        self.finish_contact(fifo, node, contact, [1, 2], receive)
    }

    fn contact_window(
        &self,
        fifo: &mut Fifo,
        node: &str,
        contact: &Contact,
        [observe_table, proton_table]: [u32; 2],
    ) {
        match node {
            "rf1" => {
                if self.contact_trigger {
                    fifo.code.extend([SPARE_LINE, 9]);
                }
                fifo.pending.push(0x0802_9029);
                observe_phase(fifo, observe_table);
                self.contact_pulse(fifo, contact, self.observe_power, true);
                fifo.pending.extend([0x0800_6000, 0x0802_9029]);
            }
            "rf2" => {
                observe_phase(fifo, proton_table);
                if matches!(self.contact_lock, Some(ContactLock::Proton { .. })) {
                    fifo.pending
                        .extend([0x1c00_0000 | contact.proton_power, 0x0802_8028]);
                }
                fifo.pending.push(0x0802_8028);
                observe_phase(fifo, proton_table);
                self.contact_pulse(fifo, contact, contact.proton_power, false);
                fifo.pending.extend([0x0800_6000, 0x0802_8028]);
            }
            "lock1" => {}
            _ => fifo.delay(contact.ticks),
        }
    }

    fn finish_contact(
        &self,
        fifo: &mut Fifo,
        node: &str,
        contact: &Contact,
        [observe_table, proton_table]: [u32; 2],
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        self.contact_window(fifo, node, contact, [observe_table, proton_table]);
        if let Some(refocusing) = &self.idref {
            return refocusing.play(self, fifo, node, receive);
        }
        if let Some(inad) = &self.inad {
            inad.play(self, fifo, node, self.decoupler_pattern_id() - 1);
        }
        if let Some(edit) = &self.contact_edit {
            edit.emit(fifo, node);
        }
        self.prepare_cpm(fifo, node, 3);
        if let Some(flipback) = &self.flipback {
            if node == "rf2" {
                self.start_decoupling(fifo);
            }
            fifo.flush();
            table(fifo, 3, &[1, 3, 2, 0]);
            match node {
                "rf1" => {
                    observe_phase(fifo, 3);
                    fifo.pending
                        .extend([0x1c00_0000 | flipback.power, 0x0803_9039]);
                    observe_phase(fifo, 3);
                    self.hard_pulse(fifo, flipback.width, 0x0800_9000);
                }
                "rf2" => {
                    self.stop_decoupling(
                        fifo,
                        flipback.width
                            + self.receiver_delay
                            + self.acquisition_delay
                            + self.acquisition,
                    );
                    fifo.pending.push(0x0802_8028);
                    return Ok(());
                }
                "lock1" => {}
                _ => fifo.delay(flipback.width),
            }
        }
        if let Some(ContactLock::Carbon {
            observe_power,
            proton_power,
            ticks,
        }) = self.contact_lock
        {
            match node {
                "rf1" => {
                    fifo.pending.push(0x1c00_0000 | observe_power);
                    if ticks > 0 {
                        fifo.pending.push(0x0803_9039);
                        observe_phase(fifo, observe_table);
                        self.hard_pulse(fifo, ticks, 0x0800_9000);
                    }
                }
                "rf2" => {
                    fifo.pending
                        .extend([0x1c00_0000 | proton_power, 0x0802_8028, 0x0800_6006]);
                    fifo.delay(ticks);
                    fifo.pending.push(0x0800_6000);
                }
                "lock1" => {}
                _ => fifo.delay(ticks),
            }
        }
        if let Some(toss) = &self.toss {
            toss.play(self, fifo, node);
            return self.finish_toss(fifo, node, toss.ticks(), receive);
        }
        if let Some(toss) = &self.toss5 {
            toss.play(self, fifo, node);
            return self.finish_toss(fifo, node, toss.ticks(), receive);
        }
        match node {
            "rf1" => {
                if let Some(echo) = &self.echo {
                    if self.contact_trigger {
                        fifo.flush();
                        fifo.code.extend([SPARE_LINE, 8]);
                    }
                    self.observe_echo(fifo, echo, 3);
                }
                if let Some(cycle) = &self.relaxation {
                    cycle.emit(self, fifo, node, observe_table);
                }
                self.observe_acquire(fifo);
            }
            "rf2" => {
                if let Some(cycle) = &self.relaxation {
                    cycle.emit(self, fifo, node, observe_table);
                }
                if matches!(self.decoupling, AcquisitionDecoupling::Fslg(_)) {
                    fifo.pending.push(0x0802_8028);
                    observe_phase(fifo, proton_table);
                }
                if let AcquisitionDecoupling::Multipulse(program) = &self.decoupling {
                    program.play(self, fifo, proton_table);
                    return Ok(());
                }
                self.program_decoupler(fifo);
            }
            "rf3" if self.third_decoupling.is_some() => self.third_readout(fifo),
            "lock1" => {
                if let Some(echo) = &self.echo {
                    echo_table(fifo, 3, echo);
                }
                if let Some(cycle) = &self.relaxation {
                    cycle.emit(self, fifo, node, observe_table);
                }
            }
            _ => {
                if let Some(cycle) = &self.relaxation {
                    cycle.emit(self, fifo, node, observe_table);
                }
                if let Some(echo) = &self.echo {
                    echo_table(fifo, 3, echo);
                    fifo.delay(echo.before);
                    fifo.delay(echo.width);
                    fifo.delay(echo.after);
                }
                fifo.delay(self.receiver_delay);
                if node == "ddr1" {
                    fifo.flush();
                    receive(fifo)?;
                } else {
                    fifo.delay(self.acquisition_delay);
                    fifo.delay(self.acquisition);
                }
            }
        }
        Ok(())
    }

    fn finish_toss(
        &self,
        fifo: &mut Fifo,
        node: &str,
        ticks: u64,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        match node {
            "rf1" => self.observe_acquire(fifo),
            "rf2" => {
                self.stop_decoupling(
                    fifo,
                    ticks + self.receiver_delay + self.acquisition_delay + self.acquisition,
                );
                fifo.pending.push(0x0802_8028);
            }
            "ddr1" => {
                fifo.delay(self.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            "lock1" => {}
            _ => {
                fifo.delay(self.receiver_delay);
                fifo.delay(self.acquisition_delay);
                fifo.delay(self.acquisition);
            }
        }
        Ok(())
    }

    fn contact_pulse(&self, fifo: &mut Fifo, contact: &Contact, power: u32, observe: bool) {
        fifo.pending.push(0x0800_6006);
        self.contact_waveform(fifo, contact, power, observe);
    }

    fn contact_waveform(&self, fifo: &mut Fifo, contact: &Contact, power: u32, observe: bool) {
        if let Some(ramp) = &contact.ramp
            && ramp.observe == observe
        {
            fifo.pending.push(0x1c00_0000 | ramp.fine);
            ramp.play(fifo, self.scans, self.contact_pattern_id());
        } else {
            fifo.pending.push(0x1c00_0000 | power);
            fifo.delay(contact.ticks);
        }
    }

    fn probe_trigger(&self, fifo: &mut Fifo) {
        fifo.delay(self.d1);
        self.probe_mark(fifo);
    }

    fn probe_mark(&self, fifo: &mut Fifo) {
        fifo.flush();
        fifo.code.extend([SPARE_LINE, 9]);
        fifo.delay(TICKS_2US);
        fifo.flush();
        fifo.code.extend([SPARE_LINE, 8]);
        fifo.delay(TICKS_2US);
    }

    fn observe(&self, fifo: &mut Fifo) {
        observe_phase(fifo, 0);
        fifo.pending
            .extend([0x1c00_0000 | self.observe_power, 0x0802_9029]);
        self.probe_trigger(fifo);
        fifo.pending.push(0x0803_9039);
        observe_phase(fifo, 0);
        self.hard_pulse(fifo, self.observe_width, 0x0800_9000);
        self.prepare_cpm(fifo, "rf1", 1);
        if let Some(echo) = &self.echo {
            self.observe_echo(fifo, echo, 1);
        }
        self.observe_acquire(fifo);
    }

    fn observe_echo(&self, fifo: &mut Fifo, echo: &Echo, index: u32) {
        echo_table(fifo, index, echo);
        observe_phase(fifo, index);
        fifo.pending.push(0x1c00_0000 | echo.power);
        fifo.delay(echo.before);
        fifo.pending.push(0x0803_9039);
        observe_phase(fifo, index);
        self.hard_pulse(fifo, echo.width, 0x0800_9000);
        fifo.delay(echo.after);
    }

    fn observe_acquire(&self, fifo: &mut Fifo) {
        self.observe_sampling(fifo);
        fifo.pending.push(0x0802_9029);
    }

    fn observe_sampling(&self, fifo: &mut Fifo) {
        fifo.pending.push(0x0802_f000);
        fifo.delay(self.receiver_delay);
        fifo.pending.extend([0x0802_f000, 0x0801_0000]);
        fifo.delay(self.acquisition_delay);
        fifo.delay(self.acquisition);
        fifo.pending.push(0x0801_0010);
    }

    fn hard_pulse(&self, fifo: &mut Fifo, width: u64, blank: u32) {
        fifo.pending.push(0x0800_6006);
        fifo.delay(width);
        fifo.pending
            .extend([0x0800_6000, 0x1000_0000, 0x1800_ffff, blank]);
    }

    fn decouple(&self, fifo: &mut Fifo) {
        fifo.phase(PHASE_ZERO);
        fifo.pending.push(0x0802_8028);
        fifo.delay(self.d1);
        fifo.delay(TICKS_2US);
        fifo.delay(TICKS_2US);
        if self.echo.is_none() {
            fifo.delay(self.observe_width);
        }
        self.prepare_cpm(fifo, "rf2", 1);
        self.program_decoupler(fifo);
    }

    fn acquisition_durations(&self) -> [u64; 3] {
        [
            self.receiver_delay,
            self.acquisition_delay,
            self.acquisition,
        ]
    }

    fn prepare_third_readout(&self, fifo: &mut Fifo, excitation: u64) {
        fifo.phase(PHASE_ZERO);
        fifo.pending.push(0x0802_8028);
        for ticks in [self.d1, TICKS_2US, TICKS_2US, excitation] {
            fifo.delay(ticks);
        }
    }

    fn third_readout(&self, fifo: &mut Fifo) {
        self.third_decoupling
            .as_ref()
            .expect("Configured RF3 decoupler")
            .emit_dseq_window(
                fifo,
                self.third_decoupler_pattern_id(),
                self.scans,
                &self.acquisition_durations(),
            );
    }

    fn third_decoupler_pattern_id(&self) -> u32 {
        1 + u32::from(matches!(
            &self.decoupling,
            AcquisitionDecoupling::PhaseModulated(_)
        ))
    }

    fn prepare_cpm(&self, fifo: &mut Fifo, node: &str, table: u32) {
        if !self.optional_dec2
            && let AcquisitionDecoupling::Cpm(cpm) = &self.decoupling
        {
            cpm.prepare(fifo, node, table);
        }
    }

    fn program_decoupler(&self, fifo: &mut Fifo) {
        if let AcquisitionDecoupling::Cpm(cpm) = &self.decoupling {
            if !self.optional_dec2 {
                cpm.play(fifo, self, self.decoupler_pattern_id());
                return;
            }
            if let cpm::Cpm::Cw(power) = cpm {
                fifo.pending
                    .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
            }
            for ticks in [
                self.receiver_delay,
                self.acquisition_delay,
                self.acquisition,
            ] {
                fifo.delay(ticks);
            }
            if matches!(cpm, cpm::Cpm::Cw(_)) {
                fifo.pending.extend([0x0800_6000, 0x0802_8028]);
            }
            fifo.pending.push(0x0802_8028);
            return;
        }
        self.start_decoupling(fifo);
        let echo_ticks = if let Some(echo) = &self.echo {
            echo_table(fifo, if self.contact.is_some() { 3 } else { 1 }, echo);
            self.observe_width + echo.ticks()
        } else {
            0
        };
        self.stop_decoupling(
            fifo,
            echo_ticks + self.receiver_delay + self.acquisition_delay + self.acquisition,
        );
        fifo.pending.push(0x0802_8028);
    }

    fn start_decoupling(&self, fifo: &mut Fifo) {
        let id = self.decoupler_pattern_id();
        match &self.decoupling {
            AcquisitionDecoupling::PhaseModulated(decoupler) => {
                decoupler.start(fifo, id, self.scans)
            }
            AcquisitionDecoupling::Fslg(fslg) => fslg.start(fifo, id, self.scans),
            AcquisitionDecoupling::Cpm(_) | AcquisitionDecoupling::Multipulse(_) => {
                unreachable!("This decoupler has its own acquisition path")
            }
        }
    }

    fn stop_decoupling(&self, fifo: &mut Fifo, ticks: u64) {
        let id = self.decoupler_pattern_id();
        match &self.decoupling {
            AcquisitionDecoupling::PhaseModulated(decoupler) => decoupler.stop(fifo, id, ticks),
            AcquisitionDecoupling::Fslg(_) => {
                decoupling::stop_program(fifo, id, ramp::STEP_TICKS, ticks)
            }
            AcquisitionDecoupling::Cpm(_) | AcquisitionDecoupling::Multipulse(_) => {
                unreachable!("This decoupler has its own acquisition path")
            }
        }
    }

    fn receive(&self, fifo: &mut Fifo, reference: &[u32]) -> Result<()> {
        let start = opcode(reference, NEXTSCANDDR, 9)?;
        let end = opcode(reference, SETACQ_DDR, 1)?;
        let gate = dload(reference, start + 10)?.0;
        let samples = dload(reference, end + 2)?.0;
        ensure!(
            reference[start + 1..start + 3] == [9, 1]
                && gate.len() == 5
                && gate[..3] == [0x0804_7000, DURATION | (TICKS_2US as u32 - 4), 0x0800_9009]
                && samples == [DURATION | self.acquisition as u32, 0x0800_d000],
            "The calibrated 400-MR receiver timing differs from explicit onepul acquisition"
        );
        fifo.code.extend_from_slice(&reference[start..start + 10]);
        fifo.pending.extend_from_slice(&gate[..3]);
        fifo.delay(self.acquisition_delay - TICKS_2US);
        fifo.pending.push(0x0800_1001);
        fifo.flush();
        fifo.code.extend([SETACQ_DDR, 1]);
        fifo.delay(self.acquisition);
        fifo.pending.extend([0x0800_1000, 0x0800_d000]);
        Ok(())
    }
}

fn check_duty(tx: f64, off: f64) -> Result<()> {
    let duty = duty_percent(tx, off);
    ensure!(
        duty <= 10.0,
        "400-MR solids RF duty cycle is {duty:.2}%, above the original 10% limit"
    );
    Ok(())
}

fn duty_percent(tx: f64, off: f64) -> f64 {
    100.0 * tx / (off + tx)
}
