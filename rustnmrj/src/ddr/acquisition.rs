// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Native DDR download and FID receive for single-receiver C PSG programs.
// Controller records and transfer commands follow nvsendproc, nvrecvproc,
// nvpsg/PSGFileHeader.h and the unchanged monitor/data IDL.
use super::{DISCOVERY_TIMEOUT, Monitor, POLL, REQUEST_TIMEOUT, participant, reliable, wire};
use crate::{
    fid::Parameters,
    inova::{
        acquisition::{Event as Progress, Outcome},
        control::Snapshot,
    },
    instrument::ConsoleFamily,
};
use anyhow::{Context, Result, bail, ensure};
use rustdds::{
    DomainParticipant, DomainParticipantStatusEvent, GUID, QosPolicies, QosPolicyBuilder,
    RTPSEntity, TopicKind,
    policy::History,
    serialization::{CDRDeserializerAdapter, CDRSerializerAdapter},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use wire::{CodeDownload, ConsoleId, DataUpload, MonitorCommand, crc32};

#[path = "timing.rs"]
mod timing;

pub(crate) use timing::{
    PboxRsnob, PhasePulse, coherent_train_details, delay_ticks, dumbo_fine_phases,
    dumbo_fourier_phases, editable_parameter, homonuclear_duration, quadrupolar_sequence,
    quadrupolar_whole_echo,
};

type Reader<T> = rustdds::with_key::DataReader<T, CDRDeserializerAdapter<T>>;
type Writer<T> = rustdds::with_key::DataWriter<T, CDRSerializerAdapter<T, byteorder::LittleEndian>>;

const COMBO_BYTES: usize = 24;
const MAX_FRAGMENT: usize = 32_000;
const MAX_ASSET: usize = 64 * 1024 * 1024;
const MAX_RECEIVER_PACKET: usize = 64_000;
const DOWNLOAD: i16 = 1;
// nvacq/AParser.h sets the firmware startup waterline in A-code records.
const PARSE_AHEAD_COUNT: usize = 64;
const BUFFER_QUERY: i16 = 6;
const BUFFER_REPLY: i16 = 7;
const TRANSFER_START: i16 = 8;
const TRANSFER_COMPLETE: i16 = 9;
const APARSER: i32 = 3;
const ABORT: i32 = 4;
const UPLINK_READY: i32 = 10;
const UPLINK_DONE: i32 = 20;
const UPLINK_CONTINUE: i32 = 30;
const MAX_UPLINK_WINDOW: u32 = 64;
const UPLINK_PAYLOAD_BUDGET: u32 = 32 * 1024 * 1024;

#[derive(Clone)]
struct Record {
    kind: u32,
    number: u32,
    bytes: Vec<u8>,
}

struct Program {
    console_id: Option<ConsoleId>,
    procpar: Vec<u8>,
    current_edits: crate::psg::custom::AcquisitionEdits,
    points: u32,
    width: u32,
    elements: u32,
    receivers: u8,
    scans: u32,
    traces: TraceLayout,
    receiver_mode: u16,
    timeout: Duration,
    controllers: BTreeMap<String, Vec<Record>>,
}

#[derive(Clone, Copy)]
struct TraceLayout {
    per_block: u32,
    per_upload: u32,
}

impl TraceLayout {
    fn read(params: &Parameters, points: u32, width: u32) -> Result<Self> {
        let count = |name: &str| -> Result<u32> {
            if !params.is_active(name) {
                return Ok(0);
            }
            let value = params
                .number(name)
                .with_context(|| format!("Invalid DDR {name}"))?;
            ensure!(
                (0.0..=32767.0).contains(&value) && value.fract() == 0.0,
                "DDR {name} must be a whole number in 0–32767"
            );
            Ok(value as u32)
        };
        let per_block = count("nf")?.max(1);
        let per_upload = match count("nfmod")? {
            value if value > 0 && value <= per_block => value,
            _ => per_block,
        };
        ensure!(
            per_block.is_multiple_of(per_upload),
            "DDR nf must be divisible by nfmod"
        );
        let trace_bytes = u64::from(points) * u64::from(width);
        ensure!(
            trace_bytes * u64::from(per_upload) <= 64 * 1024 * 1024
                && trace_bytes * u64::from(per_block) + 28 <= i32::MAX as u64,
            "DDR trace layout exceeds receiver or FID file limits"
        );
        Ok(Self {
            per_block,
            per_upload,
        })
    }

    fn uploads(self) -> u32 {
        self.per_block / self.per_upload
    }
}

#[derive(Default)]
struct FidProgress {
    blocks: u32,
    group: u32,
    transients: u32,
    completed_by_receiver: [u32; 2],
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| format!("Open {}", path.display()))?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "{} exceeds the acquisition asset size limit",
        path.display()
    );
    Ok(bytes)
}

#[cfg(test)]
fn adjust_original_zero_loop(case: &str, node: &str, record: &mut [u8]) {
    let (count, index) = match case {
        "400mr-hostwinacq.par" => (30, 31),
        "400mr-qcpmg-one-cycle.par" => (59, 58),
        _ => return,
    };
    if node != "lock1" || record[0] >> 4 != 2 || record[..4] == [0x20, 0, 0, 0] {
        return;
    }
    // NVPSG leaves the lock controller's offset unset. Firmware's zero-count
    // branch pops the loop and must jump past ENDNVLOOP and its two operands.
    let original = [0xacd0_0082_u32, count, index, 0, 0xacd0_0083, 0, index].map(u32::to_be_bytes);
    let (words, trailing) = record.as_chunks_mut::<4>();
    assert!(trailing.is_empty());
    let start = words
        .windows(original.len())
        .position(|part| part == original)
        .unwrap();
    words[start + 3] = 3_u32.to_be_bytes();
}

#[cfg(test)]
const SOLIDS_FIXTURES: &[(&str, u32)] = &[
    ("400mr-dual-hetcorxyr-positive.par", 8),
    ("400mr-dual-hetcorxyr-single.par", 2),
    ("400mr-dual-hetcorxyr-off.par", 2),
    ("400mr-dual-hetcorxyr-tilt-offset.par", 8),
    ("400mr-rf3-rnrfthreepulse-active.par", 1),
    ("400mr-rf3-rnrfthreepulse-negative.par", 1),
    ("400mr-rf3-rnrfthreepulse-array.par", 2),
    ("400mr-rf3-rnrftriplet-equal.par", 1),
    ("400mr-rf3-rnrftriplet-rf2.par", 1),
    ("400mr-rf3-rnrftriplet-array.par", 2),
    ("400mr-rf3-rnrftripfallback-empty.par", 1),
    ("400mr-rf3-rnrftripfallback-pair.par", 1),
    ("400mr-rf3-rnrftripfallback-observe.par", 1),
    ("400mr-rf3-rnrftripfallback-noobserve.par", 1),
    ("400mr-rf3-rnrftripfallback-none.par", 1),
    ("400mr-rf3-rnrftripfallback-array.par", 2),
    ("400mr-rf3-rnrfhardtrip-equal.par", 1),
    ("400mr-rf3-rnrfhardtrip-odd.par", 1),
    ("400mr-rf3-rnrfhardtrip-shortpad.par", 1),
    ("400mr-rf3-rnrfhardtrip-shortrecovery.par", 1),
    ("400mr-rf3-rnrfhardtrip-inactive.par", 1),
    ("400mr-rf3-rnrfhardtrip-array.par", 2),
    ("400mr-rf3-rnrfprog-active.par", 1),
    ("400mr-rf3-rnrfprog-idle.par", 1),
    ("400mr-rf3-rnrfprog-array.par", 2),
    ("400mr-rf3-rnrfstatus-cw.par", 1),
    ("400mr-rf3-rnrfstatus-wave.par", 1),
    ("400mr-rf3-rnrfstatus-array.par", 2),
    ("400mr-rf3-rnrfstatus-carry.par", 2),
    ("400mr-rf3-rnrfloop-three.par", 1),
    ("400mr-rf3-rnrfloop-single.par", 1),
    ("400mr-rf3-rnrfloop-array.par", 2),
    ("400mr-rf3-rnrflooprt-eight.par", 1),
    ("400mr-rf3-rnrflooprt-single.par", 1),
    ("400mr-rf3-rnrflooprt-array.par", 2),
    ("400mr-rf3-rnrfacq3-idle.par", 1),
    ("400mr-rf3-rnrfacq3-cw.par", 1),
    ("400mr-rf3-rnrfacq3-waltz.par", 1),
    ("400mr-rf3-rnrfacq3-array.par", 2),
    ("400mr-rf3-rnrfacq3-short.par", 1),
    ("400mr-rf3-rnrfacq3-tail.par", 1),
    ("400mr-rf3-rnrf2drx-phase.par", 4),
    ("400mr-rf3-rnrf2drx-unequal.par", 6),
    ("400mr-rf3-rnrf2drx-half-tick.par", 8),
    ("400mr-rf3-rnrfstat2d-phase.par", 4),
    ("400mr-rf3-rnrfstat2d-unequal.par", 6),
    ("400mr-rf3-rnrfvars-signed.par", 2),
    ("400mr-rf3-rnrfdseq3-idle.par", 1),
    ("400mr-rf3-rnrfdseq3-tppm.par", 1),
    ("400mr-rf3-rnrfdseq3-spinal.par", 1),
    ("400mr-rf3-rnrfdseq3-tppm-shaped.par", 1),
    ("400mr-rf3-rnrfdseq3-spinal-preset.par", 1),
    ("400mr-rf3-rnrforgone-idle.par", 1),
    ("400mr-rf3-rnrforgone-rf3.par", 1),
    ("400mr-rf3-rnrforgone-dual.par", 1),
    ("400mr-rf3-rnrforgcp-constant.par", 1),
    ("400mr-rf3-rnrforgcp-spinal.par", 1),
    ("400mr-rf3-rnrforgcp-programmed.par", 1),
    ("400mr-rf3-rnrforg2d-constant.par", 4),
    ("400mr-rf3-rnrforg2d-programmed.par", 6),
    ("400mr-rf3-rnrforg2d-mixed.par", 6),
    ("400mr-rf3-rnrfthree-active.par", 1),
    ("400mr-rf3-rnrfthree-idle.par", 1),
    ("400mr-rf3-rnrfthree-array.par", 2),
    ("400mr-rf3-pboxonepul.par", 1),
    ("400mr-rf3-pboxonepul-longest.par", 1),
    ("400mr-rf3-pboxonepul-array.par", 2),
    ("400mr-rf3-pboxonepul-spinal.par", 1),
    ("400mr-rf3-pboxonepul-spinal-widths.par", 3),
    ("400mr-rf3-pboxonepul-spinal-signed.par", 1),
    ("400mr-rf3-pboxonepul-spinal-short-pulse.par", 1),
    ("400mr-rf3-pboxonepul-spinal-short-start.par", 1),
    ("400mr-rf3-pboxonepul-spinal-start-tail.par", 1),
    ("400mr-rf3-passive.par", 1),
    ("400mr-rf3-trapdorycpx-cw.par", 2),
    ("400mr-rf3-trapdorycpx-tppm.par", 1),
    ("400mr-rf3-trapdorycpx-spinal.par", 1),
    ("400mr-rf3-trapdorycpx-off.par", 1),
    ("400mr-rf3-onepuldec2-dual.par", 1),
    ("400mr-rf3-onepuldec2-y-only.par", 1),
    ("400mr-rf3-tancpxdec2-dual.par", 1),
    ("400mr-rf3-tancpxdec2-y-cw.par", 1),
    ("400mr-rf3-decorcptan2d-dual.par", 4),
    ("400mr-rf3-decorcptan2d-y-off.par", 4),
    ("400mr-rf3-fsredor-x-only.par", 1),
    ("400mr-rf3-fsredor-xy.par", 1),
    ("400mr-rf3-fsredor-no-train.par", 1),
    ("400mr-rf3-fsredor-xy-offset.par", 1),
    ("400mr-rf3-fsredor-quantized-x.par", 1),
    ("400mr-rf3-fsredor-quantized-xy.par", 1),
    ("400mr-rf3-fsredor-unequal-xy.par", 1),
    ("400mr-rf3-dcp2tan3drad.par", 24),
    ("400mr-rf3-dcp2tan3drad-calibration.par", 4),
    ("400mr-rf3-dcptan3drad-plane.par", 8),
    ("400mr-rf3-dcptan3drad.par", 24),
    ("400mr-rf3-dcptan3drad-cw.par", 24),
    ("400mr-rf3-dcptan3drad-zero.par", 1),
    ("400mr-rf3-dcptan3dspc5.par", 24),
    ("400mr-rf3-dcptan3dspc5-calibration.par", 4),
    ("400mr-rf3-dcptan3dspc5-offset.par", 24),
    ("400mr-rf3-dcptan-tppm.par", 1),
    ("400mr-rf3-dcptan-cw.par", 1),
    ("400mr-rf3-dcptan-off.par", 1),
    ("400mr-rf3-dcptan-zero.par", 1),
    ("400mr-rf3-dcptan-spinal.par", 1),
    ("400mr-rf3-redor1onepul.par", 2),
    ("400mr-rf3-redor1tancp.par", 2),
    ("400mr-rf3-redor1onepul-one-off.par", 2),
    ("400mr-rf3-redor1tancp-one-off.par", 2),
    ("400mr-rf3-redor2onepul.par", 2),
    ("400mr-rf3-redor2tancp.par", 2),
    ("400mr-rf3-redor2onepul-sweep.par", 4),
    ("400mr-rf3-redor2tancp-sweep.par", 4),
    ("400mr-rf3-ineptxyonepul.par", 1),
    ("400mr-rf3-ineptxyonepul-equal.par", 1),
    ("400mr-rf3-ineptxyrefonepul.par", 1),
    ("400mr-rf3-ineptxytancp.par", 1),
    ("400mr-rf3-ineptxyreftancp.par", 1),
    ("400mr-rf3-jmasnca2d.par", 4),
    ("400mr-rf3-jmasnco2d.par", 4),
    ("400mr-tancp2drad.par", 6),
    ("400mr-tancp2drad-ramp.par", 6),
    ("400mr-jmascaco2d.par", 6),
    ("400mr-jmascacoipap2d.par", 6),
    ("400mr-jmascacoipap2d-ap.par", 6),
    ("400mr-babainad2d.par", 6),
    ("400mr-babainad2d-offset.par", 6),
    ("400mr-c7inad2d.par", 6),
    ("400mr-c7inad2d-offset.par", 6),
    ("400mr-r14inad2d.par", 6),
    ("400mr-sc14inad2d.par", 6),
    ("400mr-spc5inad2d.par", 6),
    ("400mr-tancp2dspc5.par", 6),
    ("400mr-super2d.par", 6),
    ("400mr-super2d-offset.par", 6),
    ("400mr-tancp1dfprfdr.par", 1),
    ("400mr-tancp1dptrfdr.par", 1),
    ("400mr-presto1cp.par", 1),
    ("400mr-presto2cp.par", 1),
    ("400mr-presto2cp-off.par", 1),
    ("400mr-presto3cp.par", 1),
    ("400mr-dipshftr12dfs.par", 6),
    ("400mr-dipshftsr4dfs.par", 6),
    ("400mr-xx.par", 1),
    ("400mr-xmx.par", 1),
    ("400mr-br24.par", 1),
    ("400mr-mrev8.par", 1),
    ("400mr-pboxonepul.par", 1),
    ("400mr-pboxonepul-off.par", 1),
    ("400mr-pboxonepul-cw.par", 1),
    ("400mr-pboxonepul-array.par", 3),
    ("400mr-br24q.par", 1),
    ("400mr-mrev8q.par", 1),
    ("400mr-swwhh4.par", 1),
    ("400mr-hssmall.par", 1),
    ("400mr-hssmall-negative.par", 1),
    ("400mr-wdumbo1d.par", 1),
    ("400mr-wdumbot1d.par", 1),
    ("400mr-wdumboxmx1d.par", 1),
    ("400mr-wdumbogen1d.par", 1),
    ("400mr-wdumbogen1d-super.par", 1),
    ("400mr-wpmlg1d.par", 1),
    ("400mr-wpmlg2d.par", 6),
    ("400mr-wpmlg2d-offset.par", 6),
    ("400mr-c7inadwpmlg2d.par", 6),
    ("400mr-c7inadwpmlg2d-offset.par", 6),
    ("400mr-c7inadwdumbot2d.par", 6),
    ("400mr-c7inadwdumbot2d-offset.par", 6),
    ("400mr-c7inadwdumbogen2d.par", 6),
    ("400mr-c7inadwdumbogen2d-offset.par", 6),
    ("400mr-pisema2d.par", 6),
    ("400mr-pisema2d-cw.par", 6),
    ("400mr-pisematest1.par", 6),
    ("400mr-pisematest1-off.par", 6),
    ("400mr-pisematest2.par", 6),
    ("400mr-pisematest2-off.par", 6),
    ("400mr-sammy2d.par", 6),
    ("400mr-jmascacosh2d.par", 6),
    ("400mr-jmascacosh2d-cw.par", 6),
    ("400mr-jmascacosh2d-low.par", 6),
    ("400mr-sammy2d-cw.par", 6),
    ("400mr-sammymstlk2d.par", 6),
    ("400mr-sammymstlk2d-cw.par", 6),
    ("400mr-mashmqc2d.par", 6),
    ("400mr-mashsqc2d.par", 6),
    ("400mr-mashsqc2d-center.par", 6),
    ("400mr-hetcorlgcp2d_1.par", 6),
    ("400mr-idHetcor.par", 6),
    ("400mr-idInept.par", 6),
    ("400mr-tunerp.par", 1),
    ("400mr-tunerp-h1.par", 1),
    ("400mr-tunerp-direct.par", 1),
    ("400mr-phtran.par", 1),
    ("400mr-phtran-h1.par", 1),
    ("400mr-phtran-direct.par", 1),
    ("400mr-codex1d.par", 1),
    ("400mr-codex1d-cw-one.par", 1),
    ("400mr-codex1d-array.par", 3),
    ("400mr-idInept-refocused.par", 6),
    ("400mr-idInept-homo.par", 6),
    ("400mr-idHetcor-cw.par", 6),
    ("400mr-idHetcor-spinal.par", 6),
    ("400mr-hetcorlgcp2d_1-cw-ramp.par", 6),
    ("400mr-hetcorpmlgcp2d_1-no-refocus.par", 6),
    ("400mr-hetcorpmlgcp2d_1.par", 6),
    ("400mr-hetcordumbolgcp2d_1.par", 6),
    ("400mr-hetcorsamlgcp2d_1.par", 6),
    ("400mr-mashsqc2d-proton.par", 6),
    ("400mr-mashmqc2d-cw-ramp.par", 6),
    ("400mr-tancpxhdec.par", 6),
    ("400mr-tancpxhdeccpmg.par", 6),
    ("400mr-tancpxhdeccpmg-no-cpmg.par", 6),
    ("400mr-tancpxhdeccpmg-minimal.par", 6),
    ("400mr-tancpxhdeccpmg-pmlg.par", 6),
    ("400mr-hh2dhdec.par", 6),
    ("400mr-hh2dhdec-pmlg.par", 6),
    ("400mr-hh2dhdec-fslg-cw.par", 6),
    ("400mr-hh2dhdec-sam.par", 6),
    ("400mr-hh2dhdec-tppm.par", 6),
    ("400mr-hh2dhdec-spinal.par", 6),
    ("400mr-tancpxhdec-pi.par", 6),
    ("400mr-tancpxhdec-pmlg.par", 6),
    ("400mr-tancpxhdec-fslg.par", 6),
    ("400mr-tancpxhdec-xtppm.par", 6),
    ("400mr-tancpxhdec-xspinal.par", 6),
    ("400mr-tancpxhdec-fslg-late.par", 6),
    ("400mr-tancpxhdec-sam.par", 6),
    ("400mr-tancpxhdec-htppm.par", 6),
    ("400mr-tancpxhdec-hspinal.par", 6),
    ("400mr-masapt1d.par", 1),
    ("400mr-masapt1d-reverse.par", 1),
    ("400mr-masapt1d-zero.par", 1),
    ("400mr-lgfmcp1d.par", 1),
    ("400mr-lgfmcp1d-cw.par", 1),
    ("400mr-lgfmcp1d-off.par", 1),
    ("400mr-ssecho1dhdec.par", 1),
    ("400mr-ssecho1dhdec-off.par", 1),
    ("400mr-ssecho1dhdec-no-short.par", 1),
    ("400mr-ssecho1dhdec-pmlg.par", 1),
    ("400mr-ssecho1dhdec-sam.par", 1),
    ("400mr-ssecho1dhdec-tppm.par", 1),
    ("400mr-ssecho1dhdec-spinal.par", 1),
    ("400mr-onepulhs.par", 1),
    ("400mr-onepulhs-shift.par", 1),
    ("400mr-onepulref.par", 1),
    ("400mr-r2inv1d.par", 1),
    ("400mr-seac71d.par", 1),
    ("400mr-seac71d-cw.par", 1),
    ("400mr-seac71d-ramp.par", 1),
    ("400mr-repdfs.par", 1),
    ("400mr-repdfs-cw.par", 1),
    ("400mr-repdfs-grouped.par", 1),
    ("400mr-r2inv1d-cw.par", 1),
    ("400mr-r2inv1d-wide.par", 1),
    ("400mr-r2inv1d-array.par", 3),
    ("400mr-onepulref-cw.par", 1),
    ("400mr-tancpxref.par", 1),
    ("400mr-tancpxref-cw.par", 1),
    ("400mr-shapedtwopul1d.par", 1),
    ("400mr-shapedtwopul1d-cw.par", 1),
    ("400mr-shapedtwopul1d-array.par", 2),
    ("400mr-moistlkcp.par", 1),
    ("400mr-moistlkcp-cw.par", 1),
    ("400mr-wpmlgxmx1d.par", 1),
    ("400mr-wpmlgxmx1d1.par", 1),
    ("400mr-wpmlgxmx1d1-offset.par", 1),
    ("400mr-wsam1d.par", 1),
    ("400mr-wsam1d-second.par", 1),
    ("400mr-tancpxidref.par", 1),
    ("400mr-tancpxidref-cw.par", 1),
    ("400mr-tancpxidref-off.par", 1),
    ("400mr-onepuldec2.par", 1),
    ("400mr-onepuldec2-cw.par", 1),
    ("400mr-tancpxdec2.par", 1),
    ("400mr-tancpxdec2-cw.par", 1),
    ("400mr-tancpxblew.par", 1),
    ("400mr-tancpxdumbo.par", 1),
    ("400mr-tancpxpmlg.par", 1),
    ("400mr-tancpxpips.par", 1),
    ("400mr-tancpxpips-off.par", 1),
    ("400mr-grad_rec.par", 1),
    ("400mr-grad_rec-off.par", 1),
    ("400mr-grad_profile.par", 1),
    ("400mr-grad_profile-cw.par", 1),
    ("400mr-onepulhspl.par", 1),
    ("400mr-onepulhspl-cw.par", 1),
    ("400mr-lgcp2d.par", 6),
    ("400mr-lgcp2d-zero.par", 6),
    ("400mr-wiselgcp2d.par", 6),
    ("400mr-wiselgcp2d-spinal.par", 6),
    ("400mr-wiselgcp2d-cw.par", 6),
    ("400mr-wiselgcp2d-off.par", 6),
    ("400mr-lgcp.par", 1),
    ("400mr-lgcp-zero-tilt.par", 1),
    ("400mr-rotorsynctest.par", 1),
    ("400mr-spsmall.par", 1),
    ("400mr-spsmall-cw.par", 1),
    ("400mr-qcpmg1d.par", 1),
    ("400mr-qcpmgsh1d.par", 1),
    ("400mr-qcpmgsh1d-cw.par", 1),
    ("400mr-qcpmgsh1d-wurst180.par", 1),
    ("400mr-qcpmgsh1d-wurst2i.par", 1),
    ("400mr-qcpmg-off.par", 1),
    ("400mr-qcpmg-aluminium.par", 1),
    ("400mr-qcpmg-one-cycle.par", 1),
    ("400mr-cpcpmg1d.par", 1),
    ("400mr-tancpechocpmg1d.par", 1),
    ("400mr-phasetest.par", 1),
    ("400mr-trapdor1d.par", 1),
    ("400mr-trapdor1d-off.par", 1),
    ("400mr-trapdor1d-inverse.par", 1),
    ("400mr-hahnechodfs1d.par", 1),
    ("400mr-onepuldfs.par", 1),
    ("400mr-onepulsfs.par", 1),
    ("400mr-mqmas3q2d-cw.par", 6),
    ("400mr-mqmas3q2d-paris.par", 6),
    ("400mr-mqmas3q2d.par", 6),
    ("400mr-mqmas3qdfs2d.par", 6),
    ("400mr-mqmas3qdfs2spltse2d-offset.par", 6),
    ("400mr-mqmas3qdfs2spltse2d.par", 6),
    ("400mr-mqmas3qdfsspltse2d.par", 6),
    ("400mr-mqmas3qdfszf2d.par", 6),
    ("400mr-mqmas3qfam2spltse2d-count.par", 6),
    ("400mr-mqmas3qfam2spltse2d.par", 6),
    ("400mr-mqmas3qfamspltse2d-count.par", 6),
    ("400mr-mqmas3qfamspltse2d.par", 6),
    ("400mr-mqmas3qse2d.par", 6),
    ("400mr-mqmas3qspltse2d-spinal2.par", 6),
    ("400mr-mqmas3qspltse2d-whole.par", 3),
    ("400mr-mqmas3qspltse2d.par", 6),
    ("400mr-mqmas3qzf2d.par", 6),
    ("400mr-mqmas5qzf2d.par", 6),
    ("400mr-mqmas7qzf2d.par", 6),
    ("400mr-mqmas9qzf2d.par", 6),
    ("400mr-stmas2d-off.par", 6),
    ("400mr-stmas2d-one.par", 1),
    ("400mr-stmas2d-waltz.par", 6),
    ("400mr-stmas2d.par", 6),
    ("400mr-stmasdqfse2d.par", 6),
    ("400mr-stmasdqfspltse2d.par", 6),
    ("400mr-stmasse2d1.par", 6),
    ("400mr-stmasse2d2.par", 6),
    ("400mr-stmasspltse2d1-whole.par", 3),
    ("400mr-stmasspltse2d1.par", 6),
    ("400mr-stmasspltse2d2.par", 6),
    ("400mr-stmaszf2d.par", 6),
];

#[cfg(test)]
fn fixture_globals(case: &str, original: &Path, work: &Path) -> PathBuf {
    if !matches!(case, "400mr-hostrotor.par" | "400mr-rotorsynctest.par") {
        return original.to_owned();
    }
    let globals = fs::read_to_string(original).unwrap();
    let mas = globals.replace("\n1 \"liquids\"\n", "\n1 \"mas\"\n");
    assert_ne!(globals, mas);
    let path = work.join("global-mas");
    fs::write(&path, mas).unwrap();
    path
}

fn decode_records(data: &[u8]) -> Result<Vec<Record>> {
    let mut cursor = data;
    let mut records = Vec::new();
    while !cursor.is_empty() {
        ensure!(
            cursor.len() >= COMBO_BYTES,
            "Truncated DDR PSG record header"
        );
        let length = COMBO_BYTES + word(cursor, 4) as usize;
        let bytes = cursor
            .get(..length)
            .context("Truncated DDR PSG record payload")?;
        let id = word(bytes, 0);
        let kind = id >> 28;
        let number = id & 0x0fff_ffff;
        ensure!(
            (1..=4).contains(&kind),
            "Unsupported DDR PSG record type {kind}"
        );
        records.push(Record {
            kind,
            number,
            bytes: bytes.to_vec(),
        });
        cursor = &cursor[length..];
    }
    Ok(records)
}

fn node_name(name: &str) -> bool {
    ["master", "rf", "ddr", "grad", "pfg", "lock"]
        .iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|suffix| matches!(suffix.parse::<u8>(), Ok(1..=16)))
        })
}

impl Program {
    fn validate_paired_layout(
        params: &Parameters,
        elements: u32,
        scans: u32,
        width: u32,
    ) -> Result<()> {
        ensure!(
            params.values("nt").is_some_and(|counts| counts.len() == 1)
                && params.values("bs").is_none_or(|sizes| sizes.len() == 1),
            "Two-receiver DDS requires constant nt and block size"
        );
        let uploads = if params.is_active("bs") {
            let block = params
                .number("bs")
                .filter(|&value| {
                    (0.0..=f64::from(i32::MAX)).contains(&value) && value.fract() == 0.0
                })
                .context("Invalid two-receiver DDS block size")? as u32;
            if block == 0 { 1 } else { scans.div_ceil(block) }
        } else {
            1
        };
        ensure!(
            matches!(
                params.text("seqfil"),
                Some("onepulxyr" | "tancpxyr" | "hetcorlgcp2dxyr")
            ) && params.text("rfchannel") == Some("132")
                && elements.is_multiple_of(2)
                && u64::from(elements / 2) * u64::from(uploads) <= 64
                && width == 4
                && params.number("acqcycles") == Some(f64::from(elements / 2)),
            "Two-receiver DDS requires the validated paired solids routing and at most 64 block uploads per receiver"
        );
        Ok(())
    }

    fn verify_console(&self, console_id: ConsoleId) -> Result<()> {
        ensure!(
            self.console_id.is_some() || !console_id.uses_icat(),
            "An iCAT DDS A-code bundle must identify its original console ID in procpar"
        );
        ensure!(
            self.console_id
                .is_none_or(|expected| expected == console_id),
            "DDS A-codes target console ID {}, but the firmware reports {}",
            self.console_id.map_or(-1, |expected| expected as i16),
            console_id as i16
        );
        Ok(())
    }

