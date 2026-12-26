// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::solids::Onepul;
// Generate the resident A-code records from the VNMR parameter trees.
// No compiler executable or previously compiled acquisition runs here.
use super::{
    CLOCK, CONTROLLERS, ConsoleId, DURATION, ENDOFSCAN, Element, Event, Fifo, ID2, ID3, IFZERO,
    INITSCAN, NEXTCODESET, NEXTSCAN, Patterns, Program, RTINIT, Record, Scan, Sequence,
    acquisition_timeout, apply_numeric_overrides, apply_scalar_overrides, emit_rf_pulse,
    pattern::Decoupling,
    read,
    startup::{Startup, sync},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path, time::Duration};

pub(in crate::ddr::acquisition) struct PreparedExperiment {
    bytes: Vec<u8>,
    params: Parameters,
    sequence: Sequence,
    current_edits: crate::psg::custom::AcquisitionEdits,
}

impl Program {
    #[cfg(test)]
    pub(in crate::ddr::acquisition) fn from_mr_site(
        procpar: &Path,
        runtime: &Path,
        globals: &Path,
        edits: &BTreeMap<String, f64>,
        decoupling: Option<&str>,
    ) -> Result<Self> {
        Self::from_dds_site(
            procpar,
            runtime,
            globals,
            edits,
            decoupling,
            ConsoleId::Mr,
            &BTreeMap::new(),
        )
    }

    pub(in crate::ddr::acquisition) fn from_dds_site(
        procpar: &Path,
        runtime: &Path,
        globals: &Path,
        edits: &BTreeMap<String, f64>,
        decoupling: Option<&str>,
        console_id: ConsoleId,
        lock_calibration: &BTreeMap<String, f64>,
    ) -> Result<Self> {
        let prepared = Self::prepare_dds_site(procpar, runtime, edits, decoupling)?;
        Self::compile_dds_site(prepared, runtime, globals, console_id, lock_calibration)
    }

