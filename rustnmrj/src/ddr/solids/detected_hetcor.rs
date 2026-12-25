// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, Fifo, Onepul, PHASE_ZERO, Parameters, Record, TICKS_2US, cpm::Cpm,
    delay_ticks, observe_phase, qmas, ramp::Ramp, spin::rotary_duration, table, transfers,
};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
#[path = "detected_inept.rs"]
mod detected_inept;
use detected_inept::Inept;

const AMP: [u32; 2] = [0x0802_9029, 0x0802_8028];
const READY: [u32; 2] = [0x0803_9039, 0x0803_8038];
const PULSE_END: [u32; 2] = [0x0800_9000, 0x0800_8000];

struct Transfer {
    ticks: u64,
    power: [u32; 2],
    ramp_channel: usize,
    ramp: Option<Ramp>,
}

impl Transfer {
    fn read(params: &Parameters, name: &str, from: usize) -> Result<Self> {
        let value = |prefix: &str, min, max| number(params, &format!("{prefix}{name}"), min, max);
        let to = 1 - from;
        let channels = match params.text(&format!("ch{name}")) {
            Some("fr") => [from, to],
            Some("to") => [to, from],
            _ => anyhow::bail!("400-MR detected HETCOR ch{name} must be fr or to"),
        };
        let shape = params
            .text(&format!("sh{name}"))
            .context("Missing CP shape")?;
        ensure!(
            matches!(shape, "c" | "l" | "t"),
            "Unsupported 400-MR CP shape {shape}"
        );
        let nuclei = name.to_ascii_lowercase();
        let mean = [
            number(params, &format!("aH{nuclei}"), 0.01, 4095.0)?,
            number(params, &format!("aX{nuclei}"), 0.01, 4095.0)?,
        ];
        let width = if shape == "c" {
            0.0
        } else {
            value("d", -4095.0, 4095.0)?
        };
        let slope = if shape == "t" {
            value("b", 1e-6, 1e6)?
        } else {
            1e12
        };
        let offset = value("of", -50_000.0, 50_000.0)?;
        let duration = seconds(params, &format!("t{name}"), 0.2e-6, 0.05)?;
        let step = f64::from(super::ramp::STEP_TICKS) * super::ramp::TICK;
        let ticks = delay_ticks((duration / step + 0.5).floor() * step);
        let ramp = (shape != "c" || offset.abs() >= 1.0)
            .then(|| {
                Ramp::build(
                    channels[0] == 0,
                    mean[channels[0]],
                    width,
                    slope,
                    offset,
                    ticks as u32,
                )
            })
            .transpose()?;
        Ok(Self {
            ticks,
            power: mean.map(fine),
            ramp_channel: channels[0],
            ramp,
        })
    }

    fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        id: u32,
        phases: [u32; 2],
        unpublished: (usize, u32),
    ) {
        let rf = channel(node);
        for current in [1 - self.ramp_channel, self.ramp_channel] {
            if rf == Some(current) {
                fifo.pending.push(AMP[current]);
            }
            if current == unpublished.0 {
                fifo.flush();
                transfers::publish(fifo, phases[current], [unpublished.1; 4]);
            }
            if rf == Some(current) {
                observe_phase(fifo, phases[current]);
                fifo.pending.push(0x0800_6006);
            }
        }
        if let Some(current) = rf {
            if let Some(ramp) = &self.ramp
                && current == self.ramp_channel
            {
                fifo.pending.push(0x1c00_0000 | ramp.fine);
                ramp.play(fifo, scan.scans, id);
            } else {
                fifo.pending.push(0x1c00_0000 | self.power[current]);
                fifo.delay(self.ticks);
            }
            fifo.pending.extend([0x0800_6000, AMP[current]]);
        } else if node != "lock1" {
            fifo.delay(self.ticks);
        }
    }
}

enum Evolution {
    Inversion {
        seconds: f64,
        ticks: u64,
        power: u32,
    },
    Decoupled(AcquisitionDecoupling),
}

enum Conversion {
    Contact(Transfer),
    Inept(Inept),
}

pub(super) struct Settings {
    first: Transfer,
    conversion: Conversion,
    excitation: u64,
    proton_power: u32,
    carbon_width: u64,
    carbon_power: u32,
    evolution: Evolution,
    constant_time: bool,
    rotary: u64,
    rotary_power: u32,
    z_filter: u64,
    acquisition: AcquisitionDecoupling,
    first_id: u32,
    evolution_id: u32,
    second_id: u32,
    acquisition_id: u32,
}

