// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AcquisitionDecoupling, Contact, Fifo, Onepul, Parameters, PhasePulse, Record, TICKS_2US,
    coherent_train::{Method, Train, Wave},
    decoupling, delay_ticks, observe_phase, qmas, table, transfers,
};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const PROTON_AMP: u32 = 0x0802_8028;
const PROTON_READY: u32 = 0x0803_8038;
const OBSERVE_AMP: u32 = 0x0802_9029;
const MAX_WAVEFORM_BYTES: usize = 24 * 1024 * 1024;

pub(in crate::ddr) const NAMES: &[&str] = &[
    "hetcorlgcp2d_1",
    "hetcorpmlgcp2d_1",
    "hetcordumbolgcp2d_1",
    "hetcorsamlgcp2d_1",
];

pub(super) struct Settings {
    carbon_width: u64,
    carbon_power: u32,
    carbon_after: u32,
    train_power: u32,
    proton_tilt: u64,
    tilt_power: Option<u32>,
    mixing: u64,
    windows: Vec<Window>,
    records: Vec<Record>,
    pub(super) contact_id: u32,
    pub(super) acquisition_id: u32,
}

struct Pulse {
    id: u32,
    ticks: u64,
    step: u32,
    states: u32,
    words_per_state: u32,
    power: u32,
}

struct Window {
    prepare: Pulse,
    evolution: Option<Pulse>,
    return_to_plane: Option<Pulse>,
    store: Pulse,
    f1_half: u64,
}

struct Shape {
    width: f64,
    offset: f64,
    power: u32,
}

impl Shape {
    fn generate(&self, phase: &mut f64) -> Result<Wave> {
        let shape = PhasePulse::new(self.width, self.offset, *phase, 0.0)?;
        *phase = shape.ending_phase();
        let (step, states, words) = shape.into_waveform();
        Ok(Wave {
            step,
            states,
            words,
        })
    }
}

struct Waveforms {
    records: Vec<Record>,
    next: u32,
    bytes: usize,
}

impl Waveforms {
    fn register(&mut self, wave: Wave, power: u32) -> Result<Pulse> {
        self.bytes += wave.words.len() * size_of::<u32>();
        ensure!(
            self.bytes <= MAX_WAVEFORM_BYTES,
            "400-MR HETCOR waveforms exceed the controller download budget"
        );
        let id = self.next;
        self.next += 1;
        let pulse = Pulse {
            id,
            ticks: wave.ticks(),
            step: wave.step,
            states: wave.states,
            words_per_state: wave.words.len() as u32 / wave.states,
            power,
        };
        self.records
            .push(super::super::pattern::record(id, wave.words));
        Ok(pulse)
    }
}