    pub(in crate::ddr::acquisition) fn prepare_dds_site(
        procpar: &Path,
        runtime: &Path,
        edits: &BTreeMap<String, f64>,
        decoupling: Option<&str>,
    ) -> Result<PreparedExperiment> {
        let bytes = read(procpar, 8 * 1024 * 1024)?;
        let mut bytes =
            apply_scalar_overrides(bytes, edits, decoupling.map(|mode| ("Hseq", mode)))?;
        let mut params = Parameters::load_bytes(&bytes)?;
        // VNMR go resets the saved FID counters for a new acquisition.
        let mut changes: BTreeMap<_, _> = ["ct", "celem"]
            .into_iter()
            .filter(|name| params.values(name).is_some() && params.number(name) != Some(0.0))
            .map(|name| (name.to_owned(), 0.0))
            .collect();
        if edits.contains_key("np")
            || edits.contains_key("sw")
            || params.text("seqfil") == Some("phtran")
        {
            let points = params.number("np").context("Missing 400-MR np")?;
            let sweep = params.number("sw").context("Missing 400-MR sw")?;
            ensure!(
                points > 0.0 && sweep > 0.0,
                "400-MR np and sw must be positive"
            );
            changes.insert("at".to_owned(), points / (2.0 * sweep));
        }
        if matches!(
            params.text("seqfil"),
            Some("onepulHrr" | "onepulhrr" | "idHetcor" | "idInept")
        ) {
            let half = super::solids::rotary_duration(&params)?;
            let reported = (2.0 * half * 1e12).round() / 1e6;
            if params.values("tHrrret").is_none() {
                bytes.extend_from_slice(b"\ntHrrret 1 1 1000000 0 0 2 1 0 1 64\n1 0\n0\n");
            }
            changes.insert("tHrrret".to_owned(), reported);
        }
        let alias = match params.text("seqfil") {
            Some("mqmas3qdfsspltse2d" | "mqmas3qdfs2spltse2d") => params.number("pwXdfs"),
            Some("mqmas3qfamspltse2d" | "mqmas3qfam2spltse2d") => params.number("pwXfam1"),
            _ => None,
        };
        if let Some(width) = alias.filter(|_| params.values("pw2Xmqmas").is_some()) {
            changes.insert("pw2Xmqmas".to_owned(), width);
        }
        if !changes.is_empty() {
            bytes = apply_numeric_overrides(bytes, &changes)?;
            params = Parameters::load_bytes(&bytes)?;
        }
        ensure!(
            params.text("seqfil") != Some("redor1onepul")
                || params.text("Hmixseq") != Some("spinal")
                || params.number("nXYxy8") == Some(0.0)
                || params.number("aHmixspinal") == Some(0.0)
                || params.text("chHmixspinal") == Some("dec"),
            "400-MR redor1onepul requires saved SPINAL mixing on logical dec"
        );
        ensure!(
            params.text("seqfil") != Some("dcptan3dspc5") || params.text("chXspc5") == Some("obs"),
            "400-MR volume SPC5 requires the saved recoupling channel chXspc5='obs'"
        );
        if matches!(
            params.text("seqfil"),
            Some(
                "trapdorycpx"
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
            .is_some_and(super::indirect_volume::is_volume_contact)
        {
            // The stock sequence sets these before copying acquisition parameters
            // to PROCESSED. The archive must identify the channels actually used.
            let mut channels = vec![("chHtppm", "dec"), ("chHspinal", "dec")];
            if params.text("seqfil").is_some_and(|name| {
                name == "dcptan" || super::indirect_volume::is_volume_contact(name)
            }) {
                channels.extend([
                    ("frHY", "dec"),
                    ("toHY", "dec2"),
                    ("frYX", "dec2"),
                    ("toYX", "obs"),
                ]);
            } else if matches!(params.text("seqfil"), Some("jmasnca2d" | "jmasnco2d")) {
                channels.extend([
                    ("frHY", "dec"),
                    ("toHY", "dec2"),
                    ("chXshca", "obs"),
                    ("chXshco", "obs"),
                    ("chYsh", "dec2"),
                    ("chHmixtppm", "dec"),
                    ("chHmixspinal", "dec"),
                ]);
            } else if params.text("seqfil") == Some("fsredor") {
                channels.extend([
                    ("frHX", "dec"),
                    ("toHX", "obs"),
                    ("chRtppm", "dec"),
                    ("chRspinal", "dec"),
                ]);
            } else if matches!(
                params.text("seqfil"),
                Some("trapdorycpx" | "redor1tancp" | "redor2tancp")
            ) {
                channels.extend([("frHX", "dec"), ("toHX", "obs")]);
            } else if matches!(
                params.text("seqfil"),
                Some("ineptxyonepul" | "ineptxyrefonepul" | "ineptxytancp" | "ineptxyreftancp")
            ) {
                channels.extend([
                    ("ch1YXinept", "dec2"),
                    ("ch2YXinept", "obs"),
                    ("chHmixtppm", "dec"),
                    ("chHmixspinal", "dec"),
                ]);
            }
            if matches!(
                params.text("seqfil"),
                Some("ineptxytancp" | "ineptxyreftancp")
            ) {
                channels.extend([("frHY", "dec"), ("toHY", "dec2")]);
            }
            match params.text("seqfil") {
                Some("redor1onepul") => {
                    channels.extend([("chHmixtppm", "dec"), ("chHmixspinal", "dec")])
                }
                Some("redor1tancp" | "redor2onepul" | "redor2tancp") => {
                    channels.extend([("chHmixtppm", "mix"), ("chHmixspinal", "mix")])
                }
                _ => {}
            }
            for (name, channel) in channels {
                if params.text(name) != Some(channel) {
                    bytes = apply_scalar_overrides(bytes, &BTreeMap::new(), Some((name, channel)))?;
                }
            }
            params = Parameters::load_bytes(&bytes)?;
        }
        if matches!(
            params.text("seqfil"),
            Some("onepulxyr" | "tancpxyr" | "hetcorlgcp2dxyr")
        ) {
            let mut channels = vec![("chHtppm", "dec2"), ("chHspinal", "dec2")];
            if matches!(params.text("seqfil"), Some("tancpxyr" | "hetcorlgcp2dxyr")) {
                channels.extend([("frHX", "dec2"), ("toHX", "obs"), ("chYramp", "dec")]);
                let duration = params
                    .number("tHX")
                    .context("Missing paired HX contact time")?;
                bytes = apply_numeric_overrides(
                    bytes,
                    &BTreeMap::from([("tYramp".to_owned(), duration)]),
                )?;
            }
            if params.text("seqfil") == Some("hetcorlgcp2dxyr") {
                channels.extend([("chHfslg", "dec"), ("chHtilt", "dec")]);
            }
            for (name, channel) in channels {
                if params.text(name) != Some(channel) {
                    bytes = apply_scalar_overrides(bytes, &BTreeMap::new(), Some((name, channel)))?;
                }
            }
            params = Parameters::load_bytes(&bytes)?;
        }
        let mut current_edits = crate::psg::custom::AcquisitionEdits::new();
        if params.text("rfchannel") == Some("123")
            && matches!(
                params.text("seqfil"),
                Some("onepuldec2" | "tancpxdec2" | "decorcptan2d")
            )
        {
            let mut channels = vec![
                ("chHtppm", "dec"),
                ("chHspinal", "dec"),
                ("chYtppm", "dec2"),
                ("chYspinal", "dec2"),
            ];
            if params.text("seqfil") == Some("decorcptan2d") {
                channels.extend([("frYX", "dec2"), ("toYX", "obs")]);
            } else if params.text("seqfil") == Some("tancpxdec2") {
                channels.extend([("frHX", "dec"), ("toHX", "obs")]);
            }
            for (name, channel) in channels {
                current_edits.insert(name, crate::psg::custom::AcquisitionValue::Channel(channel));
                if params.text(name) != Some(channel) {
                    bytes = apply_scalar_overrides(bytes, &BTreeMap::new(), Some((name, channel)))?;
                }
            }
            params = Parameters::load_bytes(&bytes)?;
        }
        if params.text("seqfil") == Some("pboxonepul") {
            for name in ["chHtppm", "chHspinal"] {
                if params.values(name).is_some() {
                    current_edits
                        .insert(name, crate::psg::custom::AcquisitionValue::Channel("dec"));
                }
            }
            bytes = apply_psg_acquisition_edits(bytes, &current_edits)?;
            params = Parameters::load_bytes(&bytes)?;
        }
        let sequence = Sequence::open(&params, runtime)?;
        Ok(PreparedExperiment {
            bytes,
            params,
            sequence,
            current_edits,
        })
    }

    pub(in crate::ddr::acquisition) fn compile_dds_site(
        prepared: PreparedExperiment,
        runtime: &Path,
        globals: &Path,
        console_id: ConsoleId,
        lock_calibration: &BTreeMap<String, f64>,
    ) -> Result<Self> {
        let PreparedExperiment {
            mut bytes,
            mut params,
            sequence,
            mut current_edits,
        } = prepared;
        if params.values("consoleIdNumber").is_some() {
            bytes = apply_numeric_overrides(
                bytes,
                &BTreeMap::from([("consoleIdNumber".to_owned(), f64::from(console_id as i16))]),
            )?;
            params = Parameters::load_bytes(&bytes)?;
        }
        ensure!(
            !console_id.uses_icat()
                || matches!(sequence, Sequence::Custom(_))
                || matches!(
                    params
                        .text("seqfil")
                        .map(str::to_ascii_lowercase)
                        .as_deref(),
                    Some(
                        "s2pul"
                            | "cosy"
                            | "onepul"
                            | "tancpx"
                            | "exsy2d"
                            | "ghsqcad"
                            | "mqmas3qdfsspltse2d"
                            | "stmas2d"
                            | "gdqcosy"
                            | "noesy"
                            | "roesy"
                            | "tocsy"
                            | "ztocsy"
                            | "ghsqc"
                            | "ghmbc"
                            | "hmqc"
                            | "homo2dj"
                            | "hetero2dj"
                            | "dqcosy"
                            | "hsqc"
                            | "gcosy"
                            | "ghmbcad"
                            | "ghmqc"
                            | "hahnecho1d"
                            | "onepuldpth"
                            | "onepultoss"
                            | "ssecho1d"
                            | "tancpxecho"
                            | "twopul"
                    )
                ),
            "Native iCAT acquisition for console ID {} does not yet support this sequence. A matching compiled bundle is required.",
            console_id as i16
        );
        let low_band_rf_events = sequence.allows_low_band_rf_events()
            && params.text("tn").is_some_and(|nucleus| {
                nucleus == "C13" || super::startup::quadrupolar_frequency(nucleus).is_some()
            });
        let quadrupolar = sequence.is_quadrupolar(&params) || low_band_rf_events;
        let mut site_globals = Parameters::open(globals)
            .with_context(|| format!("Read the 400-MR VNMR globals at {}", globals.display()))?;
        for (name, value) in lock_calibration {
            ensure!(
                matches!(name.as_str(), "lockpower" | "lockgain" | "lockphase" | "z0"),
                "Unexpected DDS lock calibration {name}"
            );
            site_globals.set(name, value.to_string());
        }
        let startup = Startup::read(
            &params,
            runtime,
            &site_globals,
            sequence.allows_status_decoupling(),
            quadrupolar,
            sequence.allows_custom_adc(),
            console_id,
        )?;
        let nucleus = params
            .text("tn")
            .context("Missing 400-MR observe nucleus")?;
        ensure!(
            ((sequence.is_solid() || low_band_rf_events)
                && (nucleus == "C13"
                    || quadrupolar && super::startup::quadrupolar_frequency(nucleus).is_some())
                && startup.is_shared_rf())
                || (super::solids::inverse_trapdor(&params) && !startup.is_shared_rf())
                || (super::solids::proton_homodecoupling(&params) && !startup.is_shared_rf())
                || (params
                    .text("seqfil")
                    .is_some_and(|name| super::solids::TUNING_NAMES.contains(&name))
                    && nucleus == "H1"
                    && params.text("dn") == Some("C13")
                    && !startup.is_shared_rf())
                || (!sequence.is_solid() && nucleus == "H1"),
            "400-MR observe and decoupler nuclei do not match the supported RF profile for this sequence"
        );
        let count = sequence.count();
        let receivers = if startup.is_paired() { 2 } else { 1 };
        let archive_blocks = count * u32::from(receivers);
        let phases = sequence.phases();
        let volume = sequence.volume();
        let native_yx_timing = sequence
            .solid_indirect_timing()
            .filter(|_| params.text("seqfil") == Some("decorcptan2d"))
            .into_iter()
            .flat_map(|timing| ["d2acqret", "d2dwret"].into_iter().zip(timing))
            .filter(|(name, _)| params.values(name).is_some())
            .map(|(name, seconds)| {
                (
                    name,
                    crate::psg::custom::AcquisitionValue::IndirectTime(seconds),
                )
            })
            .collect::<crate::psg::custom::AcquisitionEdits>();
        if count > 1
            || startup.is_paired()
            || sequence.solid_indirect_timing().is_some()
            || volume.is_some()
        {
            let array = [
                ("arraydim", f64::from(archive_blocks)),
                ("acqcycles", f64::from(count)),
            ];
            let indirect = sequence
                .solid_indirect_timing()
                .into_iter()
                .flat_map(|timing| ["d2acqret", "d2dwret"].into_iter().zip(timing));
            let mut changes = BTreeMap::new();
            let indirect_volume = volume.into_iter().flat_map(|plan| {
                ["d2acqret", "d2dwret", "d3acqret", "d3dwret"]
                    .into_iter()
                    .zip(plan.archived_timing())
            });
            let axes = sequence
                .archived_array_elements()
                .map(|count| ("arrayelemts", f64::from(count)));
            for (name, value) in array
                .into_iter()
                .chain(indirect)
                .chain(indirect_volume)
                .chain(axes)
            {
                if params.values(name).is_some() {
                    changes.insert(name.to_owned(), value);
                } else {
                    let header = if matches!(name, "arraydim" | "acqcycles") {
                        "7 1 32767 1 1 2 1 0 1 64"
                    } else if name == "arrayelemts" {
                        "1 1 32767 0 1 2 1 0 1 64"
                    } else {
                        "3 1 8192 0 0.000001 2 1 0 1 64"
                    };
                    bytes
                        .extend_from_slice(format!("\n{name} {header}\n1 {value}\n0\n").as_bytes());
                }
            }
            bytes = apply_numeric_overrides(bytes, &changes)?;
            params = Parameters::load_bytes(&bytes)?;
        } else {
            ensure!(
                params.number("ni").unwrap_or_default() <= 1.0
                    && params.number("arraydim").unwrap_or(1.0) == 1.0
                    && params.text("array").is_none_or(str::is_empty),
                "This native 400-MR sequence accepts a single unarrayed experiment"
            );
        }
        let scan = Scan::from_parameters(&params, console_id)?;
        if startup.is_paired() {
            Self::validate_paired_layout(&params, archive_blocks, scan.nt, 4)?;
        }
        let mut patterns = Patterns::default();
        let transmitters = startup.channels.len();
        if matches!(sequence, Sequence::Custom(_)) && params.values("consoleIdNumber").is_none() {
            // go.c creates this CURRENT parameter for PSG and removes it after
            // the handoff. A saved experiment need not contain it.
            params.set("consoleIdNumber", (console_id as i16).to_string());
        }
        let super::sequence::CompiledElements {
            elements,
            mut archive_edits,
            current_edits: mut custom_current,
        } = sequence.elements(
            &params,
            scan,
            runtime,
            &mut patterns,
            transmitters,
            console_id,
        )?;
        if transmitters == 3 && matches!(sequence, Sequence::Custom(_)) {
            super::power::check_custom_rf3(
                &params,
                &site_globals,
                &startup,
                scan,
                &elements,
                &patterns,
            )?;
        }
        // NVPSG keeps the requested step across generated elements. Each
        // element's selector remains an ordered firmware instruction.
        let mut step = 1.0;
        let phase_steps = elements
            .iter()
            .map(|element| {
                for event in &element.events {
                    if let Event::ReceiverStep(requested) = event {
                        step = *requested;
                    }
                }
                step
            })
            .collect::<Vec<_>>();
        if sequence.checks_cosy_thermal_load() {
            super::power::check_cosy(&params, &site_globals, &startup, scan, &elements, &patterns)?;
        }
        if startup.channels.len() == 3 && elements.iter().any(|element| element.solid.is_some()) {
            super::power::check_three_channel_solids(
                &params,
                &site_globals,
                &startup,
                scan,
                &elements,
            )?;
        }
        if startup.channels.len() == 3 && params.text("seqfil") == Some("pboxonepul") {
            super::power::check_pbox_rf3(&params, &site_globals, &startup, scan, &elements)?;
        }
        if sequence.allows_custom_adc() && params.is_active("rof3") {
            ensure!(
                elements.iter().all(Element::uses_adc_windows),
                "Custom 400-MR rof3 requires a validated ADC acquisition window in every element"
            );
        }
        ensure!(
            startup.rectangular_gradient || !elements.iter().any(Element::uses_gradient),
            "400-MR rectangular gradients require enabled PFG output and no shaping or gradient alternation"
        );
        ensure!(
            startup.mas_spinner || !elements.iter().any(Element::uses_rotor_sync),
            "400-MR rotorsync requires spintype='mas' in the configured VNMR globals"
        );
        let mut waveforms = patterns.into_records();
        let mut initial_phase = elements
            .iter()
            .flat_map(|element| element.initial_phase.iter().copied())
            .collect::<Vec<_>>();
        let sets_indirect = sequence.sets_indirect_counter();
        let manual_d2 = sequence.manual_d2_axis();
        let (increments, stride) =
            manual_d2.unwrap_or_else(|| (if sets_indirect { count / phases } else { 1 }, phases));
        let increments = if let Some(volume) = volume {
            let [d2, d3] = volume.increments();
            initial_phase.push((ID3 as usize, d3 - 1));
            d2
        } else {
            increments
        };
        let low_core = startup.low_core(scan, increments, &initial_phase);
        ensure!(
            (params.text("dn") == Some("C13") && !startup.is_shared_rf())
                || (low_band_rf_events && startup.is_shared_rf())
                || !elements.iter().any(Element::needs_rf2),
            "Native 400-MR RF2 requires the validated H1/C13 or low-band observe/H1 channel mapping"
        );
        let mut controllers = BTreeMap::new();
        let mut used = 0;
        let third_rf = (startup.channels.len() == 3).then_some("rf3");
        let second_ddr = startup.is_paired().then_some("ddr2");
        for node in CONTROLLERS.into_iter().chain(third_rf).chain(second_ddr) {
            let mut records = vec![
                low_core.clone(),
                startup.initialize(node, scan, archive_blocks)?,
            ];
            if let Some(index) = rf_channel(node) {
                records.append(&mut waveforms[index]);
            }
            if let Some(solid) = &elements[0].solid {
                solid.preparation_patterns(node, &mut records);
                if node == "rf2" {
                    records.extend(solid.pattern());
                }
                solid.order_patterns(&mut records[2..]);
            }
            let mut active = if params
                .text("seqfil")
                .is_some_and(|name| super::solids::TUNING_NAMES.contains(&name))
            {
                0
            } else {
                2
            };
            let mut gradient_used = false;
            let mut rf3_blank = true;
            for (index, element) in elements.iter().enumerate() {
                let number = index as u32 + 1;
                let [indirect, indirect3] = if let Some(plan) = volume {
                    plan.element(number - 1).counters
                } else {
                    let indirect = ((manual_d2.is_some() || sets_indirect && count > 1)
                        && (number - 1).is_multiple_of(stride))
                    .then_some((number - 1) / stride % increments);
                    [indirect, None]
                };
                gradient_used |= element.uses_gradient();
                if element.activates_gradient() {
                    active |= 0x200;
                }
                if element.solid.as_ref().is_some_and(Onepul::uses_decoupler)
                    || element.uses_decoupler()
                {
                    active |= 4;
                }
                if element
                    .solid
                    .as_ref()
                    .is_some_and(Onepul::uses_third_transmitter)
                    || element.uses_third_transmitter()
                {
                    active |= 8;
                }
                let words = scan_words(
                    &startup,
                    node,
                    scan,
                    ScanIndex {
                        number,
                        count,
                        indirect,
                        indirect3,
                        active,
                        gradient_used,
                        receiver_step: phase_steps[index],
                        rf3_blank,
                    },
                    element,
                )
                .with_context(|| format!("Compile 400-MR controller {node}, FID {number}"))?;
                records.push(Record::from_words(2, number, words));
                if node == "rf3"
                    && let Some(blank) = element.events.iter().rev().find_map(|event| match event {
                        Event::AmplifierBlank { channel: 2, blank } => Some(*blank),
                        _ => None,
                    })
                {
                    rf3_blank = blank;
                }
            }
            used += records
                .iter()
                .map(|record| record.bytes.len())
                .sum::<usize>();
            ensure!(
                used <= super::super::MAX_ASSET,
                "400-MR controller code exceeds the download size limit"
            );
            controllers.insert(node.to_owned(), records);
        }
        if let Some(at) = elements[0]
            .solid
            .as_ref()
            .and_then(Onepul::tuning_reported_at)
        {
            bytes = apply_numeric_overrides(bytes, &BTreeMap::from([("at".to_owned(), at)]))?;
        }
        let scan_time = elements
            .iter()
            .map(|element| {
                if let Some(solid) = &element.solid {
                    solid.seconds() + startup.receiver.acquire as f64 / CLOCK
                } else {
                    let implicit = if element.has_explicit_acquisition() {
                        0
                    } else {
                        startup.receiver.acquire + startup.receiver.alfa
                    };
                    element.events.iter().map(Event::seconds).sum::<f64>() + implicit as f64 / CLOCK
                }
            })
            .sum::<f64>();
        let timeout = Duration::from_secs_f64(
            (120.0 + f64::from(scan.nt) * scan_time).clamp(120.0, 86_400.0),
        )
        .max(acquisition_timeout(&params, scan.nt));
        archive_edits.extend(&native_yx_timing);
        custom_current.extend(native_yx_timing);
        normalize_psg_indirect_times(&mut archive_edits, &params, &startup.system)?;
        normalize_psg_indirect_times(&mut custom_current, &params, &startup.system)?;
        if custom_current != archive_edits {
            apply_psg_acquisition_edits(bytes.clone(), &custom_current)?;
        }
        bytes = apply_psg_acquisition_edits(bytes, &archive_edits)?;
        current_edits.extend(custom_current);
        Ok(Self {
            console_id: Some(console_id),
            procpar: bytes,
            current_edits,
            points: startup.points,
            width: 4,
            elements: archive_blocks,
            receivers,
            scans: scan.nt,
            traces: startup.receiver.traces,
            receiver_mode: 0x00c9,
            timeout,
            controllers,
        })
    }
}

struct ScanIndex {
    number: u32,
    count: u32,
    indirect: Option<u32>,
    indirect3: Option<u32>,
    active: u32,
    gradient_used: bool,
    receiver_step: f64,
    rf3_blank: bool,
}

fn scan_words(
    startup: &Startup,
    node: &str,
    scan: Scan,
    ScanIndex {
        number,
        count,
        indirect,
        indirect3,
        active,
        gradient_used,
        receiver_step,
        rf3_blank,
    }: ScanIndex,
    element: &Element,
) -> Result<Vec<u32>> {
    const ENDIFZERO: u32 = 0xacd0_0089;
    const END_PARSE: u32 = 0xacd0_00cc;
    let mut fifo = Fifo::default();
    if let Some(increment) = indirect3 {
        fifo.code.extend([RTINIT, increment, ID3]);
    }
    if let Some(increment) = indirect {
        fifo.code.extend([RTINIT, increment, ID2]);
    }
    if number == 1 {
        fifo.code.extend(sync(node));
    }
    fifo.code.extend([
        INITSCAN,
        startup.points,
        scan.nt,
        0,
        scan.block(),
        scan.phase_cycle,
        RTINIT,
        0,
        22,
        RTINIT,
        0,
        22,
        RTINIT,
        0,
        9,
        RTINIT,
        0,
        15,
    ]);
    let rf = match node {
        "rf1" => Some((&startup.channels[0], 0x0802_9000)),
        "rf2" => Some((&startup.channels[1], 0x0802_8000)),
        "rf3" => Some((
            &startup.channels[2],
            if startup.is_paired() {
                0x0802_9000
            } else {
                0x0802_8000
            },
        )),
        _ => None,
    };
    if node != "lock1" {
        if let Some((channel, _)) = rf {
            channel.increment(&mut fifo);
        } else {
            if node == "master1" {
                fifo.pending.push(0x0800_0000);
            }
            fifo.delay(324);
        }
        fifo.flush();
        let mut pad = Fifo::default();
        if number == 1 {
            pad.delay(startup.pad);
        }
        pad.flush();
        let skip = pad.code.len() as u32;
        fifo.code.extend([IFZERO, 5, 0, skip, skip]);
        fifo.code.extend(pad.code);
        fifo.code.extend([ENDIFZERO, 5]);
    }
    fifo.code
        .extend([NEXTSCAN, startup.points, scan.nt, 0, scan.block(), number]);
    let mut final_gate = rf.map(|(_, gate)| gate);
    if let Some(solid) = &element.solid {
        fifo.code
            .extend(solid.native_instructions(node, startup, number)?);
    } else {
        if node == "rf1" && startup.is_shared_rf() {
            fifo.pending.push(0x0802_9029);
        }
        if !element.phase_code.is_empty() {
            emit_phase_code(&mut fifo, &element.phase_code);
        }
        let (acquiring_with_rf, pulse_gate) = scan_events(
            startup,
            node,
            &mut fifo,
            element,
            scan.nt,
            number,
            receiver_step,
            rf3_blank,
        )?;
        if (node == "rf3" && !startup.is_paired())
            || !acquiring_with_rf && (node == "rf2" || element.has_explicit_acquisition())
        {
            final_gate = pulse_gate;
        }
        if node != "lock1" {
            match node {
                _ if element.has_explicit_acquisition() => {}
                "rf1" => {
                    fifo.pending.extend([0x0802_f000, 0x0801_0000]);
                    fifo.delay(startup.receiver.acquire + startup.receiver.alfa);
                    fifo.pending.push(0x0801_0010);
                }
                "ddr1" => startup.receiver.sample_with_phase_step(
                    &mut fifo,
                    number,
                    startup.receiver.alfa,
                    false,
                    receiver_step,
                ),
                _ if !acquiring_with_rf => {
                    fifo.delay(startup.receiver.acquire + startup.receiver.alfa)
                }
                _ => {}
            }
            if gradient_used {
                if node == "pfg1" {
                    set_gradient(&mut fifo, 0);
                }
                fifo.delay(320);
            }
        }
        fifo.flush();
    }
    fifo.code.extend([
        ENDOFSCAN,
        0,
        scan.nt,
        scan.block(),
        0,
        if startup.channels.len() == 3 {
            0x20e
        } else {
            0x206
        },
        if startup.is_paired() { 6 } else { 2 },
        active,
        if startup.is_paired() { 2 } else { 0 },
    ]);
    if number < count {
        fifo.code.push(NEXTCODESET);
    } else {
        if node != "lock1" {
            if let Some(((channel, _), mut gate)) = rf.zip(final_gate) {
                if let Some(solid) = &element.solid {
                    gate = solid.final_rf_gate(node, gate);
                }
                fifo.pending.extend([
                    0x0800_6000,
                    0x1000_0000,
                    0x1800_ffff,
                    gate,
                    channel.default_gate(),
                ]);
            }
            fifo.pending.push(DURATION | 320);
            fifo.flush();
        }
        fifo.code.extend([END_PARSE, 0]);
    }
    Ok(fifo.code)
}

fn rf_channel(node: &str) -> Option<usize> {
    match node {
        "rf1" => Some(0),
        "rf2" => Some(1),
        "rf3" => Some(2),
        _ => None,
    }
}

fn scan_events(
    startup: &Startup,
    node: &str,
    fifo: &mut Fifo,
    element: &Element,
    scans: u32,
    number: u32,
    receiver_step: f64,
    rf3_blank: bool,
) -> Result<(bool, Option<u32>)> {
    let channel = rf_channel(node);
    let observe_post = if startup.is_shared_rf() {
        0x0800_9000
    } else {
        0x0802_9000
    };
    let rf_gates = [
        [0x0803_9039, observe_post],
        [0x0803_8038, 0x0802_8000],
        [
            0x0803_8038,
            if rf3_blank { 0x0802_8000 } else { 0x0800_8000 },
        ],
    ];
    let mut compiler = Timeline {
        startup,
        node,
        channel,
        rf_gates,
        scans,
        number,
        sampled: false,
        receiver_step,
        running: None,
    };
    compiler.emit(fifo, &element.events)?;
    let post_gate = channel.map(|channel| compiler.rf_gates[channel][1]);
    if let Some(running) = compiler.running {
        ensure!(
            running.through_acquisition,
            "Unclosed 400-MR decoupling program"
        );
        let ticks = running.ticks
            + if element.has_explicit_acquisition() {
                0
            } else {
                startup.receiver.acquire + startup.receiver.alfa
            };
        let idle = if channel == Some(2) {
            0x0800_e000 | (compiler.rf_gates[2][1] & 0x0002_0000)
        } else {
            0x0802_e000
        };
        running.waveform.stop(fifo, ticks, 0x0803_e03e, idle);
        return Ok((true, post_gate));
    }
    Ok((false, post_gate))
}

struct RunningProgram {
    waveform: Decoupling,
    ticks: u64,
    through_acquisition: bool,
}

struct Timeline<'a> {
    startup: &'a Startup,
    node: &'a str,
    channel: Option<usize>,
    rf_gates: [[u32; 2]; 3],
    scans: u32,
    number: u32,
    sampled: bool,
    receiver_step: f64,
    running: Option<RunningProgram>,
}

impl Timeline<'_> {
    fn emit(&mut self, fifo: &mut Fifo, events: &[Event]) -> Result<()> {
        for event in events {
            match *event {
                Event::Loop(ref loop_) => {
                    fifo.flush();
                    let start = fifo.code.len();
                    fifo.code
                        .extend([0xacd0_0082, loop_.count, loop_.counter, 0]);
                    self.emit(fifo, &loop_.body)?;
                    fifo.flush();
                    let length = fifo.code.len() - start - 1;
                    if self.running.is_some() {
                        let ticks = loop_.body_ticks;
                        // The controller adds this to DecInfo.vTicks after the first repetition.
                        fifo.code
                            .extend([0xacd0_0084, (ticks >> 32) as u32, ticks as u32]);
                    }
                    // NVPSG leaves lock's offset at zero because it has no FIFO timing.
                    // The A32 interpreter still needs to reach the word after ENDNVLOOP
                    // if a runtime count allows it to skip the loop.
                    if self.node != "lock1" || loop_.repetitions[0] == 0 {
                        fifo.code[start + 3] = length as u32;
                    }
                    fifo.code.extend([0xacd0_0083, 0, loop_.counter]);
                }
                Event::PhaseCode(ref words) => emit_phase_code(fifo, words),
                Event::Conditional(ref branch) => self.conditional(fifo, branch)?,
                Event::SetPhase {
                    channel,
                    register,
                    table,
                    increment,
                } if self.channel == Some(channel) => {
                    if let Some([table, index]) = table {
                        emit_phase_code(fifo, &[0xacd0_007f, table, index, register]);
                    }
                    if let Some(step) = increment {
                        emit_phase_code(fifo, &[0xacd0_012f, step, register]);
                    } else {
                        fifo.phase(register);
                    }
                }
                Event::VariableFinePower {
                    channel,
                    register,
                    icat_step,
                } if self.channel == Some(channel) => {
                    let step = if self.startup.channels[channel].uses_icat() {
                        icat_step
                    } else {
                        16
                    };
                    emit_phase_code(fifo, &[0xacd0_012d, step, register]);
                }
                Event::ExternalGate(count) => fifo.external_gate(self.node, count),
                Event::VariableDelay {
                    register, factor, ..
                } if self.node != "lock1" => {
                    emit_phase_code(fifo, &[0xacd0_0078, register, factor]);
                }
                Event::RotorSync { register, .. } => {
                    emit_phase_code(fifo, &[0xacd0_01f4, 1, register]);
                }
                Event::ProgramStart { channel, waveform } if self.channel == Some(channel) => {
                    waveform.start(fifo, self.scans);
                    self.running = Some(RunningProgram {
                        waveform,
                        ticks: 0,
                        through_acquisition: false,
                    });
                }
                Event::AcquisitionProgram { channel, waveform }
                    if self.channel == Some(channel) =>
                {
                    waveform.start(fifo, self.scans);
                    self.running = Some(RunningProgram {
                        waveform,
                        ticks: 0,
                        through_acquisition: true,
                    });
                }
                Event::ProgramStop(channel) if self.channel == Some(channel) => {
                    let RunningProgram {
                        waveform, ticks, ..
                    } = self
                        .running
                        .take()
                        .context("No 400-MR RF program to stop")?;
                    let gate = if channel == 0 {
                        0x0803_f03f
                    } else {
                        0x0803_e03e
                    };
                    let blank = self.rf_gates[channel][1] & 0x0002_0000;
                    let idle = if channel == 0 {
                        0x0800_f000
                    } else {
                        0x0800_e000
                    } | blank;
                    waveform.stop(fifo, ticks, gate, idle);
                }
                _ if self.node == "lock1" || self.running.is_some() => {
                    for table in event.pulse_tables().iter().flatten() {
                        if !table.definition.is_empty() {
                            emit_phase_code(fifo, &table.definition);
                        }
                    }
                    if let Some(running) = &mut self.running {
                        running.ticks += event.ticks();
                    }
                }
                _ => self.emit_timed(fifo, event)?,
            }
        }
        Ok(())
    }