    fn open(folder: &Path) -> Result<Self> {
        let procpar = read(&folder.join("procpar"), 8 * 1024 * 1024)?;
        let params = Parameters::load_bytes(&procpar)?;
        let integer = |name, min, max| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing DDR parameter {name}"))?;
            ensure!(
                (f64::from(min)..=f64::from(max)).contains(&value) && value.fract() == 0.0,
                "Invalid DDR parameter {name}"
            );
            Ok(value as u32)
        };
        let points = integer("np", 2u32, 8 * 1024 * 1024)?;
        ensure!(
            points.is_multiple_of(2),
            "DDR FIDs require pairs of quadrature points"
        );
        let elements = integer("arraydim", 1, 32767)?;
        let scans = integer("nt", 1, i32::MAX as u32)?;
        let width = match params.text("dp") {
            Some("y") => 4,
            Some("n") => 2,
            _ => bail!("DDR procpar requires dp='y' or dp='n'"),
        };
        let receivers = if params.text("rcvrs") == Some("yy") {
            Self::validate_paired_layout(&params, elements, scans, width)?;
            2
        } else {
            ensure!(
                params
                    .text("rcvrs")
                    .is_none_or(|value| value.starts_with('y')
                        && value.bytes().filter(|&b| b == b'y').count() == 1),
                "DDS acquisition requires the first receiver or the validated two-receiver onepulxyr profile"
            );
            1
        };
        let cycles = elements / u32::from(receivers);
        ensure!(
            params.text("il").is_none_or(|value| value == "n")
                && params.number("celem").unwrap_or(0.0) == 0.0,
            "Native DDS acquisition requires a fresh, noninterleaved experiment"
        );
        let traces = TraceLayout::read(&params, points, width)?;
        ensure!(
            receivers == 1 || traces.per_block == 1,
            "Two-receiver DDS replay requires one trace per receiver block"
        );
        let mut by_node = BTreeMap::<String, Vec<(u8, Vec<Record>)>>::new();
        let mut used = 0;
        let mut common = None;
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((stem, node)) = name.to_str().and_then(|name| name.rsplit_once('.')) else {
                continue;
            };
            if node == "InitAcqObject" && stem.ends_with(".init") {
                ensure!(
                    common.is_none(),
                    "More than one original DDR initial low-core file"
                );
                let bytes = read(&entry.path(), MAX_ASSET - used)?;
                used += bytes.len();
                common = Some(decode_records(&bytes)?);
                continue;
            }
            if !node_name(node) {
                continue;
            }
            let priority = if stem.ends_with(".pat") {
                2
            } else if stem.ends_with(".ps") {
                3
            } else if stem.ends_with(".init") {
                1
            } else {
                ensure!(
                    !stem.ends_with(".pre") && !stem.ends_with(".post"),
                    "Separated DDR pre/post sequences require the full firmware scheduler"
                );
                continue;
            };
            let bytes = read(&entry.path(), MAX_ASSET - used)?;
            used += bytes.len();
            by_node
                .entry(node.to_owned())
                .or_default()
                .push((priority, decode_records(&bytes)?));
        }
        ensure!(
            by_node.contains_key("master1")
                && by_node.contains_key("ddr1")
                && by_node.keys().any(|node| node.starts_with("rf")),
            "The DDS bundle needs original per-controller DDR PSG files, including master1, ddr1 and RF"
        );
        if receivers == 2 {
            ensure!(
                by_node.keys().map(String::as_str).eq([
                    "ddr1", "ddr2", "lock1", "master1", "pfg1", "rf1", "rf2", "rf3"
                ]),
                "Two-receiver onepulxyr requires the original eight controller streams"
            );
        } else {
            ensure!(
                by_node
                    .keys()
                    .filter(|node| node.starts_with("ddr"))
                    .count()
                    == 1,
                "A single-receiver DDS bundle must contain only the DDR1 receiver"
            );
        }
        let common =
            common.context("Missing original .init.InitAcqObject low-core and table file")?;
        let low_core = common
            .first()
            .filter(|record| record.kind == 1 && record.number == 0)
            .context("Invalid DDR low-core header")?;
        // Acqparams in nvpsg/lc.h precedes the autodata block. Check
        // np, nt, ct, and dpf before treating procpar as the acquisition plan.
        let fields = low_core
            .bytes
            .get(COMBO_BYTES..)
            .filter(|data| data.len() >= 13 * 4)
            .context("Truncated DDR low-core acquisition parameters")?;
        ensure!(
            word(fields, 0) == points * traces.per_block
                && word(fields, 4) == scans
                && word(fields, 8) == 0
                && word(fields, 48) == width,
            "DDR compiled low-core np, nt, ct or dp disagrees with the saved acquisition"
        );

        let mut controllers = BTreeMap::new();
        for (node, mut files) in by_node {
            files.sort_by_key(|(priority, _)| *priority);
            let records = common
                .iter()
                .cloned()
                .chain(files.into_iter().flat_map(|(_, records)| records))
                .collect::<Vec<_>>();
            let mut ids = BTreeSet::new();
            ensure!(
                records
                    .iter()
                    .all(|record| ids.insert((record.kind, record.number))),
                "Duplicate firmware buffer in {node}"
            );
            ensure!(
                (0..=cycles).all(|index| ids.contains(&(2, index))),
                "{node} needs the original f0 startup A-code and one A-code per saved array element"
            );
            ensure!(
                ids.iter().filter(|&&(kind, _)| kind == 2).count() == cycles as usize + 1,
                "{node} has extra A-code records beyond the saved array"
            );
            ensure!(
                ids.contains(&(1, 0)),
                "{node} real-time setup record lc0 is missing"
            );
            controllers.insert(node, records);
        }
        for node in ["ddr1", "ddr2"].into_iter().take(usize::from(receivers)) {
            if traces.per_block == 1 && receivers == 1 {
                continue;
            }
            let init = controllers[node]
                .iter()
                .find(|record| record.kind == 2 && record.number == 0)
                .context("DDR trace layout requires receiver initialization")?;
            let words: Vec<_> = init.bytes[COMBO_BYTES..]
                .chunks_exact(4)
                .map(|bytes| word(bytes, 0))
                .collect();
            let init = words
                .windows(7)
                .find(|words| words[..2] == [0xacd0_00d2, 42])
                .context("Missing DDR multi-trace initialization")?;
            ensure!(
                init[4] == points * width * traces.per_upload
                    && init[5..7] == [traces.per_block, traces.per_upload]
                    && (receivers == 1 || init[2] == elements),
                "{node} trace layout disagrees with the receiver initialization"
            );
        }
        // S_DDR, S_DATA, S_OLD_COMPLEX and, for dp='y', IEEE-754 S_FLOAT.
        let receiver_mode = 0x00c1 | if width == 4 { 8 } else { 0 };
        let mut console_id = params
            .text("consoleIdNumber")
            .map(|value| {
                value
                    .parse::<i16>()
                    .ok()
                    .and_then(ConsoleId::read)
                    .with_context(|| format!("Unsupported saved DDS console ID {value}"))
            })
            .transpose()?;
        if receivers == 2 {
            ensure!(
                console_id.is_none_or(|id| id == ConsoleId::Mr),
                "Two-receiver onepulxyr replay requires the original 400-MR VARDDS console ID"
            );
            console_id = Some(ConsoleId::Mr);
        }
        Ok(Self {
            console_id,
            procpar,
            current_edits: crate::psg::custom::AcquisitionEdits::new(),
            points,
            width,
            elements,
            receivers,
            scans,
            traces,
            receiver_mode,
            timeout: acquisition_timeout(&params, scans),
            controllers,
        })
    }

    fn trace_bytes(&self) -> u32 {
        self.points * self.width
    }

    fn cycles(&self) -> u32 {
        self.elements / u32::from(self.receivers)
    }

    fn upload_bytes(&self) -> u32 {
        self.trace_bytes() * self.traces.per_upload
    }

    fn block_bytes(&self) -> u32 {
        self.trace_bytes() * self.traces.per_block + 28
    }
}

fn acquisition_timeout(params: &Parameters, scans: u32) -> Duration {
    let per_scan = ["at", "d1", "d2", "pad"]
        .into_iter()
        .map(|name| {
            params
                .values(name)
                .into_iter()
                .flatten()
                .filter_map(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value >= 0.0)
                .fold(0.0, f64::max)
        })
        .sum::<f64>();
    Duration::from_secs_f64((f64::from(scans) * per_scan + 120.0).clamp(120.0, 86_400.0))
}

#[derive(Default)]
pub(super) struct EndpointMatches {
    readers: BTreeMap<GUID, BTreeSet<GUID>>,
    writers: BTreeMap<GUID, BTreeSet<GUID>>,
    download_nodes: BTreeMap<GUID, String>,
}

impl EndpointMatches {
    pub fn event(&mut self, event: &DomainParticipantStatusEvent) {
        match event {
            DomainParticipantStatusEvent::RemoteReaderMatched {
                local_writer,
                remote_reader,
            } => {
                self.readers
                    .entry(*local_writer)
                    .or_default()
                    .insert(*remote_reader);
            }
            DomainParticipantStatusEvent::RemoteWriterMatched {
                local_reader,
                remote_writer,
            } => {
                self.writers
                    .entry(*local_reader)
                    .or_default()
                    .insert(*remote_writer);
            }
            DomainParticipantStatusEvent::ReaderDetected { reader }
                if reader.type_name == "Codes_Downld" =>
            {
                if let Some(node) = reader
                    .topic_name
                    .strip_prefix("h/")
                    .and_then(|tail| tail.strip_suffix("/dwnld/strm"))
                {
                    self.download_nodes.insert(reader.guid, node.into());
                }
            }
            DomainParticipantStatusEvent::ReaderLost { guid, .. } => {
                self.download_nodes.remove(guid);
                self.readers.values_mut().for_each(|matches| {
                    matches.remove(guid);
                });
            }
            DomainParticipantStatusEvent::WriterLost { guid, .. } => {
                self.writers.values_mut().for_each(|matches| {
                    matches.remove(guid);
                });
            }
            DomainParticipantStatusEvent::ParticipantLost { id, .. } => {
                self.download_nodes.retain(|guid, _| guid.prefix != *id);
                self.readers
                    .values_mut()
                    .chain(self.writers.values_mut())
                    .for_each(|matches| {
                        matches.retain(|guid| guid.prefix != *id);
                    });
            }
            _ => {}
        }
    }
}

// nvrecvproc grants credit when all active DDRs retire another half window.
// One transfer is a whole FID, a block-size update, or a zero FID.
struct UplinkFlow {
    retired: [u32; 2],
    receivers: usize,
    window: u32,
    acknowledged: u32,
}

impl UplinkFlow {
    fn window(bytes: u32, receivers: u8) -> u32 {
        let within_budget = UPLINK_PAYLOAD_BUDGET / (bytes * u32::from(receivers));
        within_budget.clamp(2, MAX_UPLINK_WINDOW)
    }

    fn new(bytes: u32, receivers: u8) -> Self {
        Self {
            retired: [0; 2],
            receivers: usize::from(receivers),
            window: Self::window(bytes, receivers),
            acknowledged: 0,
        }
    }

    fn retire(&mut self, receiver: usize) -> Result<Option<u32>> {
        let count = &mut self.retired[receiver];
        ensure!(
            *count < i32::MAX as u32,
            "DDS upload count exceeds the firmware range"
        );
        *count += 1;
        let next = self.acknowledged.saturating_add(self.window / 2);
        if self.retired[..self.receivers]
            .iter()
            .all(|&count| count >= next)
        {
            self.acknowledged = next;
            Ok(Some(next))
        } else {
            Ok(None)
        }
    }
}

fn uplink_qos(bytes: u32, receivers: u8) -> QosPolicies {
    // Size the shared RTPS history for a normally delivered burst from both
    // receivers, including status packets. RTPS gap recovery has its own limits.
    let packets = 1 + bytes.div_ceil(MAX_RECEIVER_PACKET as u32);
    let depth = UplinkFlow::window(bytes, receivers) * u32::from(receivers) * packets + 32;
    reliable().modify_by(
        &QosPolicyBuilder::new()
            .history(History::KeepLast {
                depth: depth as i32,
            })
            .build(),
    )
}

struct Transfer {
    monitor: Monitor,
    control: BTreeMap<String, Writer<CodeDownload>>,
    replies: Reader<CodeDownload>,
    uplinks: Vec<Writer<DataUpload>>,
    data: Reader<DataUpload>,
}

impl Transfer {
    fn open(monitor: Monitor, program: &Program) -> Result<Self> {
        let participant = &monitor.domain;
        let qos = reliable();
        let subscriber = participant.create_subscriber(&qos)?;
        let publisher = participant.create_publisher(&qos)?;
        let topic =
            |name, ty: &str| participant.create_topic(name, ty.into(), &qos, TopicKind::WithKey);
        let mut control = BTreeMap::new();
        for node in program.controllers.keys() {
            let topic = topic(format!("h/{node}/dwnld/strm"), "Codes_Downld")?;
            control.insert(node.clone(), publisher.create_datawriter_cdr(&topic, None)?);
        }
        let mut uplinks = Vec::new();
        for number in 1..=program.receivers {
            let topic = topic(format!("h/ddr{number}/upload/reply"), "Data_Upload")?;
            uplinks.push(publisher.create_datawriter_cdr(&topic, None)?);
        }
        let upload_qos = uplink_qos(program.upload_bytes(), program.receivers);
        let upload_topic = participant.create_topic(
            "upload/strm".into(),
            "Data_Upload".into(),
            &upload_qos,
            TopicKind::WithKey,
        )?;
        Ok(Self {
            replies: subscriber
                .create_datareader_cdr(&topic("cntlr/dwnld/reply".into(), "Codes_Downld")?, None)?,
            uplinks,
            data: subscriber.create_datareader_cdr(&upload_topic, Some(upload_qos))?,
            monitor,
            control,
        })
    }

    fn endpoint(&self, writer: GUID) -> Option<GUID> {
        let readers = self.monitor.endpoints.readers.get(&writer)?;
        (readers.len() == 1).then(|| *readers.first().unwrap())
    }

    fn receiver_endpoints(&self, controllers: &BTreeMap<String, GUID>) -> Option<Vec<GUID>> {
        let data = self.monitor.endpoints.writers.get(&self.data.guid())?;
        if data.len() != self.uplinks.len() {
            return None;
        }
        let receivers = self
            .uplinks
            .iter()
            .zip(["ddr1", "ddr2"])
            .map(|(writer, node)| {
                let reader = self.endpoint(writer.guid())?;
                if reader.prefix != controllers.get(node)?.prefix {
                    return None;
                }
                let mut matches = data
                    .iter()
                    .copied()
                    .filter(|writer| writer.prefix == reader.prefix);
                let matched = matches.next()?;
                matches.next().is_none().then_some(matched)
            })
            .collect::<Option<Vec<_>>>()?;
        if receivers.len() == 2 && receivers[0] == receivers[1] {
            return None;
        }
        Some(receivers)
    }

    fn advertised_nodes(&self) -> BTreeSet<&str> {
        self.monitor
            .endpoints
            .download_nodes
            .values()
            .map(String::as_str)
            .collect()
    }

    fn verify_controller_set(&self, advertised: &BTreeSet<&str>) -> Result<()> {
        let expected = self
            .control
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        ensure!(
            *advertised == expected,
            "Console controller set {advertised:?} differs from the prepared PSG controller set {expected:?}"
        );
        Ok(())
    }

    fn verify_peers(&mut self, controllers: &BTreeMap<String, GUID>, data: &[GUID]) -> Result<()> {
        self.monitor.poll_discovery();
        self.verify_controller_set(&self.advertised_nodes())?;
        ensure!(
            controllers
                .iter()
                .all(|(node, peer)| self.endpoint(self.control[node].guid()) == Some(*peer))
                && self.receiver_endpoints(controllers).as_deref() == Some(data),
            "DDS download or receiver endpoints changed during preparation"
        );
        Ok(())
    }

    fn peers(&mut self, master: GUID) -> Result<(Vec<GUID>, BTreeMap<String, GUID>)> {
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        loop {
            self.monitor.poll_discovery();
            let nodes = self
                .control
                .iter()
                .map(|(node, writer)| {
                    self.endpoint(writer.guid())
                        .map(|peer| (node.clone(), peer))
                })
                .collect::<Option<BTreeMap<_, _>>>();
            if let Some(nodes) = nodes
                && let Some(data) = self.receiver_endpoints(&nodes)
                && let Some(replies) = self.monitor.endpoints.writers.get(&self.replies.guid())
                && nodes.values().all(|endpoint| {
                    replies
                        .iter()
                        .any(|writer| writer.prefix == endpoint.prefix)
                })
            {
                ensure!(
                    nodes["master1"].prefix == master.prefix,
                    "Discovery did not identify the matching master"
                );
                let advertised = self.advertised_nodes();
                if self
                    .control
                    .keys()
                    .all(|node| advertised.contains(node.as_str()))
                {
                    self.verify_controller_set(&advertised)?;
                    return Ok((data, nodes));
                }
            }
            if Instant::now() >= deadline {
                let endpoints = &self.monitor.endpoints;
                let readers = |guid| endpoints.readers.get(&guid).map_or(0, BTreeSet::len);
                let writers = |guid| endpoints.writers.get(&guid).map_or(0, BTreeSet::len);
                let downloads: BTreeMap<_, _> = self
                    .control
                    .iter()
                    .map(|(node, writer)| (node.as_str(), readers(writer.guid())))
                    .collect();
                bail!(
                    "DDS controller discovery timed out after {} s on domain {}. \
                     Matched download readers per controller {downloads:?}, DDR uplink readers {:?}, \
                     FID stream writers {}, download reply writers {}. \
                     Detected download topics for {:?}. Each download topic and receiver uplink \
                     requires exactly one matching endpoint.",
                    DISCOVERY_TIMEOUT.as_secs(),
                    self.monitor.domain.domain_id(),
                    self.uplinks
                        .iter()
                        .map(|uplink| readers(uplink.guid()))
                        .collect::<Vec<_>>(),
                    writers(self.data.guid()),
                    writers(self.replies.guid()),
                    endpoints.download_nodes.values()
                );
            }
            thread::sleep(POLL);
        }
    }

    fn download_command(&self, node: &str, command: i16, status: i16, label: &str) -> Result<()> {
        self.control[node]
            .write(
                CodeDownload {
                    command,
                    status,
                    node_id: node.into(),
                    label: label.into(),
                    ..CodeDownload::default()
                },
                None,
            )
            .map_err(|error| anyhow::anyhow!("DDS download {node}, message {command}: {error}"))
    }

    fn finish_download(&self, node: &str) -> Result<()> {
        self.download_command(node, TRANSFER_COMPLETE, 0, "Transfer Cmplt")?;
        ensure!(
            self.control[node].wait_for_acknowledgments(REQUEST_TIMEOUT)?,
            "{node} did not acknowledge DDS transfer completion"
        );
        Ok(())
    }

    fn capacity(&mut self, node: &str, peer: GUID, max_queries: usize) -> Result<i16> {
        let mut next_query = Instant::now();
        let deadline = next_query + REQUEST_TIMEOUT;
        let mut queries = 0;
        while Instant::now() < deadline {
            if queries < max_queries && Instant::now() >= next_query {
                self.download_command(node, BUFFER_QUERY, 0, "Query for NBufs")?;
                queries += 1;
                next_query = Instant::now() + Duration::from_millis(750);
            }
            if let Some(sample) = self.replies.take_next_sample()? {
                if sample.sample_info().publication_handle().prefix == peer.prefix
                    && let Some(reply) = sample.into_value().value()
                    && reply.node_id == node
                    && reply.command == BUFFER_REPLY
                {
                    return Ok(reply.status);
                }
            } else {
                thread::sleep(POLL);
            }
        }
        bail!("No DDS named-buffer capacity reply from {node} after {queries} queries")
    }

    fn send_record(
        &self,
        node: &str,
        basename: &str,
        record: &Record,
        cancel: &AtomicBool,
    ) -> Result<bool> {
        let kind = ["", "lc", "f", "p", "t"][record.kind as usize];
        let label = format!("{basename}{kind}{}", record.number);
        let crc = crc32(&record.bytes);
        for (fragment, data) in record.bytes.chunks(MAX_FRAGMENT).enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            self.control[node]
                .write(
                    CodeDownload {
                        command: DOWNLOAD,
                        total_bytes: record.bytes.len() as u32,
                        offset: (fragment * MAX_FRAGMENT) as u32,
                        // nvsendproc sends f0 through xferPatterns, and
                        // numbers the .ps records from one in xferAcodes.
                        sequence: if record.kind == 2 {
                            record.number.max(1)
                        } else {
                            1
                        },
                        ack_interval: if record.kind == 2 && record.number > 0 {
                            50
                        } else {
                            1
                        },
                        crc,
                        node_id: node.into(),
                        label: label.clone(),
                        data: data.to_vec(),
                        ..CodeDownload::default()
                    },
                    None,
                )
                .map_err(|error| anyhow::anyhow!("Transfer {node} {label}: {error}"))?;
            ensure!(
                self.control[node].wait_for_acknowledgments(REQUEST_TIMEOUT)?,
                "DDS delivery acknowledgement timed out for {node} {label}"
            );
            thread::sleep(Duration::from_millis(10));
        }
        Ok(true)
    }

    fn signal_receiver(&self, command: i32, count: u32) -> Result<()> {
        let mut result = Ok(());
        for (index, uplink) in self.uplinks.iter().enumerate() {
            let sent = uplink
                .write(
                    DataUpload {
                        sequence: command,
                        element: if command == UPLINK_DONE {
                            0
                        } else {
                            index as u32
                        },
                        total_bytes: count,
                        ..DataUpload::default()
                    },
                    None,
                )
                .map_err(|error| {
                    anyhow::anyhow!("DDR{} receiver command {command}: {error}", index + 1)
                });
            result = result.and(sent);
        }
        // Reliable RTPS delivers the routine credit asynchronously. Keep the
        // receive loop responsive to operator abort and other receivers.
        if command == UPLINK_CONTINUE {
            return result;
        }
        for (index, uplink) in self.uplinks.iter().enumerate() {
            let acknowledged = uplink
                .wait_for_acknowledgments(REQUEST_TIMEOUT)
                .context("Wait for DDR command acknowledgement")
                .and_then(|matched| {
                    ensure!(
                        matched,
                        "DDR{} did not acknowledge command {command}",
                        index + 1
                    );
                    Ok(())
                });
            result = result.and(acknowledged);
        }
        result
    }

    fn wait_for_master_abort(&mut self, first_receiver: GUID) -> Result<()> {
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        while Instant::now() < deadline {
            let Some(sample) = self.data.take_next_sample()? else {
                thread::sleep(POLL);
                continue;
            };
            if sample.sample_info().publication_handle() != first_receiver {
                continue;
            }
            if let Some(packet) = sample.into_value().value()
                && packet.key == 1
                && packet.kind == 1
                && packet.offset == 0
                && packet.total_bytes == 48
                && packet.data.len() == 48
                && crc32(&packet.data) == packet.crc
            {
                let status = FidHeader::read(&packet.data);
                // ddrphandler forwards a master-originated abort through DDR1.
                if status.done >> 16 == 1 && matches!(status.done & 0xffff, 7 | 16 | 18) {
                    return Ok(());
                }
            }
        }
        bail!("DDR1 did not confirm the master abort after a receive failure")
    }
}

struct ControllerDownload<'a> {
    node: &'a str,
    peer: GUID,
    remaining: &'a [Record],
    total: usize,
    capacity: usize,
    slots: usize,
    query_pending: bool,
    announced: bool,
}

impl ControllerDownload<'_> {
    fn send_next(
        &mut self,
        transfer: &Transfer,
        label: &str,
        cancel: &AtomicBool,
        log: &dyn Fn(String),
    ) -> Result<bool> {
        let Some((record, remaining)) = self.remaining.split_first() else {
            return Ok(false);
        };
        if self.slots == 0 || !transfer.send_record(self.node, label, record, cancel)? {
            return Ok(false);
        }
        self.remaining = remaining;
        self.slots -= 1;
        if remaining.is_empty() {
            log(format!("{} received {} DDS records", self.node, self.total));
        }
        Ok(true)
    }

    fn finish_if_sent(&mut self, transfer: &Transfer) -> Result<()> {
        if self.announced && self.remaining.is_empty() {
            transfer.download_command(self.node, TRANSFER_COMPLETE, 0, "Transfer Cmplt")?;
            self.announced = false;
        }
        Ok(())
    }
}

#[derive(Default)]
struct DownloadPlan<'a> {
    label: &'a str,
    nodes: Vec<ControllerDownload<'a>>,
    streaming: bool,
}

impl<'a> DownloadPlan<'a> {
    fn prepare(
        program: &'a Program,
        label: &'a str,
        peers: &BTreeMap<String, GUID>,
        transfer: &mut Transfer,
        log: &dyn Fn(String),
        cancel: &AtomicBool,
    ) -> Result<Option<Self>> {
        let can_stream = program.elements as usize >= PARSE_AHEAD_COUNT;
        let mut nodes = Vec::with_capacity(peers.len());
        for (node, records) in &program.controllers {
            if cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            let peer = peers[node];
            // Capacity replies are not tagged with a request ID. While
            // streaming, avoid extra requests whose replies could be stale
            // by the time the next block of A-codes needs a credit.
            let queries = if can_stream { 1 } else { 3 };
            let available = transfer.capacity(node, peer, queries)?;
            let capacity = usize::try_from(available).with_context(|| {
                format!("{node} reported invalid DDS buffer capacity {available}")
            })?;
            let codes = records.iter().filter(|record| record.kind == 2).count();
            let startup = records.len() - codes + codes.min(PARSE_AHEAD_COUNT);
            ensure!(
                capacity >= startup,
                "{node} reports {available} free named buffers. This experiment needs {startup} buffers before the firmware parser can start"
            );
            log(format!("{node} reports {available} free named buffers"));
            nodes.push(ControllerDownload {
                node,
                peer,
                remaining: records,
                total: records.len(),
                slots: capacity,
                capacity,
                query_pending: false,
                announced: false,
            });
        }
        let streaming = nodes.iter().any(|node| node.total > node.capacity);
        Ok(Some(Self {
            label,
            nodes,
            streaming,
        }))
    }

    fn prefill(
        &mut self,
        transfer: &Transfer,
        cancel: &AtomicBool,
        log: &dyn Fn(String),
    ) -> Result<bool> {
        for node in &mut self.nodes {
            if cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            transfer.download_command(node.node, TRANSFER_START, 60, "Start of Transfer")?;
            node.announced = true;
        }
        for node in &mut self.nodes {
            while node.send_next(transfer, self.label, cancel, log)? {}
        }
        Ok(!cancel.load(Ordering::Acquire))
    }

    fn finish_ready(&mut self, transfer: &Transfer) -> Result<()> {
        for node in &mut self.nodes {
            node.finish_if_sent(transfer)?;
        }
        Ok(())
    }

    fn advance(
        &mut self,
        transfer: &mut Transfer,
        master: GUID,
        log: &dyn Fn(String),
        cancel: &AtomicBool,
    ) -> Result<()> {
        if !self.streaming || self.nodes.iter().all(|node| !node.announced) {
            return Ok(());
        }
        transfer.monitor.verify_master(master)?;
        while let Some(sample) = transfer.replies.take_next_sample()? {
            let writer = sample.sample_info().publication_handle();
            if let Some(reply) = sample.into_value().value()
                && reply.command == BUFFER_REPLY
                && let Some(node) = self.nodes.iter_mut().find(|node| {
                    node.query_pending
                        && node.node == reply.node_id
                        && node.peer.prefix == writer.prefix
                })
            {
                let slots = usize::try_from(reply.status).with_context(|| {
                    format!("{} returned invalid DDS buffer credits", node.node)
                })?;
                ensure!(
                    (1..=node.capacity).contains(&slots),
                    "{} DDS buffer credits {slots} exceed its verified capacity or report no free buffer",
                    node.node
                );
                node.slots = slots;
                node.query_pending = false;
            }
        }
        for node in &mut self.nodes {
            if !node.announced || cancel.load(Ordering::Acquire) {
                continue;
            }
            ensure!(
                transfer.endpoint(transfer.control[node.node].guid()) == Some(node.peer),
                "{} changed its DDS endpoint during A-code streaming",
                node.node
            );
            if node.slots == 0 {
                if !node.query_pending {
                    transfer.download_command(node.node, BUFFER_QUERY, 0, "Query for NBufs")?;
                    node.query_pending = true;
                }
            } else {
                node.send_next(transfer, self.label, cancel, log)?;
            }
            node.finish_if_sent(transfer)?;
        }
        Ok(())
    }

    fn complete(&self) -> bool {
        self.nodes.iter().all(|node| !node.announced)
    }
}

struct Acquisition<'a> {
    program: &'a Program,
    folder: &'a Path,
    cancel: &'a AtomicBool,
    log: &'a dyn Fn(String),
    observe: &'a dyn Fn(Snapshot),
}

pub(crate) fn inspect(folder: &Path) -> Result<String> {
    Ok(describe(&Program::open(folder)?))
}

pub(crate) fn inspect_mr_experiment(
    procpar: &Path,
    reference: &Path,
    runtime: &Path,
) -> Result<String> {
    let program = Program::from_mr_experiment(procpar, reference, runtime, &BTreeMap::new(), None)?;
    Ok(describe(&program))
}

pub(crate) fn inspect_dds_site(
    procpar: &Path,
    runtime: &Path,
    globals: &Path,
    console_id: i16,
) -> Result<String> {
    let console_id = ConsoleId::read(console_id).context("Choose a DDS console ID from 0 to 3")?;
    let program = Program::from_dds_site(
        procpar,
        runtime,
        globals,
        &BTreeMap::new(),
        None,
        console_id,
        &BTreeMap::new(),
    )?;
    Ok(describe(&program))
}

fn describe(program: &Program) -> String {
    let nodes = program
        .controllers
        .iter()
        .map(|(node, records)| format!("{node}: {} buffers", records.len()))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{} FID(s), {} points per FID, {}-bit samples\n{nodes}",
        program.elements,
        program.points,
        program.width * 8
    )
}

pub(crate) fn run(
    interface: Ipv4Addr,
    family: ConsoleFamily,
    bundle: &Path,
    folder: &Path,
    cancel: &AtomicBool,
    log: &impl Fn(String),
    observe: &impl Fn(Snapshot),
) -> Result<Outcome> {
    let program = Program::open(bundle).context("Read original per-controller DDR PSG bundle")?;
    let acquisition = Acquisition {
        program: &program,
        folder,
        cancel,
        log,
        observe,
    };
    acquisition.run(participant(0, interface)?, family)
}

pub(crate) fn run_dds_experiment(
    interface: Ipv4Addr,
    family: ConsoleFamily,
    experiment: &DdsExperiment,
    folder: &Path,
    cancel: &AtomicBool,
    log: &impl Fn(String),
    progress: &impl Fn(Progress),
) -> Result<Outcome> {
    let canceled = || Outcome {
        archive: None,
        message: format!("{} acquisition canceled · 0 FID(s)", family.label()),
        failed: false,
    };
    if cancel.load(Ordering::Acquire) {
        return Ok(canceled());
    }
    // The external C compiler produces a portable pulse module. Do this
    // before opening the DDS monitor. The live ID is used when that module
    // is evaluated and the hardware records are generated.
    log(format!(
        "Preparing pulse sequence for {}",
        experiment.procpar.display()
    ));
    let prepared = Program::prepare_dds_site(
        &experiment.procpar,
        &experiment.runtime,
        &experiment.edits,
        experiment.decoupling.as_deref(),
    )?;
    if cancel.load(Ordering::Acquire) {
        return Ok(canceled());
    }
    log(format!(
        "Discovering {} on {interface} before generating controller records",
        family.label()
    ));
    let mut monitor = Monitor::open(participant(native_experiment_domain(), interface)?)?;
    let (master, status) = monitor.initial_status()?;
    let console_id = ready_console(&status, family)?;
    monitor.verify_master(master)?;
    let observe = |snapshot| progress(Progress::Status(snapshot));
    observe(Snapshot::from_ddr(&status));
    if cancel.load(Ordering::Acquire) {
        return Ok(canceled());
    }
    log(format!(
        "Console ID {} selected the RF profile for {}\nUsing site conpar at {} and VNMR globals at {}",
        console_id as i16,
        experiment.procpar.display(),
        experiment.runtime.join("conpar").display(),
        experiment.globals.display(),
    ));
    let program = Program::compile_dds_site(
        prepared,
        &experiment.runtime,
        &experiment.globals,
        console_id,
        &experiment.lock_calibration,
    )?;
    if cancel.load(Ordering::Acquire) {
        return Ok(canceled());
    }
    let parameters = Parameters::load_bytes(&program.procpar)?;
    progress(Progress::DdsCompiled(program.current_edits.clone()));
    log(format!(
        "Compiled {} {}\n{}",
        family.label(),
        parameters.text("seqfil").unwrap_or("experiment"),
        describe(&program)
    ));
    Acquisition {
        program: &program,
        folder,
        cancel,
        log,
        observe: &observe,
    }
    .run_on(monitor, family, Some((master, status.operations)))
}

