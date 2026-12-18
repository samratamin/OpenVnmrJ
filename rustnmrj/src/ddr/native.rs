// Generate the resident A-code records from the VNMR parameter trees.
// No compiler executable or previously compiled acquisition runs here.
use super::{
    CONTROLLERS, DURATION, ENDOFSCAN, Element, Event, Fifo, ID2, IFZERO, INITSCAN, NEXTCODESET,
    NEXTSCAN, Patterns, Program, RTINIT, Record, Scan, Sequence, acquisition_timeout,
    apply_numeric_overrides, apply_scalar_overrides, emit_rf_pulse, read,
    startup::{Startup, sync},
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path, time::Duration};

impl Program {
    pub(in crate::ddr::acquisition) fn from_mr_site(
        procpar: &Path,
        runtime: &Path,
        globals: &Path,
        edits: &BTreeMap<String, f64>,
        decoupling: Option<&str>,
    ) -> Result<Self> {
        let bytes = read(procpar, 8 * 1024 * 1024)?;
        let mut bytes =
            apply_scalar_overrides(bytes, edits, decoupling.map(|mode| ("Hseq", mode)))?;
        let mut params = Parameters::load_bytes(&bytes)?;
        if edits.contains_key("np") || edits.contains_key("sw") {
            let points = params.number("np").context("Missing 400-MR np")?;
            let sweep = params.number("sw").context("Missing 400-MR sw")?;
            ensure!(
                points > 0.0 && sweep > 0.0,
                "400-MR np and sw must be positive"
            );
            bytes = apply_numeric_overrides(
                bytes,
                &BTreeMap::from([("at".to_owned(), points / (2.0 * sweep))]),
            )?;
            params = Parameters::load_bytes(&bytes)?;
        }
        let startup = Startup::read(&params, runtime, globals)?;
        let sequence = Sequence::open(&params, runtime)?;
        let nucleus = params
            .text("tn")
            .context("Missing 400-MR observe nucleus")?;
        ensure!(
            (sequence.is_solid() && nucleus == "C13" && startup.is_shared_rf())
                || (!sequence.is_solid() && nucleus == "H1"),
            "Use H1 observe for liquid/custom sequences or C13 observe with H1 decoupling for stock solids"
        );
        let count = sequence.count();
        let phases = sequence.phases();
        if count > 1 {
            let array = [
                ("arraydim", f64::from(count)),
                ("acqcycles", f64::from(count)),
            ];
            let indirect = sequence
                .solid_indirect_timing()
                .into_iter()
                .flat_map(|timing| ["d2acqret", "d2dwret"].into_iter().zip(timing));
            let mut changes = BTreeMap::new();
            for (name, value) in array.into_iter().chain(indirect) {
                if params.values(name).is_some() {
                    changes.insert(name.to_owned(), value);
                } else {
                    let header = if matches!(name, "arraydim" | "acqcycles") {
                        "7 1 32767 1 1 2 1 0 1 64"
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
        let scan = Scan::from_parameters(&params)?;
        let mut patterns = Patterns::default();
        let elements = sequence.elements(&params, scan, runtime, &mut patterns)?;
        ensure!(
            startup.rectangular_gradient || !elements.iter().any(Element::uses_gradient),
            "400-MR rectangular gradients require enabled PFG output and no shaping or gradient alternation"
        );
        let mut waveforms = patterns.into_records();
        let initial_phase = elements
            .iter()
            .flat_map(|element| element.initial_phase.iter().copied())
            .collect::<Vec<_>>();
        let low_core = startup.low_core(scan, count / phases, &initial_phase);
        ensure!(
            (params.text("dn") == Some("C13") && !startup.is_shared_rf())
                || !elements.iter().any(Element::uses_decoupler),
            "Native custom RF2 pulses require the low-band C13 channel with H1 observe"
        );
        let mut controllers = BTreeMap::new();
        let mut used = 0;
        for node in CONTROLLERS {
            let mut records = vec![low_core.clone(), startup.initialize(node, scan, count)?];
            if let Some(index) = rf_channel(node) {
                records.append(&mut waveforms[index]);
            }
            if let Some(solid) = &elements[0].solid {
                records.extend(solid.ramp_pattern(node));
                if node == "rf2" {
                    records.push(solid.pattern());
                }
            }
            let mut active = 2;
            let mut gradient_used = false;
            for (index, element) in elements.iter().enumerate() {
                let number = index as u32 + 1;
                let indirect = (count > 1 && (number - 1).is_multiple_of(phases))
                    .then_some((number - 1) / phases);
                gradient_used |= element.uses_gradient();
                if element.activates_gradient() {
                    active |= 0x200;
                }
                if element.solid.is_some() || element.uses_decoupler() {
                    active |= 4;
                }
                let words = scan_words(
                    &startup,
                    node,
                    scan,
                    ScanIndex {
                        number,
                        count,
                        indirect,
                        active,
                        gradient_used,
                    },
                    element,
                )
                .with_context(|| format!("Compile 400-MR controller {node}, FID {number}"))?;
                records.push(Record::from_words(2, number, words));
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
        let scan_time = elements
            .iter()
            .map(|element| {
                element.solid.as_ref().map_or_else(
                    || element.events.iter().map(Event::seconds).sum(),
                    super::solids::Onepul::seconds,
                )
            })
            .sum::<f64>()
            + f64::from(count) * params.number("at").unwrap_or_default();
        let timeout = Duration::from_secs_f64(
            (120.0 + f64::from(scan.nt) * scan_time).clamp(120.0, 86_400.0),
        )
        .max(acquisition_timeout(&params, scan.nt));
        Ok(Self {
            procpar: bytes,
            points: startup.points,
            width: 4,
            elements: count,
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
    active: u32,
    gradient_used: bool,
}

fn scan_words(
    startup: &Startup,
    node: &str,
    scan: Scan,
    ScanIndex {
        number,
        count,
        indirect,
        active,
        gradient_used,
    }: ScanIndex,
    element: &Element,
) -> Result<Vec<u32>> {
    const ENDIFZERO: u32 = 0xacd0_0089;
    const END_PARSE: u32 = 0xacd0_00cc;
    let mut fifo = Fifo::default();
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
    if let Some(solid) = &element.solid {
        fifo.code
            .extend(solid.native_instructions(node, &startup.receiver, number)?);
    } else {
        fifo.code.extend_from_slice(&element.phase_code);
        if node == "lock1" {
            for event in &element.events {
                if let Event::PhaseCode(words) = event {
                    emit_phase_code(&mut fifo, words);
                }
            }
        } else {
            scan_events(startup, node, &mut fifo, element)?;
            match node {
                "rf1" => {
                    fifo.pending.extend([0x0802_f000, 0x0801_0000]);
                    fifo.delay(startup.receiver.acquire + startup.receiver.alfa);
                    fifo.pending.push(0x0801_0010);
                }
                "ddr1" => startup
                    .receiver
                    .sample(&mut fifo, number, startup.receiver.alfa, false),
                _ => fifo.delay(startup.receiver.acquire + startup.receiver.alfa),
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
    let solid = element.solid.is_some();
    fifo.code
        .extend([ENDOFSCAN, 0, scan.nt, scan.block(), 0, 0x206, 2, active, 0]);
    if number < count {
        fifo.code.push(NEXTCODESET);
    } else {
        if node != "lock1" {
            if let Some((channel, mut gate)) = rf {
                if solid {
                    gate &= !0x0002_0000;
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
        _ => None,
    }
}

fn scan_events(startup: &Startup, node: &str, fifo: &mut Fifo, element: &Element) -> Result<()> {
    let channel = rf_channel(node);
    let observe_post = if startup.is_shared_rf() {
        0x0800_9000
    } else {
        0x0802_9000
    };
    let rf_gates = [[0x0803_9039, observe_post], [0x0803_8038, 0x0802_8000]];
    if channel == Some(0) && startup.is_shared_rf() {
        fifo.pending.push(0x0802_9029);
    }
    for event in &element.events {
        match *event {
            Event::CoarsePower {
                channel: target,
                power,
            } if Some(target) == channel => {
                fifo.pending
                    .push(startup.channels[target].coarse_word(power)?);
            }
            Event::FinePower(bits) if channel == Some(0) => fifo.pending.push(0x1c00_0000 | bits),
            Event::DecFinePower(bits) if channel == Some(1) => {
                fifo.pending.push(0x1c00_0000 | bits)
            }
            Event::Pulse {
                channel: target,
                width,
                before,
                after,
                phase,
                ref shape,
            } if channel == Some(target) => {
                emit_rf_pulse(
                    fifo,
                    phase,
                    [before, width, after],
                    shape.as_ref(),
                    rf_gates[target],
                );
            }
            Event::PulsePair(ref pair) => {
                if let Some(index) = channel.filter(|&index| pair.widths[index] > 0) {
                    emit_rf_pulse(
                        fifo,
                        pair.phases[index],
                        [pair.before[index], pair.widths[index], pair.after[index]],
                        None,
                        rf_gates[index],
                    );
                } else {
                    fifo.delay(pair.total);
                }
            }
            Event::Gradient(gradient) if node == "pfg1" => {
                set_gradient(fifo, gradient.amplitude);
                fifo.delay(gradient.ticks);
                set_gradient(fifo, 0);
            }
            Event::GradientLevel(amplitude) if node == "pfg1" => {
                set_gradient(fifo, amplitude);
            }
            Event::PhaseCode(ref words) => emit_phase_code(fifo, words),
            _ => fifo.delay(event.ticks()),
        }
    }
    Ok(())
}

fn emit_phase_code(fifo: &mut Fifo, words: &[u32]) {
    fifo.flush();
    fifo.code.extend_from_slice(words);
}

fn set_gradient(fifo: &mut Fifo, amplitude: u32) {
    const Z_SCALE: u32 = 0x1c00_4000;
    const SET_Z: u32 = 0xacd0_0156;
    const Z_AMPLITUDE: u32 = 0x1000_0000;
    fifo.pending.push(Z_SCALE);
    fifo.flush();
    fifo.code.extend([SET_Z, Z_AMPLITUDE | amplitude]);
}
