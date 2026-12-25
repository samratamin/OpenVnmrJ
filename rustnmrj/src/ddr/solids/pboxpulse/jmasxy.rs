// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AMPLIFIER, ATTENUATOR_SETTLE, ATTENUATOR_TICKS, AcquisitionDecoupling, CTSS, CalibratedShape,
    Fifo, OBSERVE_BLANK, OBSERVE_POST, OBSERVE_READY, Onepul, PHASE_OPH, PHASE_ZERO, Record, Rsnob,
    SHAPE_UNBLANK, Startup, TASSIGN, TICKS_2US, cpm, delay_ticks, observe_phase, qmas,
    rotor_delays, rotor_half, rsnob, saved_rate, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const RF3_BLANK: u32 = 0x0802_e000;
const RF3_READY: u32 = 0x0803_8038;
const RF3_POST: u32 = 0x0800_8000;

pub(in super::super) struct Settings {
    shapes: [CalibratedShape; 3],
    base: [f64; 2],
    gaps: [u64; 2],
    half: f64,
    suppress_half: f64,
    tau: [f64; 2],
    mix: AcquisitionDecoupling,
    proton_width: u64,
    width: u64,
    half_hard: f64,
    into_cp: [u32; 2],
    pulse_fine: [u32; 3],
    contact: u64,
    stock_duty: f64,
    maximum_d2: f64,
    nco: bool,
}

impl Settings {
    pub(in super::super) fn read(params: &Parameters, maximum_d2: f64) -> Result<Self> {
        let nco = params.text("seqfil") == Some("jmasnco2d");
        let groups = if nco {
            ["Xshco", "Ysh", "Xshca"]
        } else {
            ["Xshca", "Ysh", "Xshco"]
        };
        let shape = |group| -> Result<CalibratedShape> {
            let s = Rsnob::read_group(params, group)?;
            CalibratedShape::generated(
                &rsnob(s.width, s.offset, s.phase),
                s.nominal,
                s.coarse,
                s.fine,
            )
        };
        let shapes = [shape(groups[0])?, shape(groups[1])?, shape(groups[2])?];
        ensure!(
            shapes[0].nominal == shapes[1].nominal && shapes[0].width == shapes[1].width,
            "400-MR NCA and NCO J-MAS require equal RF1 and RF3 shaped pulse widths"
        );
        let number = |name, lower, upper| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing J-MAS {name}"))?;
            ensure!((lower..=upper).contains(&value), "Invalid J-MAS {name}");
            Ok(value)
        };
        let seconds = |name, lower, upper| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(number(name, lower / scale, upper / scale)? * scale)
        };
        let fine =
            |name| -> Result<u32> { Ok((number(name, 0.0, 4095.0)? * (65535.0 / 4095.0)) as u32) };
        let rate = saved_rate(params)?;
        let nominal = shapes[0].nominal;
        let half = rotor_half(nominal, rate);
        let suppress_duration = shapes[2].nominal;
        let suppress_half =
            (suppress_duration + 2.0 * (rotor_half(suppress_duration, rate) + 2.5e-6)) / 2.0;
        ensure!(
            suppress_duration == nominal,
            "400-MR J-MAS requires equal shaped refocusing and suppression widths"
        );
        let pwx = seconds("pwX90", 0.05e-6, 100e-6)?;
        let pwy = seconds("pwY90", 0.05e-6, 100e-6)?;
        ensure!(
            pwx == pwy,
            "400-MR J-MAS requires centered RF1 and RF3 hard pulses of equal width"
        );
        ensure!(
            params.text("shHY") == Some("c")
                && params.text("chHY") == Some("fr")
                && params.number("ofHY") == Some(0.0),
            "400-MR J-MAS requires constant on-carrier HY contact"
        );
        let mix = qmas::decoupling_on(params, "Hmix")?;
        ensure!(
            matches!(
                mix,
                AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(_) | cpm::Cpm::Off)
            ),
            "400-MR J-MAS currently supports CW or off during mixing"
        );
        let tau = [seconds("taua", 0.0, 1.0)?, seconds("taub", 0.0, 1.0)?];
        let half_window = (nominal + 2.0 * (half + 2.5e-6)) / 2.0;
        let points = number("ni", 1.0, 8192.0)?;
        let sw = number("sw1", 1.0, 10_000_000.0)?;
        ensure!(
            tau[0] >= points / (2.0 * sw) + half_window,
            "400-MR J-MAS ni exceeds the saved first refocusing delay"
        );
        let proton = seconds("pwH90", 0.05e-6, 100e-6)?;
        let hy = seconds("tHY", 0.2e-6, 0.05)?;
        let original_mix_time = 2.0 * tau[0] + 2.0 * tau[1] - 2.0 * half_window - suppress_half
            + 4.0 * half
            - pwx / 2.0
            - 2.0 * half_window;
        let stock_duty = proton
            + hy
            + 2.0 * nominal
            + suppress_duration
            + if matches!(mix, AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(_))) {
                original_mix_time
            } else {
                0.0
            };
        let step = f64::from(super::super::ramp::STEP_TICKS) * super::super::ramp::TICK;
        Ok(Self {
            shapes,
            base: [number("tpwr", -16.0, 63.0)?, number("dpwr2", -16.0, 63.0)?],
            gaps: rotor_delays(half),
            half: half_window,
            suppress_half,
            tau,
            mix,
            proton_width: delay_ticks(proton),
            width: delay_ticks(pwx),
            half_hard: pwx / 2.0,
            into_cp: [fine("aHhy")?, fine("aYhy")?],
            pulse_fine: [fine("aX90")?, fine("aH90")?, fine("aY90")?],
            contact: delay_ticks((hy / step + 0.5).floor() * step),
            stock_duty,
            maximum_d2,
            nco,
        })
    }
}