pub(crate) struct DdsExperiment {
    pub procpar: PathBuf,
    pub runtime: PathBuf,
    pub globals: PathBuf,
    pub edits: BTreeMap<String, f64>,
    pub decoupling: Option<String>,
    pub lock_calibration: BTreeMap<String, f64>,
}

fn ready_console(status: &wire::ConsoleStatus, family: ConsoleFamily) -> Result<ConsoleId> {
    let console_id = ConsoleId::read(status.console_id)
        .with_context(|| format!("Unknown DDS console ID {}", status.console_id))?;
    ensure!(
        console_id.family() == family && status.state == 10,
        "DDS go requires the configured {} console in idle state. Received console ID {}, state {}",
        family.label(),
        status.console_id,
        status.state
    );
    Ok(console_id)
}

fn native_experiment_domain() -> u16 {
    #[cfg(test)]
    if let Ok(domain) = std::env::var("RUSTNMRJ_TEST_DDS_DOMAIN") {
        return domain.parse().expect("Invalid test DDS domain");
    }
    0
}

impl Acquisition<'_> {
    fn run(&self, domain: DomainParticipant, family: ConsoleFamily) -> Result<Outcome> {
        self.run_on(Monitor::open(domain)?, family, None)
    }

    fn run_on(
        &self,
        mut monitor: Monitor,
        family: ConsoleFamily,
        compiled_for: Option<(GUID, i16)>,
    ) -> Result<Outcome> {
        let (master, status) = if let Some((expected, operations)) = compiled_for {
            monitor
                .request_status(Instant::now() + DISCOVERY_TIMEOUT, |(writer, next)| {
                    *writer == expected && next.operations != operations
                })?
                .context("The DDS master did not send a current status after pulse compilation")?
        } else {
            monitor.initial_status()?
        };
        let console_id = ready_console(&status, family)?;
        self.program.verify_console(console_id)?;
        monitor.verify_master(master)?;
        (self.observe)(Snapshot::from_ddr(&status));
        let mut transfer = Transfer::open(monitor, self.program)?;
        let status_before = status.operations;
        let (data_writer, controllers) = transfer.peers(master)?;
        (self.log)(format!(
            "DDS endpoints matched for {:?}",
            controllers.keys()
        ));
        let label = crate::inova::acquisition::buffer_label();
        let mut download = DownloadPlan::default();
        let mut ready = false;
        let mut running = false;
        let mut abort_sent = false;
        let staging = tempfile::Builder::new()
            .prefix(".ddr-")
            .tempdir_in(self.folder)?;
        fs::write(staging.path().join("procpar"), &self.program.procpar)?;
        let mut output = File::create(staging.path().join("fid"))?;
        self.header(&mut output)?;
        let mut progress = FidProgress::default();
        let mut result = (|| -> Result<bool> {
            transfer.verify_peers(&controllers, &data_writer)?;
            let Some(mut plan) = DownloadPlan::prepare(
                self.program,
                &label,
                &controllers,
                &mut transfer,
                self.log,
                self.cancel,
            )?
            else {
                return Ok(false);
            };
            transfer.monitor.verify_master(master)?;
            transfer.verify_peers(&controllers, &data_writer)?;
            // Keep the plan visible to cleanup even if a send fails partway.
            let ok = plan.prefill(&transfer, self.cancel, self.log);
            download = plan;
            if !ok? {
                return Ok(false);
            }
            // The status has to come from this master after the discovery
            // baseline. Reject a console that changed state during download.
            let (_, fresh) = transfer
                .monitor
                .request_status(Instant::now() + REQUEST_TIMEOUT, |(writer, next)| {
                    *writer == master && next.operations != status.operations
                })?
                .context("No fresh DDS status before go")?;
            ensure!(
                fresh.state == 10 && fresh.console_id == status.console_id,
                "The DDS master left idle state or reported a different console ID during download"
            );
            transfer.monitor.verify_master(master)?;
            transfer.verify_peers(&controllers, &data_writer)?;
            if self.cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            ready = true;
            let window = UplinkFlow::window(self.program.upload_bytes(), self.program.receivers);
            transfer.signal_receiver(UPLINK_READY, window)?;
            let tables = self.program.controllers["master1"]
                .iter()
                .filter(|record| record.kind == 4)
                .count();
            if self.cancel.load(Ordering::Acquire) {
                return Ok(false);
            }
            transfer.monitor.verify_master(master)?;
            transfer.verify_peers(&controllers, &data_writer)?;
            transfer.monitor.send(MonitorCommand {
                cmd: APARSER,
                arg1: self.program.cycles() as i32 + 1,
                arg2: tables as i32,
                msgstr: label.clone(),
                ..MonitorCommand::default()
            })?;
            running = true;
            (self.log)(format!("{label}: requested DDS APARSER"));
            download.finish_ready(&transfer)?;
            if download.streaming {
                (self.log)(
                    "Streaming remaining DDS A-codes as controller buffers become free".into(),
                );
            }
            self.receive(
                &mut transfer,
                master,
                &data_writer,
                &mut output,
                &mut progress,
                &mut abort_sent,
                &mut download,
            )
        })();

        let incomplete_transfer = !download.complete();
        for node in download.nodes.iter().filter(|node| node.announced) {
            if let Err(error) = transfer.finish_download(node.node) {
                (self.log)(format!("DDS transfer cleanup for {}: {error:#}", node.node));
                if result.is_ok() {
                    result = Err(error);
                }
            }
        }
        if result.is_err() && running {
            if !abort_sent {
                match transfer
                    .monitor
                    .verify_master(master)
                    .and_then(|()| transfer.monitor.send(MonitorCommand::new(ABORT)))
                {
                    Ok(()) => {
                        abort_sent = true;
                        (self.log)("Requested DDS abort after acquisition error".into());
                    }
                    Err(error) => (self.log)(format!("DDS abort could not be sent: {error:#}")),
                }
            }
            if abort_sent && self.program.receivers == 2 {
                match transfer.wait_for_master_abort(data_writer[0]) {
                    Ok(()) => {
                        (self.log)("DDR1 confirmed the master abort after a receive failure".into())
                    }
                    Err(error) => (self.log)(format!("DDS abort acknowledgement: {error:#}")),
                }
            }
        }
        let completion = if ready || incomplete_transfer && !running {
            (|| {
                if ready {
                    transfer.signal_receiver(UPLINK_DONE, 0)?;
                }
                let (_, idle) = transfer
                    .monitor
                    .request_status(Instant::now() + REQUEST_TIMEOUT, |(writer, status)| {
                        *writer == master
                            && status.state == 10
                            && status.operations != status_before
                    })?
                    .context("DDS master did not confirm idle state after receiver completion")?;
                (self.observe)(Snapshot::from_ddr(&idle));
                Ok(())
            })()
        } else {
            Ok(())
        };
        if let Err(error) = &completion {
            (self.log)(format!("DDR receiver completion: {error:#}"));
        }
        let result = result.and_then(|complete| completion.map(|()| complete));
        let completed = progress.blocks;
        if completed > 0 {
            use std::io::{Seek, SeekFrom};
            let bytes = 32 + u64::from(self.program.block_bytes()) * u64::from(completed);
            output.set_len(bytes)?;
            output.seek(SeekFrom::Start(0))?;
            output.write_all(&completed.to_be_bytes())?;
            output.sync_all()?;
        }
        drop(output);
        let archive = if completed == 0 {
            None
        } else {
            Some(crate::inova::acquisition::publish(
                staging,
                self.folder,
                &label,
            )?)
        };
        let (message, failed) = match result {
            Ok(true) => (
                format!(
                    "{} acquisition complete · {completed} FID(s)",
                    family.label()
                ),
                false,
            ),
            Ok(false) => (
                format!(
                    "{} acquisition canceled · {completed} FID(s)",
                    family.label()
                ),
                false,
            ),
            Err(error) => (
                format!(
                    "{} acquisition stopped · {completed} complete FIDs\n{error:#}",
                    family.label()
                ),
                true,
            ),
        };
        Ok(Outcome {
            archive,
            message,
            failed,
        })
    }

    fn header(&self, output: &mut File) -> Result<()> {
        for word in [
            self.program.elements,
            self.program.traces.per_block,
            self.program.points,
            self.program.width,
            self.program.trace_bytes(),
            self.program.block_bytes(),
        ] {
            output.write_all(&word.to_be_bytes())?;
        }
        output.write_all(&0_u16.to_be_bytes())?;
        output.write_all(&self.program.receiver_mode.to_be_bytes())?;
        output.write_all(&1_u32.to_be_bytes())?;
        Ok(())
    }

    fn receive(
        &self,
        transfer: &mut Transfer,
        master: GUID,
        data_writers: &[GUID],
        output: &mut File,
        progress: &mut FidProgress,
        abort_sent: &mut bool,
        download: &mut DownloadPlan<'_>,
    ) -> Result<bool> {
        let mut deadline = Instant::now() + self.program.timeout;
        let mut next_status = Instant::now();
        let mut aborting = false;
        let mut fids = [None, None];
        // Intermediate block-size uploads can precede all final uploads
        // for the same archive block. Keep their CT by independent tag.
        let uploads = self.program.traces.uploads();
        let mut intermediate = [vec![0; uploads as usize], vec![0; 1]];
        let mut flow = UplinkFlow::new(self.program.upload_bytes(), self.program.receivers);
        while Instant::now() < deadline {
            if !aborting && self.cancel.load(Ordering::Acquire) {
                transfer.monitor.verify_master(master)?;
                transfer.monitor.send(MonitorCommand::new(ABORT))?;
                aborting = true;
                *abort_sent = true;
                deadline = Instant::now() + Duration::from_secs(30);
                (self.log)("Sent DDS abort and waiting for firmware acknowledgement".into());
            }
            if !aborting {
                download.advance(transfer, master, self.log, self.cancel)?;
            }
            if Instant::now() >= next_status {
                transfer
                    .monitor
                    .send(MonitorCommand::new(wire::GETSTATBLOCK))?;
                next_status = Instant::now() + Duration::from_secs(1);
            }
            if let Some(sample) = transfer.monitor.status.take_next_sample()?
                && sample.sample_info().publication_handle() == master
            {
                let snapshot = Snapshot::from_ddr(sample.value());
                (self.observe)(snapshot);
            }
            let Some(sample) = transfer.data.take_next_sample()? else {
                thread::sleep(POLL);
                continue;
            };
            let publication = sample.sample_info().publication_handle();
            let Some(receiver) = data_writers
                .iter()
                .position(|&writer| writer == publication)
            else {
                continue;
            };
            let Some(packet) = sample.into_value().value() else {
                continue;
            };
            if self.program.receivers == 2 {
                ensure!(
                    packet.key == receiver as i32 + 1,
                    "DDR{} upload carries the wrong receiver key {}",
                    receiver + 1,
                    packet.key
                );
            }
            let fid = &mut fids[receiver];
            let mut retired = false;
            match packet.kind {
                1 => {
                    ensure!(
                        packet.data.len() == 48 && packet.total_bytes == 48 && packet.offset == 0,
                        "Invalid DDR FID status block size"
                    );
                    ensure!(
                        crc32(&packet.data) == packet.crc,
                        "DDR FID status CRC mismatch"
                    );
                    let status = FidHeader::read(&packet.data);
                    // Firmware embeds the reporting controller in the high
                    // half of the done code (ddrphandler.c::AbortExp).
                    let done = status.done & 0xffff;
                    if self.program.receivers == 2 && matches!(done, 7 | 15 | 16 | 17 | 18) {
                        const DDR_BRD_TYPE_ID: u32 = 5;
                        let origin = status.done >> 16;
                        let reported = if origin >> 12 == DDR_BRD_TYPE_ID {
                            origin & 0xfff
                        } else {
                            1
                        };
                        ensure!(
                            reported as usize == receiver + 1,
                            "DDR{} cannot forward terminal status from controller {origin:#06x}",
                            receiver + 1
                        );
                    }
                    match done {
                        7 | 16 | 18 if aborting => {
                            (self.log)(format!(
                                "DDR confirmed abort, status {done}, controller {:#06x}",
                                status.done >> 16
                            ));
                            return Ok(false);
                        }
                        7 | 15 | 16 | 17 | 18 => bail!(
                            "DDR terminal status {done}, error {}, controller {:#06x}",
                            status.error,
                            status.done >> 16
                        ),
                        14 => (self.log)(format!("DDR acquisition warning {}", status.error)),
                        60 => {
                            ensure!(
                                fid.is_none(),
                                "DDR sent a zero FID before the prior transfer completed"
                            );
                            let group = if self.program.receivers == 2 {
                                0
                            } else {
                                progress.group
                            };
                            self.commit(
                                receiver,
                                &status,
                                &vec![0; self.program.upload_bytes() as usize],
                                output,
                                progress,
                            )?;
                            intermediate[receiver][group as usize] = 0;
                            retired = true;
                        }
                        11 | 12 => {
                            ensure!(
                                fid.is_none(),
                                "DDR sent a new FID before the prior transfer completed"
                            );
                            ensure!(
                                status.points == self.program.points
                                    && status.bytes == self.program.upload_bytes(),
                                "DDR FID dimensions disagree with procpar"
                            );
                            *fid = Some((status, Vec::new(), None));
                        }
                        _ => bail!("Unknown DDR FID done code {}", status.done),
                    }
                }
                2 => {
                    let (status, bytes, checksum) = fid
                        .as_mut()
                        .context("DDR FID payload arrived without its status block")?;
                    ensure!(
                        (1..=MAX_RECEIVER_PACKET).contains(&packet.data.len())
                            && packet.offset as usize == bytes.len()
                            && packet.total_bytes == status.bytes
                            && bytes.len() + packet.data.len() <= status.bytes as usize,
                        "Inconsistent DDS fragment for FID {}",
                        status.element
                    );
                    ensure!(
                        *checksum.get_or_insert(packet.crc) == packet.crc,
                        "DDR FID checksum changed between fragments"
                    );
                    bytes.extend(packet.data);
                    if bytes.len() == status.bytes as usize {
                        ensure!(
                            packet.crc == 0 || crc32(bytes) == packet.crc,
                            "DDR FID {} data CRC mismatch",
                            status.element
                        );
                        let (first, next_group) = if self.program.receivers == 2 {
                            (progress.completed_by_receiver[receiver] + 1, 0)
                        } else {
                            (progress.blocks * uploads + 1, progress.group as usize)
                        };
                        if status.done & 0xffff == 11 {
                            self.commit(receiver, status, bytes, output, progress)?;
                            intermediate[receiver][next_group] = 0;
                        } else {
                            let group = status
                                .element
                                .checked_sub(first)
                                .map(|index| index as usize);
                            let last = group
                                .filter(|&group| group >= next_group)
                                .and_then(|group| intermediate[receiver].get_mut(group));
                            let paired_valid = self.program.receivers == 1
                                || status.element <= self.program.cycles()
                                    && status.requested_transients == self.program.scans;
                            let Some(last) = last.filter(|previous| {
                                paired_valid
                                    && status.transients > **previous
                                    && status.transients < status.requested_transients
                                    && status.requested_transients <= i32::MAX as u32
                            }) else {
                                bail!(
                                    "Unexpected DDR{} intermediate upload for FID {} at transient {}",
                                    receiver + 1,
                                    status.element,
                                    status.transients
                                );
                            };
                            *last = status.transients;
                        }
                        *fid = None;
                        retired = true;
                    }
                }
                other => bail!("Unexpected DDS upload message type {other}"),
            }
            if retired
                && !aborting
                && !self.cancel.load(Ordering::Acquire)
                && let Some(credit) = flow.retire(receiver)?
            {
                transfer.monitor.verify_master(master)?;
                ensure!(
                    transfer
                        .monitor
                        .endpoints
                        .writers
                        .get(&transfer.data.guid())
                        .is_some_and(|writers| writers.len() == data_writers.len()
                            && data_writers.iter().all(|writer| writers.contains(writer)))
                        && transfer
                            .uplinks
                            .iter()
                            .zip(data_writers)
                            .all(|(uplink, data)| {
                                transfer
                                    .endpoint(uplink.guid())
                                    .is_some_and(|reader| reader.prefix == data.prefix)
                            }),
                    "DDS receiver endpoints changed during upload"
                );
                transfer.signal_receiver(UPLINK_CONTINUE, credit)?;
            }
            if progress.blocks == self.program.elements && !aborting {
                ensure!(
                    download.complete(),
                    "DDR completed before all A-codes were sent"
                );
                return Ok(true);
            }
        }
        bail!(if aborting {
            "No DDS firmware acknowledgement after abort"
        } else {
            "Timed out waiting for DDR FID data"
        })
    }

    fn commit(
        &self,
        receiver: usize,
        status: &FidHeader,
        data: &[u8],
        output: &mut File,
        progress: &mut FidProgress,
    ) -> Result<()> {
        if self.program.receivers == 2 {
            return self.commit_paired(receiver, status, data, output, progress);
        }
        let uploads = self.program.traces.uploads();
        let block = progress.blocks + 1;
        let expected = progress.blocks * uploads + progress.group + 1;
        ensure!(
            status.element == expected
                && (1..=i32::MAX as u32).contains(&status.transients)
                && status.points == self.program.points
                && status.bytes == self.program.upload_bytes()
                && data.len() == status.bytes as usize,
            "Unexpected DDR FID upload {} while saving archive block {block}",
            status.element
        );
        if progress.group == 0 {
            for word in [0, self.program.receiver_mode, block as u16, 0] {
                output.write_all(&word.to_be_bytes())?;
            }
            output.write_all(&status.transients.to_be_bytes())?;
            output.write_all(&[0; 16])?;
            progress.transients = status.transients;
        } else {
            ensure!(
                progress.transients == status.transients,
                "DDR transients changed between trace uploads of archive block {block}"
            );
        }
        output.write_all(data)?;
        progress.group += 1;
        if progress.group == uploads {
            progress.blocks = block;
            progress.group = 0;
            (self.log)(format!(
                "Saved DDR FID {block} of {}",
                self.program.elements
            ));
        } else if progress.group == 1 {
            (self.log)(format!(
                "Received first DDR trace group for FID {block} of {}",
                self.program.elements
            ));
        }
        Ok(())
    }

    fn commit_paired(
        &self,
        receiver: usize,
        status: &FidHeader,
        data: &[u8],
        output: &mut File,
        progress: &mut FidProgress,
    ) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        let element = progress.completed_by_receiver[receiver] + 1;
        ensure!(
            status.element == element
                && element <= self.program.cycles()
                && status.transients == self.program.scans
                && status.points == self.program.points
                && status.bytes == self.program.upload_bytes()
                && data.len() == status.bytes as usize,
            "Unexpected DDR{} upload {} while saving pair {element}",
            receiver + 1,
            status.element
        );
        let block = 2 * (element - 1) + receiver as u32 + 1;
        let offset = 32 + u64::from(block - 1) * u64::from(self.program.block_bytes());
        output.seek(SeekFrom::Start(offset))?;
        for word in [0, self.program.receiver_mode, block as u16, 0] {
            output.write_all(&word.to_be_bytes())?;
        }
        output.write_all(&status.transients.to_be_bytes())?;
        output.write_all(&[0; 16])?;
        output.write_all(data)?;
        progress.completed_by_receiver[receiver] = element;
        let paired = 2 * progress.completed_by_receiver[0].min(progress.completed_by_receiver[1]);
        if paired > progress.blocks {
            progress.blocks = paired;
            (self.log)(format!(
                "Saved DDR pair {} of {}",
                paired / 2,
                self.program.cycles()
            ));
        }
        Ok(())
    }
}

struct FidHeader {
    element: u32,
    transients: u32,
    requested_transients: u32,
    points: u32,
    bytes: u32,
    done: u32,
    error: u32,
}