    fn conditional(
        &mut self,
        fifo: &mut Fifo,
        branch: &super::sequence::Conditional,
    ) -> Result<()> {
        const IFZERO: u32 = 0xacd0_0087;
        const IFMOD2ZERO: u32 = 0xacd0_008a;
        const ELSENZ: u32 = 0xacd0_0088;
        const ENDIFZERO: u32 = 0xacd0_0089;
        if self.node == "lock1" && !branch.changes_broadcast_state() {
            return Ok(());
        }
        fifo.flush();
        let start = fifo.code.len();
        let opcode = if branch.even { IFMOD2ZERO } else { IFZERO };
        fifo.code.extend([opcode, branch.register, 0, 0, 0]);
        self.emit(fifo, &branch.when_true)?;
        fifo.flush();
        let false_start = fifo.code.len();
        if let Some(when_false) = &branch.when_false {
            fifo.code.extend([ELSENZ, branch.register, 0]);
            self.emit(fifo, when_false)?;
            fifo.flush();
            fifo.code[false_start + 2] = (fifo.code.len() - false_start - 3) as u32;
        }
        let body = start + 5;
        fifo.code[start + 2] = u32::from(branch.when_false.is_some());
        fifo.code[start + 3] = (false_start - body) as u32;
        fifo.code[start + 4] = (fifo.code.len() - body) as u32;
        fifo.code.extend([ENDIFZERO, branch.register]);
        Ok(())
    }

