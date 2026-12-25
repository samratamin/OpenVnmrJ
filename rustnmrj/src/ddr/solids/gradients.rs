// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::{native::set_gradient, sequence::Gradient};
use super::{
    AcquisitionDecoupling, CTSS, Fifo, Onepul, PHASE_OPH, PHASE_ZERO, TASSIGN, TICKS_2US, cpm,
    delay_ticks, observe_phase, table,
};
use anyhow::{Result, ensure};

pub(super) const NAMES: &[&str] = &["grad_rec", "grad_profile", "onepulhspl"];

pub(super) enum Experiment {
    Recovery {
        pulse: Option<Gradient>,
        wait: u64,
    },
    Profile {
        pulse: Option<Gradient>,
        level: u32,
        rise: u64,
        before: u64,
        after: u64,
        inversion: u64,
        power: u32,
    },
    Homospoil {
        level: u32,
        wait: u64,
    },
}

impl Experiment {
    pub(super) fn read(
        name: &str,
        bounded: impl Fn(&str, f64, f64) -> Result<f64>,
        seconds: impl Fn(&str, f64, f64) -> Result<f64>,
        power: impl Fn(&str) -> Result<u32>,
        sampling: f64,
        decoupled: bool,
    ) -> Result<(Self, f64, f64)> {
        if name == "onepulhspl" {
            return Ok((
                Self::Homospoil {
                    level: Gradient::encode(bounded("gzlvl1", -2047.5, 2047.5)?)?,
                    wait: delay_ticks(seconds("t1Gz", 0.0, 1.0)?),
                },
                0.0,
                0.0,
            ));
        }
        let amplitude = bounded("gaZgrad", -2047.5, 2047.5)?;
        let width = seconds("gpwZgrad", 0.0, 0.01)?;
        let pulse = Gradient::rectangular(amplitude, width)?;
        if name == "grad_rec" {
            let delay = seconds("gtZgrad", 0.0, 1.0)?;
            return Ok((
                Self::Recovery {
                    pulse,
                    wait: delay_ticks(delay),
                },
                0.0,
                delay,
            ));
        }
        ensure!(
            sampling + 2.0 * width <= 0.01,
            "400-MR grad_profile gradient during acquisition exceeds the original 10 ms limit"
        );
        let inversion = seconds("pwXecho", 0.05e-6, 100e-6)?;
        let before = seconds("t1Xecho", 0.0, 1.0)?;
        let after = seconds("t2Xecho", 0.0, 1.0)?;
        let decoupler = if decoupled {
            2.0 * width + before + after
        } else {
            0.0
        };
        Ok((
            Self::Profile {
                pulse,
                level: Gradient::encode(amplitude)?,
                rise: delay_ticks(width),
                before: delay_ticks(before),
                after: delay_ticks(after),
                inversion: delay_ticks(inversion),
                power: power("aXecho")?,
            },
            inversion + decoupler,
            0.0,
        ))
    }

    pub(super) fn ticks(&self) -> u64 {
        match *self {
            Self::Recovery { pulse, wait } => pulse.map_or(0, |gradient| gradient.ticks) + wait,
            Self::Profile {
                pulse,
                rise,
                before,
                after,
                inversion,
                ..
            } => pulse.map_or(0, |gradient| gradient.ticks) + rise + before + after + inversion,
            Self::Homospoil { wait, .. } => 2 * wait,
        }
    }