impl Settings {
    pub(super) fn read(params: &Parameters, name: &str) -> Result<Self> {
        let method = match name {
            "hetcorlgcp2d_1" => Method::Fslg,
            "hetcorpmlgcp2d_1" => Method::Pmlg,
            "hetcordumbolgcp2d_1" => Method::Dumbo,
            "hetcorsamlgcp2d_1" => Method::Sam,
            _ => unreachable!("offset HETCOR sequence validated before loading"),
        };
        let number = |name: &str, min, max| {
            let value = params
                .number(name)
                .with_context(|| format!("Missing {name}"))?;
            ensure!(
                (min..=max).contains(&value),
                "400-MR offset HETCOR {name}={value} is outside {min}–{max}"
            );
            Ok::<_, anyhow::Error>(value)
        };
        let seconds = |name: &str, min, max| {
            let time_scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok::<_, anyhow::Error>(number(name, min / time_scale, max / time_scale)? * time_scale)
        };
        let power = |name: &str| -> Result<u32> {
            Ok((number(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32)
        };
        let shape = |suffix: &str| -> Result<Shape> {
            Ok(Shape {
                width: seconds(&format!("pw{suffix}"), 0.2e-6, 100e-6)?,
                power: power(&format!("a{suffix}"))?,
                offset: number(&format!("of{suffix}"), -50_000.0, 50_000.0)?,
            })
        };
        let separate_tilts = method == Method::Fslg;
        let prepare = shape(if separate_tilts { "Htilt1" } else { "H90" })?;
        let store = shape(if separate_tilts { "Htilt3" } else { "H90" })?;
        let return_to_plane = separate_tilts.then(|| shape("Htilt2")).transpose()?;
        let train = Train::read(params, method, "H")?;
        let carbon_width = seconds("pwX180", 0.0, 100e-6)?;
        let contact_ramp =
            params.text("shHX") != Some("c") || number("ofHX", -50_000.0, 50_000.0)?.abs() >= 1.0;
        let acquisition_pattern = matches!(
            qmas::decoupling(params)?,
            AcquisitionDecoupling::PhaseModulated(_)
        );
        let increments = number("ni", 2.0, 8192.0)? as u32;
        let first = number("d2", 0.0, 600.0)?;
        let sweep = number("sw1", 1.0, 100_000.0)?;
        let mut waves = Waveforms {
            records: Vec::new(),
            next: 1,
            bytes: 0,
        };
        let mut windows = Vec::with_capacity(increments as usize);
        let mut contact_id = 0;
        let mut acquisition_id = 0;

        for index in 0..increments {
            let mut accumulated = 0.0;
            let preparation = waves.register(prepare.generate(&mut accumulated)?, prepare.power)?;
            let requested = first + f64::from(index) / sweep;
            let evolution = train
                .build(train.repeats_for(requested), 0, &mut accumulated)?
                .map(|wave| waves.register(wave, train.power))
                .transpose()?;
            let f1_half = (evolution
                .as_ref()
                .map_or(0.0, |pulse| pulse.ticks as f64 / super::super::CLOCK)
                / 2.0
                - carbon_width / 2.0)
                .max(0.0);
            let return_pulse = return_to_plane
                .as_ref()
                .map(|shape| waves.register(shape.generate(&mut accumulated)?, shape.power))
                .transpose()?;
            let storage = waves.register(store.generate(&mut accumulated)?, store.power)?;
            if index == 0 {
                // These fixed patterns are emitted by Onepul after the first group's preparation.
                contact_id = waves.next;
                waves.next += u32::from(contact_ramp);
                acquisition_id = waves.next;
                waves.next += u32::from(acquisition_pattern);
            }
            windows.push(Window {
                prepare: preparation,
                evolution,
                return_to_plane: return_pulse,
                store: storage,
                f1_half: delay_ticks(f1_half),
            });
        }
        Ok(Self {
            carbon_width: delay_ticks(carbon_width),
            carbon_power: power("aX180")?,
            carbon_after: power("aX90")?,
            train_power: train.power,
            proton_tilt: delay_ticks(seconds(
                if separate_tilts {
                    "pwHtilt1"
                } else {
                    "pwHtilt"
                },
                0.0,
                100e-6,
            )?),
            tilt_power: separate_tilts.then_some(prepare.power),
            mixing: delay_ticks(seconds("tHmix", 0.0, 10.0)?),
            windows,
            records: waves.records,
            contact_id,
            acquisition_id,
        })
    }
}

pub(super) struct OffsetHetcor {
    pub(super) settings: Arc<Settings>,
    increment: u32,
    quadrature: bool,
}

impl OffsetHetcor {
    pub(super) fn new(settings: Arc<Settings>, increment: u32, quadrature: bool) -> Self {
        Self {
            settings,
            increment,
            quadrature,
        }
    }

    pub(super) fn records(&self) -> &[Record] {
        &self.settings.records
    }

    fn window(&self) -> &Window {
        &self.settings.windows[self.increment as usize]
    }

    pub(super) fn duty_ticks(&self) -> (u64, u64) {
        let window = self.window();
        let active = window.prepare.ticks
            + window
                .return_to_plane
                .as_ref()
                .map_or(0, |pulse| pulse.ticks)
            + window.store.ticks
            + self.settings.proton_tilt
            + 2 * window.f1_half
            + self.settings.carbon_width;
        (active, self.settings.mixing)
    }

    pub(super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let settings = &self.settings;
        let window = self.window();
        let observe = node == "rf1";
        let proton = node == "rf2";
        let passive = node != "lock1";
        let separate = window.return_to_plane.is_some();
        let extra = u32::from(separate);
        let observe_table = 5 + extra;
        let proton_table = 6 + extra;
        let receiver_table = 7 + extra;
        let tppi = 2 * (self.increment % 2);
        table(
            fifo,
            receiver_table,
            &[0, 1, 2, 3].map(|phase| (phase + tppi) % 4),
        );
        fifo.code.extend([
            super::TASSIGN,
            receiver_table,
            super::CTSS,
            super::PHASE_OPH,
        ]);
        transfers::publish(fifo, observe_table, [0, 1, 0, 1]);
        if observe {
            observe_phase(fifo, observe_table);
        }
        transfers::publish(fifo, 0, [1; 4]);
        if observe {
            fifo.pending
                .extend([0x1c00_0000 | settings.carbon_power, OBSERVE_AMP]);
            scan.probe_trigger(fifo);
        } else if proton {
            observe_phase(fifo, 0);
            fifo.pending
                .extend([0x1c00_0000 | window.prepare.power, PROTON_AMP]);
            for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                fifo.delay(ticks);
            }
        } else if passive {
            for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                fifo.delay(ticks);
            }
        }

        play_pulse(scan, fifo, node, &window.prepare, 0, None);
        if proton {
            fifo.pending.push(PROTON_AMP);
        }
        fifo.flush();
        transfers::publish(fifo, 1, [0; 4]);
        if proton {
            observe_phase(fifo, 1);
            if let Some(pulse) = &window.evolution {
                pulse.start(fifo, scan.scans);
                let elapsed = 2 * window.f1_half + settings.carbon_width;
                decoupling::stop_program(fifo, pulse.id, pulse.step, elapsed);
            } else {
                fifo.pending
                    .extend([0x0800_6006, 0x1c00_0000 | settings.train_power]);
                fifo.delay(window.f1_half);
                fifo.delay(settings.carbon_width);
                fifo.delay(window.f1_half);
                fifo.pending.extend([0x0800_6000, PROTON_AMP]);
            }
        } else if passive {
            fifo.delay(window.f1_half);
            if observe {
                if settings.carbon_width != 0 {
                    fifo.pending.push(0x0803_9039);
                    fifo.phase(super::PHASE_ZERO);
                    scan.hard_pulse(fifo, settings.carbon_width, 0x0800_9000);
                }
                fifo.pending.push(0x1c00_0000 | settings.carbon_after);
                observe_phase(fifo, observe_table);
            } else {
                fifo.delay(settings.carbon_width);
            }
            fifo.delay(window.f1_half);
        }
        if let Some(pulse) = &window.return_to_plane {
            play_pulse(scan, fifo, node, pulse, 2, Some([1; 4]));
        }
        let store = (3 + tppi + 3 * u32::from(self.quadrature)) % 4;
        play_pulse(scan, fifo, node, &window.store, 2 + extra, Some([store; 4]));
        if proton {
            fifo.pending.push(0x1c00_0000 | contact.excitation_power);
        }
        if passive {
            fifo.delay(settings.mixing);
        }
        hard_proton(scan, fifo, node, 3 + extra, [1; 4], contact.proton_width);
        if proton {
            fifo.pending.push(
                settings
                    .tilt_power
                    .map_or(PROTON_AMP, |power| 0x1c00_0000 | power),
            );
        }
        hard_proton(
            scan,
            fifo,
            node,
            4 + extra,
            [1, 1, 3, 3],
            settings.proton_tilt,
        );
        fifo.flush();
        transfers::publish(fifo, proton_table, [0, 0, 2, 2]);
        scan.contact_window(fifo, node, contact, [observe_table, proton_table]);
        if observe {
            scan.observe_acquire(fifo);
        } else if proton {
            let id = settings.acquisition_id;
            transfers::start(&scan.decoupling, fifo, id, scan.scans);
            transfers::stop(
                &scan.decoupling,
                fifo,
                id,
                &[
                    scan.receiver_delay,
                    scan.acquisition_delay,
                    scan.acquisition,
                ],
            );
            fifo.pending.push(PROTON_AMP);
        } else if passive {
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
}

impl Pulse {
    fn start(&self, fifo: &mut Fifo, scans: u32) {
        fifo.pending.extend([0x0800_6006, 0x1c00_0000 | self.power]);
        decoupling::start_program(
            fifo,
            self.id,
            self.step,
            self.states * self.step,
            self.words_per_state,
            scans,
        );
    }
}

fn play_pulse(
    scan: &Onepul,
    fifo: &mut Fifo,
    node: &str,
    pulse: &Pulse,
    phase: u32,
    publish: Option<[u32; 4]>,
) {
    if node == "rf2" {
        fifo.pending.push(PROTON_AMP);
    }
    if let Some(phases) = publish {
        fifo.flush();
        transfers::publish(fifo, phase, phases);
    }
    if node == "rf2" {
        observe_phase(fifo, phase);
        pulse.start(fifo, scan.scans);
        decoupling::stop_program(fifo, pulse.id, pulse.step, pulse.ticks);
    } else if node != "lock1" {
        fifo.delay(pulse.ticks);
    }
}

fn hard_proton(
    scan: &Onepul,
    fifo: &mut Fifo,
    node: &str,
    phase: u32,
    phases: [u32; 4],
    ticks: u64,
) {
    if node == "rf2" {
        fifo.pending.push(PROTON_READY);
    }
    fifo.flush();
    transfers::publish(fifo, phase, phases);
    if node == "rf2" {
        observe_phase(fifo, phase);
        scan.hard_pulse(fifo, ticks, 0x0800_8000);
    } else if node != "lock1" {
        fifo.delay(ticks);
    }
}