    fn aligned_shapes<const CHANNELS: usize>(
        &self,
        fifo: &mut Fifo,
        group: &super::sequence::ShapedPair<CHANNELS>,
    ) {
        let active = self
            .channel
            .filter(|&channel| group.shapes.get(channel).is_some_and(Option::is_some));
        emit_aligned_pair(fifo, active, &group.tables, group.total, |fifo, channel| {
            let shape = group.shapes[channel].as_ref().unwrap();
            fifo.delay(group.padding[channel]);
            emit_rf_pulse(
                fifo,
                group.phases[channel],
                [group.recovery[0], shape.ticks, group.recovery[1]],
                Some(shape),
                group.tables[channel].as_ref(),
                self.rf_gates[channel],
            );
            fifo.pending.push(0x1800_ffff);
            fifo.delay(group.padding[channel]);
        });
    }

    fn aligned_hard_pulses<const CHANNELS: usize>(
        &self,
        fifo: &mut Fifo,
        pair: &super::sequence::PulsePair<CHANNELS>,
    ) {
        let active = self
            .channel
            .filter(|&channel| pair.widths.get(channel).is_some_and(|&width| width > 0));
        emit_aligned_pair(fifo, active, &pair.tables, pair.total, |fifo, channel| {
            emit_rf_pulse(
                fifo,
                pair.phases[channel],
                [
                    pair.before[channel],
                    pair.widths[channel],
                    pair.after[channel],
                ],
                None,
                pair.tables[channel].as_ref(),
                self.rf_gates[channel],
            );
        });
    }