impl Settings {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let first = Transfer::read(params, "HX", 0)?;
        let conversion = if params.text("seqfil") == Some("idInept") {
            Conversion::Inept(Inept::read(params)?)
        } else {
            Conversion::Contact(Transfer::read(params, "XH", 1)?)
        };
        let evolution = if params.text("Hseq") == Some("pipulse") {
            let width = seconds(params, "pwH180", 0.05e-6, 100e-6)?;
            Evolution::Inversion {
                seconds: width,
                ticks: delay_ticks(width),
                power: fine(number(params, "aH180", 0.0, 4095.0)?),
            }
        } else {
            Evolution::Decoupled(qmas::decoupling_on(params, "H")?)
        };
        let acquisition = qmas::decoupling_on(params, "X")?;
        let first_id = 1;
        let evolution_id = first_id + u32::from(first.ramp.is_some());
        let second_id = evolution_id
            + u32::from(matches!(
                evolution,
                Evolution::Decoupled(AcquisitionDecoupling::PhaseModulated(_))
            ));
        let acquisition_id = second_id
            + match &conversion {
                Conversion::Contact(second) => u32::from(second.ramp.is_some()),
                Conversion::Inept(inept) => inept.patterns(),
            };
        Ok(Self {
            first,
            conversion,
            excitation: delay_ticks(seconds(params, "pwH90", 0.05e-6, 100e-6)?),
            proton_power: fine(number(params, "aH90", 0.0, 4095.0)?),
            carbon_width: delay_ticks(seconds(params, "pwX90", 0.05e-6, 100e-6)?),
            carbon_power: fine(number(params, "aX90", 0.0, 4095.0)?),
            evolution,
            constant_time: number(params, "sw1", 1.0, 100_000.0)? > 1000.0,
            rotary: delay_ticks(rotary_duration(params)?),
            rotary_power: fine(number(params, "aHrr", 0.0, 4095.0)?),
            z_filter: delay_ticks(seconds(params, "tZF", 0.0, 1.0)?),
            acquisition,
            first_id,
            evolution_id,
            second_id,
            acquisition_id,
        })
    }

    pub(super) fn records(&self, node: &str, records: &mut Vec<Record>) {
        let Some(current) = channel(node) else { return };
        if let Some(ramp) = &self.first.ramp
            && current == self.first.ramp_channel
        {
            records.push(ramp.record(self.first_id));
        }
        if let Evolution::Decoupled(AcquisitionDecoupling::PhaseModulated(program)) =
            &self.evolution
            && current == 0
        {
            records.push(program.record(self.evolution_id));
        }
        match &self.conversion {
            Conversion::Contact(transfer) => {
                if let Some(ramp) = &transfer.ramp
                    && current == transfer.ramp_channel
                {
                    records.push(ramp.record(self.second_id));
                }
            }
            Conversion::Inept(inept) if current == 0 => inept.records(self.second_id, records),
            Conversion::Inept(_) => {}
        }
        if let AcquisitionDecoupling::PhaseModulated(program) = &self.acquisition
            && current == 1
        {
            records.push(program.record(self.acquisition_id));
        }
    }
}

pub(super) struct DetectedHetcor {
    pub(super) settings: Arc<Settings>,
    evolution: u64,
    echo_half: Option<u64>,
    balance: u64,
    carbon_phase: u32,
}

impl DetectedHetcor {
    pub(super) fn new(
        settings: Arc<Settings>,
        delay: f64,
        maximum: f64,
        index: u32,
        quadrature: bool,
    ) -> Self {
        let echo_half = match settings.evolution {
            Evolution::Inversion { seconds, .. } if delay > seconds => {
                Some(delay_ticks((delay - seconds) / 2.0))
            }
            _ => None,
        };
        let balance = if settings.constant_time {
            delay_ticks((maximum - delay).max(0.0))
        } else {
            0
        };
        Self {
            evolution: delay_ticks(delay),
            echo_half,
            balance,
            carbon_phase: (u32::from(matches!(settings.conversion, Conversion::Contact(_)))
                + 2 * (index % 2)
                + 3 * u32::from(quadrature))
                % 4,
            settings,
        }
    }