impl FidHeader {
    fn read(data: &[u8]) -> Self {
        Self {
            element: word(data, 0),
            transients: word(data, 8),
            requested_transients: word(data, 12),
            points: word(data, 16),
            bytes: word(data, 20),
            done: word(data, 36),
            error: word(data, 40),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fid::Dataset;
    use std::sync::{Arc, mpsc};

    fn record(kind: u32, number: u32, bytes: &[u8]) -> Vec<u8> {
        let mut result = Vec::new();
        for word in [(kind << 28) | number, bytes.len() as u32, 0, 0, 0, 0] {
            result.extend(word.to_be_bytes());
        }
        result.extend(bytes);
        result
    }

    fn fixture(root: &Path) {
        let mut procpar = String::new();
        for (name, kind, value) in [
            ("np", 1, "4"),
            ("arraydim", 1, "2"),
            ("nt", 1, "8"),
            ("dp", 2, "\"y\""),
        ] {
            use std::fmt::Write as _;
            writeln!(
                procpar,
                "{name} 1 {kind} 50000 0 0 1 1 0 1 64\n1 {value}\n0"
            )
            .unwrap();
        }
        fs::write(root.join("procpar"), procpar).unwrap();
        let mut low_core = [0_u8; 416];
        for (offset, value) in [(0, 4_u32), (4, 8), (48, 4)] {
            low_core[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        }
        fs::write(root.join("run.init.InitAcqObject"), record(1, 0, &low_core)).unwrap();
        for node in ["master1", "rf1", "ddr1"] {
            fs::write(root.join(format!("run.init.{node}")), record(2, 0, &[0; 4])).unwrap();
            fs::write(
                root.join(format!("run.ps.{node}")),
                [record(2, 1, &[1; 34_000]), record(2, 2, &[2; 28])].concat(),
            )
            .unwrap();
        }
    }

    fn send_status(writer: &Writer<DataUpload>, fields: [u32; 12]) {
        send_status_for(writer, 1, fields);
    }

    fn send_status_for(writer: &Writer<DataUpload>, key: i32, fields: [u32; 12]) {
        let status: Vec<_> = fields.into_iter().flat_map(u32::to_be_bytes).collect();
        writer
            .write(
                DataUpload {
                    key,
                    kind: 1,
                    total_bytes: 48,
                    crc: crc32(&status),
                    data: status,
                    ..DataUpload::default()
                },
                None,
            )
            .unwrap();
    }

    fn send_fid(
        writer: &Writer<DataUpload>,
        element: u32,
        points: u32,
        transients: u32,
        traces: u32,
    ) {
        send_fid_for(writer, 1, (element, points, transients, traces), 0.0, true);
    }

    fn send_fid_for(
        writer: &Writer<DataUpload>,
        key: i32,
        (element, points, transients, traces): (u32, u32, u32, u32),
        value_offset: f32,
        complete: bool,
    ) {
        let trace_bytes = points * 4;
        let total_bytes = trace_bytes * traces;
        send_status_for(
            writer,
            key,
            [
                element,
                0,
                if complete { transients } else { transients / 2 },
                transients,
                points,
                total_bytes,
                0,
                0,
                0,
                if complete { 11 } else { 12 },
                0,
                0,
            ],
        );
        {
            let mut values = vec![0; total_bytes as usize];
            for (index, trace) in values.chunks_exact_mut(trace_bytes as usize).enumerate() {
                let first =
                    42.0_f32 + ((element - 1) * traces) as f32 + index as f32 + value_offset;
                for (word, value) in trace.chunks_exact_mut(4).zip([first, 1.5, -1.0, -0.25]) {
                    word.copy_from_slice(&value.to_be_bytes());
                }
            }
            for (offset, data) in [(0, &values[..8]), (8, &values[8..])] {
                writer
                    .write(
                        DataUpload {
                            key,
                            kind: 2,
                            offset,
                            element,
                            total_bytes,
                            crc: crc32(&values),
                            data: data.to_vec(),
                            ..DataUpload::default()
                        },
                        None,
                    )
                    .unwrap();
            }
        }
    }

    #[test]
    fn native_custom_auto_tables_reject_excess_transients() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let result = Program::from_mr_site(
            &fixtures.join("400mr-hostautotable.par/procpar"),
            &fixtures,
            &fixtures.join("global"),
            &BTreeMap::from([("nt".to_owned(), 40.0)]),
            None,
        );
        let error = result
            .err()
            .expect("excess reads must fail before download");
        assert!(format!("{error:#}").contains("t1 can exceed its firmware bounds"));
    }

    fn compare_rf3_records(name: &str) {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        compare_native_dds_records(&fixtures, name, &fixtures.join("sites/400mr-rf3"));
    }

    fn compare_native_dds_records(fixtures: &Path, name: &str, runtime: &Path) {
        let reference = fixtures.join(name);
        let original = Program::open(&reference).unwrap();
        let fixture_globals = reference.join("global");
        let globals = if fixture_globals.is_file() {
            fixture_globals
        } else {
            fixtures.join("global")
        };
        let native = Program::from_mr_site(
            &reference.join("procpar"),
            runtime,
            &globals,
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        assert_eq!(
            native.controllers.keys().collect::<Vec<_>>(),
            original.controllers.keys().collect::<Vec<_>>()
        );
        let mut matched = true;
        for (node, records) in &native.controllers {
            assert_eq!(records.len(), original.controllers[node].len(), "{node}");
            for (native, original) in records.iter().zip(&original.controllers[node]) {
                if native.bytes != original.bytes {
                    let word_index = native
                        .bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(original.bytes.as_chunks::<4>().0)
                        .position(|(actual, expected)| actual != expected);
                    let index = word_index.unwrap_or(0) * 4;
                    eprintln!(
                        "{node} record {}:{} sizes {}/{} first diff {:?}\nRust {:02x?}\nNVPSG {:02x?}",
                        native.kind,
                        native.number,
                        native.bytes.len(),
                        original.bytes.len(),
                        word_index,
                        &native.bytes[index..native.bytes.len().min(index + 64)],
                        &original.bytes[index..original.bytes.len().min(index + 64)]
                    );
                    matched = false;
                }
            }
        }
        assert!(matched);
    }

    fn short_delay_reference_site(fixtures: &Path, site: &Path, profile: &str) {
        fs::create_dir_all(site.join("nuctables")).unwrap();
        fs::write(
            site.join("conpar"),
            fs::read_to_string(fixtures.join("conpar"))
                .unwrap()
                .replace("\"400-MR DD2\"", &format!("\"{profile}\"")),
        )
        .unwrap();
        fs::copy(
            fixtures.join("nuctables/lockfreqtab"),
            site.join("nuctables/lockfreqtab"),
        )
        .unwrap();
        fs::create_dir_all(site.join("shapelib")).unwrap();
        for entry in fs::read_dir(fixtures.join("shapelib")).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), site.join("shapelib").join(entry.file_name())).unwrap();
            }
        }
    }

    #[test]
    fn dds_effective_model_guards_custom_xgate_without_a_saved_console_id() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let root = tempfile::tempdir().unwrap();
        let source = fixtures.join("400mr-hostxgate.par/procpar");
        let saved = fs::read(&source).unwrap();
        assert!(
            Parameters::load_bytes(&saved)
                .unwrap()
                .values("consoleIdNumber")
                .is_none()
        );
        let mut stale = saved.clone();
        stale.extend_from_slice(b"\nconsoleIdNumber 1 1 32767 0 0 2 1 0 1 64\n1 1\n0\n");
        let stale_file = root.path().join("stale-procpar");
        fs::write(&stale_file, stale).unwrap();
        let globals = fixtures.join("global");
        let vardds = Program::from_mr_site(&source, &fixtures, &globals, &BTreeMap::new(), None)
            .expect("the original hostxgate compiles on VARDDS without a saved console ID");
        assert!(vardds.controllers["master1"].iter().any(|record| {
            record
                .bytes
                .chunks_exact(4)
                .any(|word| word == 0xacd0_0033_u32.to_be_bytes())
        }));
        let bundle = Program::open(source.parent().unwrap()).unwrap();
        assert!(bundle.console_id.is_none());
        bundle.verify_console(ConsoleId::Mr).unwrap();

        for (id, profile) in [
            (ConsoleId::Dd2, "VNMRS DD2"),
            (ConsoleId::MrDd2, "400-MR DD2"),
        ] {
            let site = root.path().join(profile);
            short_delay_reference_site(&fixtures, &site, profile);
            fs::create_dir(site.join("psglib")).unwrap();
            let custom = site.join("psglib/hostxgate.c");
            fs::copy(fixtures.join("psglib/hostxgate.c"), &custom).unwrap();
            for procpar in [&source, &stale_file] {
                let error = Program::from_dds_site(
                    procpar,
                    &site,
                    &globals,
                    &BTreeMap::new(),
                    None,
                    id,
                    &BTreeMap::new(),
                )
                .err()
                .expect("unverified iCAT xgate must fail before controller records are produced");
                assert!(
                    format!("{error:#}").contains("external triggers require the VARDDS"),
                    "{error:#}"
                );
            }
            let error = bundle.verify_console(id).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("must identify its original console ID")
            );

            fs::write(
                custom,
                format!(
                    "#include <standard.h>\nvoid pulsesequence(void) {{\n\
                     status(A); delay(d1);\n\
                     if (getval(\"consoleIdNumber\") == {}) delay(30e-9);\n\
                     rgpulse(pw,oph,rof1,rof2); status(C); }}\n",
                    id as i16
                ),
            )
            .unwrap();
            let effective = Program::from_dds_site(
                &source,
                &site,
                &globals,
                &BTreeMap::new(),
                None,
                id,
                &BTreeMap::new(),
            )
            .unwrap();
            assert!(effective.controllers["master1"].iter().any(|record| {
                record
                    .bytes
                    .chunks_exact(4)
                    .any(|word| word == 0x8400_0002_u32.to_be_bytes())
            }));
            assert!(
                Parameters::load_bytes(&effective.procpar)
                    .unwrap()
                    .values("consoleIdNumber")
                    .is_none()
            );
        }
    }

    #[test]
    fn dds_icat_accepts_the_saved_lowercase_sequence_aliases() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        short_delay_reference_site(&fixtures, &site, "VNMRS DD2");
        let globals = fixtures.join("global");
        for (fixture, alias) in [("dd2-dqcosy.par", "dqcosy"), ("dd2-hsqc.par", "hsqc")] {
            let source = fixtures.join(fixture).join("procpar");
            let experiment = root.path().join("procpar");
            let renamed = crate::fid::apply_scalar_overrides(
                fs::read(&source).unwrap(),
                &BTreeMap::new(),
                Some(("seqfil", alias)),
            )
            .unwrap();
            fs::write(&experiment, renamed).unwrap();
            let canonical = Program::from_dds_site(
                &source,
                &site,
                &globals,
                &BTreeMap::new(),
                None,
                ConsoleId::Dd2,
                &BTreeMap::new(),
            )
            .unwrap();
            let renamed = Program::from_dds_site(
                &experiment,
                &site,
                &globals,
                &BTreeMap::new(),
                None,
                ConsoleId::Dd2,
                &BTreeMap::new(),
            )
            .unwrap();
            for (node, records) in &canonical.controllers {
                assert_eq!(
                    records.len(),
                    renamed.controllers[node].len(),
                    "{fixture} {node}"
                );
                for (original, alias) in records.iter().zip(&renamed.controllers[node]) {
                    assert_eq!(original.bytes, alias.bytes, "{fixture} {node}");
                }
            }
        }
    }

    #[test]
    fn dds_short_delays_match_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let root = tempfile::tempdir().unwrap();
        for (id, profile, fixture, durations) in [
            (
                ConsoleId::Mr,
                "400-MR",
                "400mr-hostshortdelay.par",
                &[4][..],
            ),
            (
                ConsoleId::Dd2,
                "VNMRS DD2",
                "dd2-hostshortdelay.par",
                &[2, 3, 4],
            ),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hostshortdelay.par",
                &[2, 3, 4],
            ),
        ] {
            let site = root.path().join(profile);
            short_delay_reference_site(&fixtures, &site, profile);
            fs::create_dir(site.join("psglib")).unwrap();
            fs::copy(
                fixtures.join("psglib/hostshortdelay.c"),
                site.join("psglib/hostshortdelay.c"),
            )
            .unwrap();
            let directory = fixtures.join(fixture);
            let original = Program::open(&directory).unwrap();
            let compiled = Program::from_dds_site(
                &directory.join("procpar"),
                &site,
                &fixtures.join("global"),
                &BTreeMap::new(),
                None,
                id,
                &BTreeMap::new(),
            )
            .unwrap();

            for (node, records) in &original.controllers {
                assert_eq!(
                    records.len(),
                    compiled.controllers[node].len(),
                    "{fixture} {node}"
                );
                for (original, compiled) in records.iter().zip(&compiled.controllers[node]) {
                    let first_difference = original
                        .bytes
                        .iter()
                        .zip(&compiled.bytes)
                        .position(|(expected, actual)| expected != actual);
                    assert!(
                        original.bytes == compiled.bytes,
                        "{fixture} {node} record {}:{} byte {first_difference:?}, original size {}, compiled size {}",
                        original.kind,
                        original.number,
                        original.bytes.len(),
                        compiled.bytes.len()
                    );
                }
            }
            let master = fs::read(directory.join("run.ps.master1")).unwrap();
            let pulse_delay_header = 0x8662_5a00_u32;
            let sequence = std::iter::once(pulse_delay_header)
                .chain(durations.iter().map(|ticks| 0x8400_0000 | ticks))
                .chain([0x8400_0870])
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>();
            assert!(
                master
                    .windows(sequence.len())
                    .any(|window| window == sequence),
                "{fixture}"
            );
        }
    }

    #[test]
    fn pbox_isarry_matches_original_array_token_boundaries() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for array in ["empty", "single", "leading-group", "inner-group"] {
            eprintln!("Original Pbox array spelling: {array}");
            compare_native_dds_records(&fixtures, &format!("400mr-isarry-{array}.par"), &fixtures);
        }
    }

    #[test]
    fn forced_real_time_registers_and_legacy_pulse_names_match_nvpsg() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        compare_native_dds_records(&fixtures, "400mr-hostforceinit.par", &fixtures);

        let invalid = tempfile::tempdir().unwrap();
        fs::create_dir(invalid.path().join("psglib")).unwrap();
        fs::create_dir(invalid.path().join("nuctables")).unwrap();
        fs::copy(fixtures.join("conpar"), invalid.path().join("conpar")).unwrap();
        fs::copy(
            fixtures.join("nuctables/lockfreqtab"),
            invalid.path().join("nuctables/lockfreqtab"),
        )
        .unwrap();
        for (body, expected) in [
            ("F_initval(0.0, ct);", "real-time destination"),
            (
                "initval(2.0, v1); loop(v1, v2); F_initval(1.0, v3); delay(1e-6); endloop(v2);",
                "outside hardware loops",
            ),
        ] {
            fs::write(
                invalid.path().join("psglib/hostforceinit.c"),
                format!(
                    "#include <standard.h>\nvoid pulsesequence(void) {{ {body} status(C); }}\n"
                ),
            )
            .unwrap();
            let error = Program::from_mr_site(
                &fixtures.join("400mr-hostforceinit.par/procpar"),
                invalid.path(),
                &fixtures.join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("Custom forced registers must pass firmware phase and scope checks");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn paired_ddr_archive_uses_fid_major_order_even_when_ddr2_arrives_first() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let program = Program::open(&fixtures.join("400mr-dual-onepulxyr-array.par")).unwrap();
        assert_eq!(program.receivers, 2);
        assert_eq!(program.cycles(), 2);
        assert_eq!(program.elements, 4);
        let excessive = tempfile::tempdir().unwrap();
        let procpar = crate::fid::apply_numeric_overrides(
            program.procpar.clone(),
            &BTreeMap::from([
                ("acqcycles".into(), 64.0),
                ("arraydim".into(), 128.0),
                ("bs".into(), 1.0),
            ]),
        )
        .unwrap();
        fs::write(excessive.path().join("procpar"), procpar).unwrap();
        let error = Program::open(excessive.path())
            .err()
            .expect("Block-size updates must fit the uplink allowance");
        assert!(error.to_string().contains("64 block uploads"));
        let staging = tempfile::tempdir().unwrap();
        fs::write(staging.path().join("procpar"), &program.procpar).unwrap();
        let mut output = File::create(staging.path().join("fid")).unwrap();
        let canceled = AtomicBool::new(false);
        let acquisition = Acquisition {
            program: &program,
            folder: staging.path(),
            cancel: &canceled,
            log: &|_| {},
            observe: &|_| {},
        };
        acquisition.header(&mut output).unwrap();
        let mut progress = FidProgress::default();
        let data = |sample: f32| sample.to_be_bytes().repeat(program.points as usize);
        let status = |element| FidHeader {
            element,
            transients: 8,
            requested_transients: 8,
            points: program.points,
            bytes: program.upload_bytes(),
            done: 11,
            error: 0,
        };
        for (receiver, element, sample, complete) in
            [(1, 1, 2.0, 0), (1, 2, 4.0, 0), (0, 1, 1.0, 2)]
        {
            acquisition
                .commit(
                    receiver,
                    &status(element),
                    &data(sample),
                    &mut output,
                    &mut progress,
                )
                .unwrap();
            assert_eq!(progress.blocks, complete);
        }
        let duplicate = acquisition
            .commit(1, &status(2), &data(4.0), &mut output, &mut progress)
            .unwrap_err();
        assert!(duplicate.to_string().contains("Unexpected DDR2 upload"));
        assert_eq!(progress.blocks, 2);
        acquisition
            .commit(0, &status(2), &data(3.0), &mut output, &mut progress)
            .unwrap();
        assert_eq!(progress.blocks, 4);
        let archive = crate::fid::Dataset::open(staging.path()).unwrap();
        assert_eq!(archive.header.blocks, 4);
        for index in 0..4 {
            let trace = archive.trace(index).unwrap();
            assert_eq!(trace.transients, 8);
            assert!(
                trace.points.iter().all(
                    |sample| sample.re == (index + 1) as f32 && sample.im == (index + 1) as f32
                )
            );
        }
    }

    #[test]
    fn receiver_phase_and_step_match_original_implicit_and_explicit_acquisition() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for name in [
            "400mr-hostrxphase-implicit.par",
            "400mr-hostrxphase-explicit.par",
        ] {
            eprintln!("Receiver phase reference {name}");
            compare_native_dds_records(&fixtures, name, &fixtures);
        }
    }

    #[test]
    fn native_dual_onepulxyr_matches_original_controller_records() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for name in [
            "400mr-dual-onepulxyr.par",
            "400mr-dual-onepulxyr-array.par",
            "400mr-dual-onepulxyr-zero-equal-off.par",
            "400mr-dual-onepulxyr-asymmetric.par",
        ] {
            eprintln!("Original dual receiver reference {name}");
            compare_native_dds_records(&fixtures, name, &fixtures.join("sites/400mr-dual"));
        }
    }

    #[test]
    fn native_dual_tancpxyr_compiles_constant_contacts_like_original() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for capture in ["tancpxyr", "tancpxyr-cw", "tancpxyr-off", "tancpxyr-array"] {
            eprintln!("Paired CP reference {capture}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-dual-{capture}.par"),
                &fixtures.join("sites/400mr-dual"),
            );
        }
    }

    #[test]
    fn custom_rf3_hard_gate_and_phase_match_original_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in ["active", "idle", "array"] {
            eprintln!("Original custom RF3 {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrfthree-{case}.par"),
                &site,
            );
        }
    }

    #[test]
    fn custom_rf3_shapes_fine_phase_and_carrier_match_original_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in ["active", "negative", "array"] {
            eprintln!("Original shaped custom RF3 {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrfthreepulse-{case}.par"),
                &site,
            );
        }
    }

    #[test]
    fn custom_rf3_fixed_hardware_loops_match_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in ["three", "single", "array"] {
            eprintln!("Original custom RF3 hardware loop {case}");
            compare_native_dds_records(&fixtures, &format!("400mr-rf3-rnrfloop-{case}.par"), &site);
        }
    }

    #[test]
    fn custom_rf3_runtime_loop_counts_match_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in ["eight", "single", "array"] {
            eprintln!("Original transient-based RF3 loop {case}");
            let name = format!("400mr-rf3-rnrflooprt-{case}.par");
            compare_native_dds_records(&fixtures, &name, &site);
            let original = Program::open(&fixtures.join(name)).unwrap();
            for (channel, pulse_ticks) in [("rf1", 240), ("rf3", 320)] {
                let records = original.controllers[channel]
                    .iter()
                    .filter(|record| record.kind == 2 && record.number > 0)
                    .collect::<Vec<_>>();
                assert_eq!(records.len(), if case == "array" { 2 } else { 1 });
                for record in records {
                    let words: Vec<_> = record.bytes[COMBO_BYTES..]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(u32::from_be_bytes)
                        .collect();
                    let start = words.iter().position(|&word| word == 0xacd0_0082).unwrap();
                    // Firmware sets v1 to (ct % divisor) + 1 on each scan.
                    let divisor = if case == "array" && record.number == 1 {
                        2
                    } else {
                        3
                    };
                    assert_eq!(
                        words[start - 8..start],
                        [0xacd0_0066, 34, 2, 26 + divisor, 30, 0xacd0_0064, 2, 30]
                    );
                    assert_eq!(words[start + 1..start + 3], [30, 94]);
                    let end = start + 1 + words[start + 3] as usize;
                    assert_eq!(words[end..end + 3], [0xacd0_0083, 0, 94]);
                    let body = &words[start + 4..end];
                    let mut elapsed = 0;
                    let mut emitted = 0;
                    let mut gate_open = false;
                    for (index, word) in body.iter().enumerate() {
                        if *word != 0xacd0_0006 {
                            continue;
                        }
                        for &fifo in &body[index + 2..index + 2 + body[index + 1] as usize] {
                            match fifo {
                                0x0800_6006 => {
                                    assert!(!gate_open);
                                    gate_open = true;
                                }
                                0x0800_6000 => {
                                    assert!(gate_open);
                                    gate_open = false;
                                }
                                duration if duration & 0xfc00_0000 == 0x8400_0000 => {
                                    let ticks = duration & 0x03ff_ffff;
                                    elapsed += ticks;
                                    if gate_open {
                                        emitted += ticks;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    assert!(!gate_open);
                    assert_eq!(elapsed, 2960, "{case} {channel} ticks per repetition");
                    assert_eq!(
                        emitted, pulse_ticks,
                        "{case} {channel} gated ticks per repetition"
                    );
                }
            }
        }
    }

    #[test]
    fn custom_rf3_runtime_loops_reject_zero_and_later_mutations() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let original = fixtures.join("400mr-rf3-rnrflooprt-eight.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for dir in ["psglib", "nuctables"] {
            fs::create_dir(root.path().join(dir)).unwrap();
        }
        for file in ["conpar", "nuctables/lockfreqtab"] {
            fs::copy(site.join(file), root.path().join(file)).unwrap();
        }
        let command = root.path().join("psglib/rnrflooprt.c");
        let source = fs::read_to_string(site.join("psglib/rnrflooprt.c")).unwrap();
        for (old, new, reason) in [
            ("incr(v1);", "", "positive count on every transient"),
            (
                "endhardloop();",
                "endhardloop(); incr(v1);",
                "fixed across all transients",
            ),
        ] {
            fs::write(&command, source.replace(old, new)).unwrap();
            let error = Program::from_mr_site(
                &original,
                root.path(),
                &fixtures.join("global"),
                &BTreeMap::new(),
                None,
            )
            .err()
            .unwrap();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_loops_require_positive_fixed_counts_and_check_array_heat() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let global = fixtures.join("global");
        let root = tempfile::tempdir().unwrap();
        let edited = root.path().join("procpar");
        let single = fixtures.join("400mr-rf3-rnrfloop-single.par/procpar");
        let bytes = fs::read(&single).unwrap();
        let modified = crate::fid::apply_scalar_overrides(
            bytes,
            &BTreeMap::from([("rnloops".to_owned(), 0.0)]),
            None,
        )
        .unwrap();
        fs::write(&edited, modified).unwrap();
        let compile = |params: &Path, calibration: &Path| {
            Program::from_mr_site(params, &site, calibration, &BTreeMap::new(), None)
        };
        let error = compile(&edited, &global).err().unwrap();
        assert!(
            format!("{error:#}").contains("positive count on every transient"),
            "{error:#}"
        );
        let limits = root.path().join("global");
        let mut calibration = fs::read(&global).unwrap();
        calibration.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.000025\n0\n");
        fs::write(&limits, calibration).unwrap();
        assert!(compile(&single, &limits).is_ok());
        let array = fixtures.join("400mr-rf3-rnrfloop-array.par/procpar");
        let error = compile(&array, &limits).err().unwrap();
        let report = format!("{error:#}");
        assert!(
            report.contains("RF3 thermal energy") && report.contains("FID 2"),
            "{report}"
        );

        let replay = tempfile::tempdir().unwrap();
        for directory in ["psglib", "nuctables"] {
            fs::create_dir(replay.path().join(directory)).unwrap();
        }
        for file in ["conpar", "nuctables/lockfreqtab"] {
            fs::copy(site.join(file), replay.path().join(file)).unwrap();
        }
        let modified_procpar = crate::fid::apply_scalar_overrides(
            fs::read(&single).unwrap(),
            &BTreeMap::new(),
            Some(("seqfil", "rnloopunsafe")),
        )
        .unwrap();
        fs::write(&edited, modified_procpar).unwrap();
        let sequence = fs::read_to_string(site.join("psglib/rnrfloop.c")).unwrap();
        for (original, replacement, reason) in [
            (
                "endhardloop();",
                "endhardloop(); initval(500, v2); assign(v2, v1);",
                "fixed across all transients",
            ),
            (
                "starthardloop(v1);",
                "incr(v1); starthardloop(v1);",
                "fixed count",
            ),
            (
                "delay(12.0e-6);",
                "delay(12.0e-6); incr(v2);",
                "real-time arithmetic",
            ),
        ] {
            let body = sequence
                .replace(original, replacement)
                .replace("initval(getval", "initval(1,v2); initval(getval");
            fs::write(replay.path().join("psglib/rnloopunsafe.c"), body).unwrap();
            let error =
                Program::from_mr_site(&edited, replay.path(), &global, &BTreeMap::new(), None)
                    .err()
                    .unwrap();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_explicit_receiver_window_matches_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for case in ["idle", "cw", "waltz", "array", "short", "tail"] {
            eprintln!("Original RF3 explicit receiver window {case}");
            let name = format!("400mr-rf3-rnrfacq3-{case}.par");
            compare_rf3_records(&name);
            let original = Program::open(&fixtures.join(name)).unwrap();
            let scan_words = |channel: &str| -> Vec<Vec<u32>> {
                original.controllers[channel]
                    .iter()
                    .filter(|record| record.kind == 2 && record.number > 0)
                    .map(|record| {
                        record.bytes[COMBO_BYTES..]
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .copied()
                            .map(u32::from_be_bytes)
                            .collect()
                    })
                    .collect()
            };
            for scan in scan_words("ddr1") {
                assert_eq!(scan.iter().filter(|&&word| word == 0xacd0_00d4).count(), 1);
                assert!(scan.windows(7).any(|words| words
                    == [
                        0xacd0_00d3,
                        1,
                        0xacd0_0006,
                        3,
                        0x840c_8000,
                        0x0800_1000,
                        0x0800_d000,
                    ]));
            }
            let expected_rf3_gate: &[u32] = match case {
                "waltz" => &[819_920],
                "array" => &[819_920, 824_400],
                "short" => &[819_680],
                "tail" => &[819_685],
                _ => &[],
            };
            for (scan, &ticks) in scan_words("rf3").iter().zip(expected_rf3_gate) {
                assert!(scan.windows(12).any(|words| words
                    == [
                        0xacd0_0133,
                        1,
                        2,
                        0,
                        ticks,
                        1,
                        0,
                        0xacd0_0006,
                        3,
                        0x0800_e000,
                        0x1800_ffff,
                        0x0802_e000,
                    ]));
            }
        }
    }

    #[test]
    fn custom_rf3_explicit_acquisition_rejects_unsafe_windows_and_heat() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrfacq3-waltz.par/procpar");
        let local_site = tempfile::tempdir().unwrap();
        let local_site = local_site.path();
        for relative in ["conpar", "nuctables/lockfreqtab", "shapelib/waltz16.DEC"] {
            let calibration = local_site.join(relative);
            fs::create_dir_all(calibration.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), calibration).unwrap();
        }
        let source_path = local_site.join("psglib/rnrfacq3.c");
        fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        let source = fs::read_to_string(site.join("psglib/rnrfacq3.c")).unwrap();
        let original_globals = fixtures.join("global");
        let limits = local_site.join("global");
        let mut globals = fs::read(&original_globals).unwrap();
        globals.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&limits, globals).unwrap();
        for (source, globals, reason) in [
            (
                source.replace("acquire(np,", "acquire(np - 2,"),
                &original_globals,
                "must collect all saved points",
            ),
            (
                source.replace("1.0 / sw", "2.0 / sw"),
                &original_globals,
                "dwell must match 1/sw",
            ),
            (
                source.replace("endacq();", "delay(3e-6); endacq();"),
                &original_globals,
                "one startacq/acquire/endacq window",
            ),
            (
                source.replace("startacq(", "xmtron(); startacq("),
                &original_globals,
                "idle observe transmitter",
            ),
            (source.clone(), &limits, "RF3 thermal energy"),
        ] {
            fs::write(&source_path, source).unwrap();
            let error =
                Program::from_mr_site(&procpar, local_site, globals, &BTreeMap::new(), None)
                    .err()
                    .expect("unsafe receiver program must fail before download");
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_states_explicit_2d_matches_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        for case in ["phase", "unequal", "half-tick"] {
            eprintln!("Original RF3 States 2D explicit receiver window {case}");
            compare_rf3_records(&format!("400mr-rf3-rnrf2drx-{case}.par"));
        }
    }

    #[test]
    fn custom_psg_keeps_c_static_state_for_one_experiment() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        for fixture in ["phase", "unequal", "phase"] {
            eprintln!("Original stateful States PSG {fixture}");
            compare_rf3_records(&format!("400mr-rf3-rnrfstat2d-{fixture}.par"));
        }
        compare_rf3_records("400mr-rf3-rnrfvars-signed.par");
    }

    #[test]
    fn custom_rf3_solid_dseq_matches_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        for case in ["idle", "tppm", "spinal", "tppm-shaped", "spinal-preset"] {
            eprintln!("Original RF3 Solidspack DSEQ {case}");
            compare_rf3_records(&format!("400mr-rf3-rnrfdseq3-{case}.par"));
        }
    }

    #[test]
    fn custom_rf3_solid_dseq_rejects_overpower_and_unclosed_program() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let input = fixtures.join("400mr-rf3-rnrfdseq3-tppm.par/procpar");
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        for name in ["conpar", "nuctables/lockfreqtab"] {
            let file = root.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::copy(site.join(name), file).unwrap();
        }
        let path = root.join("psglib/rnrfdseq3.c");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let source = fs::read_to_string(site.join("psglib/rnrfdseq3.c")).unwrap();
        let global = fixtures.join("global");
        let limits = root.join("global");
        let mut thermal = fs::read(&global).unwrap();
        thermal.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&limits, thermal).unwrap();
        for (text, calibration, expected) in [
            (
                source.replace("_dseqon(dec2);", "dec2.t.a = 4096; _dseqon(dec2);"),
                &global,
                "Invalid parameter in 400-MR Solidspack decoupling",
            ),
            (
                source.replace("_dseqoff(dec2);", ""),
                &global,
                "must turn off programmed decoupling",
            ),
            (source.clone(), &limits, "RF3 thermal energy"),
        ] {
            fs::write(&path, text).unwrap();
            let error = Program::from_mr_site(&input, root, calibration, &BTreeMap::new(), None)
                .err()
                .expect("invalid RF3 DSEQ must fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn original_onepuldec2_c_compiles_and_preserves_channel_metadata() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let runtime = fixtures.join("sites/400mr-rf3");
        let original = include_bytes!("../../tests/fixtures/ddr/rf3-onepuldec2-processed.procpar");
        let processed = Parameters::load_bytes(original).unwrap();
        for case in ["idle", "rf3", "dual"] {
            eprintln!("Unchanged Solidspack onepuldec2 C {case}");
            let name = format!("400mr-rf3-rnrforgone-{case}.par");
            compare_rf3_records(&name);
            let input = fixtures.join(name).join("procpar");
            let program = Program::from_mr_site(
                &input,
                &runtime,
                &fixtures.join("global"),
                &BTreeMap::new(),
                None,
            )
            .unwrap();
            let saved = Parameters::open(&input).unwrap();
            let archived = Parameters::load_bytes(&program.procpar).unwrap();
            for name in ["chHtppm", "chHspinal", "chYtppm", "chYspinal"] {
                assert_eq!(saved.text(name), Some("obs"));
                assert_eq!(archived.values(name), processed.values(name));
                assert_eq!(archived.group(name), Some(2));
                assert!(archived.is_active(name));
            }
            assert_eq!(
                crate::fid::archive_protection_masks(&program.procpar).unwrap(),
                crate::fid::archive_protection_masks(&std::fs::read(&input).unwrap()).unwrap(),
            );
            assert_eq!(archived.values("rp"), saved.values("rp"));
        }
    }

    #[test]
    fn native_psg_labels_distinguish_current_and_the_groupcopy_archive() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let global = fixtures.join("global");
        let input = fixtures.join("400mr-rf3-rnrforgone-rf3.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for relative in ["conpar", "nuctables/lockfreqtab"] {
            let copy = root.path().join(relative);
            fs::create_dir_all(copy.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), copy).unwrap();
        }
        let original = fs::read_to_string(site.join("psglib/rnrforgone.c")).unwrap();
        let moved = r#"putCmd("chHspinal='dec'\n");"#;
        let groupcopy = r#"putCmd("groupcopy('current','processed','acquisition')");"#;
        let command = original
            .replace(moved, "")
            .replace(groupcopy, &format!("{groupcopy}\n   {moved}"));
        assert_ne!(original, command);
        let source = root.path().join("psglib/rnrforgone.c");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(source, command).unwrap();
        let program =
            Program::from_mr_site(&input, root.path(), &global, &BTreeMap::new(), None).unwrap();
        assert_eq!(
            program.current_edits.get("chHspinal"),
            Some(&crate::psg::custom::AcquisitionValue::Channel("dec"))
        );
        let archive = Parameters::load_bytes(&program.procpar).unwrap();
        assert_eq!(archive.text("chHspinal"), Some("obs"));
        assert_eq!(archive.text("chHtppm"), Some("dec"));

        let stock = fixtures.join("400mr-rf3-onepuldec2-y-only.par/procpar");
        let native = Program::from_mr_site(&stock, &site, &global, &BTreeMap::new(), None).unwrap();
        assert_eq!(
            native.current_edits.get("chYtppm"),
            Some(&crate::psg::custom::AcquisitionValue::Channel("dec2"))
        );
    }

    #[test]
    fn custom_psg_archive_command_cannot_edit_rf_values_or_protected_labels() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let input = fixtures.join("400mr-rf3-rnrforgone-rf3.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for relative in ["conpar", "nuctables/lockfreqtab"] {
            let copy = root.path().join(relative);
            fs::create_dir_all(copy.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), copy).unwrap();
        }
        let source = fs::read_to_string(site.join("psglib/rnrforgone.c")).unwrap();
        let output = root.path().join("psglib/rnrforgone.c");
        fs::create_dir_all(output.parent().unwrap()).unwrap();
        let global = fixtures.join("global");
        fs::write(&output, source.replace("chHtppm='dec'", "tpwr=63")).unwrap();
        let error = Program::from_mr_site(&input, root.path(), &global, &BTreeMap::new(), None)
            .err()
            .expect("A PSG command cannot change RF setpoints");
        assert!(format!("{error:#}").contains("Unsupported PSG archive command"));
        fs::write(&output, source).unwrap();
        let protected = crate::fid::edit_archive_protection_masks(
            &fs::read(input).unwrap(),
            &[("chHtppm".to_owned(), 16384 | 4)].into_iter().collect(),
        )
        .unwrap();
        let params = root.path().join("procpar");
        fs::write(&params, protected).unwrap();
        let error = Program::from_mr_site(&params, root.path(), &global, &BTreeMap::new(), None)
            .err()
            .expect("A value-protected PSG archive parameter cannot be reassigned");
        assert!(format!("{error:#}").contains("editable scalar acquisition string"));
    }

    #[test]
    fn unchanged_decorcptan2d_c_matches_original_states_and_archive_timing() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for (case, extent, dwell) in [
            ("constant", 118e-6, 100e-6),
            ("programmed", 189e-6, 73e-6),
            ("mixed", 189e-6, 73e-6),
        ] {
            eprintln!("Unchanged Solidspack decorcptan2d C {case}");
            let fixture = format!("400mr-rf3-rnrforg2d-{case}.par");
            compare_rf3_records(&fixture);
            let input = fixtures.join(fixture).join("procpar");
            let program = Program::from_mr_site(
                &input,
                &site,
                &fixtures.join("global"),
                &BTreeMap::new(),
                None,
            )
            .unwrap();
            let archive = Parameters::load_bytes(&program.procpar).unwrap();
            let saved = Parameters::open(&input).unwrap();
            for (name, expected) in [("d2acqret", extent), ("d2dwret", dwell)] {
                assert_eq!(saved.number(name), Some(0.0));
                assert_eq!(archive.number(name), Some(expected));
                assert_eq!(archive.group(name), Some(2));
                let Some(crate::psg::custom::AcquisitionValue::IndirectTime(actual)) =
                    program.current_edits.get(name)
                else {
                    panic!("Missing CURRENT {name}");
                };
                assert!((actual - expected).abs() < 1e-14);
            }
            for (name, expected) in [
                ("frYX", "dec2"),
                ("toYX", "obs"),
                ("chHtppm", "dec"),
                ("chYspinal", "dec2"),
            ] {
                assert_eq!(archive.text(name), Some(expected));
            }
            assert_eq!(archive.number("d2"), saved.number("d2"));
            assert_eq!(archive.values("phase"), saved.values("phase"));
            assert_eq!(archive.values("rp"), saved.values("rp"));
            assert_eq!(
                crate::fid::archive_protection_masks(&program.procpar).unwrap(),
                crate::fid::archive_protection_masks(&std::fs::read(&input).unwrap()).unwrap(),
            );
        }

        let stock = fixtures.join("400mr-rf3-decorcptan2d-dual.par/procpar");
        let native = Program::from_mr_site(
            &stock,
            &site,
            &fixtures.join("global"),
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let archive = Parameters::load_bytes(&native.procpar).unwrap();
        assert_eq!(archive.number("d2acqret"), Some(118e-6));
        let Some(crate::psg::custom::AcquisitionValue::IndirectTime(seconds)) =
            native.current_edits.get("d2acqret")
        else {
            panic!("Missing stock decorcptan2d CURRENT timing");
        };
        assert!((seconds - 118e-6).abs() < 1e-14);

        use crate::fid::{EditedRecord, RecordEdit, edit_record};
        let raw = fs::read(fixtures.join("400mr-rf3-rnrforg2d-programmed.par/procpar")).unwrap();
        let mut limited = raw.clone();
        for (name, values) in [
            ("d2acqret", [1e-4, 0.0, 0.0]),
            ("d2dwret", [1.0, 0.0, 5e-5]),
        ] {
            let EditedRecord::Changed(bytes) = edit_record(
                &limited,
                name,
                RecordEdit::SetLimits {
                    values,
                    indexed: false,
                },
            )
            .unwrap() else {
                panic!("Missing saved {name}");
            };
            limited = bytes;
        }
        let temporary = tempfile::tempdir().unwrap();
        let input = temporary.path().join("procpar");
        for (raw, oracle) in [
            (
                raw,
                include_bytes!("../../tests/fixtures/ddr/rf3-decorcptan2d-default.procpar")
                    .as_slice(),
            ),
            (
                limited,
                include_bytes!("../../tests/fixtures/ddr/rf3-decorcptan2d-limits.procpar")
                    .as_slice(),
            ),
        ] {
            fs::write(&input, raw).unwrap();
            let compiled = Program::from_mr_site(
                &input,
                &site,
                &fixtures.join("global"),
                &BTreeMap::new(),
                None,
            )
            .unwrap();
            let archive = Parameters::load_bytes(&compiled.procpar).unwrap();
            let expected = Parameters::load_bytes(oracle).unwrap();
            let archived_text = std::str::from_utf8(&compiled.procpar).unwrap();
            let oracle_text = std::str::from_utf8(oracle).unwrap();
            for (name, _) in expected.iter() {
                let prefix = format!("{name} ");
                let header = |text: &str| {
                    text.lines()
                        .find(|line| line.starts_with(&prefix))
                        .unwrap()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                };
                let actual_header = header(archived_text);
                let original_header = header(oracle_text);
                assert_eq!(&actual_header[..3], &original_header[..3], "{name}");
                for index in 3..=5 {
                    assert_eq!(
                        actual_header[index].parse::<f64>().unwrap(),
                        original_header[index].parse::<f64>().unwrap(),
                        "{name}"
                    );
                }
                assert_eq!(&actual_header[6..], &original_header[6..], "{name}");
                if expected.is_string(name) {
                    assert_eq!(archive.values(name), expected.values(name), "{name}");
                } else {
                    assert_eq!(archive.number(name), expected.number(name), "{name}");
                }
            }
        }
    }

    #[test]
    fn custom_yx_contact_rejects_unowned_rf_and_arbitrary_numeric_edits() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let temporary = tempfile::tempdir().unwrap();
        let runtime = temporary.path();
        for relative in ["conpar", "nuctables/lockfreqtab"] {
            let destination = runtime.join(relative);
            fs::create_dir_all(destination.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), destination).unwrap();
        }
        let source_path = runtime.join("psglib/rnrforg2d.c");
        fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        let original = fs::read_to_string(site.join("psglib/rnrforg2d.c")).unwrap();
        let input = fixtures.join("400mr-rf3-rnrforg2d-mixed.par/procpar");
        let global = fixtures.join("global");
        for (source, expected) in [
            (
                original.replace("_dseqon(dec);", "decon();"),
                "requires two dedicated transmitters",
            ),
            (
                original.replace("d2acqret = %f", "tpwr = %f"),
                "Unsupported PSG archive command",
            ),
            (
                original.replace("roundoff(d2_,12.5e-9)", "-1.0"),
                "Invalid PSG indirect acquisition time",
            ),
        ] {
            assert_ne!(source, original);
            fs::write(&source_path, source).unwrap();
            let error = Program::from_mr_site(&input, runtime, &global, &BTreeMap::new(), None)
                .err()
                .expect("Expected unsafe YX PSG to fail before download");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn unchanged_tancpxdec2_c_matches_original_rf3_cp_and_readout() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        for case in ["constant", "spinal", "programmed"] {
            eprintln!("Unchanged Solidspack tancpxdec2 C {case}");
            compare_rf3_records(&format!("400mr-rf3-rnrforgcp-{case}.par"));
        }
    }

    #[test]
    fn custom_rf3_status_c_matches_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for case in ["cw", "wave", "array", "carry"] {
            eprintln!("Original RF3 status C {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrfstatus-{case}.par"),
                &fixtures.join("sites/400mr-rf3"),
            );
        }
    }

    #[test]
    fn custom_rf3_status_c_checks_saved_mode_and_full_receiver_window_heat() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrfstatus-wave.par/procpar");
        let root = tempfile::tempdir().unwrap();
        let params = root.path().join("procpar");
        let original = fs::read(&procpar).unwrap();
        let calibration = fixtures.join("global");
        for (parameter, value, expected) in [
            ("dmm2", "ccm", "RF3 readout supports CW and WALTZ-16"),
            ("dm2", "nyn", "validated three-transmitter receiver route"),
        ] {
            let adjusted = crate::fid::apply_scalar_overrides(
                original.clone(),
                &BTreeMap::new(),
                Some((parameter, value)),
            )
            .unwrap();
            fs::write(&params, adjusted).unwrap();
            let error = Program::from_mr_site(&params, &site, &calibration, &BTreeMap::new(), None)
                .err()
                .unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
        let limits = root.path().join("global");
        let mut global = fs::read(&calibration).unwrap();
        global.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&limits, global).unwrap();
        let error = Program::from_mr_site(&procpar, &site, &limits, &BTreeMap::new(), None)
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
    }

    #[test]
    fn custom_rf3_programmable_decoupling_matches_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for case in ["active", "idle", "array"] {
            eprintln!("Original programmable RF3 {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrfprog-{case}.par"),
                &fixtures.join("sites/400mr-rf3"),
            );
        }
    }

    #[test]
    fn custom_rf3_programmable_decoupling_checks_stop_state_and_heat() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrfprog-active.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for relative in ["conpar", "nuctables/lockfreqtab", "shapelib/waltz16.DEC"] {
            let copy = root.path().join(relative);
            fs::create_dir_all(copy.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), copy).unwrap();
        }
        let path = root.path().join("psglib/rnrfprog.c");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let source = fs::read_to_string(site.join("psglib/rnrfprog.c")).unwrap();
        let original_globals = fixtures.join("global");
        let globals = root.path().join("global");
        let mut limits = fs::read(&original_globals).unwrap();
        limits.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&globals, limits).unwrap();
        let cases = [
            (
                source
                    .replace("status(C);", "")
                    .replace("dec2prgoff();", "status(C);"),
                &original_globals,
                "Stop programmed RF3 before changing VNMR status",
            ),
            (
                source
                    .replace("dec2prgoff();", "")
                    .replace("dec2blank();", "(void)0;")
                    .replace("status(C);", ""),
                &original_globals,
                "turn off programmed decoupling",
            ),
            (
                source.replace("dec2unblank();", "dec2unblank(); dec2on();"),
                &original_globals,
                "Programmed RF3 requires an idle gate",
            ),
            (
                source.replace("waltz16", "missing"),
                &original_globals,
                "missing",
            ),
            (source, &globals, "RF3 thermal energy"),
        ];
        for (sequence, calibration, expected) in cases {
            fs::write(&path, sequence).unwrap();
            let error =
                Program::from_mr_site(&procpar, root.path(), calibration, &BTreeMap::new(), None)
                    .err()
                    .unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_simultaneous_shapes_match_original_controller_records() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        for case in ["equal", "rf2", "array"] {
            eprintln!("Original simultaneous RF3 {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrftriplet-{case}.par"),
                &fixtures.join("sites/400mr-rf3"),
            );
        }
    }

    #[test]
    fn custom_rf3_hard_triplet_timing_and_phase_match_original() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in [
            "equal",
            "odd",
            "shortpad",
            "shortrecovery",
            "inactive",
            "array",
        ] {
            eprintln!("Original hard RF triplet {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrfhardtrip-{case}.par"),
                &site,
            );
        }
    }

    #[test]
    fn custom_rf3_hard_triplet_validates_gates_width_and_channel_heat() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrfhardtrip-equal.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for dir in ["psglib", "nuctables"] {
            fs::create_dir(root.path().join(dir)).unwrap();
        }
        for relative in ["conpar", "nuctables/lockfreqtab"] {
            fs::copy(site.join(relative), root.path().join(relative)).unwrap();
        }
        let source = fs::read_to_string(site.join("psglib/rnrfhardtrip.c")).unwrap();
        let sequence = root.path().join("psglib/rnrfhardtrip.c");
        let local = fixtures.join("global");
        let limited = root.path().join("global");
        let mut calibration = fs::read(&local).unwrap();
        calibration.extend_from_slice(b"\nrf3elimit 1 1 10 0 0 2 1 0 1 64\n1 0.0000001\n0\n");
        fs::write(&limited, calibration).unwrap();
        for (program, globals, expected) in [
            (
                source.replace("sim3pulse(", "dec2on(); sim3pulse("),
                &local,
                "all RF gates idle",
            ),
            (
                source.replace(
                    "sim3pulse(observe, first_dec, second_dec,",
                    "sim3pulse(observe, first_dec, 0.5e-6,",
                ),
                &local,
                "widths must be zero or",
            ),
            (source, &limited, "RF3 thermal energy"),
        ] {
            fs::write(&sequence, program).unwrap();
            let error =
                Program::from_mr_site(&procpar, root.path(), globals, &BTreeMap::new(), None)
                    .err()
                    .unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_triplet_inactive_and_hard_fallback_match_original() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in ["empty", "pair", "observe", "noobserve", "none", "array"] {
            eprintln!("Original RF3 triplet fallback {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-rf3-rnrftripfallback-{case}.par"),
                &site,
            );
        }
    }

    #[test]
    fn custom_rf3_simultaneous_shapes_check_idle_gates_and_per_channel_heat() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrftriplet-equal.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for relative in ["conpar", "nuctables/lockfreqtab", "shapelib/gauss.RF"] {
            let copy = root.path().join(relative);
            fs::create_dir_all(copy.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), copy).unwrap();
        }
        let path = root.path().join("psglib/rnrftriplet.c");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let source = fs::read_to_string(site.join("psglib/rnrftriplet.c")).unwrap();
        let original_globals = fixtures.join("global");
        let globals = root.path().join("global");
        let mut limits = fs::read(&original_globals).unwrap();
        limits.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&globals, limits).unwrap();
        for (sequence, calibration, expected) in [
            (
                source.replace(
                    "    sim3shaped_pulse",
                    "    dec2on();\n    sim3shaped_pulse",
                ),
                &original_globals,
                "all RF gates idle",
            ),
            (
                source.replace(
                    "double second_dec = getval(\"rnwidth3\") * 1.0e-6;",
                    "double second_dec = -1.0e-6;",
                ),
                &original_globals,
                "Invalid pulse width",
            ),
            (source, &globals, "RF3 thermal energy"),
        ] {
            fs::write(&path, sequence).unwrap();
            let error =
                Program::from_mr_site(&procpar, root.path(), calibration, &BTreeMap::new(), None)
                    .err()
                    .unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_shaped_pulse_rejects_missing_waveforms_and_unrestored_carriers() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrfthreepulse-active.par/procpar");
        let root = tempfile::tempdir().unwrap();
        for relative in ["conpar", "nuctables/lockfreqtab", "shapelib/gauss.RF"] {
            let path = root.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::copy(site.join(relative), path).unwrap();
        }
        let path = root.path().join("psglib/rnrfthreepulse.c");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let source = fs::read_to_string(site.join("psglib/rnrfthreepulse.c")).unwrap();
        let globals = fixtures.join("global");
        for (changed, expected) in [
            (
                source.replace("dec2offset(dof2);", ""),
                "Restore saved RF offsets",
            ),
            (
                source.replace("dof2 + offset", "dof2 + offset + 400000.0"),
                "offset must be within",
            ),
            (
                source.replace("\"gauss\"", "\"not-present\""),
                "not-present",
            ),
        ] {
            fs::write(&path, changed).unwrap();
            let error =
                Program::from_mr_site(&procpar, root.path(), &globals, &BTreeMap::new(), None)
                    .err()
                    .unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn custom_rf3_rejects_unclosed_gates_and_uses_emitted_relaxation() {
        if !crate::psg::custom::compiler_available() {
            return;
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let procpar = fixtures.join("400mr-rf3-rnrfthree-active.par/procpar");
        let root = tempfile::tempdir().unwrap();
        fs::copy(site.join("conpar"), root.path().join("conpar")).unwrap();
        let nuclei = root.path().join("nuctables");
        fs::create_dir(&nuclei).unwrap();
        fs::copy(
            site.join("nuctables/lockfreqtab"),
            nuclei.join("lockfreqtab"),
        )
        .unwrap();
        let library = root.path().join("psglib");
        fs::create_dir(&library).unwrap();
        let source = fs::read_to_string(site.join("psglib/rnrfthree.c")).unwrap();
        let path = library.join("rnrfthree.c");
        let original_globals = fixtures.join("global");
        let globals = root.path().join("global");
        let mut limits = fs::read(&original_globals).unwrap();
        limits.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00008\n0\n");
        fs::write(&globals, limits).unwrap();

        let compile = |source: &str, calibration: &Path| {
            fs::write(&path, source).unwrap();
            Program::from_mr_site(&procpar, root.path(), calibration, &BTreeMap::new(), None)
        };
        compile(&source, &globals).unwrap();
        for (changed, calibration, expected) in [
            (
                source.replace("delay(d1);", ""),
                &globals,
                "RF3 thermal energy",
            ),
            (
                source.replace("dec2off();", ""),
                &original_globals,
                "amplifier blanking requires idle RF",
            ),
            (
                source.replace("dec2pwrf(1300)", "dec2pwrf(4096)"),
                &original_globals,
                "fine power is outside",
            ),
            (
                source.replace("dec2power(44)", "dec2power(64)"),
                &original_globals,
                "coarse power 64 is outside",
            ),
        ] {
            let error = compile(&changed, calibration).err().unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }

        let wrong = root.path().join("procpar");
        let saved = fs::read(&procpar).unwrap();
        let reconfigured =
            crate::fid::apply_scalar_overrides(saved, &BTreeMap::new(), Some(("rfchannel", "132")))
                .unwrap();
        fs::write(&wrong, reconfigured).unwrap();
        fs::write(&path, source).unwrap();
        let error = Program::from_mr_site(
            &wrong,
            root.path(),
            &original_globals,
            &BTreeMap::new(),
            None,
        )
        .err()
        .unwrap();
        assert!(
            format!("{error:#}").contains("validated three-transmitter receiver route"),
            "{error:#}"
        );
        let mut saved = fs::read_to_string(&procpar).unwrap();
        let header = saved.find("\ndm2 ").unwrap();
        let line = header + 1 + saved[header + 1..].find('\n').unwrap() + 1;
        let end = line + saved[line..].find('\n').unwrap();
        saved.replace_range(line..end, "2 \"nnn\" \"yyy\"");
        let array = crate::fid::edit_archive_parameters(
            saved.into_bytes(),
            &BTreeMap::from([
                ("array".to_owned(), crate::magic::Value::Text("dm2".into())),
                ("arraydim".to_owned(), crate::magic::Value::Real(2.0)),
                ("acqcycles".to_owned(), crate::magic::Value::Real(2.0)),
            ]),
            &BTreeMap::new(),
            false,
        )
        .unwrap();
        fs::write(&wrong, array).unwrap();
        let error = Program::from_mr_site(
            &wrong,
            root.path(),
            &original_globals,
            &BTreeMap::new(),
            None,
        )
        .err()
        .unwrap();
        assert!(
            format!("{error:#}").contains("idle status decoupling"),
            "{error:#}"
        );
    }

    #[test]
    fn third_pbox_shaped_pulse_matches_original_rf_and_timing() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        for case in [
            "400mr-rf3-pboxonepul.par",
            "400mr-rf3-pboxonepul-longest.par",
            "400mr-rf3-pboxonepul-array.par",
            "400mr-rf3-pboxonepul-spinal.par",
            "400mr-rf3-pboxonepul-spinal-widths.par",
            "400mr-rf3-pboxonepul-spinal-signed.par",
            "400mr-rf3-pboxonepul-spinal-short-pulse.par",
            "400mr-rf3-pboxonepul-spinal-short-start.par",
            "400mr-rf3-pboxonepul-spinal-start-tail.par",
        ] {
            eprintln!("Original RF3 Pbox {case}");
            compare_native_dds_records(&fixtures, case, &site);
        }

        use crate::fid::{EditedRecord, RecordEdit, edit_record};
        let reference = fixtures.join("400mr-rf3-pboxonepul-spinal.par");
        let mut saved = fs::read(reference.join("procpar")).unwrap();
        for name in ["chHtppm", "chHspinal"] {
            let EditedRecord::Changed(bytes) =
                edit_record(&saved, name, RecordEdit::SetAcquisitionChannel("obs")).unwrap()
            else {
                panic!("Missing saved Pbox {name}");
            };
            saved = bytes;
        }
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("procpar");
        fs::write(&path, saved).unwrap();
        let native = Program::from_mr_site(
            &path,
            &site,
            &fixtures.join("global"),
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let original = Program::open(&reference).unwrap();
        for (node, records) in &native.controllers {
            assert_eq!(
                records
                    .iter()
                    .map(|record| &record.bytes)
                    .collect::<Vec<_>>(),
                original.controllers[node]
                    .iter()
                    .map(|record| &record.bytes)
                    .collect::<Vec<_>>(),
                "{node}",
            );
        }
        let archive = Parameters::load_bytes(&native.procpar).unwrap();
        for name in ["chHtppm", "chHspinal"] {
            assert_eq!(archive.text(name), Some("dec"));
            assert_eq!(
                native.current_edits.get(name),
                Some(&crate::psg::custom::AcquisitionValue::Channel("dec"))
            );
        }
    }

    #[test]
    fn third_pbox_preflight_enforces_rf3_shape_power_and_site_heat() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-rf3");
        let path = fixtures.join("400mr-rf3-pboxonepul-longest.par/procpar");
        let root = tempfile::tempdir().unwrap();
        let globals = fixtures.join("global");
        let mut limited = fs::read(&globals).unwrap();
        limited.extend_from_slice(
            b"
rf3elimit 1 1 100 0 0 2 1 0 1 64
1 0.00000001
0
",
        );
        let limit = root.path().join("global");
        fs::write(&limit, limited).unwrap();
        let error = Program::from_mr_site(&path, &site, &limit, &BTreeMap::new(), None)
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
        let edits = BTreeMap::from([("aAsft3".to_owned(), 5000.0)]);
        let error = Program::from_mr_site(&path, &site, &globals, &edits, None)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("aAsft3"), "{error:#}");

        let mut limited = fs::read(&globals).unwrap();
        limited.extend_from_slice(b"\nmaxattench3 1 1 63 -37 0.1 1 1 0 1 64\n1 40\n0\n");
        fs::write(&limit, limited).unwrap();
        let error = Program::from_mr_site(&path, &site, &limit, &BTreeMap::new(), None)
            .err()
            .expect("RF3 shape attenuation must be bounded by its own site limit");
        assert!(format!("{error:#}").contains("outside"), "{error:#}");

        let spinning = fixtures.join("400mr-rf3-pboxonepul-spinal.par/procpar");
        let mut limited = fs::read(&globals).unwrap();
        limited.extend_from_slice(b"\nrf2elimit 1 1 100 0 0 2 1 0 1 64\n1 0.003\n0\n");
        fs::write(&limit, limited).unwrap();
        let error = Program::from_mr_site(&spinning, &site, &limit, &BTreeMap::new(), None)
            .err()
            .expect("Site limit must reject heat across the full SPINAL readout");
        assert!(
            format!("{error:#}").contains("RF2 thermal energy"),
            "{error:#}"
        );
        let without_readout = BTreeMap::from([("aHspinal".to_owned(), 0.0)]);
        Program::from_mr_site(&spinning, &site, &limit, &without_readout, None)
            .expect("Same RF2 preparation pulses are within the site limit");
    }

    #[test]
    fn paired_hetcor_matches_original_waveforms_and_controller_records() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-dual");
        for case in ["positive", "single", "off", "tilt-offset"] {
            eprintln!("Original paired HETCOR {case}");
            compare_native_dds_records(
                &fixtures,
                &format!("400mr-dual-hetcorxyr-{case}.par"),
                &site,
            );
        }
    }

    #[test]
    fn paired_hetcor_preflight_checks_fixed_fslg_and_physical_rf3_limit() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let site = fixtures.join("sites/400mr-dual");
        let global = fixtures.join("global");
        let file = |case: &str| fixtures.join(format!("400mr-dual-hetcorxyr-{case}.par/procpar"));
        let load = |case: &str, global: &Path| {
            Program::from_mr_site(&file(case), &site, global, &BTreeMap::new(), None)
        };
        let zero = load("zero", &global).err().unwrap();
        assert!(format!("{zero:#}").contains("no FSLG events"), "{zero:#}");
        let single = load("single", &global).unwrap();
        let saved = Parameters::load_bytes(&single.procpar).unwrap();
        assert_eq!(saved.number("arrayelemts"), Some(0.0));
        let positive = load("positive", &global).unwrap();
        let positive_saved = Parameters::load_bytes(&positive.procpar).unwrap();
        assert_eq!(positive_saved.number("arrayelemts"), Some(2.0));
        assert_eq!(saved.number("d2acqret"), Some(-0.000300));
        assert_eq!(saved.number("d2dwret"), Some(0.000444));
        assert_eq!(saved.text("chHfslg"), Some("dec"));
        assert_eq!(saved.text("chHtilt"), Some("dec"));
        assert_eq!(saved.text("chHtppm"), Some("dec2"));
        assert_eq!(saved.text("rfchannel"), Some("132"));
        let root = tempfile::tempdir().unwrap();
        let mut limited = fs::read(&global).unwrap();
        limited.extend_from_slice(
            b"
rf3elimit 1 1 100 0 0 2 1 0 1 64
1 0.00000001
0
",
        );
        let limited_global = root.path().join("global");
        fs::write(&limited_global, limited).unwrap();
        let error = load("off", &limited_global).err().unwrap();
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
    }

    #[test]
    fn paired_contact_honors_rf3_fine_edits_and_the_site_thermal_limit() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let procpar = fixtures.join("400mr-dual-tancpxyr.par/procpar");
        let runtime = fixtures.join("sites/400mr-dual");
        assert!(super::timing::editable_parameter("aYramp"));
        let edit = BTreeMap::from([("aYramp".to_owned(), 1800.0)]);
        let edited =
            Program::from_mr_site(&procpar, &runtime, &fixtures.join("global"), &edit, None)
                .unwrap();
        let saved = Parameters::load_bytes(&edited.procpar).unwrap();
        assert_eq!(saved.number("aYramp"), Some(1800.0));
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("global");
        let mut global = fs::read(fixtures.join("global")).unwrap();
        global.extend_from_slice(b"\nrf3elimit 1 1 100 0 0 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&path, global).unwrap();
        let error = Program::from_mr_site(&procpar, &runtime, &path, &edit, None)
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
    }

    #[test]
    fn native_dual_onepulxyr_validates_phase_centers_and_upload_budget() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let reference = fixtures.join("400mr-dual-onepulxyr-array.par/procpar");
        let runtime = fixtures.join("sites/400mr-dual");
        for (parameter, value, message) in [
            ("pwY90", 4.05, "pulse centering"),
            ("nt", 132.0, "64 block uploads"),
            ("gain2", 31.0, "gain must be even"),
        ] {
            let error = Program::from_mr_site(
                &reference,
                &runtime,
                &fixtures.join("global"),
                &BTreeMap::from([(parameter.to_owned(), value)]),
                None,
            )
            .err()
            .expect("Invalid two-receiver settings must fail before DDS transfer");
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }
    }

    #[test]
    fn paired_ddr_corrections_use_the_selected_parameter_tree_and_board_index() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let source = fixtures.join("400mr-dual-onepulxyr.par/procpar");
        let site = fixtures.join("sites/400mr-dual");
        let tmp = tempfile::tempdir().unwrap();
        let runtime = tmp.path();
        fs::create_dir(runtime.join("nuctables")).unwrap();
        fs::copy(
            site.join("nuctables/lockfreqtab"),
            runtime.join("nuctables/lockfreqtab"),
        )
        .unwrap();

        let mut conpar = fs::read(site.join("conpar")).unwrap();
        conpar.extend_from_slice(b"\nrcvrp 1 1 360 -360 0 2 1 0 1 64\n2 14 18\n0\nrcvrf 1 1 50000 -50000 0 2 1 0 1 64\n2 15 25\n0\n");
        fs::write(runtime.join("conpar"), conpar).unwrap();
        let global = runtime.join("global");
        let original = fs::read(fixtures.join("global")).unwrap();
        let sample = |program: &Program, board: &str, index: usize, opcode: u32, offset: usize| {
            let record = &program.controllers[board][index];
            let words: Vec<_> = record
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_be_bytes)
                .collect();
            let word = words.iter().position(|value| *value == opcode).unwrap() + offset;
            f64::from_bits(u64::from(words[word]) << 32 | u64::from(words[word + 1]))
        };
        for (overlay, expected_phase) in [
            (b"".as_slice(), [14.0, 18.0]),
            (b"\nrcvrp 1 1 360 -360 0 2 1 0 1 64\n1 30\n0\n", [30.0, 0.0]),
            (b"\nrcvrp 1 1 360 -360 0 2 1 0 0 64\n1 30\n0\n", [0.0, 0.0]),
        ] {
            let mut data = original.clone();
            data.extend_from_slice(overlay);
            fs::write(&global, data).unwrap();
            let program =
                Program::from_mr_site(&source, runtime, &global, &BTreeMap::new(), None).unwrap();
            for (index, board) in ["ddr1", "ddr2"].into_iter().enumerate() {
                assert_eq!(
                    sample(&program, board, 1, 0xacd0_00d2, 17),
                    expected_phase[index]
                );
                assert_eq!(
                    sample(&program, board, 2, 0xacd0_00d4, 6),
                    [15.0, 25.0][index]
                );
            }
        }
        let mut thermal = original;
        thermal.extend_from_slice(b"\nrf2pcal 1 1 63 0 0.1 2 1 0 1 64\n1 2\n0\nrf2ptc 1 1 63 0 0.1 2 1 0 1 64\n1 10\n0\nrf2elimit 1 1 63 0 0.1 2 1 0 1 64\n1 0.0003\n0\n");
        fs::write(&global, thermal).unwrap();
        let error = Program::from_mr_site(&source, runtime, &global, &BTreeMap::new(), None)
            .err()
            .expect("RF2 decoupling should use its physical coarse power");
        assert!(format!("{error:#}").contains("RF2 thermal"), "{error:#}");
    }

    #[test]
    fn compares_frequency_selective_redor_with_original() {
        for setting in [
            "x-only",
            "xy",
            "no-train",
            "xy-offset",
            "quantized-x",
            "quantized-xy",
            "unequal-xy",
        ] {
            eprintln!("Frequency-selective REDOR {setting}");
            compare_rf3_records(&format!("400mr-rf3-fsredor-{setting}.par"));
        }
    }

    #[test]
    fn frequency_selective_redor_checks_rotor_geometry_and_shape_power() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let file = fixtures.join("400mr-rf3-fsredor-xy.par/procpar");
        let runtime = fixtures.join("sites/400mr-rf3");
        for (parameter, value, message) in [
            ("srate", 75000.0, "hard pulses overlap"),
            ("aYg", 4096.0, "Invalid fsredor aYg"),
            ("d1", 0.03, "duty"),
        ] {
            let error = Program::from_mr_site(
                &file,
                &runtime,
                &fixtures.join("global"),
                &BTreeMap::from([(parameter.to_owned(), value)]),
                None,
            )
            .err()
            .unwrap();
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }

        let temporary = tempfile::tempdir().unwrap();
        let globals = temporary.path().join("global");
        let mut calibration = fs::read(fixtures.join("global")).unwrap();
        calibration.extend_from_slice(b"\nrf3elimit 1 1 63 0 0.1 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&globals, calibration).unwrap();
        let error = Program::from_mr_site(&file, &runtime, &globals, &BTreeMap::new(), None)
            .err()
            .expect("the selective Y waveform and XY8 train must contribute to RF3 limits");
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
    }

    #[test]
    fn compares_refocused_nca_and_nco_jmas_with_original() {
        for name in ["jmasnca2d", "jmasnco2d"] {
            eprintln!("NCA/NCO J-MAS reference {name}");
            compare_rf3_records(&format!("400mr-rf3-{name}.par"));
        }
    }

    #[test]
    fn nca_jmas_enforces_the_original_duty_limit_and_saved_pulse_centers() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let file = fixtures.join("400mr-rf3-jmasnca2d.par/procpar");
        let runtime = fixtures.join("sites/400mr-rf3");
        for (parameter, value, message) in [
            ("d1", 0.132, "above the original 10% limit"),
            ("pwY90", 4.05, "equal width"),
            ("pwYsh", 100.2, "equal RF1 and RF3 shaped pulse widths"),
        ] {
            let error = Program::from_mr_site(
                &file,
                &runtime,
                &fixtures.join("global"),
                &BTreeMap::from([(parameter.to_owned(), value)]),
                None,
            )
            .err()
            .unwrap();
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }
    }

    #[test]
    fn compares_the_passive_rf3_startup_with_original_nvpsg() {
        compare_rf3_records("400mr-rf3-passive.par");
    }

    #[test]
    fn compares_redor2_symmetric_wings_and_short_counts_with_original() {
        for sequence in [
            "redor2onepul",
            "redor2tancp",
            "redor2onepul-no-train",
            "redor2tancp-no-train",
            "redor2onepul-sweep",
            "redor2tancp-sweep",
        ] {
            eprintln!("REDOR2 reference {sequence}");
            compare_rf3_records(&format!("400mr-rf3-{sequence}.par"));
        }
    }

    #[test]
    fn compares_redor_refocusing_and_channel_route_with_original() {
        for sequence in [
            "redor1onepul",
            "redor1tancp",
            "redor1onepul-one-off",
            "redor1tancp-one-off",
        ] {
            eprintln!("REDOR reference {sequence}");
            compare_rf3_records(&format!("400mr-rf3-{sequence}.par"));
        }
    }

    #[test]
    fn native_redor_rejects_overlapping_pulses_and_unsafe_duty() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let source = fixtures.join("400mr-rf3-redor1onepul.par/procpar");
        let runtime = fixtures.join("sites/400mr-rf3");
        for (parameter, value, message) in [
            ("fXYxy8", 0.995, "pulses overlap"),
            ("nXYxy8", 3.5, "must be integral"),
            ("d1", 0.002, "duty"),
            ("aYxyxy8", 4096.0, "aYxyxy8 is outside"),
        ] {
            let error = Program::from_mr_site(
                &source,
                &runtime,
                &fixtures.join("global"),
                &BTreeMap::from([(parameter.to_owned(), value)]),
                None,
            )
            .err()
            .expect("Unsafe REDOR must fail before DDS transfer");
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }
    }

    #[test]
    fn compares_ineptxy_centering_and_refocusing_with_original() {
        for seq in [
            "ineptxyonepul",
            "ineptxyonepul-equal",
            "ineptxyrefonepul",
            "ineptxytancp",
            "ineptxyreftancp",
        ] {
            eprintln!("INEPT reference {seq}");
            compare_rf3_records(&format!("400mr-rf3-{seq}.par"));
        }
    }

    #[test]
    fn dual_contact_rad_volumes_match_original_controller_records() {
        for name in [
            "dcp2tan3drad",
            "dcptan3drad",
            "dcptan3drad-cw",
            "dcptan3drad-zero",
            "dcp2tan3drad-calibration",
            "dcptan3drad-plane",
            "dcptan3dspc5",
            "dcptan3dspc5-offset",
            "dcptan3dspc5-calibration",
        ] {
            eprintln!("3D RAD reference {name}");
            compare_rf3_records(&format!("400mr-rf3-{name}.par"));
        }
    }

    #[test]
    fn rad_volume_checks_duty_at_later_indirect_points() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let path = fixtures.join("400mr-rf3-dcptan3drad.par/procpar");
        let site = fixtures.join("sites/400mr-rf3");
        let globals = fixtures.join("global");
        let first = BTreeMap::from([
            ("d1".into(), 0.103),
            ("ni".into(), 1.0),
            ("ni2".into(), 1.0),
        ]);
        let first = Program::from_mr_site(&path, &site, &globals, &first, None)
            .expect("the four States scans at the first delay pass duty");
        assert_eq!(first.elements, 4);
        let error = Program::from_mr_site(
            &path,
            &site,
            &globals,
            &BTreeMap::from([("d1".into(), 0.103)]),
            None,
        )
        .err()
        .expect("an element later in the original volume exceeds 10% duty");
        assert!(format!("{error:#}").contains("duty"), "{error:#}");
    }

    #[test]
    fn compares_dcptan_with_original_nvpsg() {
        for case in ["tppm", "cw", "off", "zero", "spinal"] {
            eprintln!("Two-contact reference {case}");
            compare_rf3_records(&format!("400mr-rf3-dcptan-{case}.par"));
        }
    }

    #[test]
    fn dcptan_rejects_overpower_and_unsafe_contact_duty_before_download() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let runtime = fixtures.join("sites/400mr-rf3");
        let reference = fixtures.join("400mr-rf3-dcptan-tppm.par/procpar");
        for (parameter, value, diagnostic) in [
            ("aYyx", 4096.0, "fine power aYyx"),
            ("d1", 0.002, "duty"),
            ("ofHY", 100.0, "constant on-carrier HY and YX contacts"),
        ] {
            let error = Program::from_mr_site(
                &reference,
                &runtime,
                &fixtures.join("global"),
                &BTreeMap::from([(parameter.to_owned(), value)]),
                None,
            )
            .err()
            .expect("Unsafe double contact must fail preflight");
            assert!(format!("{error:#}").contains(diagnostic), "{error:#}");
        }
    }

    #[test]
    fn compares_the_active_trapdorycpx_with_original_nvpsg() {
        compare_rf3_records("400mr-rf3-trapdorycpx-cw.par");
    }

    #[test]
    fn compares_the_shaped_trapdorycpx_with_original_nvpsg() {
        compare_rf3_records("400mr-rf3-trapdorycpx-tppm.par");
        compare_rf3_records("400mr-rf3-trapdorycpx-spinal.par");
    }

    #[test]
    fn compares_independent_rf2_and_rf3_decoupling_with_original_nvpsg() {
        for case in [
            "400mr-rf3-onepuldec2-dual.par",
            "400mr-rf3-onepuldec2-y-only.par",
            "400mr-rf3-tancpxdec2-dual.par",
            "400mr-rf3-tancpxdec2-y-cw.par",
        ] {
            eprintln!("Independent decoupler reference {case}");
            compare_rf3_records(case);
        }

        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let runtime = fixtures.join("sites/400mr-rf3");
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("procpar");
        let mut saved = fs::read(fixtures.join("400mr-rf3-tancpxdec2-dual.par/procpar")).unwrap();
        for name in ["frHX", "toHX", "chYspinal", "chHtppm"] {
            saved =
                crate::fid::apply_scalar_overrides(saved, &BTreeMap::new(), Some((name, "dec3")))
                    .unwrap();
        }
        fs::write(&path, saved).unwrap();
        let program = Program::from_mr_site(
            &path,
            &runtime,
            &fixtures.join("global"),
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let archived = Parameters::load_bytes(&program.procpar).unwrap();
        for (name, channel) in [
            ("frHX", "dec"),
            ("toHX", "obs"),
            ("chYspinal", "dec2"),
            ("chHtppm", "dec"),
        ] {
            assert_eq!(archived.text(name), Some(channel));
        }
    }

    #[test]
    fn compares_three_channel_2d_contact_with_original_nvpsg() {
        compare_rf3_records("400mr-rf3-decorcptan2d-dual.par");
        compare_rf3_records("400mr-rf3-decorcptan2d-y-off.par");
    }

    #[test]
    fn decor_rejects_y_readout_using_the_shortest_f1_cooling_window() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let runtime = fixtures.join("sites/400mr-rf3");
        let source = fixtures.join("400mr-rf3-decorcptan2d-dual.par/procpar");
        let edits = BTreeMap::from([
            ("aHtppm".into(), 0.0),
            ("sw1".into(), 10.0),
            ("d2".into(), 0.0),
            ("d1".into(), 0.02),
        ]);
        let error =
            Program::from_mr_site(&source, &runtime, &fixtures.join("global"), &edits, None)
                .err()
                .expect("RF3 on-time cannot borrow relaxation from a later FID");
        assert!(format!("{error:#}").contains("duty"), "{error:#}");

        let tmp = tempfile::tempdir().unwrap();
        let globals = tmp.path().join("global");
        let mut calibration = fs::read(fixtures.join("global")).unwrap();
        calibration.extend_from_slice(b"\nrf3elimit 1 1 63 0 0.1 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(&globals, calibration).unwrap();
        let error = Program::from_mr_site(
            &fixtures.join("400mr-rf3-onepuldec2-y-only.par/procpar"),
            &runtime,
            &globals,
            &BTreeMap::new(),
            None,
        )
        .err()
        .expect("RF3 emission must be bounded independently of RF2");
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
    }

    #[test]
    fn trapdorycpx_normalizes_archived_channels_and_handles_short_ampmode() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let reference = fixtures.join("400mr-rf3-trapdorycpx-tppm.par");
        let runtime = fixtures.join("sites/400mr-rf3");
        let original = Program::open(&reference).unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let procpar = temporary.path().join("procpar");
        let mut saved = fs::read(reference.join("procpar")).unwrap();
        for (name, value) in [
            ("ampmode", "dp"),
            ("frHX", "dec2"),
            ("toHX", "dec2"),
            ("chHtppm", "dec2"),
            ("chHspinal", "dec2"),
        ] {
            saved =
                crate::fid::apply_scalar_overrides(saved, &BTreeMap::new(), Some((name, value)))
                    .unwrap();
        }
        fs::write(&procpar, saved).unwrap();
        let program = Program::from_mr_site(
            &procpar,
            &runtime,
            &fixtures.join("global"),
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let archived = Parameters::load_bytes(&program.procpar).unwrap();
        for (name, channel) in [
            ("frHX", "dec"),
            ("toHX", "obs"),
            ("chHtppm", "dec"),
            ("chHspinal", "dec"),
        ] {
            assert_eq!(archived.text(name), Some(channel));
        }
        for (node, records) in &original.controllers {
            let compiled = &program.controllers[node];
            assert_eq!(compiled.len(), records.len());
            for (compiled, reference) in compiled.iter().zip(records) {
                assert_eq!(
                    compiled.bytes, reference.bytes,
                    "{node} record {}:{}",
                    reference.kind, reference.number
                );
            }
        }
    }

    #[test]
    fn compares_the_trapdorycpx_without_decoupling_with_original_nvpsg() {
        compare_rf3_records("400mr-rf3-trapdorycpx-off.par");
    }

    #[test]
    fn rejects_trapdorycpx_power_and_heating_outside_site_limits() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let reference = fixtures.join("400mr-rf3-trapdorycpx-cw.par");
        let runtime = fixtures.join("sites/400mr-rf3");
        let temporary = tempfile::tempdir().unwrap();
        let limits = temporary.path().join("global");
        for (name, value, expected) in [
            ("maxattench3", 20.0, "dpwr2=28 exceeds maxattench3=20"),
            ("rf1elimit", 0.00000001, "RF1 thermal energy"),
            ("rf2elimit", 0.00000001, "RF2 thermal energy"),
            ("rf3elimit", 0.00000001, "RF3 thermal energy"),
        ] {
            let mut settings = fs::read(fixtures.join("global")).unwrap();
            settings.extend_from_slice(
                format!("\n{name} 1 1 63 -37 0.1 1 1 0 1 64\n1 {value}\n0\n").as_bytes(),
            );
            fs::write(&limits, settings).unwrap();
            let error = Program::from_mr_site(
                &reference.join("procpar"),
                &runtime,
                &limits,
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("RF3 limits must be enforced during compilation");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
        for (name, value, expected) in [
            (
                "probeConnect",
                "H1 N15 C13",
                "probeConnect routing override",
            ),
            ("rcvrstype", "p", "standard receiver type"),
            ("imgwlock", "y", "standard receiver type"),
        ] {
            let mut settings = fs::read(fixtures.join("global")).unwrap();
            settings.extend_from_slice(
                format!("\n{name} 2 2 24 0 0 2 1 0 1 64\n1 \"{value}\"\n0\n").as_bytes(),
            );
            fs::write(&limits, settings).unwrap();
            let error = Program::from_mr_site(
                &reference.join("procpar"),
                &runtime,
                &limits,
                &BTreeMap::new(),
                None,
            )
            .err()
            .expect("Unexpected site routes must be rejected during compilation");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }

        let constrained = temporary.path().join("site");
        fs::create_dir_all(constrained.join("nuctables")).unwrap();
        fs::copy(
            runtime.join("nuctables/lockfreqtab"),
            constrained.join("nuctables/lockfreqtab"),
        )
        .unwrap();
        let mut conpar = fs::read(runtime.join("conpar")).unwrap();
        conpar.extend_from_slice(b"\nrf3elimit 1 1 63 0 0.1 2 1 0 1 64\n1 0.00000001\n0\n");
        fs::write(constrained.join("conpar"), conpar).unwrap();
        let error = Program::from_mr_site(
            &reference.join("procpar"),
            &constrained,
            &fixtures.join("global"),
            &BTreeMap::new(),
            None,
        )
        .err()
        .expect("A thermal limit saved only in conpar must be enforced");
        assert!(
            format!("{error:#}").contains("RF3 thermal energy"),
            "{error:#}"
        );
        let mut overrides = fs::read(fixtures.join("global")).unwrap();
        overrides.extend_from_slice(b"\nrf3elimit 1 1 63 0 0.1 2 1 0 1 64\n1 15\n0\n");
        fs::write(&limits, overrides).unwrap();
        Program::from_mr_site(
            &reference.join("procpar"),
            &constrained,
            &limits,
            &BTreeMap::new(),
            None,
        )
        .expect("GLOBAL overrides SYSTEMGLOBAL limits in the original PSG");
    }

    #[test]
    fn rf3_discovery_rejects_missing_or_additional_transmitters() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let program = Program::open(&fixtures.join("400mr-rf3-passive.par")).unwrap();
        let expected = program
            .controllers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let without_rf3 = expected
            .iter()
            .copied()
            .filter(|name| *name != "rf3")
            .collect::<Vec<_>>();
        let with_rf4 = expected.iter().copied().chain(["rf4"]).collect::<Vec<_>>();
        let extra = "differs from the prepared PSG controller set";
        for (domain, nodes, message) in [
            (144, without_rf3, "\"rf3\": 0"),
            (145, with_rf4, extra),
            (146, expected, extra),
        ] {
            let peer = participant(domain, Ipv4Addr::LOCALHOST).unwrap();
            let qos = reliable();
            let publisher = peer.create_publisher(&qos).unwrap();
            let subscriber = peer.create_subscriber(&qos).unwrap();
            let topic = |name: &str, data_type: &str| {
                peer.create_topic(name.into(), data_type.into(), &qos, TopicKind::WithKey)
                    .unwrap()
            };
            let download_readers: Vec<Reader<CodeDownload>> = nodes
                .into_iter()
                .map(|node| {
                    subscriber
                        .create_datareader_cdr(
                            &topic(&format!("h/{node}/dwnld/strm"), "Codes_Downld"),
                            None,
                        )
                        .unwrap()
                })
                .collect();
            let _replies: Writer<CodeDownload> = publisher
                .create_datawriter_cdr(&topic("cntlr/dwnld/reply", "Codes_Downld"), None)
                .unwrap();
            let _fid: Writer<DataUpload> = publisher
                .create_datawriter_cdr(&topic("upload/strm", "Data_Upload"), None)
                .unwrap();
            let _uplink: Reader<DataUpload> = subscriber
                .create_datareader_cdr(&topic("h/ddr1/upload/reply", "Data_Upload"), None)
                .unwrap();
            let monitor = Monitor::open(participant(domain, Ipv4Addr::LOCALHOST).unwrap()).unwrap();
            let mut transfer = Transfer::open(monitor, &program).unwrap();
            let result = transfer.peers(peer.guid());
            let error = if domain == 146 {
                let (data, nodes) = result.unwrap();
                let mut late: Reader<CodeDownload> = subscriber
                    .create_datareader_cdr(&topic("h/rf4/dwnld/strm", "Codes_Downld"), None)
                    .unwrap();
                let deadline = Instant::now() + DISCOVERY_TIMEOUT;
                let error = loop {
                    match transfer.verify_peers(&nodes, &data) {
                        Err(error) => break error,
                        Ok(()) if Instant::now() < deadline => thread::sleep(POLL),
                        Ok(()) => {
                            panic!("Late RF4 discovery must invalidate the prepared controller set")
                        }
                    }
                };
                assert!(late.take_next_sample().unwrap().is_none());
                error
            } else {
                result.expect_err("Unexpected RF topology must be rejected")
            };
            assert!(format!("{error:#}").contains(message), "{error:#}");
            for mut reader in download_readers {
                assert!(reader.take_next_sample().unwrap().is_none());
            }
        }
    }

    #[test]
    fn native_cosy_checks_rf1_thermal_accumulation_and_wet_assets() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
        let globals = fixtures.join("global");
        let source = fixtures.join("400mr-cosy-sat-floor.par/procpar");
        for (d1, saturation, nt) in [(1.1, 1.0, 1.0), (0.15, 0.12, 2.0), (0.15, 0.12, 1.0)] {
            let edits = BTreeMap::from([
                ("d1".into(), d1),
                ("satdly".into(), saturation),
                ("satpwr".into(), 63.0),
                ("nt".into(), nt),
            ]);
            let error = Program::from_mr_site(&source, &fixtures, &globals, &edits, None)
                .err()
                .expect("Reject unsafe RF energy before opening DDS");
            assert!(
                format!("{error:#}").contains("RF1 thermal energy"),
                "{error:#}"
            );
        }
        let saved = tempfile::tempdir().unwrap();
        let site_globals = saved.path().join("global");
        let mut calibration = fs::read(&globals).unwrap();
        calibration.extend_from_slice(b"\nmaxattench1 1 1 63 -37 .1 1 1 0 1 64\n1 55.2\n0\n");
        fs::write(&site_globals, calibration).unwrap();
        let error = Program::from_dds_site(
            &fixtures.join("400mr-dd2-gcosy-sat-wet.par/procpar"),
            &fixtures,
            &site_globals,
            &BTreeMap::from([("tpwr".into(), 55.1)]),
            None,
            ConsoleId::MrDd2,
            &BTreeMap::new(),
        )
        .err()
        .expect("Reject an upward iCAT step past the site's configured limit");
        assert!(
            format!("{error:#}").contains("programs 55.5 dB"),
            "{error:#}"
        );

        let original = fs::read(fixtures.join("400mr-gcosy-wet.par/procpar")).unwrap();
        let procpar = saved.path().join("procpar");
        let parameters = crate::fid::apply_scalar_overrides(
            original,
            &BTreeMap::new(),
            Some(("wetshape", "RustNmrjNoSuchWetShape")),
        )
        .unwrap();
        fs::write(&procpar, parameters).unwrap();
        let error = Program::from_mr_site(&procpar, &fixtures, &globals, &BTreeMap::new(), None)
            .err()
            .expect("Reject absent WET waveform before opening DDS");
        assert!(format!("{error:#}").contains("RustNmrjNoSuchWetShape"));

        Program::from_dds_site(
            &fixtures.join("400mr-dd2-cosy.par/procpar"),
            &fixtures,
            &globals,
            &BTreeMap::from([("tpwr".into(), -20.0)]),
            None,
            ConsoleId::MrDd2,
            &BTreeMap::new(),
        )
        .expect("The existing low-power iCAT COSY profile still compiles");
    }

    #[test]
    fn ddr_uplink_credit_waits_for_all_active_receivers() {
        let mut flow = UplinkFlow::new(4096, 2);
        assert_eq!(flow.window, 64);
        for _ in 0..64 {
            assert_eq!(flow.retire(1).unwrap(), None);
        }
        for count in 1..=64 {
            let expected = (count % 32 == 0).then_some(count);
            assert_eq!(flow.retire(0).unwrap(), expected);
        }
        assert_eq!(flow.retire(0).unwrap(), None);
        let large = UplinkFlow::new(16 * 1024 * 1024, 1);
        assert_eq!(large.window, 2);
        assert!(matches!(
            uplink_qos(4096, 2).history(),
            Some(History::KeepLast { depth: 288 })
        ));
    }

    #[test]
    fn ddr_download_and_float_fids_over_rtps() {
        let fixtures = [
            (117, ConsoleFamily::Mr, false, "400mr-s2pul.par"),
            (121, ConsoleFamily::Mr, false, "400mr-dual-onepulxyr.par"),
            (
                121,
                ConsoleFamily::Mr,
                false,
                "400mr-dual-onepulxyr-array.par",
            ),
            (
                121,
                ConsoleFamily::Mr,
                true,
                "400mr-dual-onepulxyr-array.par",
            ),
            (
                122,
                ConsoleFamily::Mr,
                false,
                "400mr-dual-onepulxyr-bad-key.par",
            ),
            (0, ConsoleFamily::Mr, false, "400mr-dual-onepulxyr.par"),
            (
                0,
                ConsoleFamily::Mr,
                false,
                "400mr-dual-onepulxyr-array.par",
            ),
            (0, ConsoleFamily::Mr, true, "400mr-dual-onepulxyr-array.par"),
            (
                0,
                ConsoleFamily::Mr,
                false,
                "400mr-dual-onepulxyr-zero-equal-off.par",
            ),
            (
                0,
                ConsoleFamily::Mr,
                true,
                "400mr-dual-onepulxyr-zero-equal-off.par",
            ),
            (
                0,
                ConsoleFamily::Mr,
                false,
                "400mr-dual-onepulxyr-asymmetric.par",
            ),
            (
                0,
                ConsoleFamily::Mr,
                true,
                "400mr-dual-onepulxyr-asymmetric.par",
            ),
            (0, ConsoleFamily::Mr, false, "400mr-dual-tancpxyr.par"),
            (0, ConsoleFamily::Mr, true, "400mr-dual-tancpxyr.par"),
            (0, ConsoleFamily::Mr, false, "400mr-dual-tancpxyr-cw.par"),
            (0, ConsoleFamily::Mr, true, "400mr-dual-tancpxyr-cw.par"),
            (0, ConsoleFamily::Mr, false, "400mr-dual-tancpxyr-off.par"),
            (0, ConsoleFamily::Mr, true, "400mr-dual-tancpxyr-off.par"),
            (0, ConsoleFamily::Mr, false, "400mr-dual-tancpxyr-array.par"),
            (0, ConsoleFamily::Mr, true, "400mr-dual-tancpxyr-array.par"),
            (118, ConsoleFamily::Ddr, true, ""),
            (119, ConsoleFamily::Mr, false, "400mr-cosy.par"),
            (120, ConsoleFamily::Mr, false, "400mr-s2pul.par"),
            (0, ConsoleFamily::Mr, false, "400mr-site-edited.par"),
            (0, ConsoleFamily::Mr, false, "400mr-lock-edited.par"),
            (0, ConsoleFamily::Mr, false, "400mr-s2pul-mixed.par"),
            (0, ConsoleFamily::Mr, false, "400mr-cosy-five.par"),
            (0, ConsoleFamily::Mr, true, "400mr-cosy-five.par"),
            (0, ConsoleFamily::Mr, false, "400mr-cosy-streaming.par"),
            (0, ConsoleFamily::Mr, true, "400mr-cosy-streaming.par"),
            (123, ConsoleFamily::Mr, true, "400mr-cosy-streaming.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hostecho.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hostautotable.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hostautotable.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hostshape.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hostloop.par"),
            (0, ConsoleFamily::Mr, false, "400mr-dqcosy-states.par"),
            (0, ConsoleFamily::Mr, true, "400mr-dqcosy.par"),
            (0, ConsoleFamily::Mr, true, "400mr-dqcosy-pfg.par"),
            (0, ConsoleFamily::Mr, false, "400mr-gcosy.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpx.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpx-linear.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpx-tangent.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hahnecho1d.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxhahnecho.par"),
            (0, ConsoleFamily::Mr, false, "400mr-exsy-tppm.par"),
            (0, ConsoleFamily::Mr, false, "400mr-exsy-spinal.par"),
            (0, ConsoleFamily::Mr, true, "400mr-exsy-spinal.par"),
            (0, ConsoleFamily::Mr, false, "400mr-noesy.par"),
            (0, ConsoleFamily::Mr, false, "400mr-noesy-zq.par"),
            (0, ConsoleFamily::Mr, false, "400mr-noesy-cpmg.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxecho.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ssecho1d.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepuldpth.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghsqc-tango.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghsqc.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ghsqc.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hsqc.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hmqc-bird.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hmqc-wet.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghmqc.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ghmqc.par"),
            (0, ConsoleFamily::Mr, false, "400mr-noesy-wet.par"),
            (0, ConsoleFamily::Mr, false, "400mr-noesy-sat-both.par"),
            (0, ConsoleFamily::Mr, true, "400mr-noesy-sat-both.par"),
            (0, ConsoleFamily::Mr, false, "400mr-noesy-sat-mix.par"),
            (0, ConsoleFamily::Mr, true, "400mr-noesy-sat-mix.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepultoss.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxtoss.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxtoss.par"),
            (0, ConsoleFamily::Mr, false, "400mr-wise.par"),
            (0, ConsoleFamily::Mr, true, "400mr-wise.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxt1.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghmbc.par"),
            (0, ConsoleFamily::Mr, false, "400mr-roesy-cw.par"),
            (0, ConsoleFamily::Mr, false, "400mr-roesy-troesy.par"),
            (0, ConsoleFamily::Mr, false, "400mr-roesy-flip.par"),
            (0, ConsoleFamily::Mr, true, "400mr-roesy-flip.par"),
            (0, ConsoleFamily::Mr, false, "400mr-roesy-dante.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tocsy-mlev17c.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tocsy-mlev17.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tocsy-dipsi2.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tocsy-dipsi3.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ztocsy.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tocsy-sat.par"),
            (0, ConsoleFamily::Mr, false, "400mr-roesy-sat.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hetcor.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hetcor-observe.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepult1rho.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxfslg-to.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxflip.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxfslg-to.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxflip.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxfslg-fr.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxfslg-fr.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpht1rho.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpht1rho.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxt1rho.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxt1rho.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghsqcad-edit.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ghsqcad-edit.par"),
            (0, ConsoleFamily::Mr, false, "400mr-homo2dj.par"),
            (0, ConsoleFamily::Mr, true, "400mr-homo2dj.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hetero2dj.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hetero2dj.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghsqcad.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ghsqcad.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepulcpm-0.par"),
            (0, ConsoleFamily::Mr, true, "400mr-onepulcpm-0.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepulcpm-1.par"),
            (0, ConsoleFamily::Mr, true, "400mr-onepulcpm-1.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepulcpm-2.par"),
            (0, ConsoleFamily::Mr, true, "400mr-onepulcpm-2.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepulcpm-offset.par"),
            (0, ConsoleFamily::Mr, true, "400mr-onepulcpm-offset.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxcpm-0.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxcpm-0.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxcpm-1.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxcpm-1.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxcpm-2.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxcpm-2.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxedit-tppm.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxedit-tppm.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxedit-spinal.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxedit-spinal.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpxtoss5.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxtoss5.par"),
            (0, ConsoleFamily::Mr, false, "400mr-gdqcosy.par"),
            (0, ConsoleFamily::Mr, true, "400mr-gdqcosy.par"),
            (0, ConsoleFamily::Mr, false, "400mr-gdqcosy-prep.par"),
            (0, ConsoleFamily::Mr, true, "400mr-gdqcosy-prep.par"),
            (0, ConsoleFamily::Mr, false, "400mr-gdqcosy-pfg.par"),
            (0, ConsoleFamily::Mr, true, "400mr-gdqcosy-pfg.par"),
            (0, ConsoleFamily::Mr, false, "400mr-gdqcosy-wetc13.par"),
            (0, ConsoleFamily::Mr, true, "400mr-gdqcosy-wetc13.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hmqc-wetc13.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hmqc-wetc13.par"),
            (0, ConsoleFamily::Mr, false, "400mr-ghmbcad.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ghmbcad.par"),
            (0, ConsoleFamily::Mr, false, "400mr-cpinad2d-tppm.par"),
            (0, ConsoleFamily::Mr, true, "400mr-cpinad2d-tppm.par"),
            (0, ConsoleFamily::Mr, false, "400mr-cpinad2d-spinal.par"),
            (0, ConsoleFamily::Mr, true, "400mr-cpinad2d-spinal.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hetcorlgcp2d.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hetcorlgcp2d.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hetcorlgcp2d-lg-fr.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hetcorlgcp2d-lg-fr.par"),
            (0, ConsoleFamily::Mr, false, "400mr-hetcorlgcp2d-lg-to.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hetcorlgcp2d-lg-to.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepulhrr.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tocsy-mlev17c.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ztocsy.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tocsy-sat.par"),
            (0, ConsoleFamily::Mr, true, "400mr-hetcor.par"),
            (0, ConsoleFamily::Mr, true, "400mr-onepult1rho.par"),
            (0, ConsoleFamily::Mr, true, "400mr-onepulhrr.par"),
            (0, ConsoleFamily::Mr, false, "400mr-twopul.par"),
            (0, ConsoleFamily::Mr, false, "400mr-tancpht1.par"),
            (0, ConsoleFamily::Mr, false, "400mr-satrec1d.par"),
            (0, ConsoleFamily::Mr, true, "400mr-ghmbc.par"),
            (0, ConsoleFamily::Mr, true, "400mr-roesy-troesy.par"),
            (0, ConsoleFamily::Mr, true, "400mr-satrec1d.par"),
            (0, ConsoleFamily::Mr, true, "400mr-tancpxt1.par"),
            (0, ConsoleFamily::Mr, true, "400mr-noesy-zq.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepul-tppm.par"),
            (0, ConsoleFamily::Mr, false, "400mr-onepul-spinal.par"),
        ];
        let with_c = crate::psg::custom::compiler_available()
            .then_some(())
            .into_iter()
            .flat_map(|_| {
                [
                    (0, ConsoleFamily::Mr, false, "400mr-hostadvance.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosttable.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostloadtable.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosttableops.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hosttableops.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostpairtab.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostgates.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostgates.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostpbox.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostparam.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostparam.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostquad.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostquad.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostquad-carbon.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostquad-carbon.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostquadduplex.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostquadduplex.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostquadprog.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostquadprog.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostinterleave.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostinterleave.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostdseq.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostdseq.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostrepeatacq.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostrepeatacq.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostrepeatacq-off.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostrepeatacq-off.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostdseq-spinal.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostdseq-spinal.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostdseq-cw.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostdseq-cw.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostdseq-off.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostdseq-off.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostpbox.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostloadtable.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostpairtab.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosttabmath.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostbranch.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostphases.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hoststep.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostretune.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostoffsetdelay.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostoffsetdelay.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostfslg.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostfslg.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostsweep.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostsweep.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostoffset.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostoffsetmodules.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostoffsetmodules-static.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostoffset.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostoffsetmodules.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostoffsetmodules-static.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hostmpseq.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostsolidrecouple.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostsolidrecouple-static.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hostpboxmodules.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostpboxmodules-off.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostplaintrains.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostplaintrains-static.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostmpseq.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostsolidrecouple.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostsolidrecouple-static.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostpboxmodules.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostpboxmodules-off.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostplaintrains.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostplaintrains-static.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hostinept.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostineptdec.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostineptdec-refocused.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hosthmqc.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosthmqc-states.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostinept.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostineptdec.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostineptdec-refocused.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hosthmqc.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hosthmqc-states.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcpmg.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostmrevmodule.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcustomwdumbo.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostcustomdumbogen-super.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcustomdumbogen.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcustomwdumbot.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostwindowpmlg.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostwindowpmlg-positive.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hostsmallangle.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostsmallangle-second.par",
                    ),
                    (0, ConsoleFamily::Mr, false, "400mr-hostwindowbr24.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostwindowswwhh4.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostwindowxx.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostwindowxmx.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostmrevmodule-wide.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostidrefmodule.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostidrefmodule-cw.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostidrefmodule-off.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosttoss.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosttoss-five.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcpmg.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostmrevmodule.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcustomwdumbo.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostcustomdumbogen-super.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcustomdumbogen.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcustomwdumbot.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostwindowpmlg.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostwindowpmlg-positive.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostsmallangle.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        true,
                        "400mr-hostsmallangle-second.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostwindowbr24.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostwindowswwhh4.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostwindowxx.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostwindowxmx.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostmrevmodule-wide.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostidrefmodule.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostidrefmodule-cw.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostidrefmodule-off.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hosttoss.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hosttoss-five.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcpmg-off.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcpmg-off.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostinept-refocused.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostinept-refocused.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostmpseq-static.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostmpseq-static.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostoffset-static.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostoffset-static.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-homodec.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-homodec.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-homopair.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-homopair.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-homodec-sam.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-homodec-sam.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostsweep-offset.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostsweep-offset.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostsimshape.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostretune.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostsimshape.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hoststep.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostptable.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostbranch.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostphases.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostptable.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostrotor.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostrotor.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostxgate.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostxgate.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostduplex.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostduplex2d.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostduplex2d.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostelements.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostelements.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostgroupedarray.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostgroupedarray.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostcontact-constant.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcontact-constant.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcontact-observe.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcontact-observe.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostcontact-proton.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostcontact-proton.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostvdelay.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostvdelay.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostnestedacq.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostnestedacq.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostforceinit.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostforceinit.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostrxphase-implicit.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostrxphase-implicit.par"),
                    (
                        0,
                        ConsoleFamily::Mr,
                        false,
                        "400mr-hostrxphase-explicit.par",
                    ),
                    (0, ConsoleFamily::Mr, true, "400mr-hostrxphase-explicit.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostvartxpower.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostvartxpower.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostgradient2d.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostdecshape.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hosthwloop.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostprogloop.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostprog2d.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostprog2d.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostspinlock.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostrtacq.par"),
                    (0, ConsoleFamily::Mr, false, "400mr-hostwinacq.par"),
                    (0, ConsoleFamily::Mr, true, "400mr-hostwinacq.par"),
                ]
            });
        let solids = SOLIDS_FIXTURES.iter().flat_map(|&(case, _)| {
            [
                (0, ConsoleFamily::Mr, false, case),
                (0, ConsoleFamily::Mr, true, case),
            ]
        });
        let profiles = [
            (ConsoleId::Mr, "400-MR", "400mr-cosy-sat-floor.par", 3),
            (ConsoleId::Mr, "400-MR", "400mr-cosy-sat-offset.par", 3),
            (ConsoleId::Mr, "400-MR", "400mr-gcosy-wet.par", 3),
            (ConsoleId::Mr, "400-MR", "400mr-gcosy-sat-wet.par", 3),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-gcosy-sat-wet.par",
                3,
            ),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-cosy-sat-wet.par", 3),
            (ConsoleId::Vnmrs, "VNMRS", "vnmrs-s2pul.par", 1),
            (ConsoleId::Vnmrs, "VNMRS", "vnmrs-cosy.par", 5),
            (ConsoleId::Vnmrs, "VNMRS", "vnmrs-onepul.par", 1),
            (ConsoleId::Vnmrs, "VNMRS", "vnmrs-tancpx.par", 1),
            (ConsoleId::Vnmrs, "VNMRS", "vnmrs-exsy-tppm.par", 6),
            (ConsoleId::Vnmrs, "VNMRS", "vnmrs-mqmas3qdfsspltse2d.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-s2pul.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-cosy.par", 5),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-onepul.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-tancpx.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-exsy-tppm.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ghsqcad.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-mqmas3qdfsspltse2d.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-stmas2d.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-s2pul.par", 1),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-cosy.par", 5),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-onepul.par", 1),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-tancpx.par", 1),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-exsy-tppm.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ghsqcad.par", 6),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-mqmas3qdfsspltse2d.par",
                6,
            ),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-stmas2d.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-gdqcosy.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-noesy.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-roesy-cw.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-tocsy-mlev17c.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ztocsy.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ghsqc.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ghmbc.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hmqc-bird.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-homo2dj.par", 3),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hetero2dj.par", 3),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-gdqcosy.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-noesy.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-roesy-cw.par", 6),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-tocsy-mlev17c.par",
                6,
            ),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ztocsy.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ghsqc.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ghmbc.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-hmqc-bird.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-homo2dj.par", 3),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-hetero2dj.par", 3),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-dqcosy.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hsqc.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-gcosy.par", 3),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ghmbcad.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ghmqc.par", 6),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hahnecho1d.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-onepuldpth.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-onepultoss.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-ssecho1d.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-tancpxecho.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-twopul.par", 3),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-dqcosy.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-hsqc.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-gcosy.par", 3),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ghmbcad.par", 6),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ghmqc.par", 6),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hahnecho1d.par",
                1,
            ),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-onepuldpth.par",
                1,
            ),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-onepultoss.par",
                1,
            ),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-ssecho1d.par", 1),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-tancpxecho.par",
                1,
            ),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-twopul.par", 3),
            (ConsoleId::Mr, "400-MR", "400mr-hostshortdelay.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hostshortdelay.par", 1),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hostshortdelay.par",
                1,
            ),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hosthwloop.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hostnestedacq.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hostvartxpower.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hostrtacq.par", 1),
            (ConsoleId::Dd2, "VNMRS DD2", "dd2-hostspinlock.par", 1),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hosthwloop.par",
                1,
            ),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hostnestedacq.par",
                1,
            ),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hostvartxpower.par",
                1,
            ),
            (ConsoleId::MrDd2, "400-MR DD2", "400mr-dd2-hostrtacq.par", 1),
            (
                ConsoleId::MrDd2,
                "400-MR DD2",
                "400mr-dd2-hostspinlock.par",
                1,
            ),
        ];
        let has_compiler = crate::psg::custom::compiler_available();
        let native_profiles = profiles
            .iter()
            .filter(|(_, _, fixture, _)| has_compiler || !fixture.contains("-host"))
            .flat_map(|&(id, _, fixture, _)| {
                [
                    (0, id.family(), false, fixture),
                    (0, id.family(), true, fixture),
                ]
            });
        let selection = std::env::var("RUSTNMRJ_DDS_CASE").ok();
        let selection = selection.as_ref().map(|selection| {
            selection
                .strip_suffix(":abort")
                .map_or((selection.as_str(), false), |name| (name, true))
        });
        let shard = std::env::var("RUSTNMRJ_TEST_DDS_SHARD").ok().map(|value| {
            let (index, count) = value.split_once('/').expect("DDS shard is index/count");
            let index: usize = index.parse().expect("Numeric DDS shard index");
            let count: usize = count.parse().expect("Numeric DDS shard count");
            assert!(index < count, "DDS shard index must be less than its count");
            (index, count)
        });
        let mut tested = 0;
        let mut icat_host_cases = 0;
        for (ordinal, (domain, family, abort, fixture_name)) in fixtures
            .into_iter()
            .chain(native_profiles)
            .chain(solids)
            .chain(with_c)
            .enumerate()
        {
            if selection.is_some_and(|case| case != (fixture_name, abort))
                || shard.is_some_and(|(index, count)| ordinal % count != index)
            {
                continue;
            }
            tested += 1;
            if fixture_name.contains("-host")
                && profiles
                    .iter()
                    .any(|(id, _, fixture, _)| id.uses_icat() && *fixture == fixture_name)
            {
                icat_host_cases += 1;
            }
            let dual = fixture_name.starts_with("400mr-dual-");
            let bad_key = fixture_name == "400mr-dual-onepulxyr-bad-key.par";
            let solid_elements = SOLIDS_FIXTURES
                .iter()
                .find_map(|&(name, count)| (name == fixture_name).then_some(count));
            eprintln!("DDS simulator scenario {fixture_name} abort={abort}");
            let streamed = fixture_name == "400mr-cosy-streaming.par";
            let abort_at_uplink_limit = streamed && domain == 123 && abort;
            // Custom fixtures may invoke Zig before opening the DDS client.
            // Keep the simulator alive through compilation and discovery.
            let scenario_timeout = Duration::from_secs(if fixture_name.contains("-host") {
                60
            } else if streamed {
                45
            } else {
                35
            });
            let profile = profiles
                .iter()
                .find(|(_, _, name, _)| *name == fixture_name);
            let rust_psg = domain == 0;
            let cancel_before_start = domain == 120;
            let volume = fixture_name.starts_with("400mr-rf3-dcp") && fixture_name.contains("3d");
            let states = fixture_name.starts_with("400mr-rf3-rnrf2drx-")
                || fixture_name.starts_with("400mr-rf3-rnrfstat2d-")
                || fixture_name.starts_with("400mr-rf3-rnrforg2d-");
            let late_states_abort = matches!(
                fixture_name,
                "400mr-rf3-rnrf2drx-unequal.par" | "400mr-rf3-rnrforg2d-mixed.par"
            );
            let abort_block = if late_states_abort {
                3 // one full phase pair and the next increment's first FID
            } else if volume {
                match fixture_name {
                    "400mr-rf3-dcp2tan3drad.par" => 5,
                    "400mr-rf3-dcptan3drad.par" => 9,
                    "400mr-rf3-dcptan3drad-cw.par" => 17,
                    "400mr-rf3-dcptan3dspc5.par" => 4,
                    "400mr-rf3-dcptan3dspc5-offset.par" => 10,
                    _ => 1,
                }
            } else {
                1
            };
            let abort_mid_block = abort && fixture_name.starts_with("400mr-repdfs");
            let abort_before_fid = abort
                && !abort_mid_block
                && (solid_elements == Some(1)
                    || dual
                        && matches!(
                            fixture_name,
                            "400mr-dual-onepulxyr-zero-equal-off.par"
                                | "400mr-dual-onepulxyr-asymmetric.par"
                                | "400mr-dual-tancpxyr.par"
                                | "400mr-dual-tancpxyr-cw.par"
                                | "400mr-dual-tancpxyr-off.par"
                                | "400mr-dual-hetcorxyr-single.par"
                                | "400mr-dual-hetcorxyr-off.par"
                        )
                    || profile.is_some_and(|(_, _, _, elements)| *elements == 1)
                    || matches!(
                        fixture_name,
                        "400mr-hostautotable.par"
                            | "400mr-hostrotor.par"
                            | "400mr-hostxgate.par"
                            | "400mr-hostnestedacq.par"
                            | "400mr-hostforceinit.par"
                            | "400mr-hostrxphase-implicit.par"
                            | "400mr-hostvartxpower.par"
                            | "400mr-tancpxtoss.par"
                            | "400mr-hostphases.par"
                            | "400mr-hoststep.par"
                            | "400mr-hostretune.par"
                            | "400mr-hostoffsetdelay.par"
                            | "400mr-hostfslg.par"
                            | "400mr-hostcpmg.par"
                            | "400mr-hostmrevmodule.par"
                            | "400mr-hostcustomwdumbo.par"
                            | "400mr-hostcustomdumbogen.par"
                            | "400mr-hostcustomdumbogen-super.par"
                            | "400mr-hostcustomwdumbot.par"
                            | "400mr-hostwindowpmlg.par"
                            | "400mr-hostwindowpmlg-positive.par"
                            | "400mr-hostsmallangle.par"
                            | "400mr-hostsmallangle-second.par"
                            | "400mr-hostwindowbr24.par"
                            | "400mr-hostwindowswwhh4.par"
                            | "400mr-hostwindowxx.par"
                            | "400mr-hostwindowxmx.par"
                            | "400mr-hostmrevmodule-wide.par"
                            | "400mr-hostidrefmodule.par"
                            | "400mr-hostidrefmodule-cw.par"
                            | "400mr-hostidrefmodule-off.par"
                            | "400mr-hosttoss.par"
                            | "400mr-hosttoss-five.par"
                            | "400mr-hostcpmg-off.par"
                            | "400mr-hostinept.par"
                            | "400mr-hostineptdec.par"
                            | "400mr-hostineptdec-refocused.par"
                            | "400mr-hosthmqc.par"
                            | "400mr-hostinept-refocused.par"
                            | "400mr-hostmpseq.par"
                            | "400mr-hostsolidrecouple.par"
                            | "400mr-hostsolidrecouple-static.par"
                            | "400mr-hostpboxmodules.par"
                            | "400mr-hostpboxmodules-off.par"
                            | "400mr-hostplaintrains.par"
                            | "400mr-hostplaintrains-static.par"
                            | "400mr-hostmpseq-static.par"
                            | "400mr-hostoffset.par"
                            | "400mr-hostoffsetmodules.par"
                            | "400mr-hostoffsetmodules-static.par"
                            | "400mr-hostoffset-static.par"
                            | "400mr-hostsweep.par"
                            | "400mr-homopair.par"
                            | "400mr-homodec.par"
                            | "400mr-homodec-sam.par"
                            | "400mr-hostsweep-offset.par"
                            | "400mr-hostsimshape.par"
                            | "400mr-onepulhrr.par"
                            | "400mr-hostptable.par"
                            | "400mr-tancpxfslg-fr.par"
                            | "400mr-tancpxfslg-to.par"
                            | "400mr-tancpxflip.par"
                            | "400mr-hostloadtable.par"
                            | "400mr-hosttableops.par"
                            | "400mr-hostpairtab.par"
                            | "400mr-onepulcpm-0.par"
                            | "400mr-onepulcpm-1.par"
                            | "400mr-onepulcpm-2.par"
                            | "400mr-onepulcpm-offset.par"
                            | "400mr-tancpxcpm-0.par"
                            | "400mr-tancpxcpm-1.par"
                            | "400mr-tancpxcpm-2.par"
                            | "400mr-tancpxedit-tppm.par"
                            | "400mr-tancpxedit-spinal.par"
                            | "400mr-tancpxtoss5.par"
                            | "400mr-hostgates.par"
                            | "400mr-hostpbox.par"
                            | "400mr-hostparam.par"
                            | "400mr-hostquad.par"
                            | "400mr-hostquad-carbon.par"
                            | "400mr-hostquadduplex.par"
                            | "400mr-hostquadprog.par"
                            | "400mr-hostinterleave.par"
                            | "400mr-hostrxphase-explicit.par"
                            | "400mr-hostdseq.par"
                            | "400mr-hostrepeatacq.par"
                            | "400mr-hostcontact-constant.par"
                            | "400mr-hostcontact-observe.par"
                            | "400mr-hostcontact-proton.par"
                            | "400mr-hostvdelay.par"
                            | "400mr-hostrepeatacq-off.par"
                            | "400mr-hostdseq-spinal.par"
                            | "400mr-hostdseq-cw.par"
                            | "400mr-hostdseq-off.par"
                    ));
            let edited_s2pul = fixture_name == "400mr-s2pul-mixed.par";
            let external_c = matches!(
                fixture_name,
                "400mr-hostautotable.par"
                    | "400mr-hostadvance.par"
                    | "400mr-hosttable.par"
                    | "400mr-hostloadtable.par"
                    | "400mr-hosttableops.par"
                    | "400mr-hostpairtab.par"
                    | "400mr-hosttabmath.par"
                    | "400mr-hostbranch.par"
                    | "400mr-hostphases.par"
                    | "400mr-hoststep.par"
                    | "400mr-hostretune.par"
                    | "400mr-hostoffsetdelay.par"
                    | "400mr-hostfslg.par"
                    | "400mr-hostcpmg.par"
                    | "400mr-hostmrevmodule.par"
                    | "400mr-hostcustomwdumbo.par"
                    | "400mr-hostcustomdumbogen.par"
                    | "400mr-hostcustomdumbogen-super.par"
                    | "400mr-hostcustomwdumbot.par"
                    | "400mr-hostwindowpmlg.par"
                    | "400mr-hostwindowpmlg-positive.par"
                    | "400mr-hostsmallangle.par"
                    | "400mr-hostsmallangle-second.par"
                    | "400mr-hostwindowbr24.par"
                    | "400mr-hostwindowswwhh4.par"
                    | "400mr-hostwindowxx.par"
                    | "400mr-hostwindowxmx.par"
                    | "400mr-hostmrevmodule-wide.par"
                    | "400mr-hostidrefmodule.par"
                    | "400mr-hostidrefmodule-cw.par"
                    | "400mr-hostidrefmodule-off.par"
                    | "400mr-hosttoss.par"
                    | "400mr-hosttoss-five.par"
                    | "400mr-hostcpmg-off.par"
                    | "400mr-hostinept.par"
                    | "400mr-hostineptdec.par"
                    | "400mr-hostineptdec-refocused.par"
                    | "400mr-hosthmqc.par"
                    | "400mr-hosthmqc-states.par"
                    | "400mr-hostinept-refocused.par"
                    | "400mr-hostmpseq.par"
                    | "400mr-hostsolidrecouple.par"
                    | "400mr-hostsolidrecouple-static.par"
                    | "400mr-hostpboxmodules.par"
                    | "400mr-hostpboxmodules-off.par"
                    | "400mr-hostplaintrains.par"
                    | "400mr-hostplaintrains-static.par"
                    | "400mr-hostmpseq-static.par"
                    | "400mr-hostoffset.par"
                    | "400mr-hostoffsetmodules.par"
                    | "400mr-hostoffsetmodules-static.par"
                    | "400mr-hostoffset-static.par"
                    | "400mr-hostsweep.par"
                    | "400mr-homopair.par"
                    | "400mr-homodec.par"
                    | "400mr-homodec-sam.par"
                    | "400mr-hostsweep-offset.par"
                    | "400mr-hostsimshape.par"
                    | "400mr-hostptable.par"
                    | "400mr-hostrotor.par"
                    | "400mr-hostxgate.par"
                    | "400mr-hostduplex.par"
                    | "400mr-hostduplex2d.par"
                    | "400mr-hostelements.par"
                    | "400mr-hostgroupedarray.par"
                    | "400mr-hostgradient2d.par"
                    | "400mr-hostdecshape.par"
                    | "400mr-hosthwloop.par"
                    | "400mr-hostprogloop.par"
                    | "400mr-hostprog2d.par"
                    | "400mr-hostspinlock.par"
                    | "400mr-hostrtacq.par"
                    | "400mr-hostwinacq.par"
                    | "400mr-hostgates.par"
                    | "400mr-hostpbox.par"
                    | "400mr-hostparam.par"
                    | "400mr-hostquad.par"
                    | "400mr-hostquad-carbon.par"
                    | "400mr-hostquadduplex.par"
                    | "400mr-hostquadprog.par"
                    | "400mr-hostinterleave.par"
                    | "400mr-hostrxphase-implicit.par"
                    | "400mr-hostrxphase-explicit.par"
                    | "400mr-hostdseq.par"
                    | "400mr-hostcontact-constant.par"
                    | "400mr-hostcontact-observe.par"
                    | "400mr-hostcontact-proton.par"
                    | "400mr-hostvdelay.par"
                    | "400mr-hostrepeatacq.par"
                    | "400mr-hostnestedacq.par"
                    | "400mr-hostvartxpower.par"
                    | "400mr-hostrepeatacq-off.par"
                    | "400mr-hostdseq-spinal.par"
                    | "400mr-hostdseq-cw.par"
                    | "400mr-hostdseq-off.par"
            );
            let family_id = profile.map_or_else(
                || if family == ConsoleFamily::Mr { 1 } else { 0 },
                |(id, _, _, _)| *id as i16,
            );
            let synthetic = tempfile::tempdir().unwrap();
            let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ddr");
            let original = fixtures.join(if bad_key {
                "400mr-dual-onepulxyr.par"
            } else {
                fixture_name
            });
            let third_rf = fixture_name.starts_with("400mr-rf3-");
            let runtime = if dual && rust_psg {
                fixtures.join("sites/400mr-dual")
            } else if third_rf {
                fixtures.join("sites/400mr-rf3")
            } else if let Some((_, name, _, _)) = profile {
                let conpar = fs::read_to_string(fixtures.join("conpar"))
                    .unwrap()
                    .replace("\"400-MR DD2\"", &format!("\"{name}\""));
                let runtime = synthetic.path().join("site");
                fs::create_dir_all(runtime.join("nuctables")).unwrap();
                fs::write(runtime.join("conpar"), conpar).unwrap();
                fs::copy(
                    fixtures.join("nuctables/lockfreqtab"),
                    runtime.join("nuctables/lockfreqtab"),
                )
                .unwrap();
                fs::create_dir_all(runtime.join("shapelib")).unwrap();
                for file in fs::read_dir(fixtures.join("shapelib")).unwrap() {
                    let file = file.unwrap();
                    if file.file_type().unwrap().is_file() {
                        fs::copy(file.path(), runtime.join("shapelib").join(file.file_name()))
                            .unwrap();
                    }
                }
                let params = Parameters::open(&original.join("procpar")).unwrap();
                let source_name = format!("{}.c", params.text("seqfil").unwrap());
                let source = fixtures.join("psglib").join(&source_name);
                if source.is_file() {
                    fs::create_dir_all(runtime.join("psglib")).unwrap();
                    fs::copy(source, runtime.join("psglib").join(source_name)).unwrap();
                }
                runtime
            } else {
                fixtures.clone()
            };
            let (source, nodes, points, elements) = if family == ConsoleFamily::Mr
                || profile.is_some()
            {
                let (points, elements) = match fixture_name {
                    "400mr-cosy.par" => (128, 3),
                    "400mr-dual-onepulxyr-array.par" | "400mr-dual-tancpxyr-array.par" => (1024, 4),
                    "400mr-dual-onepulxyr.par"
                    | "400mr-dual-onepulxyr-bad-key.par"
                    | "400mr-dual-onepulxyr-zero-equal-off.par"
                    | "400mr-dual-onepulxyr-asymmetric.par"
                    | "400mr-dual-tancpxyr.par"
                    | "400mr-dual-tancpxyr-cw.par"
                    | "400mr-dual-tancpxyr-off.par" => (1024, 2),
                    "400mr-cosy-five.par" => (1024, 5),
                    "400mr-hostrxphase-explicit.par" => (1024, 2),
                    "400mr-cosy-streaming.par" => (1024, 70),
                    "400mr-dqcosy.par" => (1024, 4),
                    "400mr-dqcosy-states.par" => (1024, 8),
                    "400mr-dqcosy-pfg.par"
                    | "400mr-gdqcosy.par"
                    | "400mr-gdqcosy-prep.par"
                    | "400mr-gdqcosy-pfg.par"
                    | "400mr-gdqcosy-wetc13.par"
                    | "400mr-hmqc-wetc13.par"
                    | "400mr-ghmbcad.par"
                    | "400mr-cpinad2d-tppm.par"
                    | "400mr-cpinad2d-spinal.par"
                    | "400mr-hetcorlgcp2d.par"
                    | "400mr-hetcorlgcp2d-lg-fr.par"
                    | "400mr-hetcorlgcp2d-lg-to.par"
                    | "400mr-noesy.par"
                    | "400mr-noesy-zq.par"
                    | "400mr-noesy-cpmg.par"
                    | "400mr-ghsqc.par"
                    | "400mr-ghsqc-tango.par"
                    | "400mr-ghsqcad.par"
                    | "400mr-ghsqcad-edit.par"
                    | "400mr-hsqc.par"
                    | "400mr-hmqc-bird.par"
                    | "400mr-hmqc-wet.par"
                    | "400mr-ghmqc.par"
                    | "400mr-noesy-wet.par"
                    | "400mr-noesy-sat-both.par"
                    | "400mr-noesy-sat-mix.par"
                    | "400mr-ghmbc.par"
                    | "400mr-roesy-cw.par"
                    | "400mr-roesy-troesy.par"
                    | "400mr-roesy-flip.par"
                    | "400mr-roesy-dante.par"
                    | "400mr-tocsy-mlev17c.par"
                    | "400mr-tocsy-mlev17.par"
                    | "400mr-tocsy-dipsi2.par"
                    | "400mr-tocsy-dipsi3.par"
                    | "400mr-ztocsy.par"
                    | "400mr-tocsy-sat.par"
                    | "400mr-roesy-sat.par"
                    | "400mr-hetcor.par"
                    | "400mr-hetcor-observe.par"
                    | "400mr-hostbranch.par"
                    | "400mr-hosttabmath.par"
                    | "400mr-wise.par"
                    | "400mr-hostwinacq.par"
                    | "400mr-hostprog2d.par"
                    | "400mr-exsy-tppm.par"
                    | "400mr-exsy-spinal.par"
                    | "400mr-hostduplex2d.par"
                    | "400mr-hostelements.par"
                    | "400mr-hostgroupedarray.par"
                    | "400mr-hosthmqc-states.par"
                    | "400mr-hostgradient2d.par" => (1024, 6),
                    "400mr-gcosy.par"
                    | "400mr-homo2dj.par"
                    | "400mr-hetero2dj.par"
                    | "400mr-tancpxt1.par"
                    | "400mr-twopul.par"
                    | "400mr-tancpht1.par"
                    | "400mr-satrec1d.par"
                    | "400mr-onepult1rho.par"
                    | "400mr-tancpxt1rho.par"
                    | "400mr-tancpht1rho.par" => (1024, 3),
                    "400mr-grad_rec.par"
                    | "400mr-grad_rec-off.par"
                    | "400mr-grad_profile.par"
                    | "400mr-grad_profile-cw.par"
                    | "400mr-onepulhspl.par"
                    | "400mr-onepulhspl-cw.par" => (512, 1),
                    "400mr-site-edited.par" => (2048, 1),
                    _ => (
                        1024,
                        profile.map_or(solid_elements.unwrap_or(1) as i32, |(_, _, _, count)| {
                            *count
                        }),
                    ),
                };
                let nodes = if dual {
                    &[
                        "master1", "rf1", "rf2", "rf3", "pfg1", "lock1", "ddr1", "ddr2",
                    ][..]
                } else if third_rf {
                    &["master1", "rf1", "rf2", "rf3", "pfg1", "lock1", "ddr1"][..]
                } else {
                    &["master1", "rf1", "rf2", "pfg1", "lock1", "ddr1"][..]
                };
                (original.as_path(), nodes, points, elements)
            } else {
                fixture(synthetic.path());
                (synthetic.path(), &["master1", "rf1", "ddr1"][..], 4, 2)
            };
            let cycles = if dual { elements / 2 } else { elements };
            let mut expected = BTreeMap::new();
            for &node in nodes {
                let init = fs::read(source.join(format!("run.init.{node}"))).unwrap();
                let acquisition = fs::read(source.join(format!("run.ps.{node}"))).unwrap();
                let low_core = fs::read(source.join("run.init.InitAcqObject")).unwrap();
                expected.insert((node.to_owned(), "lc0".to_owned()), low_core);
                expected.insert((node.to_owned(), "f0".to_owned()), init);
                let mut offset = 0;
                for index in 1..=cycles {
                    let size =
                        u32::from_be_bytes(acquisition[offset + 4..offset + 8].try_into().unwrap())
                            as usize
                            + 24;
                    let end = offset + size;
                    let mut expected_bytes = acquisition[offset..end].to_vec();
                    adjust_original_zero_loop(fixture_name, node, &mut expected_bytes);
                    expected.insert((node.to_owned(), format!("f{index}")), expected_bytes);
                    offset = end;
                }
                assert_eq!(offset, acquisition.len());
                let waveform = source.join(format!("run.ps.pat.{node}"));
                if waveform.is_file() {
                    for record in decode_records(&fs::read(waveform).unwrap()).unwrap() {
                        assert_eq!(record.kind, 3);
                        expected.insert(
                            (node.to_owned(), format!("p{}", record.number)),
                            record.bytes,
                        );
                    }
                }
            }
            let saved = Parameters::open(&source.join("procpar")).unwrap();
            let transients = saved.number("nt").unwrap() as u32;
            let traces = TraceLayout::read(&saved, points, 4).unwrap();
            let upload_bytes = points * 4 * traces.per_upload;
            let receiver_count = if dual { 2 } else { 1 };
            let window = UplinkFlow::window(upload_bytes, receiver_count);
            let destination = tempfile::tempdir().unwrap();
            let canceled = Arc::new(AtomicBool::new(false));
            let request_abort = canceled.clone();
            // Production compiles C before opening DDS sockets. Keep that
            // order here too because the in-process peer shares the host's sockets.
            let source_globals = source.join("global");
            let globals = if source_globals.is_file() {
                source_globals
            } else {
                fixture_globals(fixture_name, &fixtures.join("global"), destination.path())
            };
            let custom = external_c.then(|| {
                Program::from_mr_site(
                    &source.join("procpar"),
                    &fixtures,
                    &globals,
                    &BTreeMap::new(),
                    None,
                )
                .unwrap()
            });
            let (done, stop) = mpsc::channel();
            let (start_peer, wait_for_start) = mpsc::channel();
            let delayed_peer = profile.is_some() && fixture_name.contains("-host");
            let isolated = native_experiment_domain();
            let peer_domain = match (isolated, domain) {
                (0, _) => domain,
                (_, 0 | 123) => isolated,
                (_, 117..=122) => isolated + (domain - 116),
                _ => panic!("No isolated DDS domain assigned for scenario {domain}"),
            };
            let peer = thread::spawn(move || {
                wait_for_start.recv_timeout(scenario_timeout).unwrap();
                let simulator = participant(peer_domain, Ipv4Addr::LOCALHOST).unwrap();
                let qos = reliable();
                let listener = simulator.status_listener();
                let pub_ = simulator.create_publisher(&qos).unwrap();
                let sub = simulator.create_subscriber(&qos).unwrap();
                let key_topic = |name: String, ty: &str| {
                    simulator
                        .create_topic(name, ty.into(), &qos, TopicKind::WithKey)
                        .unwrap()
                };
                let second = dual.then(|| participant(peer_domain, Ipv4Addr::LOCALHOST).unwrap());
                let second_listener = second.as_ref().map(|peer| peer.status_listener());
                let second_topics = |name: String, ty: &str| {
                    second
                        .as_ref()
                        .unwrap()
                        .create_topic(name, ty.into(), &qos, TopicKind::WithKey)
                        .unwrap()
                };
                let second_sub = second
                    .as_ref()
                    .map(|peer| peer.create_subscriber(&qos).unwrap());
                let second_pub = second
                    .as_ref()
                    .map(|peer| peer.create_publisher(&qos).unwrap());
                let mut downloads: Vec<Reader<CodeDownload>> = nodes
                    .iter()
                    .map(|&node| {
                        let name = format!("h/{node}/dwnld/strm");
                        if node == "ddr2" {
                            second_sub
                                .as_ref()
                                .unwrap()
                                .create_datareader_cdr(&second_topics(name, "Codes_Downld"), None)
                                .unwrap()
                        } else {
                            sub.create_datareader_cdr(&key_topic(name, "Codes_Downld"), None)
                                .unwrap()
                        }
                    })
                    .collect();
                let second_replies: Option<Writer<CodeDownload>> =
                    second_pub.as_ref().map(|publisher| {
                        publisher
                            .create_datawriter_cdr(
                                &second_topics("cntlr/dwnld/reply".into(), "Codes_Downld"),
                                None,
                            )
                            .unwrap()
                    });
                let second_data: Option<Writer<DataUpload>> =
                    second_pub.as_ref().map(|publisher| {
                        publisher
                            .create_datawriter_cdr(
                                &second_topics("upload/strm".into(), "Data_Upload"),
                                Some(uplink_qos(upload_bytes, receiver_count)),
                            )
                            .unwrap()
                    });
                let mut second_uplink: Option<Reader<DataUpload>> =
                    second_sub.as_ref().map(|subscriber| {
                        subscriber
                            .create_datareader_cdr(
                                &second_topics("h/ddr2/upload/reply".into(), "Data_Upload"),
                                None,
                            )
                            .unwrap()
                    });
                let replies = pub_
                    .create_datawriter_cdr(
                        &key_topic("cntlr/dwnld/reply".into(), "Codes_Downld"),
                        None,
                    )
                    .unwrap();
                let data = pub_
                    .create_datawriter_cdr(
                        &key_topic("upload/strm".into(), "Data_Upload"),
                        Some(uplink_qos(upload_bytes, receiver_count)),
                    )
                    .unwrap();
                let mut uplink = sub
                    .create_datareader_cdr::<DataUpload>(
                        &key_topic("h/ddr1/upload/reply".into(), "Data_Upload"),
                        None,
                    )
                    .unwrap();
                let command_topic = simulator
                    .create_topic(
                        "h/master/cmdstrm".into(),
                        "Monitor_Cmd".into(),
                        &qos,
                        TopicKind::NoKey,
                    )
                    .unwrap();
                let status_qos = super::super::best_effort();
                let status_topic = simulator
                    .create_topic(
                        "master/h/constat".into(),
                        "Console_Stat".into(),
                        &status_qos,
                        TopicKind::NoKey,
                    )
                    .unwrap();
                let mut commands = sub
                    .create_datareader_no_key_cdr::<MonitorCommand>(&command_topic, None)
                    .unwrap();
                let statuses = pub_
                    .create_datawriter_no_key_cdr::<wire::ConsoleStatus>(&status_topic, None)
                    .unwrap();
                let mut complete = BTreeSet::new();
                let mut recipients = BTreeSet::new();
                let mut chunks = BTreeMap::<(String, String), Vec<u8>>::new();
                let mut ready = false;
                let mut ready2 = !dual;
                let mut ended2 = !dual;
                let mut running = false;
                let mut ended = false;
                let mut sent = false;
                let mut aborted = false;
                let mut operations = 0i16;
                let mut status_requested = false;
                let mut client_finished = false;
                let mut skipped_query = false;
                let initial_slots = if streamed {
                    PARSE_AHEAD_COUNT + 2
                } else if volume {
                    PARSE_AHEAD_COUNT + 3
                } else {
                    24
                };
                let mut slots = vec![0; nodes.len()];
                let mut queried = BTreeSet::new();
                let mut pending = BTreeSet::new();
                let mut uploaded = 0;
                let mut uploaded2 = 0;
                let mut credits = [0, 0];
                let deadline = Instant::now() + scenario_timeout;
                while Instant::now() < deadline {
                    client_finished |= stop.try_recv().is_ok();
                    if client_finished {
                        if cancel_before_start && complete.len() == nodes.len() {
                            assert!(!ready && !running && !sent && !aborted);
                            return;
                        }
                        if ended && ended2 && (sent || abort_before_fid && aborted) {
                            assert_eq!(complete.len(), nodes.len());
                            if streamed {
                                if abort_at_uplink_limit {
                                    assert_eq!(uploaded, window);
                                    assert_eq!(credits[0], window / 2);
                                    assert_eq!(chunks.len(), expected.len());
                                } else if abort {
                                    assert!(chunks.len() < expected.len());
                                    assert!(!pending.is_empty());
                                } else {
                                    assert_eq!(chunks.len(), expected.len());
                                    assert!(pending.is_empty());
                                    assert!(
                                        uploaded > window,
                                        "streaming did not exhaust the initial credit"
                                    );
                                    assert!(
                                        credits[0] >= window,
                                        "streaming did not renew credits twice"
                                    );
                                }
                            }
                            return;
                        }
                    }
                    // Drain status events to keep discovery available under load.
                    use rustdds::StatusEvented;
                    while listener.try_recv_status().is_some() {}
                    if let Some(listener) = &second_listener {
                        while listener.try_recv_status().is_some() {}
                    }
                    for (i, reader) in downloads.iter_mut().enumerate() {
                        while let Some(sample) = reader.take_next_sample().unwrap() {
                            let Some(message) = sample.into_value().value() else {
                                continue;
                            };
                            let node = nodes[i];
                            assert_eq!(message.node_id, node);
                            match message.command {
                                6 if domain == 117 && node == "rf1" && !skipped_query => {
                                    skipped_query = true;
                                }
                                6 if streamed && queried.contains(&i) => {
                                    assert_eq!(slots[i], 0);
                                    assert!(pending.insert(i));
                                }
                                6 => {
                                    queried.insert(i);
                                    slots[i] = initial_slots;
                                    let reply = if node == "ddr2" {
                                        second_replies.as_ref().unwrap()
                                    } else {
                                        &replies
                                    };
                                    reply
                                        .write(
                                            CodeDownload {
                                                key: i as i32,
                                                node_id: node.into(),
                                                command: BUFFER_REPLY,
                                                status: initial_slots as i16,
                                                ..CodeDownload::default()
                                            },
                                            None,
                                        )
                                        .unwrap();
                                }
                                8 => {
                                    assert!(recipients.insert(node));
                                }
                                9 => {
                                    assert!(complete.insert(node));
                                }
                                1 => {
                                    assert!(recipients.contains(node));
                                    let label = message.label;
                                    let suffix = &label["rn000000000000".len()..];
                                    let original = &expected[&(node.to_owned(), suffix.to_owned())];
                                    let (sequence, ack_interval) = suffix
                                        .strip_prefix('f')
                                        .and_then(|number| number.parse::<u32>().ok())
                                        .filter(|number| *number > 0)
                                        .map_or((1, 1), |number| (number, 50));
                                    assert_eq!(
                                        (message.sequence, message.ack_interval),
                                        (sequence, ack_interval)
                                    );
                                    let records =
                                        chunks.entry((node.into(), label.clone())).or_default();
                                    assert_eq!(message.offset as usize, records.len());
                                    records.extend(message.data);
                                    if records.len() == message.total_bytes as usize {
                                        assert_eq!(crc32(records), message.crc);
                                        let mismatch = records
                                            .iter()
                                            .zip(original)
                                            .position(|(actual, expected)| actual != expected);
                                        assert!(
                                            mismatch.is_none() && records.len() == original.len(),
                                            "{fixture_name} {node} {suffix} first differing byte {mismatch:?}, original length {}, Rust length {}",
                                            original.len(),
                                            records.len()
                                        );
                                        assert!(slots[i] > 0);
                                        slots[i] -= 1;
                                    }
                                }
                                other => panic!("Unexpected download command {other}"),
                            }
                        }
                    }
                    if let Some(sample) = uplink.take_next_sample().unwrap()
                        && let Some(command) = sample.into_value().value()
                    {
                        match command.sequence {
                            UPLINK_READY => {
                                assert!(!cancel_before_start);
                                assert_eq!((command.element, command.total_bytes), (0, window));
                                ready = true;
                            }
                            UPLINK_CONTINUE => {
                                assert_eq!(command.element, 0);
                                assert_eq!(command.total_bytes, credits[0] + window / 2);
                                assert!(command.total_bytes <= uploaded);
                                assert!(!dual || command.total_bytes <= uploaded2);
                                credits[0] = command.total_bytes;
                            }
                            UPLINK_DONE => {
                                assert_eq!(aborted, abort || bad_key);
                                ended = true;
                                running = false;
                            }
                            other => panic!("Unexpected upload command {other}"),
                        }
                    }
                    if let Some(receiver) = &mut second_uplink
                        && let Some(sample) = receiver.take_next_sample().unwrap()
                        && let Some(command) = sample.into_value().value()
                    {
                        match command.sequence {
                            UPLINK_READY => {
                                assert_eq!((command.element, command.total_bytes), (1, window));
                                ready2 = true;
                            }
                            UPLINK_CONTINUE => {
                                assert_eq!(command.element, 1);
                                assert_eq!(command.total_bytes, credits[1] + window / 2);
                                assert!(
                                    command.total_bytes <= uploaded
                                        && command.total_bytes <= uploaded2
                                );
                                credits[1] = command.total_bytes;
                            }
                            UPLINK_DONE => {
                                assert_eq!(aborted, abort || bad_key);
                                ended2 = true;
                            }
                            other => panic!("Unexpected DDR2 upload command {other}"),
                        }
                    }
                    if let Some(sample) = commands.take_next_sample().unwrap() {
                        let cmd = sample.into_value();
                        match cmd.cmd {
                            15 => status_requested = true,
                            3 => {
                                assert!(!cancel_before_start);
                                assert_eq!((cmd.arg1, cmd.arg2, cmd.arg3), (cycles + 1, 0, 0));
                                if streamed {
                                    assert!(chunks.len() < expected.len());
                                    for &node in nodes {
                                        for number in 0..PARSE_AHEAD_COUNT {
                                            assert!(chunks.contains_key(&(
                                                node.to_owned(),
                                                format!("{}f{number}", cmd.msgstr),
                                            )));
                                        }
                                    }
                                } else {
                                    assert_eq!(chunks.len(), expected.len());
                                }
                                assert!(
                                    chunks
                                        .keys()
                                        .all(|(_, label)| label.starts_with(&cmd.msgstr))
                                );
                                running = true;
                            }
                            4 => {
                                assert!(running && (abort || bad_key) && !aborted);
                                assert_eq!(sent, !abort_before_fid);
                                assert_eq!((cmd.arg1, cmd.arg2, cmd.arg3), (0, 0, 0));
                                assert!(cmd.msgstr.is_empty());
                                // upLink.c::sendExceptionUp uses elemId=-1. The DDR
                                // exception handler includes master1 in the high half.
                                send_status(
                                    &data,
                                    [u32::MAX, 0, 0, 0, 0, 0, 0, 0, 0, 0x0001_0010, 16, 0],
                                );
                                aborted = true;
                                running = false;
                            }
                            other => panic!("Unexpected monitor command {other}"),
                        }
                    }
                    // Keep the final status request pending until the receiver's
                    // done command has arrived on its separate DDS topic.
                    let waiting_for_receiver = (aborted || sent && !abort) && !(ended && ended2);
                    if status_requested && !waiting_for_receiver {
                        status_requested = false;
                        operations += 1;
                        statuses
                            .write(
                                wire::ConsoleStatus {
                                    data_type: 3,
                                    state: if running { 20 } else { 10 },
                                    operations,
                                    console_id: family_id,
                                    ..wire::ConsoleStatus::default()
                                },
                                None,
                            )
                            .unwrap();
                    }
                    if streamed && ready && running && !sent {
                        let total = elements as u32 * traces.uploads();
                        // Hold application credits at the firmware boundary
                        // for the paused-uplink abort case.
                        let applied = if abort_at_uplink_limit { 0 } else { credits[0] };
                        if uploaded < window + applied
                            && ((uploaded == 0 && !pending.is_empty())
                                || complete.len() == nodes.len())
                        {
                            uploaded += 1;
                            send_fid(&data, uploaded, points, transients, traces.per_upload);
                            data.wait_for_acknowledgments(REQUEST_TIMEOUT).unwrap();
                            sent = uploaded == total
                                || abort && (!abort_at_uplink_limit || uploaded == window);
                        }
                        if uploaded > 0 && (!abort || abort_at_uplink_limit) {
                            for index in std::mem::take(&mut pending) {
                                // The parser releases a few slots at a time.
                                // More than one round of credits is required.
                                slots[index] = 3;
                                replies
                                    .write(
                                        CodeDownload {
                                            key: index as i32,
                                            node_id: nodes[index].into(),
                                            command: BUFFER_REPLY,
                                            status: 3,
                                            ..CodeDownload::default()
                                        },
                                        None,
                                    )
                                    .unwrap();
                            }
                        }
                    }
                    if dual
                        && ready
                        && ready2
                        && running
                        && complete.len() == nodes.len()
                        && !sent
                        && !abort_before_fid
                    {
                        let receiver = second_data.as_ref().unwrap();
                        if !bad_key {
                            send_fid_for(receiver, 2, (1, points, transients, 1), 200.0, false);
                        }
                        for element in 1..=cycles as u32 {
                            send_fid_for(
                                receiver,
                                if bad_key { 1 } else { 2 },
                                (element, points, transients, 1),
                                100.0,
                                true,
                            );
                        }
                        assert!(receiver.wait_for_acknowledgments(REQUEST_TIMEOUT).unwrap());
                        uploaded2 = cycles as u32 + u32::from(!bad_key);
                        if !bad_key {
                            uploaded = if abort { 1 } else { cycles as u32 };
                            for element in 1..=uploaded {
                                send_fid(&data, element, points, transients, 1);
                            }
                        }
                        sent = true;
                    }
                    if !dual
                        && !streamed
                        && ready
                        && running
                        && complete.len() == nodes.len()
                        && !sent
                        && !abort_before_fid
                    {
                        let uploads = if abort_mid_block {
                            1
                        } else {
                            let blocks = if abort { abort_block } else { elements as u32 };
                            blocks * traces.uploads()
                        };
                        let simulate_trace_updates =
                            fixture_name == "400mr-repdfs.par" && !abort && traces.uploads() > 1;
                        if simulate_trace_updates && uploaded == 0 {
                            for element in 1..=traces.uploads() {
                                send_fid_for(
                                    &data,
                                    1,
                                    (element, points, transients, traces.per_upload),
                                    300.0,
                                    false,
                                );
                            }
                            uploaded = traces.uploads();
                        }
                        let updates = if simulate_trace_updates {
                            traces.uploads()
                        } else {
                            0
                        };
                        let limit = uploads.min(window + credits[0] - updates);
                        for element in uploaded + 1 - updates..=limit {
                            send_fid(&data, element, points, transients, traces.per_upload);
                        }
                        uploaded = updates + limit;
                        sent = limit == uploads;
                    }
                    thread::sleep(POLL);
                }
                panic!(
                    "DDS acquisition simulator timed out: ready={ready}, running={running}, sent={sent}, ended={ended}, client_finished={client_finished}, recipients={recipients:?}, complete={complete:?}"
                );
            });
            let should_abort = |message: &str| {
                abort
                    && if abort_before_fid {
                        message.ends_with("requested DDS APARSER")
                    } else if abort_at_uplink_limit {
                        message.starts_with(&format!("Saved DDR FID {window} "))
                    } else if abort_mid_block {
                        message.starts_with("Received first DDR trace group for FID 1")
                    } else if dual {
                        message.starts_with("Saved DDR pair 1 ")
                    } else {
                        message.starts_with(&format!("Saved DDR FID {abort_block} "))
                    }
            };
            let log = |message: String| {
                eprintln!("{family:?}: {message}");
                if should_abort(&message)
                    || (cancel_before_start && message.starts_with("ddr1 received"))
                {
                    request_abort.store(true, Ordering::Release);
                }
            };
            if !delayed_peer {
                start_peer.send(()).unwrap();
            }
            let result = if let Some(program) = &custom {
                Acquisition {
                    program,
                    folder: destination.path(),
                    cancel: &canceled,
                    log: &log,
                    observe: &|_| {},
                }
                .run(
                    participant(peer_domain, Ipv4Addr::LOCALHOST).unwrap(),
                    family,
                )
            } else if rust_psg {
                use crate::inova::acquisition::{Event, Job, Source};
                let (procpar, edited, decoupling): (&str, &[&str], Option<&str>) =
                    match fixture_name {
                        "400mr-site-edited.par" => (
                            "400mr-s2pul.par",
                            &[
                                "np", "sw", "gain", "sfrq", "dfrq", "tpwr", "dpwr", "pad", "d1",
                                "d2", "p1", "pw", "rof1", "rof2", "alfa",
                            ],
                            None,
                        ),
                        "400mr-s2pul-mixed.par" => (
                            "400mr-s2pul.par",
                            &["d1", "d2", "nt", "pw", "p1", "rof1", "rof2"],
                            None,
                        ),
                        "400mr-cosy-five.par" => (
                            "400mr-cosy-native.par",
                            &[
                                "nt", "bs", "d1", "d2", "ni", "sw1", "cmult", "pw", "rof1", "rof2",
                            ],
                            None,
                        ),
                        "400mr-onepul-spinal.par" => (
                            "400mr-onepul-tppm.par",
                            &[
                                "nt",
                                "bs",
                                "d1",
                                "pwX90",
                                "aX90",
                                "aHspinal",
                                "pwHspinal",
                                "phHspinal",
                                "rd",
                                "ad",
                            ],
                            Some("spinal"),
                        ),
                        _ => (fixture_name, &[], None),
                    };
                let procpar = fixtures.join(procpar).join("procpar");
                let procpar = if profile.is_some() {
                    // VNMR selects its RF profile from the console's current ID.
                    // The same saved file can have an old ID from another console.
                    let archived = crate::fid::apply_numeric_overrides(
                        fs::read(procpar).unwrap(),
                        &BTreeMap::from([("consoleIdNumber".to_owned(), 1.0)]),
                    )
                    .unwrap();
                    let path = synthetic.path().join("procpar");
                    fs::write(&path, archived).unwrap();
                    path
                } else {
                    procpar
                };
                let (procpar, recalled) = if fixture_name == "400mr-cosy-five.par" {
                    let original = fs::read(&procpar).unwrap();
                    let changed = crate::fid::apply_numeric_overrides(
                        original.clone(),
                        &BTreeMap::from([("tpwr".into(), 1000.0)]),
                    )
                    .unwrap();
                    let replacement = synthetic.path().join("changed-procpar");
                    fs::write(&replacement, changed).unwrap();
                    (replacement, Some(Arc::from(original)))
                } else {
                    (procpar, None)
                };
                let job = Job::start(
                    Ipv4Addr::LOCALHOST,
                    family,
                    Source::DdsExperiment(DdsExperiment {
                        procpar,
                        runtime,
                        globals,
                        edits: edited
                            .iter()
                            .map(|&name| (name.to_owned(), saved.number(name).unwrap()))
                            .collect(),
                        decoupling: decoupling.map(str::to_owned),
                        lock_calibration: if fixture_name == "400mr-lock-edited.par" {
                            [
                                ("lockgain", 22.0),
                                ("lockphase", 6.0),
                                ("lockpower", 37.0),
                                ("z0", -825.0),
                            ]
                            .into_iter()
                            .map(|(name, value)| (name.to_owned(), value))
                            .collect()
                        } else {
                            BTreeMap::new()
                        },
                    }),
                    destination.path().into(),
                    recalled,
                );
                loop {
                    match job.progress.recv_timeout(scenario_timeout).unwrap() {
                        Event::Complete(result) => break result,
                        Event::Progress(text) => {
                            if delayed_peer && text.starts_with("Discovering ") {
                                // Start the loopback peer after the external build. On a
                                // workstation the console has independent RTPS sockets.
                                start_peer.send(()).unwrap();
                            }
                            if should_abort(&text) {
                                assert!(job.abort());
                            }
                            log(text);
                        }
                        Event::Status(_) | Event::DdsCompiled(_) => {}
                    }
                }
            } else {
                let program = Program::open(source).unwrap();
                Acquisition {
                    program: &program,
                    folder: destination.path(),
                    cancel: &canceled,
                    log: &log,
                    observe: &|_| {},
                }
                .run(
                    participant(peer_domain, Ipv4Addr::LOCALHOST).unwrap(),
                    family,
                )
            };
            let _ = done.send(());
            let result = result.unwrap();
            if bad_key {
                peer.join().unwrap();
                assert!(
                    result.failed && result.archive.is_none(),
                    "{}",
                    result.message
                );
                assert!(
                    result
                        .message
                        .contains("DDR2 upload carries the wrong receiver key"),
                    "{}",
                    result.message
                );
                continue;
            }
            assert!(!result.failed, "{}", result.message);
            assert!(result.message.contains(if abort || cancel_before_start {
                "canceled"
            } else {
                "complete"
            }));
            peer.join().unwrap();
            if cancel_before_start || abort_before_fid || abort_mid_block {
                assert!(result.archive.is_none());
                continue;
            }
            let dataset = Dataset::open(&result.archive.unwrap()).unwrap();
            if let Some((id, _, _, _)) = profile {
                assert_eq!(
                    dataset.params.number("consoleIdNumber"),
                    Some(f64::from(*id as i16))
                );
            }
            let blocks = if abort_at_uplink_limit {
                u64::from(window)
            } else if abort {
                if dual { 2 } else { u64::from(abort_block) }
            } else {
                elements as u64
            };
            assert_eq!(dataset.header.traces_per_block, u64::from(traces.per_block));
            assert_eq!(
                dataset.header.trace_count(),
                blocks * u64::from(traces.per_block)
            );
            for index in 0..u64::from(traces.per_block) {
                assert_eq!(
                    dataset.trace(index).unwrap().points[0].re,
                    42.0 + index as f32
                );
            }
            assert_eq!(dataset.trace(0).unwrap().transients, transients as i32);
            if states {
                assert_eq!(dataset.params.number("arrayelemts"), Some(2.0));
                assert_eq!(dataset.params.number("arraydim"), Some(elements as f64));
                assert_eq!(dataset.params.values("phase").unwrap(), ["1", "2"]);
                assert_eq!(dataset.params.text("array"), Some("phase"));
                let saved = Parameters::open(&source.join("procpar")).unwrap();
                for name in ["ni", "d2", "sw1"] {
                    assert_eq!(dataset.params.values(name), saved.values(name), "{name}");
                }
                for index in 0..blocks {
                    let trace = dataset.trace(index).unwrap();
                    assert_eq!(trace.points[0].re, 42.0 + index as f32);
                    assert_eq!(trace.transients, transients as i32);
                }
                if late_states_abort {
                    let mut current = dataset.params.clone();
                    for (name, value) in [
                        ("fn", "1024"),
                        ("fn1", "64"),
                        ("rp", "0"),
                        ("lp", "0"),
                        ("rp1", "0"),
                        ("lp1", "0"),
                    ] {
                        current.set(name, value.to_owned());
                    }
                    current.set_active("fn", true);
                    let options = crate::two_d::Options {
                        direct_dc: Some(false),
                        ..Default::default()
                    };
                    if abort {
                        let error = crate::two_d::transform(&dataset, &current, &options)
                            .err()
                            .expect("A partial phase pair must not create a complete spectrum");
                        assert!(error.to_string().contains("complete trace"));
                    } else if fixture_name == "400mr-rf3-rnrf2drx-unequal.par" {
                        // At the shifted DC bin the first point has half
                        // weight on both axes. The eight transients set the
                        // saved DDR scale. A 90° F1 phase exposes the other
                        // component of the States pair.
                        for (phase, expected) in [("0", 3.3125e-6), ("90", -3.390625e-6)] {
                            current.set("rp1", phase.to_owned());
                            let result =
                                crate::two_d::transform(&dataset, &current, &options).unwrap();
                            if phase == "0" {
                                crate::two_d::verify_reference_grid(
                                    &result,
                                    include_bytes!(
                                        "../../tests/fixtures/ddr/rf3-states-original-ft2d.dat"
                                    ),
                                    "400-MR RF3 States synthetic FIDs",
                                    1e-5,
                                );
                            }
                            let dc = result.absorbed(result.f2.count / 2, result.f1.count / 2);
                            assert!((dc - expected).abs() < 1e-10, "F1 phase {phase}: {dc}");
                        }
                    }
                }
            }
            if dual {
                for index in 0..blocks {
                    assert_eq!(
                        dataset.trace(index).unwrap().points[0].re,
                        42.0 + (index / 2) as f32 + (index % 2) as f32 * 100.0
                    );
                }
            }
            if fixture_name.starts_with("400mr-rf3-rnrforgone-") {
                for (name, channel) in [
                    ("chHtppm", "dec"),
                    ("chHspinal", "dec"),
                    ("chYtppm", "dec2"),
                    ("chYspinal", "dec2"),
                ] {
                    assert_eq!(dataset.params.text(name), Some(channel));
                }
            }
            if fixture_name.starts_with("400mr-rf3-redor2") {
                assert_eq!(dataset.params.values("onYxy8").unwrap(), ["1", "2"]);
                if fixture_name.ends_with("-sweep.par") {
                    assert_eq!(dataset.params.text("array"), Some("nYxy8,onYxy8"));
                    assert_eq!(dataset.params.values("nYxy8").unwrap(), ["0", "2"]);
                }
                assert_eq!(dataset.params.text("chHmixtppm"), Some("mix"));
                if fixture_name.contains("tancp") {
                    assert_eq!(dataset.params.text("frHX"), Some("dec"));
                    assert_eq!(dataset.params.text("toHX"), Some("obs"));
                }
            }
            if fixture_name.starts_with("400mr-dual-tancpxyr") {
                for (name, value) in [
                    ("frHX", "dec2"),
                    ("toHX", "obs"),
                    ("chYramp", "dec"),
                    ("chHtppm", "dec2"),
                    ("chHspinal", "dec2"),
                    ("pYramp", "du"),
                ] {
                    assert_eq!(dataset.params.text(name), Some(value));
                }
                assert_eq!(dataset.params.number("tYramp"), Some(237.13));
                assert_eq!(dataset.params.number("arraydim"), Some(elements as f64));
                assert_eq!(
                    dataset.params.number("acqcycles"),
                    Some(f64::from(elements / 2))
                );
            }
            if edited_s2pul {
                assert_eq!(dataset.params.number("nt"), Some(24.0));
                assert_eq!(dataset.params.number("p1"), Some(10.0));
                let log = fs::read_dir(destination.path().join("logs"))
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                assert!(
                    fs::read_to_string(log)
                        .unwrap()
                        .contains(&format!("Compiled {} s2pul", family.label()))
                );
            }
            if matches!(fixture_name, "400mr-wiselgcp2d.par" | "400mr-lgcp2d.par") {
                assert_eq!(dataset.params.number("d2acqret"), Some(0.000185));
                assert_eq!(dataset.params.number("d2dwret"), Some(0.000083));
            }
            if matches!(
                fixture_name,
                "400mr-wpmlg2d.par" | "400mr-wpmlg2d-offset.par"
            ) {
                let duration = if fixture_name == "400mr-wpmlg2d.par" {
                    0.000202
                } else {
                    0.000167
                };
                assert_eq!(dataset.params.number("d2acqret"), Some(duration));
                assert_eq!(dataset.params.number("d2dwret"), Some(0.000083));
            }
            if fixture_name == "400mr-exsy-spinal.par" {
                assert_eq!(dataset.params.number("d2acqret"), Some(0.000889));
                assert_eq!(dataset.params.number("d2dwret"), Some(0.000444));
            }
            if matches!(
                fixture_name,
                "400mr-tancpxt1.par"
                    | "400mr-tancpht1.par"
                    | "400mr-twopul.par"
                    | "400mr-satrec1d.par"
            ) {
                assert_eq!(dataset.params.values("d2"), saved.values("d2"));
            }
            if matches!(
                fixture_name,
                "400mr-onepult1rho.par" | "400mr-tancpxt1rho.par" | "400mr-tancpht1rho.par"
            ) {
                assert_eq!(dataset.params.values("tlock"), saved.values("tlock"));
            }
            if fixture_name == "400mr-onepulhrr.par" {
                assert_eq!(dataset.params.number("tHrrret"), Some(9999.0));
            }
            if !dual && !abort && elements >= 3 {
                assert_eq!(dataset.trace(2).unwrap().points[0].re, 44.0);
            }
            if fixture_name == "400mr-rf3-pboxonepul-spinal-widths.par" {
                assert_eq!(dataset.params.number("arrayelemts"), Some(1.0));
                assert_eq!(dataset.params.text("array"), Some("pwAsft3"));
                assert_eq!(dataset.params.values("pwAsft3"), saved.values("pwAsft3"));
                for index in 0..blocks {
                    let trace = dataset.trace(index).unwrap();
                    assert_eq!(trace.points[0].re, 42.0 + index as f32);
                    assert_eq!(trace.transients, transients as i32);
                }
            }
            if fixture_name.starts_with("400mr-rf3-rnrforg2d-") {
                let [extent, dwell] = if fixture_name.ends_with("-constant.par") {
                    [118e-6, 100e-6]
                } else {
                    [189e-6, 73e-6]
                };
                assert_eq!(dataset.params.number("d2acqret"), Some(extent));
                assert_eq!(dataset.params.number("d2dwret"), Some(dwell));
                assert_eq!(dataset.params.values("phase"), saved.values("phase"));
                assert_eq!(dataset.params.number("d2"), saved.number("d2"));
                assert_eq!(dataset.params.text("frYX"), Some("dec2"));
                assert_eq!(dataset.params.text("toYX"), Some("obs"));
            }
            if fixture_name.starts_with("400mr-rf3-rnrforgcp-") {
                for (name, channel) in [
                    ("frHX", "dec"),
                    ("toHX", "obs"),
                    ("chHtppm", "dec"),
                    ("chHspinal", "dec"),
                    ("chYtppm", "dec2"),
                    ("chYspinal", "dec2"),
                ] {
                    assert_eq!(dataset.params.text(name), Some(channel), "{name}");
                    assert_eq!(dataset.params.group(name), Some(2), "{name}");
                }
                for name in ["shHX", "aXhx", "aHhx", "dHX", "bHX", "tHX"] {
                    assert_eq!(dataset.params.values(name), saved.values(name), "{name}");
                }
            }
            if fixture_name.starts_with("400mr-rf3-rnrfdseq3-") {
                for name in [
                    "Yseq",
                    "aYtppm",
                    "pwYtppm",
                    "phYtppm",
                    "aYspinal",
                    "pwYspinal",
                    "phYspinal",
                    "rnstop",
                ] {
                    assert_eq!(dataset.params.values(name), saved.values(name), "{name}");
                }
            }
            if volume {
                for name in ["ni", "ni2", "d2", "d3", "sw1", "sw2"] {
                    assert_eq!(dataset.params.number(name), saved.number(name), "{name}");
                }
                assert_eq!(dataset.params.values("phase2"), saved.values("phase2"));
                let explicit_axes = if saved.text("array") == Some("phase,phase2") {
                    2
                } else {
                    0
                };
                let indirect_axes = ["ni", "ni2"]
                    .iter()
                    .filter(|name| saved.number(name).is_some_and(|value| value > 1.0))
                    .count();
                assert_eq!(
                    dataset.params.number("arrayelemts"),
                    Some((explicit_axes + indirect_axes) as f64)
                );

                if saved.number("ni2") == Some(3.0) {
                    assert_eq!(dataset.params.number("d2acqret"), Some(70e-6));
                    assert_eq!(dataset.params.number("d3acqret"), Some(85e-6));
                    assert_eq!(dataset.params.number("d3dwret"), Some(80e-6));
                }
                assert_eq!(
                    dataset.trace(blocks - 1).unwrap().points[0].re,
                    41.0 + blocks as f32
                );
            }
            if !volume && !abort && saved.number("ni").unwrap_or_default() >= 2.0 {
                let mut params = dataset.params.clone();
                let mut selectors = vec![None];
                if fixture_name.starts_with("400mr-dual-hetcorxyr-") {
                    // The verified receiver coefficients pick X or Y from the
                    // four FIDs per States increment. Keep this combined
                    // loopback test small; full grids have separate oracles.
                    params.set("fn", "1024".into());
                    params.set("fn1", "16".into());
                    selectors = vec![
                        Some([
                            1., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 1., 0., 0., 0.,
                        ]),
                        Some([
                            0., 0., 1., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., 1., 0.,
                        ]),
                    ];
                }
                for coefficients in selectors {
                    let spectrum = crate::two_d::transform(
                        &dataset,
                        &params,
                        &crate::two_d::Options {
                            weighted: true,
                            archive_coefficients: true,
                            four_trace_coefficients: coefficients,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                    assert!(spectrum.f1.count >= 3);
                    assert!(spectrum.f2.count >= 64);
                }
            }
        }
        assert!(tested > 0, "No DDS simulator case matched {selection:?}");
        if has_compiler && selection.is_none() && shard.is_none() {
            let expected = profiles
                .iter()
                .filter(|(id, _, fixture, _)| id.uses_icat() && fixture.contains("-host"))
                .count()
                * 2;
            assert!(
                icat_host_cases > 0,
                "No iCAT custom C PSG simulator case executed"
            );
            assert_eq!(icat_host_cases, expected);
        }
        eprintln!("iCAT custom C PSG simulator cases executed: {icat_host_cases}");
    }

    #[test]
    fn ddr_refuses_a_bundle_with_edited_acquisition_metadata() {
        let folder = tempfile::tempdir().unwrap();
        fixture(folder.path());
        let path = folder.path().join("procpar");
        let mut params = fs::read_to_string(&path).unwrap();
        params = params.replacen("\n1 8\n", "\n1 16\n", 1);
        fs::write(path, params).unwrap();
        let error = match Program::open(folder.path()) {
            Ok(_) => panic!("DDR accepted procpar edited after compilation"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("disagrees"));
    }

    #[test]
    fn ddr_crc_matches_original_unfinalized_register() {
        assert_eq!(crc32(b"123456789"), 0x340b_c6d9);
    }
}