    fn emit_timed(&mut self, fifo: &mut Fifo, event: &Event) -> Result<()> {
        match *event {
            Event::StartAcquisition(ticks) if self.channel == Some(0) => {
                self.rf_gates[0][1] = 0x0802_9000;
                fifo.pending.extend([0x0802_f000, 0x0801_0000]);
                fifo.delay(ticks);
            }
            Event::StartAcquisition(ticks) if self.node == "ddr1" => {
                self.startup.receiver.begin_with_phase_step(
                    fifo,
                    self.number,
                    ticks,
                    self.receiver_step,
                );
            }
            Event::ReceiverPhase(register) if self.node == "ddr1" => {
                fifo.flush();
                // ACode32.h defines SETPVAR_DDR with decimal opcode 216.
                fifo.code.extend([0xacd0_00d8, register as u32]);
            }
            Event::Acquire(ticks) | Event::AdcAcquire(ticks) if self.node == "ddr1" => {
                self.startup
                    .receiver
                    .explicit_segment(fifo, ticks, !self.sampled);
                self.sampled = true;
            }
            Event::EndAcquisition if self.channel == Some(0) => fifo.pending.push(0x0801_0010),
            Event::EndAcquisition if self.node == "ddr1" => self.startup.receiver.end(fifo),
            Event::CoarsePower {
                channel: target,
                power,
            } if Some(target) == self.channel => {
                fifo.pending
                    .push(self.startup.channels[target].coarse_word(power)?);
            }
            Event::FinePower(bits) if self.channel == Some(0) => {
                fifo.pending.push(0x1c00_0000 | bits)
            }
            Event::DecFinePower(bits) if self.channel == Some(1) => {
                fifo.pending.push(0x1c00_0000 | bits)
            }
            Event::ThirdFinePower(bits) if self.channel == Some(2) => {
                fifo.pending.push(0x1c00_0000 | bits)
            }
            Event::ReceiverGate { on, ticks } => {
                match self.node {
                    "rf1" if on => {
                        fifo.pending.extend([0x0802_f000, 0x0801_9000]);
                        self.rf_gates[0][1] = 0x0802_9000;
                    }
                    "rf1" => {
                        fifo.pending.extend([0x0801_9019, 0x0802_9029]);
                        self.rf_gates[0][1] = 0x0800_9000;
                    }
                    "ddr1" if !on => fifo.pending.push(0x0800_8000),
                    _ => {}
                }
                fifo.delay(ticks);
                if on && self.node == "ddr1" {
                    fifo.pending.push(0x0800_8008);
                }
            }
            Event::SpareLine { channel, mask, on } if self.channel == Some(channel) => {
                emit_phase_code(fifo, &[0xacd0_0137, mask << 3 | if on { mask } else { 0 }]);
            }
            Event::AmplifierBlank { channel, blank } if self.channel == Some(channel) => {
                let gate = match (channel, blank) {
                    (0, true) => 0x0802_f000,
                    (0, false) => 0x0802_9029,
                    (1 | 2, true) => 0x0802_e000,
                    (1 | 2, false) => 0x0802_8028,
                    _ => unreachable!(),
                };
                fifo.pending.push(gate);
                let post = if channel == 0 {
                    0x0800_9000
                } else {
                    0x0800_8000
                };
                self.rf_gates[channel][1] = post | if blank { 0x0002_0000 } else { 0 };
            }
            Event::CarrierOffset { channel, offset } if self.channel == Some(channel) => {
                fifo.pending
                    .extend(self.startup.channels[channel].offset_words(offset)?);
            }
            Event::TransmitGate { channel, on } if self.channel == Some(channel) => {
                fifo.pending.push(0x0800_6000 | if on { 6 } else { 0 });
            }
            Event::Spinlock {
                channel,
                waveform,
                phase,
                cycles,
            } if self.channel == Some(channel) => {
                fifo.pending.push(self.rf_gates[channel][0]);
                fifo.phase(phase);
                fifo.pending
                    .extend([0x0800_6006, 0x0400_0000 | waveform.state_ticks]);
                emit_phase_code(fifo, &[0xacd0_0009, waveform.id, cycles, 0, 0]);
                fifo.pending.extend([
                    0x0800_6000,
                    if channel == 0 {
                        0x0800_9000
                    } else {
                        0x0800_8000
                    },
                    0x0802_0000,
                ]);
            }
            Event::Pulse {
                channel: target,
                width,
                before,
                after,
                phase,
                ref table,
                ref shape,
            } if self.channel == Some(target) => {
                emit_rf_pulse(
                    fifo,
                    phase,
                    [before, width, after],
                    shape.as_ref(),
                    table.as_ref(),
                    self.rf_gates[target],
                );
            }
            Event::WindowPulse {
                before,
                width,
                after,
                phase,
            } => {
                if self.channel == Some(0) {
                    fifo.pending.push(0x0802_9029);
                    fifo.phase(phase);
                    fifo.delay(before);
                    fifo.pending.push(0x0800_6006);
                    fifo.delay(width);
                    fifo.pending.push(0x0800_6000);
                    fifo.delay(after);
                } else {
                    for ticks in [before, width, after] {
                        fifo.delay(ticks);
                    }
                }
            }
            Event::Pulse {
                table: Some(ref table),
                ..
            } => {
                if !table.definition.is_empty() {
                    emit_phase_code(fifo, &table.definition);
                }
                fifo.delay(event.ticks());
            }
            Event::ShapedPair(ref pair) => self.aligned_shapes(fifo, pair),
            Event::ShapedTriplet(ref group) => self.aligned_shapes(fifo, group),
            Event::PulsePair(ref pair) => self.aligned_hard_pulses(fifo, pair),
            Event::PulseTriplet(ref group) => self.aligned_hard_pulses(fifo, group),
            Event::Gradient(gradient) if self.node == "pfg1" => {
                set_gradient(fifo, gradient.amplitude);
                fifo.delay(gradient.ticks);
                set_gradient(fifo, 0);
            }
            Event::GradientLevel(amplitude) if self.node == "pfg1" => set_gradient(fifo, amplitude),
            _ => fifo.delay(event.ticks()),
        }
        Ok(())
    }
}