pub(in super::super) struct JmasXy {
    settings: Arc<Settings>,
    waits: [u64; 4],
    suppress: Option<u64>,
    quadrature: bool,
}

impl JmasXy {
    pub(in super::super) fn new(
        settings: Arc<Settings>,
        evolution: f64,
        quadrature: bool,
    ) -> Result<Self> {
        let [taua, taub] = settings.tau;
        let d2half = evolution / 2.0;
        let half_hard = settings.half_hard;
        let shaped = settings.half;
        let suppress_half = settings.suppress_half;
        let needs_suppression = d2half >= suppress_half + half_hard;
        let first = taua - d2half - shaped;
        let mut second = taua + d2half - shaped - half_hard - 3e-6;
        let suppress = if needs_suppression {
            let wait = taua - shaped - suppress_half - 3e-6;
            ensure!(
                wait >= 0.0,
                "400-MR J-MAS suppressor overlaps the first refocusing pulse"
            );
            second = d2half - suppress_half - half_hard - 3e-6;
            Some(delay_ticks(wait))
        } else {
            None
        };
        let waits = [
            first,
            second,
            taub - half_hard - shaped,
            taub - shaped - 3e-6,
        ];
        ensure!(
            waits.iter().all(|&gap| gap >= 0.0),
            "400-MR J-MAS saved delays overlap the refocusing pulses"
        );
        Ok(Self {
            settings,
            waits: waits.map(delay_ticks),
            suppress,
            quadrature,
        })
    }

    fn shape_delays(&self) -> [u64; 10] {
        let [before, after] = self.settings.gaps;
        [
            ATTENUATOR_TICKS,
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
            before,
            SHAPE_UNBLANK,
            self.settings.shapes[0].width,
            after,
            ATTENUATOR_TICKS,
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
        ]
    }

    fn suppression_delays(&self) -> [u64; 8] {
        let [before, after] = self.settings.gaps;
        [
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
            before,
            SHAPE_UNBLANK,
            self.settings.shapes[2].width,
            after,
            ATTENUATOR_TICKS,
            ATTENUATOR_SETTLE,
        ]
    }

