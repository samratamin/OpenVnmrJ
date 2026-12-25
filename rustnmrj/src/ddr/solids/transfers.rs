// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Carbon correlations from D. Rice's Solidspack CP-RAD and J-MAS sequences.
use super::{
    AcquisitionDecoupling, CTSS, Contact, Decoupler, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record,
    TASSIGN, TICKS_2US, binary_table, cpm::Cpm, delay_ticks, observe_phase, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) const NAMES: &[&str] = &["tancp2drad", "jmascaco2d", "jmascacoipap2d"];

pub(super) struct Transfer {
    quadrature: bool,
    width: u64,
    power: u32,
    kind: Kind,
}

enum Kind {
    Rad {
        evolution: u64,
        mixing: u64,
        proton_power: u32,
    },
    Jmas {
        anti_phase: bool,
        mixing: AcquisitionDecoupling,
        inversion_width: u64,
        inversion_power: u32,
        intervals: [u64; 5],
        anti_delay: u64,
    },
}

impl Transfer {
    pub(super) fn read(
        params: &Parameters,
        name: &str,
        evolution: f64,
        maximum: f64,
        quadrature: bool,
        decoupling: &AcquisitionDecoupling,
    ) -> Result<(Self, f64)> {
        let value = |name: &str, min: f64, max: f64| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR {name}={value} is outside {min}–{max}"
            );
            Ok(value)
        };
        let seconds = |name: &str, min: f64, max: f64| -> Result<f64> {
            if params.is_pulse(name) {
                value(name, min * 1e6, max * 1e6).map(|number| number * 1e-6)
            } else {
                value(name, min, max)
            }
        };
        let power = |name: &str, min: f64| {
            value(name, min, 4095.0).map(|number| (number * (65535.0 / 4095.0)) as u32)
        };
        let width = seconds("pwX90", 0.05e-6, 100e-6)?;
        let decoupled = !matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off));
        let (kind, active) = if name == "tancp2drad" {
            let rate = value("srate", 500.0, 80_000.0)?;
            let rotor = ((1.0 / rate / 0.125e-6 + 0.5 + 1e-14).floor()) * 0.125e-6;
            let requested = seconds("tXmix", 0.0, 1.0)?;
            let mixing = ((requested / rotor + 0.5 + 1e-14).floor() * rotor - width).max(0.0);
            (
                Kind::Rad {
                    evolution: delay_ticks(evolution),
                    mixing: delay_ticks(mixing),
                    proton_power: power("aHmix", 0.0)?,
                },
                2.0 * width + mixing + if decoupled { maximum } else { 0.0 },
            )
        } else {
            let ipap = name == "jmascacoipap2d";
            let anti_phase = ipap && value("ipap", 0.0, 1.0)? == 0.0;
            if ipap {
                ensure!(
                    matches!(params.number("ipap"), Some(0.0 | 1.0)),
                    "400-MR J-MAS ipap must be zero or one"
                );
            }
            let mixing = read_mixing(params, &value, &seconds)?;
            ensure!(
                !anti_phase || same_gate_class(&mixing, decoupling),
                "400-MR anti-phase J-MAS uses the mixing RF through acquisition and needs matching mixing and acquisition gate modes"
            );
            let inversion = seconds("pwX180", 0.05e-6, 100e-6)?;
            let first = seconds("taua", 0.0, 1.0)?;
            let second = seconds("taub", 0.0, 1.0)?;
            let zero_filter = if anti_phase {
                0.0
            } else {
                seconds("tZF", width, 1.0)? - width
            };
            let points = value("ni", 1.0, 8192.0)?;
            let sw1 = value("sw1", 1.0, 10_000_000.0)?;
            ensure!(
                ipap || first >= points / (2.0 * sw1) + inversion / 2.0,
                "400-MR J-MAS ni exceeds the saved first refocusing delay"
            );
            let delays = [
                first - evolution / 2.0 - inversion / 2.0,
                first + evolution / 2.0 - inversion / 2.0 - width,
                if anti_phase {
                    0.0
                } else {
                    second - inversion / 2.0 - width
                },
                if anti_phase {
                    0.0
                } else {
                    second - inversion / 2.0 - width / 2.0
                },
                zero_filter,
            ];
            ensure!(
                delays.iter().all(|delay| *delay >= 0.0),
                "400-MR J-MAS refocusing delay is shorter than the saved RF pulses"
            );
            let mixing_on = !matches!(&mixing, AcquisitionDecoupling::Cpm(Cpm::Off));
            let mix_idle =
                delays[..4].iter().sum::<f64>() + if anti_phase { 2.0 * second } else { 0.0 };
            let pulses = if anti_phase {
                inversion + 2.0 * width
            } else {
                2.0 * inversion + 4.0 * width
            };
            let active = pulses
                + if mixing_on { mix_idle } else { 0.0 }
                + if decoupled {
                    maximum + zero_filter
                } else {
                    0.0
                };
            (
                Kind::Jmas {
                    anti_phase,
                    mixing,
                    inversion_width: delay_ticks(inversion),
                    inversion_power: power("aX180", 0.01)?,
                    intervals: delays.map(delay_ticks),
                    anti_delay: delay_ticks(2.0 * second),
                },
                active,
            )
        };
        Ok((
            Self {
                quadrature,
                width: delay_ticks(width),
                power: power("aX90", 0.01)?,
                kind,
            },
            active,
        ))
    }

    pub(super) fn ticks(&self) -> u64 {
        match self.kind {
            Kind::Rad {
                evolution, mixing, ..
            } => evolution + mixing + 2 * self.width,
            Kind::Jmas {
                intervals,
                anti_phase,
                anti_delay,
                inversion_width,
                ..
            } => {
                intervals.iter().sum::<u64>()
                    + if anti_phase {
                        anti_delay + inversion_width + 2 * self.width
                    } else {
                        2 * inversion_width + 4 * self.width
                    }
            }
        }
    }

    pub(super) fn mix_pattern(&self, id: u32) -> Option<Record> {
        match &self.kind {
            Kind::Jmas {
                mixing: AcquisitionDecoupling::PhaseModulated(decoupler),
                ..
            } => Some(decoupler.record(id)),
            _ => None,
        }
    }

    pub(super) fn reserves_mix_pattern(&self) -> bool {
        matches!(
            self.kind,
            Kind::Jmas {
                mixing: AcquisitionDecoupling::PhaseModulated(_),
                ..
            }
        )
    }

    pub(super) fn uses_acquisition_pattern(&self) -> bool {
        !matches!(
            self.kind,
            Kind::Jmas {
                anti_phase: true,
                ..
            }
        )
    }

    pub(super) fn prepare(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        contact: &Contact,
    ) -> [u32; 2] {
        let [receiver, observe, proton, shift] = match self.kind {
            Kind::Rad { .. } => [5, 2, 1, 1],
            Kind::Jmas { .. } => [9, 1, 2, 3],
        };
        let (receive, excite, cp_phase) = if receiver == 5 {
            ([1, 3, 1, 3], [0; 4], [3; 4])
        } else {
            ([0, 0, 2, 2], [1, 1, 3, 3], [0, 2, 0, 2])
        };
        prepare_contact(
            scan,
            fifo,
            node,
            contact,
            [receiver, observe],
            [
                receive,
                [if self.quadrature { shift } else { 0 }; 4],
                excite,
            ],
        );
        fifo.flush();
        publish(fifo, proton, cp_phase);
        [observe, proton]
    }

    pub(super) fn emit(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let observe = node == "rf1";
        let passive = !matches!(node, "rf1" | "rf2" | "lock1");
        let acquisition_pattern = scan.decoupler_pattern_id();
        let sampling = scan.receiver_delay + scan.acquisition_delay + scan.acquisition;
        match &self.kind {
            Kind::Rad {
                evolution,
                mixing,
                proton_power,
            } => {
                fifo.flush();
                publish(fifo, 3, [3, 1, 1, 3]);
                if observe {
                    observe_phase(fifo, 3);
                    fifo.pending.push(0x1c00_0000 | self.power);
                }
                if node == "rf2" {
                    start(&scan.decoupling, fifo, acquisition_pattern, scan.scans);
                    stop(&scan.decoupling, fifo, acquisition_pattern, &[*evolution]);
                    fifo.pending
                        .extend([0x1c00_0000 | proton_power, 0x0802_8028, 0x0800_6006]);
                } else if observe || passive {
                    fifo.delay(*evolution);
                }
                pulse(scan, fifo, node, 3, self.width, true);
                fifo.flush();
                publish(fifo, 4, [1, 1, 3, 3]);
                if observe {
                    observe_phase(fifo, 4);
                    fifo.pending.push(0x0802_9029);
                }
                if node != "lock1" {
                    fifo.delay(*mixing);
                }
                pulse(scan, fifo, node, 4, self.width, true);
                if node == "rf2" {
                    fifo.pending.push(0x0800_6000);
                    start(&scan.decoupling, fifo, acquisition_pattern, scan.scans);
                    stop(
                        &scan.decoupling,
                        fifo,
                        acquisition_pattern,
                        &[
                            scan.receiver_delay,
                            scan.acquisition_delay,
                            scan.acquisition,
                        ],
                    );
                }
            }
            Kind::Jmas {
                anti_phase,
                mixing,
                inversion_width,
                inversion_power,
                intervals,
                anti_delay,
                ..
            } => {
                let mix_pattern = acquisition_pattern - u32::from(self.reserves_mix_pattern());
                let mix_running = matches!(mixing, AcquisitionDecoupling::PhaseModulated(_));
                if node == "rf2" {
                    fifo.phase(PHASE_ZERO);
                    start(mixing, fifo, mix_pattern, scan.scans);
                }
                let echo = *inversion_width;
                let steps = [
                    ([0, 2, 0, 2], Some(*inversion_power), echo),
                    ([1, 3, 1, 3], Some(self.power), self.width),
                    ([0; 4], None, self.width),
                    ([2; 4], Some(*inversion_power), echo),
                    ([0; 4], Some(self.power), self.width),
                ];
                let count = if *anti_phase { 3 } else { steps.len() };
                let mut mix_ticks = 0;
                let waits = [intervals[0], intervals[1], 0, intervals[2], intervals[3]];
                for (index, (phases, power, width)) in steps.into_iter().take(count).enumerate() {
                    let table = index as u32 + 3;
                    if observe && index == 2 {
                        fifo.pending.push(0x0803_9039);
                    }
                    fifo.flush();
                    publish(fifo, table, phases);
                    if observe && let Some(power) = power {
                        observe_phase(fifo, table);
                        fifo.pending.push(0x1c00_0000 | power);
                        if index >= 3 {
                            fifo.pending.push(0x0802_9029);
                        }
                    }
                    if observe || passive || node == "rf2" && !mix_running {
                        fifo.delay(waits[index]);
                    }
                    pulse(
                        scan,
                        fifo,
                        node,
                        table,
                        width,
                        node != "rf2" || !mix_running,
                    );
                    if observe && index == 0 {
                        fifo.pending.push(0x0802_9029);
                    }
                    mix_ticks += waits[index] + width;
                }
                if *anti_phase {
                    if node == "rf2" && mix_running {
                        stop(
                            mixing,
                            fifo,
                            mix_pattern,
                            &[mix_ticks + anti_delay + sampling],
                        );
                    } else if node != "lock1" {
                        fifo.delay(*anti_delay);
                        if node == "rf2" {
                            stop(
                                mixing,
                                fifo,
                                mix_pattern,
                                &[
                                    scan.receiver_delay,
                                    scan.acquisition_delay,
                                    scan.acquisition,
                                ],
                            );
                        }
                    }
                } else {
                    fifo.flush();
                    publish(fifo, 8, [2; 4]);
                    if observe {
                        observe_phase(fifo, 8);
                        fifo.pending.push(0x0802_9029);
                    }
                    if node == "rf2" {
                        if mix_running {
                            stop(mixing, fifo, mix_pattern, &[mix_ticks]);
                        } else {
                            stop(mixing, fifo, mix_pattern, &[]);
                        }
                        start(&scan.decoupling, fifo, acquisition_pattern, scan.scans);
                        stop(
                            &scan.decoupling,
                            fifo,
                            acquisition_pattern,
                            &[
                                intervals[4],
                                self.width,
                                scan.receiver_delay,
                                scan.acquisition_delay,
                                scan.acquisition,
                            ],
                        );
                    } else if observe || passive {
                        fifo.delay(intervals[4]);
                    }
                    if node != "rf2" {
                        pulse(scan, fifo, node, 8, self.width, true);
                    }
                }
            }
        }
    }
}