// NVPSG broadcasts a table definition at its first use, as it builds RF1
// and then RF2. A passive controller receives both definitions before padding.
fn emit_aligned_pair(
    fifo: &mut Fifo,
    active: Option<usize>,
    tables: &[Option<crate::psg::custom::TablePhase>],
    total: u64,
    play: impl FnOnce(&mut Fifo, usize),
) {
    let definitions = |fifo: &mut Fifo, tables: &[Option<crate::psg::custom::TablePhase>]| {
        for table in tables.iter().flatten() {
            if !table.definition.is_empty() {
                emit_phase_code(fifo, &table.definition);
            }
        }
    };
    if let Some(channel) = active {
        definitions(fifo, &tables[..channel]);
        play(fifo, channel);
        definitions(fifo, &tables[channel + 1..]);
    } else {
        definitions(fifo, tables);
        fifo.delay(total);
    }
}

impl Decoupling {
    fn start(self, fifo: &mut Fifo, scans: u32) {
        const PROGRAM_ON: u32 = 0xacd0_0132;
        let skip = self.cycle_ticks / u64::from(scans);
        emit_phase_code(
            fifo,
            &[
                PROGRAM_ON,
                self.id,
                (self.cycle_ticks >> 32) as u32,
                self.cycle_ticks as u32,
                0,
                self.state_ticks,
                self.words_per_state,
                0,
                (skip >> 32) as u32,
                skip as u32,
                1,
                0,
                0,
            ],
        );
    }