    pub(super) fn duty_times(&self, receiver: u64) -> (u64, u64) {
        let settings = &self.settings;
        let (conversion, conversion_idle) = match &settings.conversion {
            Conversion::Contact(transfer) => (transfer.ticks, 0),
            Conversion::Inept(inept) => inept.duty(),
        };
        let mut active =
            settings.first.ticks + conversion + 2 * settings.carbon_width + settings.excitation;
        let mut inactive = settings.z_filter + conversion_idle;
        let (evolution, inactive_evolution) = match settings.evolution {
            Evolution::Inversion { ticks, .. } => match self.echo_half {
                Some(half) => (ticks, 2 * half + self.balance),
                None => (0, self.evolution + self.balance),
            },
            Evolution::Decoupled(ref program) if enabled(program) => {
                (self.evolution + self.balance, 0)
            }
            _ => (0, self.evolution + self.balance),
        };
        active += evolution;
        inactive += inactive_evolution;
        if settings.rotary_power == 0 {
            inactive += 2 * settings.rotary;
        } else {
            active += 2 * settings.rotary;
        }
        if enabled(&settings.acquisition) {
            active += receiver;
        } else {
            inactive += receiver;
        }
        (active, inactive)
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let settings = &self.settings;
        let observe = node == "rf1";
        let decouple = node == "rf2";
        let timed = node != "lock1";
        let inept = matches!(settings.conversion, Conversion::Inept(_));
        let receiver_table = if inept { 11 } else { 0 };
        let receiver_phases: &[u32] = if inept {
            &detected_inept::RECEIVER
        } else {
            &[0, 2, 1, 3]
        };
        table(fifo, receiver_table, receiver_phases);
        fifo.code.extend([
            super::TASSIGN,
            receiver_table,
            super::CTSS,
            super::PHASE_OPH,
        ]);
        let excitation = u32::from(!inept);
        let cp1 = if inept { 1 } else { 3 };
        let f1 = if inept { 3 } else { 4 };
        let rotary = if inept { 4 } else { 5 };
        transfers::publish(fifo, excitation, [excitation; 4]);
        if observe {
            observe_phase(fifo, excitation);
        }
        transfers::publish(fifo, 2, [u32::from(inept); 4]);
        if observe {
            fifo.pending
                .extend([0x1c00_0000 | settings.proton_power, AMP[0]]);
            scan.probe_trigger(fifo);
            pulse(scan, fifo, 0, excitation, settings.excitation);
        } else if timed {
            if decouple {
                observe_phase(fifo, 2);
                fifo.pending
                    .extend([0x1c00_0000 | settings.first.power[1], AMP[1]]);
            }
            for ticks in [scan.d1, TICKS_2US, TICKS_2US, settings.excitation] {
                fifo.delay(ticks);
            }
        }
        settings.first.emit(
            scan,
            fifo,
            node,
            settings.first_id,
            [cp1, 2],
            (0, u32::from(inept)),
        );
        fifo.flush();
        transfers::publish(fifo, f1, [self.carbon_phase; 4]);
        if decouple {
            observe_phase(fifo, f1);
            fifo.pending.push(0x1c00_0000 | settings.carbon_power);
        }
        self.evolve(scan, fifo, node, f1);

        fifo.flush();
        table(
            fifo,
            rotary,
            if inept {
                &detected_inept::ROTARY
            } else {
                &[0, 2, 0, 2]
            },
        );
        if decouple {
            observe_phase(fifo, rotary);
            fifo.pending.push(0x1c00_0000 | settings.carbon_power);
        }
        if timed {
            if settings.rotary_power > 0 {
                if observe {
                    fifo.pending.push(0x1c00_0000 | settings.rotary_power);
                    fifo.phase(PHASE_ZERO);
                    fifo.pending.push(0x0800_6006);
                }
                fifo.delay(settings.rotary);
                if observe {
                    fifo.phase(PHASE_ZERO + 1);
                }
                fifo.delay(settings.rotary);
                if observe {
                    fifo.pending.push(0x0800_6000);
                }
            } else {
                fifo.delay(2 * settings.rotary);
            }
        }
        match &settings.conversion {
            Conversion::Contact(transfer) => {
                fifo.flush();
                transfers::publish(fifo, 7, [0, 0, 1, 1]);
                if observe {
                    observe_phase(fifo, 7);
                    fifo.pending.push(0x1c00_0000 | transfer.power[0]);
                }
                if timed {
                    fifo.delay(settings.z_filter);
                    if decouple {
                        pulse(scan, fifo, 1, 5, settings.carbon_width);
                    } else {
                        fifo.delay(settings.carbon_width);
                    }
                }
                transfer.emit(scan, fifo, node, settings.second_id, [7, 6], (1, 1));
            }
            Conversion::Inept(conversion) => conversion.emit(
                scan,
                fifo,
                node,
                settings.second_id,
                settings.z_filter,
                settings.carbon_width,
            ),
        }
        if observe {
            scan.observe_acquire(fifo);
        } else if decouple {
            let id = settings.acquisition_id;
            let remainder = if inept {
                fifo.delay(scan.receiver_delay);
                0
            } else {
                scan.receiver_delay
            };
            transfers::start(&settings.acquisition, fifo, id, scan.scans);
            transfers::stop(
                &settings.acquisition,
                fifo,
                id,
                &[remainder, scan.acquisition_delay, scan.acquisition],
            );
            fifo.pending.push(AMP[1]);
        } else if timed {
            fifo.delay(scan.receiver_delay);
            if node == "ddr1" {
                fifo.flush();
                receive(fifo)?;
            } else {
                fifo.delay(scan.acquisition_delay);
                fifo.delay(scan.acquisition);
            }
        }
        Ok(())
    }