pub(super) fn prepare_contact(
    scan: &Onepul,
    fifo: &mut Fifo,
    node: &str,
    contact: &Contact,
    [receiver, observe]: [u32; 2],
    [receive, observe_cycle, excite]: [[u32; 4]; 3],
) {
    publish(fifo, receiver, receive);
    fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
    excite_contact(scan, fifo, node, contact, observe, observe_cycle, excite);
}

pub(super) fn excite_contact(
    scan: &Onepul,
    fifo: &mut Fifo,
    node: &str,
    contact: &Contact,
    observe: u32,
    observe_cycle: [u32; 4],
    excite: [u32; 4],
) {
    publish(fifo, observe, observe_cycle);
    if node == "rf1" {
        observe_phase(fifo, observe);
    }
    publish(fifo, 0, excite);
    match node {
        "rf1" => {
            fifo.pending
                .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
            scan.probe_trigger(fifo);
            fifo.delay(contact.proton_width);
        }
        "rf2" => {
            observe_phase(fifo, 0);
            fifo.pending
                .extend([0x1c00_0000 | contact.excitation_power, 0x0802_8028]);
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            fifo.pending.push(0x0803_8038);
            observe_phase(fifo, 0);
            scan.hard_pulse(fifo, contact.proton_width, 0x0800_8000);
        }
        "lock1" => {}
        _ => {
            fifo.delay(scan.d1);
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
            fifo.delay(contact.proton_width);
        }
    }
}