    fn stop(self, fifo: &mut Fifo, ticks: u64, gate: u32, idle: u32) {
        const PROGRAM_OFF: u32 = 0xacd0_0133;
        let sync = if self.async_scheme == 0 { 1 } else { 2 };
        if ticks == 0 {
            emit_phase_code(fifo, &[PROGRAM_OFF, 0, 3, 0, 0, sync, self.async_scheme]);
        } else {
            fifo.pending.extend([gate, 0x0400_0000 | self.state_ticks]);
            emit_phase_code(
                fifo,
                &[
                    PROGRAM_OFF,
                    self.id,
                    2,
                    (ticks >> 32) as u32,
                    ticks as u32,
                    sync,
                    self.async_scheme,
                ],
            );
        }
        fifo.pending.extend([idle, 0x1800_ffff]);
    }
}

fn emit_phase_code(fifo: &mut Fifo, words: &[u32]) {
    fifo.flush();
    fifo.code.extend_from_slice(words);
}

pub(super) fn set_gradient(fifo: &mut Fifo, amplitude: u32) {
    const Z_SCALE: u32 = 0x1c00_4000;
    const SET_Z: u32 = 0xacd0_0156;
    const Z_AMPLITUDE: u32 = 0x1000_0000;
    fifo.pending.push(Z_SCALE);
    fifo.flush();
    fifo.code.extend([SET_Z, Z_AMPLITUDE | amplitude]);
}