    fn evolve(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, phase: u32) {
        let settings = &self.settings;
        if node == "lock1" {
            return;
        }
        if node == "rf1" {
            match &settings.evolution {
                Evolution::Decoupled(AcquisitionDecoupling::PhaseModulated(program)) => {
                    program.observe_window(
                        fifo,
                        settings.evolution_id,
                        scan.scans,
                        self.evolution + settings.carbon_width + self.balance,
                    );
                    return;
                }
                Evolution::Decoupled(AcquisitionDecoupling::Cpm(Cpm::Cw(power))) => {
                    fifo.pending
                        .extend([AMP[0], 0x0800_6006, 0x1c00_0000 | power]);
                }
                _ => {}
            }
        }
        if let (Some(half), Evolution::Inversion { ticks, power, .. }) =
            (self.echo_half, &settings.evolution)
        {
            if node == "rf1" {
                fifo.phase(PHASE_ZERO);
                fifo.pending.push(0x1c00_0000 | power);
                fifo.delay(half);
                fifo.pending.push(READY[0]);
                fifo.phase(PHASE_ZERO);
                scan.hard_pulse(fifo, *ticks, PULSE_END[0]);
                fifo.pending.push(AMP[0]);
            } else {
                fifo.delay(half);
                fifo.delay(*ticks);
            }
            fifo.delay(half);
        } else {
            fifo.delay(self.evolution);
        }
        if node == "rf2" {
            pulse(scan, fifo, 1, phase, settings.carbon_width);
        } else {
            fifo.delay(settings.carbon_width);
        }
        fifo.delay(self.balance);
        if node == "rf1"
            && matches!(
                settings.evolution,
                Evolution::Decoupled(AcquisitionDecoupling::Cpm(Cpm::Cw(_)))
            )
        {
            fifo.pending.extend([0x0800_6000, AMP[0]]);
        }
    }
}

fn pulse(scan: &Onepul, fifo: &mut Fifo, channel: usize, phase: u32, width: u64) {
    fifo.pending.push(READY[channel]);
    observe_phase(fifo, phase);
    scan.hard_pulse(fifo, width, PULSE_END[channel]);
}

fn channel(node: &str) -> Option<usize> {
    match node {
        "rf1" => Some(0),
        "rf2" => Some(1),
        _ => None,
    }
}

fn enabled(decoupling: &AcquisitionDecoupling) -> bool {
    !matches!(decoupling, AcquisitionDecoupling::Cpm(Cpm::Off))
}

fn number(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    let value = params
        .number(name)
        .with_context(|| format!("Missing {name}"))?;
    ensure!(
        (min..=max).contains(&value),
        "400-MR detected HETCOR {name}={value} is outside {min}–{max}"
    );
    Ok(value)
}

fn seconds(params: &Parameters, name: &str, min: f64, max: f64) -> Result<f64> {
    let unit = if params.is_pulse(name) { 1e-6 } else { 1.0 };
    Ok(number(params, name, min / unit, max / unit)? * unit)
}

fn fine(value: f64) -> u32 {
    (value * (65535.0 / 4095.0)) as u32
}