fn pulse(scan: &Onepul, fifo: &mut Fifo, node: &str, phase: u32, width: u64, timed: bool) {
    if node == "rf1" {
        if phase != 5 {
            fifo.pending.push(0x0803_9039);
        }
        observe_phase(fifo, phase);
        scan.hard_pulse(fifo, width, 0x0800_9000);
    } else if node != "lock1" && timed {
        fifo.delay(width);
    }
}

pub(super) fn publish(fifo: &mut Fifo, id: u32, phases: [u32; 4]) {
    if phases.iter().all(|&phase| phase < 2) {
        let bits = phases.iter().enumerate().map(|(i, phase)| phase << i).sum();
        binary_table(fifo, id, 4, bits);
    } else {
        table(fifo, id, &phases);
    }
}

pub(super) fn start(decoupler: &AcquisitionDecoupling, fifo: &mut Fifo, id: u32, scans: u32) {
    match decoupler {
        AcquisitionDecoupling::PhaseModulated(decoupler) => decoupler.start(fifo, id, scans),
        AcquisitionDecoupling::Cpm(Cpm::Cw(power)) => {
            fifo.pending
                .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
        }
        _ => {}
    }
}

pub(super) fn stop(decoupler: &AcquisitionDecoupling, fifo: &mut Fifo, id: u32, delays: &[u64]) {
    if let AcquisitionDecoupling::PhaseModulated(decoupler) = decoupler {
        decoupler.stop(fifo, id, delays.iter().sum());
    } else {
        for &ticks in delays {
            fifo.delay(ticks);
        }
        if matches!(decoupler, AcquisitionDecoupling::Cpm(Cpm::Cw(_))) {
            fifo.pending.extend([0x0800_6000, 0x0802_8028]);
        }
    }
}