    fn mixing_ticks(&self) -> u64 {
        self.waits.iter().sum::<u64>()
            + self.settings.width
            + self.shape_delays().into_iter().sum::<u64>() * 2
            + self.suppress.map_or(0, |gap| {
                gap + self.suppression_delays().into_iter().sum::<u64>()
            })
    }

    pub(in super::super) fn ticks(&self) -> u64 {
        self.mixing_ticks() + self.settings.proton_width + self.settings.contact
    }

    pub(in super::super) fn duty(&self, readout: &AcquisitionDecoupling) -> f64 {
        let stock = self.settings.stock_duty
            + if matches!(readout, AcquisitionDecoupling::Cpm(cpm::Cpm::Off)) {
                0.0
            } else {
                self.settings.maximum_d2
            };
        stock.max(self.ticks() as f64 / super::super::super::CLOCK)
    }

    fn publish(fifo: &mut Fifo, index: u32, phases: [u32; 4]) {
        fifo.flush();
        transfers::publish(fifo, index, phases);
    }

    pub(in super::super) fn coarse(&self) -> [f64; 3] {
        let [x, y, suppress] = &self.settings.shapes;
        [
            self.settings.base[0].max(x.coarse).max(suppress.coarse),
            f64::NEG_INFINITY,
            self.settings.base[1].max(y.coarse),
        ]
    }

