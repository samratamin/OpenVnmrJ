// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Solidspack onepult1rho and onepulHrr direct carbon polarization and mixing.
use super::{
    CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, Record, TASSIGN, TICKS_2US, binary_table,
    decoupling::Decoupler, delay_ticks, observe_phase, table,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

pub(super) enum Spin {
    Lock {
        ticks: u64,
        power: u32,
        mix: Decoupler,
    },
    Rotary {
        half: u64,
        power: Option<u32>,
    },
}

const EXCITATION: [u32; 4] = [0, 2, 1, 3];

impl Spin {
    pub(super) fn lock(params: &Parameters, seconds: f64, power: u32) -> Result<Self> {
        let ticks = delay_ticks(seconds);
        ensure!(
            seconds == 0.0 || ticks >= 4,
            "400-MR onepult1rho tlock must be zero or at least four ticks"
        );
        Ok(Self::Lock {
            ticks,
            power,
            mix: Decoupler::read(params, "Hmix")?,
        })
    }

    pub(super) fn rotary(seconds: f64, amplitude: f64) -> Result<Self> {
        let half = delay_ticks(seconds);
        ensure!(
            amplitude == 0.0 || half >= 4,
            "400-MR onepulHrr rotary-resonance interval must be at least four ticks"
        );
        Ok(Self::Rotary {
            half,
            power: (amplitude > 0.0).then_some((amplitude * (65535.0 / 4095.0)) as u32),
        })
    }

    pub(super) fn ticks(&self) -> u64 {
        match *self {
            Self::Lock { ticks, .. } => ticks,
            Self::Rotary { half, power } => {
                if power.is_some() {
                    2 * half
                } else {
                    0
                }
            }
        }
    }

    pub(super) fn pattern(&self) -> Option<Record> {
        match self {
            Self::Lock { mix, .. } => Some(mix.record(1)),
            Self::Rotary { .. } => None,
        }
    }

    pub(super) fn prepare(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        let lock = matches!(self, Self::Lock { .. });
        let (receiver, excite) = if lock {
            (EXCITATION, 1)
        } else {
            ([2, 0, 3, 1], 0)
        };
        table(fifo, 3, &receiver);
        fifo.code.extend([TASSIGN, 3, CTSS, PHASE_OPH]);
        table(fifo, excite, &EXCITATION);
        if node == "rf1" {
            observe_phase(fifo, excite);
        }
        if lock {
            binary_table(fifo, 0, 4, 0);
        }
        match node {
            "rf1" => {
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
                fifo.pending.push(0x0803_9039);
                observe_phase(fifo, excite);
                scan.hard_pulse(fifo, scan.observe_width, 0x0800_9000);
            }
            "rf2" => {
                if lock {
                    observe_phase(fifo, 0);
                } else {
                    fifo.phase(PHASE_ZERO);
                }
                fifo.pending.push(0x0802_8028);
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, scan.observe_width] {
                    fifo.delay(ticks);
                }
            }
            "lock1" => {}
            _ => {
                for ticks in [scan.d1, TICKS_2US, TICKS_2US, scan.observe_width] {
                    fifo.delay(ticks);
                }
            }
        }
        match self {
            Self::Lock { ticks, power, mix } => {
                if node == "rf1" {
                    fifo.pending.push(0x1c00_0000 | power);
                } else if node == "rf2" {
                    mix.start(fifo, 1, scan.scans);
                }
                if *ticks > 0 {
                    if node == "rf1" {
                        fifo.pending.push(0x0803_9039);
                    }
                    fifo.flush();
                    table(fifo, 2, &[1, 3, 2, 0]);
                }
                match node {
                    "rf1" if *ticks > 0 => {
                        observe_phase(fifo, 2);
                        scan.hard_pulse(fifo, *ticks, 0x0800_9000);
                    }
                    "rf2" => mix.stop(fifo, 1, *ticks),
                    "rf1" | "lock1" => {}
                    _ => fifo.delay(*ticks),
                }
            }
            Self::Rotary { half, power } => {
                if node == "rf1" {
                    fifo.pending.push(0x0802_9029);
                }
                if let Some(power) = power {
                    if node == "rf1" {
                        fifo.pending.push(0x1c00_0000 | power);
                    }
                    fifo.flush();
                    table(fifo, 1, &[3, 3, 0, 0]);
                    if node == "rf1" {
                        observe_phase(fifo, 1);
                        fifo.pending.push(0x0800_6006);
                    }
                    if node != "lock1" {
                        fifo.delay(*half);
                    }
                    fifo.flush();
                    binary_table(fifo, 2, 4, 12);
                    if node == "rf1" {
                        observe_phase(fifo, 2);
                    }
                    if node != "lock1" {
                        fifo.delay(*half);
                    }
                    if node == "rf1" {
                        fifo.pending.push(0x0800_6000);
                    }
                }
            }
        }
    }
}

pub(in crate::ddr::acquisition::timing) fn rotary_duration(params: &Parameters) -> Result<f64> {
    let rate = params.number("srate").context("Missing onepulHrr srate")?;
    let periods = params.number("nHrr").context("Missing onepulHrr nHrr")?;
    ensure!(
        rate.is_finite() && rate >= 500.0 && (0.0..=1_000_000.0).contains(&periods),
        "400-MR onepulHrr needs srate ≥ 500 Hz and 0–1000000 rotor periods"
    );
    let step = 0.125e-6;
    let half = (1.0 / rate / step + 0.5).floor() * step * periods;
    ensure!(
        half <= 1.0,
        "400-MR onepulHrr rotary-resonance half period exceeds one second"
    );
    Ok(half)
}