fn same_gate_class(first: &AcquisitionDecoupling, second: &AcquisitionDecoupling) -> bool {
    matches!(
        (first, second),
        (
            AcquisitionDecoupling::PhaseModulated(_),
            AcquisitionDecoupling::PhaseModulated(_)
        ) | (
            AcquisitionDecoupling::Cpm(Cpm::Off),
            AcquisitionDecoupling::Cpm(Cpm::Off)
        ) | (
            AcquisitionDecoupling::Cpm(Cpm::Cw(_)),
            AcquisitionDecoupling::Cpm(Cpm::Cw(_))
        )
    )
}

pub(super) fn read_mixing(
    params: &Parameters,
    value: impl Fn(&str, f64, f64) -> Result<f64>,
    seconds: impl Fn(&str, f64, f64) -> Result<f64>,
) -> Result<AcquisitionDecoupling> {
    let mode = params
        .text("Hmixseq")
        .context("Missing Solidspack Hmixseq")?;
    ensure!(
        matches!(mode, "tppm" | "spinal"),
        "Solidspack mixing needs TPPM or SPINAL"
    );
    let power = value(&format!("aHmix{mode}"), 0.0, 4095.0)?;
    if power == 0.0 {
        return Ok(AcquisitionDecoupling::Cpm(Cpm::Off));
    }
    let angle = value(&format!("phHmix{mode}"), 0.0, 360.0)?;
    let width = seconds(&format!("pwHmix{mode}"), 0.0, 100e-6)?;
    if angle == 0.0 || width <= 0.5e-6 {
        return Ok(AcquisitionDecoupling::Cpm(Cpm::Cw(
            (power * (65535.0 / 4095.0)) as u32,
        )));
    }
    Ok(AcquisitionDecoupling::PhaseModulated(Decoupler::read(
        params, "Hmix",
    )?))
}