    pub(super) fn activates_gradient(&self) -> bool {
        match *self {
            Self::Recovery { pulse, .. } => pulse.is_some_and(|gradient| gradient.amplitude != 0),
            Self::Profile { level, .. } | Self::Homospoil { level, .. } => level != 0,
        }
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let profile = matches!(self, Self::Profile { .. });
        let locked = node == "lock1";
        let receiver = if profile { 2 } else { 1 };
        let phases = [0, 2, 1, 3];
        table(fifo, receiver, &phases);
        fifo.code.extend([TASSIGN, receiver, CTSS, PHASE_OPH]);
        table(fifo, 0, &phases);

        match node {
            "rf1" => {
                observe_phase(fifo, 0);
                fifo.pending
                    .extend([0x1c00_0000 | scan.observe_power, 0x0802_9029]);
                scan.probe_trigger(fifo);
            }
            "lock1" => {}
            _ => {
                if node == "rf2" {
                    fifo.phase(PHASE_ZERO);
                    fifo.pending.push(0x0802_8028);
                }
                fifo.delay(scan.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
            }
        }

        match *self {
            Self::Recovery { pulse, wait } => {
                gradient_pulse(fifo, node, pulse);
                if !locked {
                    fifo.delay(wait);
                }
            }
            Self::Homospoil { level, wait } => {
                if node == "pfg1" {
                    set_gradient(fifo, level);
                }
                if !locked {
                    fifo.delay(wait);
                }
            }
            Self::Profile { .. } if node == "rf2" => decoupling_on(scan, fifo),
            _ => {}
        }

        if node == "rf1" {
            hard_pulse(scan, fifo, 0, scan.observe_width);
        } else if !locked && (node != "rf2" || !profile || !programmed(scan)) {
            fifo.delay(scan.observe_width);
        }
        if let Self::Profile {
            pulse,
            level,
            rise,
            before,
            after,
            inversion,
            power,
        } = *self
        {
            fifo.flush();
            table(fifo, 1, &[1, 3, 2, 0]);
            if node == "rf1" {
                observe_phase(fifo, 1);
                fifo.pending.extend([0x1c00_0000 | power, 0x0802_9029]);
            }
            if !locked && (node != "rf2" || !programmed(scan)) {
                gradient_pulse(fifo, node, pulse);
                fifo.delay(before);
                if node == "rf1" {
                    hard_pulse(scan, fifo, 1, inversion);
                    fifo.pending.push(0x0802_9029);
                } else {
                    fifo.delay(inversion);
                }
                fifo.delay(after);
                if node == "pfg1" {
                    set_gradient(fifo, level);
                }
                fifo.delay(rise);
            }
        }

        if node == "rf2" {
            if !profile {
                decoupling_on(scan, fifo);
            }
            decoupling_off(
                scan,
                fifo,
                profile
                    .then_some(scan.observe_width + self.ticks())
                    .unwrap_or(0),
            );
        } else if node == "rf1" {
            scan.observe_sampling(fifo);
        } else if !locked {
            fifo.delay(scan.receiver_delay);
            if node == "ddr1" {
                fifo.flush();
                receive(fifo)?;
            } else {
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
            }
        }

        if !locked {
            if let Self::Homospoil { wait, .. } = *self {
                fifo.delay(wait);
            }
            match node {
                "rf1" => fifo.pending.push(0x0802_9029),
                "rf2" => fifo.pending.push(0x0802_8028),
                "pfg1" => {
                    if !matches!(self, Self::Recovery { .. }) {
                        set_gradient(fifo, 0);
                    }
                    set_gradient(fifo, 0);
                }
                _ => {}
            }
            fifo.delay(320);
        }
        Ok(())
    }
}

fn gradient_pulse(fifo: &mut Fifo, node: &str, pulse: Option<Gradient>) {
    let Some(pulse) = pulse.filter(|_| node != "lock1") else {
        return;
    };
    if node == "pfg1" {
        set_gradient(fifo, pulse.amplitude);
    }
    fifo.delay(pulse.ticks);
    if node == "pfg1" {
        set_gradient(fifo, 0);
    }
}

fn hard_pulse(scan: &Onepul, fifo: &mut Fifo, phase: u32, width: u64) {
    fifo.pending.push(0x0803_9039);
    observe_phase(fifo, phase);
    scan.hard_pulse(fifo, width, 0x0800_9000);
}

fn programmed(scan: &Onepul) -> bool {
    matches!(scan.decoupling, AcquisitionDecoupling::PhaseModulated(_))
}

fn decoupling_on(scan: &Onepul, fifo: &mut Fifo) {
    match &scan.decoupling {
        AcquisitionDecoupling::PhaseModulated(_) => scan.start_decoupling(fifo),
        AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(power)) => {
            fifo.pending
                .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | power]);
        }
        _ => {}
    }
}

fn decoupling_off(scan: &Onepul, fifo: &mut Fifo, elapsed: u64) {
    if programmed(scan) {
        let ticks = elapsed + scan.receiver_delay + scan.acquisition_delay + scan.acquisition;
        scan.stop_decoupling(fifo, ticks);
    } else {
        fifo.delay(scan.receiver_delay);
        fifo.delay(scan.acquisition_delay);
        fifo.delay(scan.acquisition);
        if matches!(scan.decoupling, AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(_))) {
            fifo.pending.extend([0x0800_6000, 0x0802_8028]);
        }
    }
}