    pub(in super::super) fn power(&self, readout: (u32, u64)) -> [(u32, u64); 3] {
        let s = &self.settings;
        let [x, y, suppress] = &s.shapes;
        let mix = match s.mix {
            AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(fine)) => (fine, self.mixing_ticks()),
            _ => (0, 0),
        };
        let active_suppress = if self.suppress.is_some() {
            suppress.width
        } else {
            0
        };
        [
            (
                s.pulse_fine[0].max(x.fine).max(suppress.fine),
                s.width + 2 * x.width + active_suppress,
            ),
            (
                s.pulse_fine[1].max(s.into_cp[0]).max(mix.0).max(readout.0),
                s.proton_width + s.contact + mix.1 + readout.1,
            ),
            (
                s.pulse_fine[2].max(s.into_cp[1]).max(y.fine),
                s.width + s.contact + 2 * y.width,
            ),
        ]
    }

    pub(in super::super) fn patterns(&self, node: &str) -> Vec<Record> {
        match node {
            "rf1" => vec![
                self.settings.shapes[0].record(1),
                self.settings.shapes[2].record(4),
            ],
            "rf3" => vec![self.settings.shapes[1].record(2)],
            _ => Vec::new(),
        }
    }

    pub(in super::super) fn emit(
        &self,
        scan: &Onepul,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup = startup.context("Use three-transmitter site settings for NCA/NCO J-MAS")?;
        let x = node == "rf1";
        let h = node == "rf2";
        let y = node == "rf3";
        let timed = node != "lock1";
        let s = &self.settings;
        let x_first = if s.nco { [1, 0, 0, 0] } else { [0; 4] };
        Self::publish(fifo, 10, [0, 2, 0, 2]);
        fifo.code.extend([TASSIGN, 10, CTSS, PHASE_OPH]);
        Self::publish(fifo, 3, x_first);
        if x {
            observe_phase(fifo, 3);
        }
        Self::publish(fifo, 0, [1; 4]);
        if h {
            observe_phase(fifo, 0);
        }
        Self::publish(
            fifo,
            2,
            if self.quadrature {
                [1, 3, 1, 3]
            } else {
                [0, 2, 0, 2]
            },
        );
        let fine = if x {
            Some((s.shapes[0].fine, AMPLIFIER[0]))
        } else if h {
            Some((s.pulse_fine[1], AMPLIFIER[1]))
        } else if y {
            observe_phase(fifo, 2);
            Some((s.into_cp[1], AMPLIFIER[1]))
        } else {
            None
        };
        if let Some((fine, gates)) = fine {
            fifo.pending.extend([0x1c00_0000 | fine, gates]);
        }
        if x {
            scan.probe_trigger(fifo);
        } else if timed {
            for delay in [scan.d1, TICKS_2US, TICKS_2US] {
                fifo.delay(delay);
            }
        }
        if h {
            fifo.pending.push(RF3_READY);
            observe_phase(fifo, 0);
            scan.hard_pulse(fifo, s.proton_width, RF3_POST);
        } else if timed {
            fifo.delay(s.proton_width);
        }
        Self::publish(fifo, 1, [0; 4]);
        if h || y {
            if h {
                observe_phase(fifo, 1);
            }
            fifo.pending.push(AMPLIFIER[1]);
            let phase = if h { 1 } else { 2 };
            observe_phase(fifo, phase);
            fifo.pending
                .extend([0x0800_6006, 0x1c00_0000 | s.into_cp[usize::from(y)]]);
            fifo.delay(s.contact);
            fifo.pending.extend([0x0800_6000, AMPLIFIER[1]]);
        } else if timed {
            fifo.delay(s.contact);
        }
        if h {
            fifo.phase(PHASE_ZERO);
            transfers::start(&s.mix, fifo, 0, scan.scans);
        }
        Self::publish(fifo, 4, [0; 4]);
        if y {
            observe_phase(fifo, 4);
            fifo.pending.push(0x1c00_0000 | s.shapes[1].fine);
        }

        self.pair(fifo, node, startup, self.waits[0], [3, 4])?;
        if let Some(wait) = self.suppress {
            Self::publish(fifo, 5, [0; 4]);
            if x {
                observe_phase(fifo, 5);
                fifo.pending.push(0x1c00_0000 | s.shapes[2].fine);
                fifo.delay(wait);
                self.suppression(fifo, startup)?;
            } else if timed {
                fifo.delay(wait);
                for delay in self.suppression_delays() {
                    fifo.delay(delay);
                }
            }
        }
        Self::publish(fifo, 6, [0; 4]);
        if x {
            observe_phase(fifo, 6);
        }
        Self::publish(fifo, 7, [0; 4]);
        if y {
            observe_phase(fifo, 7);
        }
        if x || y {
            fifo.pending
                .push(0x1c00_0000 | s.pulse_fine[if x { 0 } else { 2 }]);
        }
        if timed {
            fifo.delay(self.waits[1]);
            if x || y {
                fifo.pending.push(if x { OBSERVE_READY } else { RF3_READY });
                observe_phase(fifo, if x { 6 } else { 7 });
                scan.hard_pulse(fifo, s.width, if x { OBSERVE_POST } else { RF3_POST });
                fifo.pending
                    .push(if x { AMPLIFIER[0] } else { AMPLIFIER[1] });
            } else {
                fifo.delay(s.width);
            }
        }
        Self::publish(fifo, 8, [0; 4]);
        if x {
            observe_phase(fifo, 8);
        }
        Self::publish(fifo, 9, [0; 4]);
        if y {
            observe_phase(fifo, 9);
        }
        self.pair(fifo, node, startup, self.waits[2], [8, 9])?;
        if timed {
            fifo.delay(self.waits[3]);
        }
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                transfers::stop(&s.mix, fifo, 0, &[]);
                scan.decoupling.emit_dseq_window(
                    fifo,
                    3,
                    scan.scans,
                    &scan.acquisition_durations(),
                );
                fifo.pending.push(AMPLIFIER[1]);
            }
            "rf3" => {
                fifo.pending.push(RF3_BLANK);
                for delay in scan.acquisition_durations() {
                    fifo.delay(delay);
                }
                fifo.pending.push(AMPLIFIER[1]);
            }
            "ddr1" => {
                fifo.delay(scan.receiver_delay);
                fifo.flush();
                receive(fifo)?;
            }
            "lock1" => {}
            _ => {
                for delay in scan.acquisition_durations() {
                    fifo.delay(delay);
                }
            }
        }
        Ok(())
    }

    fn pair(
        &self,
        fifo: &mut Fifo,
        node: &str,
        startup: &Startup,
        wait: u64,
        phases: [u32; 2],
    ) -> Result<()> {
        if node == "lock1" {
            return Ok(());
        }
        fifo.delay(wait);
        let s = &self.settings;
        let x = node == "rf1";
        if x || node == "rf3" {
            let contact = usize::from(!x);
            let board = if x { 0 } else { 2 };
            let blank = if x { OBSERVE_BLANK } else { RF3_BLANK };
            let amp = AMPLIFIER[contact];
            let shape = &s.shapes[contact];
            let coarse = startup.channels[board].coarse_word(shape.coarse)?;
            let base = startup.channels[board].coarse_word(s.base[contact])?;
            fifo.pending.push(blank);
            if x {
                fifo.pending.push(coarse);
                fifo.delay(ATTENUATOR_TICKS);
            } else {
                fifo.delay(ATTENUATOR_TICKS);
                fifo.pending.push(coarse);
            }
            fifo.pending.push(0x1c00_0000 | shape.fine);
            observe_phase(fifo, phases[contact]);
            fifo.delay(ATTENUATOR_SETTLE);
            fifo.pending.push(amp);
            fifo.delay(s.gaps[0]);
            fifo.delay(SHAPE_UNBLANK);
            fifo.pending.push(if x { OBSERVE_READY } else { RF3_READY });
            observe_phase(fifo, phases[contact]);
            Self::play(
                fifo,
                shape,
                contact as u32 + 1,
                if x { OBSERVE_POST } else { RF3_POST },
            );
            fifo.pending.extend([0x1800_ffff, amp]);
            fifo.delay(s.gaps[1]);
            if x {
                fifo.pending.extend([blank, base]);
                fifo.delay(ATTENUATOR_TICKS);
            } else {
                fifo.delay(ATTENUATOR_TICKS);
                fifo.pending.push(base);
            }
            fifo.delay(ATTENUATOR_SETTLE);
            if x {
                fifo.pending.push(amp);
            }
        } else {
            for (index, delay) in self.shape_delays().into_iter().enumerate() {
                fifo.delay(delay);
                if node == "rf2" && index == 5 {
                    fifo.pending.push(AMPLIFIER[1]);
                }
            }
        }
        Ok(())
    }

    fn suppression(&self, fifo: &mut Fifo, startup: &Startup) -> Result<()> {
        let s = &self.settings;
        let shape = &s.shapes[2];
        let channel = &startup.channels[0];
        shape.settle(fifo, channel.coarse_word(shape.coarse)?);
        observe_phase(fifo, 5);
        fifo.delay(ATTENUATOR_SETTLE);
        fifo.pending.push(AMPLIFIER[0]);
        fifo.delay(s.gaps[0]);
        fifo.delay(SHAPE_UNBLANK);
        fifo.pending.push(OBSERVE_READY);
        observe_phase(fifo, 5);
        Self::play(fifo, shape, 4, OBSERVE_POST);
        fifo.delay(s.gaps[1]);
        fifo.pending
            .extend([AMPLIFIER[0], OBSERVE_BLANK, channel.coarse_word(s.base[0])?]);
        fifo.delay(ATTENUATOR_SETTLE);
        fifo.pending.push(AMPLIFIER[0]);
        Ok(())
    }

    fn play(fifo: &mut Fifo, shape: &CalibratedShape, id: u32, post: u32) {
        fifo.pending
            .extend([0x0800_6006, 0x0400_0000 | shape.state]);
        fifo.flush();
        fifo.code.extend([0xacd0_0008, id]);
        fifo.pending
            .extend([0x0800_6000, 0x1000_0000, 0x1800_ffff, post]);
    }
}