fn normalize_psg_indirect_times(
    edits: &mut crate::psg::custom::AcquisitionEdits,
    current: &Parameters,
    system: &Parameters,
) -> Result<()> {
    for (&name, edit) in edits {
        let crate::psg::custom::AcquisitionValue::IndirectTime(seconds) = edit else {
            continue;
        };
        let [max, min, step, _] = current
            .limit_report(name, Some(system))
            .with_context(|| format!("Missing saved PSG delay limits for {name}"))?;
        ensure!(
            min.is_finite() && max.is_finite() && min <= max && step.is_finite() && step >= 0.0,
            "Unsupported saved PSG delay limits for {name}"
        );
        let mut adjusted = seconds.clamp(min, max);
        // Match VNMR's real assignment limits and ordinary step rounding.
        // Negative steps encode Fourier/sweep rules, not delay parameters.
        if step != 0.0 {
            let origin = if step > 1.0 { min } else { 0.0 };
            let rounding = step / 2.0;
            let count = ((adjusted.abs() - origin) + rounding) / step;
            if (f64::from(i32::MIN)..f64::from(i32::MAX)).contains(&count) {
                let sign = if adjusted < 0.0 { -1.0 } else { 1.0 };
                adjusted = (step * count.trunc() + origin) * sign;
            }
            if adjusted > max {
                adjusted -= step;
            } else if adjusted < min {
                adjusted += step;
            }
            if adjusted.abs() < rounding {
                adjusted = 0.0;
            }
        }
        *seconds = adjusted;
    }
    Ok(())
}

fn apply_psg_acquisition_edits(
    mut bytes: Vec<u8>,
    edits: &crate::psg::custom::AcquisitionEdits,
) -> Result<Vec<u8>> {
    use crate::fid::{EditedRecord, edit_record};
    for (&name, &value) in edits {
        bytes = match edit_record(&bytes, name, value.record_edit())? {
            EditedRecord::Changed(revised) => revised,
            _ => anyhow::bail!("Missing saved PSG acquisition parameter {name}"),
        };
    }
    Ok(bytes)
}
