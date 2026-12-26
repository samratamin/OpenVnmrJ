// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Stock phase and MAS synchronization diagnostics from D. Rice's Solidspack.
use super::super::CLOCK;
use super::{CTSS, Onepul, TASSIGN, TICKS_2US, binary_table, observe_phase, table};
use super::{ConsoleId, Fifo, PHASE_OPH, PHASE_ZERO};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const RTINIT: u32 = 0xacd0_0067;
const ROTORSYNC: u32 = 0xacd0_01f4;
const ROTOR_REGISTER: u32 = 31;
const PHASE_REGISTER: u32 = 39;
const TEN_US: u64 = 800;

pub(super) enum Diagnostic {
    SmallAngle(u32),
    RotorSync {
        periods: u32,
        external: u32,
        rate: f64,
    },
}

impl Diagnostic {
    pub(super) fn read(params: &Parameters, console_id: ConsoleId) -> Result<Option<Self>> {
        match params.text("seqfil") {
            Some("spsmall") => {
                let degrees = params.number("phfX90").context("Missing spsmall phfX90")?;
                ensure!(degrees.is_finite(), "400-MR spsmall phfX90 must be finite");
                let units = degrees.rem_euclid(360.0) / (360.0 / (8.0 * 8192.0));
                Ok(Some(Self::SmallAngle((units + 0.1) as u32)))
            }
            Some("rotorsynctest") => {
                super::super::ensure_external_gate_profile(console_id)?;
                Ok(Some(Self::RotorSync {
                    periods: bounded(params, "periods", 1.0, 32767.0)?.round() as u32,
                    external: bounded(params, "xperiods", 0.0, 32767.0)?.round() as u32,
                    rate: bounded(params, "srate", 500.0, 80_000.0)?,
                }))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn initial_phase(&self) -> (usize, u32) {
        match *self {
            Self::SmallAngle(angle) => (PHASE_REGISTER as usize, angle),
            Self::RotorSync { periods, .. } => (ROTOR_REGISTER as usize, periods),
        }
    }

    pub(super) fn requires_mas(&self) -> bool {
        matches!(self, Self::RotorSync { .. })
    }

    pub(super) fn estimated_ticks(&self, width: u64) -> u64 {
        match *self {
            Self::SmallAngle(_) => 0,
            Self::RotorSync {
                periods,
                external,
                rate,
            } => {
                3 * width
                    + TEN_US
                    + ((f64::from(periods + external + 1) / rate) * CLOCK).ceil() as u64
            }
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        match *self {
            Self::SmallAngle(angle) => {
                binary_table(fifo, 1, 4, 0);
                fifo.code.extend([TASSIGN, 1, CTSS, PHASE_OPH]);
                fifo.code.extend([
                    0xacd0_0065,
                    20,
                    26,
                    PHASE_REGISTER,
                    RTINIT,
                    angle,
                    PHASE_REGISTER,
                ]);
                binary_table(fifo, 0, 4, 0);
            }
            Self::RotorSync { periods, .. } => {
                fifo.code.extend([RTINIT, periods, ROTOR_REGISTER]);
                table(fifo, 1, &[0, 2, 1, 3]);
                fifo.code.extend([TASSIGN, 1, CTSS, PHASE_OPH]);
                table(fifo, 0, &[0, 2, 1, 3]);
            }
        }

        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                if matches!(self, Self::SmallAngle(_)) {
                    fifo.code.extend([0xacd0_012f, 32768, PHASE_REGISTER]);
                }
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
            }
            "rf2" => {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(0x0802_8028);
            }
            _ => {}
        }
        if node != "lock1" {
            fifo.delay(scan.d1);
        }
        if self.requires_mas() {
            fifo.external_gate(node, 1);
        }
        match node {
            "rf1" => scan.probe_mark(fifo),
            "lock1" => {}
            _ => {
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }

        pulse(scan, fifo, node);
        if let Self::RotorSync { external, .. } = *self {
            fifo.flush();
            fifo.code.extend([ROTORSYNC, 1, ROTOR_REGISTER]);
            pulse(scan, fifo, node);
            fifo.external_gate(node, external);
            pulse(scan, fifo, node);
            if node != "lock1" {
                fifo.delay(TEN_US);
            }
            pulse(scan, fifo, node);
        }

        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                if let super::AcquisitionDecoupling::Cpm(super::cpm::Cpm::Cw(power)) =
                    scan.decoupling
                {
                    fifo.pending
                        .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
                }
                scan.program_decoupler(fifo);
                if matches!(
                    scan.decoupling,
                    super::AcquisitionDecoupling::Cpm(super::cpm::Cpm::Cw(_))
                ) {
                    fifo.pending.push(0x0802_8028);
                }
            }
            "lock1" => {}
            "ddr1" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            _ => {
                fifo.delay(scan.receiver_delay);
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
            }
        }
        Ok(())
    }
}

fn pulse(scan: &Onepul, fifo: &mut Fifo, node: &str) {
    match node {
        "rf1" => {
            fifo.pending.push(0x0803_9039);
            observe_phase(fifo, 0);
            scan.hard_pulse(fifo, scan.observe_width, 0x0800_9000);
        }
        "lock1" => {}
        _ => fifo.delay(scan.observe_width),
    }
}

fn bounded(params: &Parameters, name: &str, minimum: f64, maximum: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing 400-MR rotorsynctest {name}"))?;
    ensure!(
        (minimum..=maximum).contains(&value),
        "400-MR rotorsynctest {name}={value} is outside {minimum}–{maximum}"
    );
    Ok(value)
}
