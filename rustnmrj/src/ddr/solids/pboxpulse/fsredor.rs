// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    AMPLIFIER, ATTENUATOR_TICKS, AcquisitionDecoupling, CTSS, CalibratedShape, Contact, Fifo,
    OBSERVE_POST, OBSERVE_READY, Onepul, PHASE_OPH, Record, Startup, TASSIGN, TICKS_2US,
    binary_table, cpm, default_wave_grid, delay_ticks, observe_phase, qmas, render_samples,
    rounded_width, saved_rate, table, transfers,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const COUNT: u32 = 37;
const LOOP_INDEX: u32 = 38;
const XY_INDEX: u32 = 40;
const XY_PHASE: u32 = 41;
const RF3_READY: u32 = 0x0803_8038;
const RF3_POST: u32 = 0x0800_8000;
const RF3_BLANK: u32 = 0x0802_e000;

struct Widths {
    rotor: u64,
    edge: u64,
    spacing: u64,
    hard: u64,
    before_shape: u64,
    after_shape: u64,
    shape: u64,
    shape_padding: [u64; 2],
}

pub(in super::super) struct FrequencySelective {
    shapes: [CalibratedShape; 2],
    initial_coarse: [f64; 2],
    timing: Widths,
    mixing: AcquisitionDecoupling,
    use_y_shape: bool,
    y_power: u32,
    x_prepower: u32,
    repeats: u32,
    stock_duty: f64,
}

impl FrequencySelective {
    pub(in super::super) fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            params.text("shHX") == Some("c")
                && params.text("chHX") == Some("fr")
                && params.number("ofHX") == Some(0.0),
            "400-MR fsredor requires a constant on-carrier HX contact"
        );
        let use_y_shape = match params.text("Rmode") {
            Some("y") => true,
            Some("n") => false,
            _ => anyhow::bail!("400-MR fsredor expects Rmode y or n"),
        };
        let bound = |name, low, high| -> Result<f64> {
            let value = params
                .number(name)
                .with_context(|| format!("Missing fsredor {name}"))?;
            ensure!((low..=high).contains(&value), "Invalid fsredor {name}");
            Ok(value)
        };
        let seconds = |name, low, high| -> Result<f64> {
            let scale = if params.is_pulse(name) { 1e-6 } else { 1.0 };
            Ok(bound(name, low / scale, high / scale)? * scale)
        };
        let fine = |amplitude: f64| (amplitude * (65535.0 / 4095.0)) as u32;
        let width_x = seconds("pwXg", 10e-6, 0.05)?;
        let width_y = seconds("pwYg", 10e-6, 0.05)?;
        let y_shape_fine = bound("aYg", 0.0, 4095.0)?;
        let shapes = [
            sinc180r(
                width_x,
                bound("ofXg", -50_000.0, 50_000.0)?,
                bound("dbXg", -16.0, 63.0)?,
                y_shape_fine,
            )?,
            sinc180r(
                width_y,
                bound("ofYg", -50_000.0, 50_000.0)?,
                bound("dbYg", -16.0, 63.0)?,
                y_shape_fine,
            )?,
        ];
        let expected_span = shapes[0]
            .width
            .max(if use_y_shape { shapes[1].width } else { 0 });
        let half_pad = [0, 1].map(|index| (expected_span.saturating_sub(shapes[index].width)) / 2);
        ensure!(
            shapes[0].width.is_multiple_of(2)
                && (!use_y_shape || shapes[1].width.is_multiple_of(2))
                && (half_pad[0] == 0 || half_pad[0] >= 4)
                && (!use_y_shape || half_pad[1] == 0 || half_pad[1] >= 4),
            "400-MR fsredor waveform cannot be centered on the firmware tick grid"
        );
        let rotor = 1.0 / saved_rate(params)?;
        let hard = seconds("pwY180", 0.05e-6, 100e-6)?;
        let edge = (rotor - hard) / 2.0;
        let spacing = edge - hard / 2.0;
        ensure!(
            spacing > 0.0,
            "400-MR fsredor hard pulses overlap at the saved rotor rate"
        );
        let longest = width_x.max(width_y);
        let mut multiples = ((longest - hard / 2.0) / rotor) as i32;
        multiples += multiples % 2;
        let mut lead = (f64::from(multiples) * rotor - longest - hard) / 2.0;
        if lead < 0.0 {
            multiples += 2;
            lead = (f64::from(multiples) * rotor - longest - hard) / 2.0;
        }
        ensure!(
            lead >= 0.0
                && expected_span + delay_ticks(hard) <= delay_ticks(f64::from(multiples) * rotor),
            "400-MR fsredor shape overlaps a rotor window"
        );
        let revolutions = (bound("nRotor", 0.0, 32767.0)? + 0.5) as u32 / 2;
        // setdseq forces TPPM even when a different selector has been saved.
        let mut mixing_parameters = params.clone();
        mixing_parameters.set("Rseq", "tppm".into());
        let mixing = qmas::decoupling_on(&mixing_parameters, "R")?;
        ensure!(
            matches!(
                mixing,
                AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(_) | cpm::Cpm::Off)
            ),
            "400-MR fsredor currently supports CW or zero-amplitude R decoupling"
        );
        let echo = if use_y_shape {
            width_x.max(width_y)
        } else {
            width_x
        };
        let stock_mix = f64::from(revolutions) * (rotor - hard) + rotor - echo;
        ensure!(
            stock_mix >= 0.0,
            "400-MR fsredor has a negative legacy R duty interval"
        );
        let stock_duty = 2.0 * f64::from(revolutions) * hard
            + echo
            + if matches!(mixing, AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(_))) {
                stock_mix
            } else {
                0.0
            };
        Ok(Self {
            shapes,
            initial_coarse: [bound("tpwr", -16.0, 63.0)?, bound("dpwr2", -16.0, 63.0)?],
            timing: Widths {
                rotor: delay_ticks(rotor),
                edge: delay_ticks(edge),
                spacing: delay_ticks(spacing),
                hard: delay_ticks(hard),
                before_shape: delay_ticks(lead),
                after_shape: delay_ticks(lead + hard / 2.0),
                shape: expected_span,
                shape_padding: half_pad,
            },
            mixing,
            use_y_shape,
            y_power: fine(bound("aY180", 0.0, 4095.0)?),
            x_prepower: fine(bound("aXg", 0.0, 4095.0)?),
            repeats: 2 * revolutions,
            stock_duty,
        })
    }

    pub(in super::super) fn starts_rf3(&self) -> bool {
        self.repeats > 0 || self.use_y_shape
    }

    pub(in super::super) fn count_register(&self) -> (usize, u32) {
        (COUNT as usize, self.repeats.wrapping_sub(1))
    }

    pub(in super::super) fn ticks(&self) -> u64 {
        let t = &self.timing;
        let train = if self.repeats > 0 {
            2 * (t.rotor + t.edge + t.hard + u64::from(self.repeats - 1) * (t.spacing + t.hard))
        } else {
            0
        };
        train + 4 * ATTENUATOR_TICKS + t.before_shape + t.shape + t.after_shape
    }

    pub(in super::super) fn duty(&self) -> f64 {
        self.stock_duty
            .max(self.ticks() as f64 / super::super::super::CLOCK)
    }

    pub(in super::super) fn coarse(&self) -> [f64; 3] {
        [
            self.initial_coarse[0].max(self.shapes[0].coarse),
            f64::NEG_INFINITY,
            self.initial_coarse[1].max(self.shapes[1].coarse),
        ]
    }

    pub(in super::super) fn power(
        &self,
        scan: &Onepul,
        contact: &Contact,
        readout: (u32, u64),
    ) -> [(u32, u64); 3] {
        let (mix_power, mix_ticks) = match self.mixing {
            AcquisitionDecoupling::Cpm(cpm::Cpm::Cw(fine)) => (fine, self.ticks()),
            _ => (0, 0),
        };
        [
            (
                scan.observe_power
                    .max(self.shapes[0].fine)
                    .max(self.x_prepower),
                contact.ticks + self.shapes[0].width,
            ),
            (
                contact
                    .excitation_power
                    .max(contact.proton_power)
                    .max(mix_power)
                    .max(readout.0),
                contact.proton_width + contact.ticks + mix_ticks + readout.1,
            ),
            (
                self.y_power.max(self.shapes[1].fine),
                u64::from(self.repeats) * 2 * self.timing.hard
                    + u64::from(self.use_y_shape) * self.shapes[1].width,
            ),
        ]
    }

    pub(in super::super) fn patterns(&self, node: &str) -> Option<Record> {
        match node {
            "rf1" => Some(self.shapes[0].record(1)),
            "rf3" if self.use_y_shape => Some(self.shapes[1].record(2)),
            _ => None,
        }
    }

    pub(in super::super) fn acquisition_id(&self) -> u32 {
        2 + u32::from(self.use_y_shape)
    }

    pub(in super::super) fn emit(
        &self,
        scan: &Onepul,
        contact: &Contact,
        fifo: &mut Fifo,
        node: &str,
        startup: Option<&Startup>,
        receive: impl FnOnce(&mut Fifo) -> Result<()>,
    ) -> Result<()> {
        let startup = startup.context("Use three-transmitter site settings for fsredor")?;
        let x = node == "rf1";
        let h = node == "rf2";
        let y = node == "rf3";
        let timed = node != "lock1";
        let (count, repetitions) = self.count_register();
        fifo.flush();
        fifo.code
            .extend([super::super::super::RTINIT, repetitions, count as u32]);
        table(fifo, 5, &[0, 2, 0, 2]);
        fifo.code.extend([TASSIGN, 5, CTSS, PHASE_OPH]);
        table(fifo, 1, &[3; 4]);
        if x {
            observe_phase(fifo, 1);
        }
        binary_table(fifo, 0, 4, 0xf);
        if h {
            observe_phase(fifo, 0);
        }
        if x {
            fifo.pending
                .extend([0x1c00_0000 | scan.observe_power, AMPLIFIER[0]]);
            fifo.delay(scan.d1);
            fifo.flush();
            fifo.code.extend([0xacd0_0137, 9]);
            fifo.delay(800);
            fifo.flush();
            fifo.code.extend([0xacd0_0137, 8]);
            fifo.delay(TICKS_2US);
        } else if timed {
            if h {
                fifo.pending
                    .extend([0x1c00_0000 | contact.excitation_power, AMPLIFIER[1]]);
            } else if y {
                fifo.pending.push(AMPLIFIER[1]);
            }
            for time in [scan.d1, 800, TICKS_2US] {
                fifo.delay(time);
            }
        }
        if h {
            fifo.pending.push(RF3_READY);
            observe_phase(fifo, 0);
            scan.hard_pulse(fifo, contact.proton_width, RF3_POST);
            fifo.pending.push(AMPLIFIER[1]);
        } else if timed {
            fifo.delay(contact.proton_width);
        }
        fifo.flush();
        binary_table(fifo, 2, 4, 0);
        if h || x {
            if h {
                observe_phase(fifo, 2);
            }
            let amp = if x { AMPLIFIER[0] } else { AMPLIFIER[1] };
            fifo.pending.push(amp);
            observe_phase(fifo, if x { 1 } else { 2 });
            let fine = if x {
                scan.observe_power
            } else {
                contact.proton_power
            };
            fifo.pending.extend([0x0800_6006, 0x1c00_0000 | fine]);
            fifo.delay(contact.ticks);
            fifo.pending.extend([0x0800_6000, amp]);
        } else if timed {
            fifo.delay(contact.ticks);
        }
        if h {
            transfers::start(&self.mixing, fifo, 0, scan.scans);
        }
        if x {
            fifo.pending.push(0x1c00_0000 | self.x_prepower);
        }
        if self.repeats > 0 {
            if y {
                fifo.pending.push(0x1c00_0000 | self.y_power);
            }
            if timed {
                fifo.delay(self.timing.rotor);
            }
            fifo.flush();
            fifo.code.extend([0xacd0_0065, 20, 26, XY_INDEX]);
            binary_table(fifo, 6, 8, 0x5a);
            self.wing(scan, fifo, node);
        }

        fifo.flush();
        table(fifo, 3, &[0, 1, 2, 3]);
        if x {
            observe_phase(fifo, 3);
        }
        binary_table(fifo, 4, 4, 0);
        if y {
            observe_phase(fifo, 4);
        }
        self.inversion(fifo, node, startup)?;
        if self.repeats > 0 {
            if y {
                fifo.pending.push(0x1c00_0000 | self.y_power);
            }
            self.wing(scan, fifo, node);
            if timed {
                fifo.delay(self.timing.rotor);
            }
        }
        match node {
            "rf1" => scan.observe_acquire(fifo),
            "rf2" => {
                transfers::stop(&self.mixing, fifo, 0, &[]);
                scan.decoupling.emit_dseq_window(
                    fifo,
                    self.acquisition_id(),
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

    fn inversion(&self, fifo: &mut Fifo, node: &str, startup: &Startup) -> Result<()> {
        if node == "lock1" {
            return Ok(());
        }
        let x = node == "rf1";
        let y = node == "rf3";
        let board_shape = usize::from(y);
        let width = &self.timing;
        if x || y {
            let rf = &startup.channels[if x { 0 } else { 2 }];
            let shape = &self.shapes[board_shape];
            let shaped = rf.coarse_word(shape.coarse)?;
            let base = rf.coarse_word(self.initial_coarse[board_shape])?;
            if x {
                fifo.pending.push(shaped);
                fifo.delay(ATTENUATOR_TICKS);
            } else {
                fifo.delay(ATTENUATOR_TICKS);
                fifo.pending.push(shaped);
            }
            fifo.pending.push(0x1c00_0000 | shape.fine);
            fifo.delay(width.before_shape);
            if x || self.use_y_shape {
                let padding = width.shape_padding[board_shape];
                if padding != 0 {
                    fifo.delay(padding);
                }
                fifo.pending.push(if x { OBSERVE_READY } else { RF3_READY });
                observe_phase(fifo, if x { 3 } else { 4 });
                fifo.pending
                    .extend([0x0800_6006, 0x0400_0000 | shape.state]);
                fifo.flush();
                fifo.code.extend([0xacd0_0008, board_shape as u32 + 1]);
                fifo.pending.extend([
                    0x0800_6000,
                    0x1000_0000,
                    0x1800_ffff,
                    if x { OBSERVE_POST } else { RF3_POST },
                    0x1800_ffff,
                ]);
                if padding != 0 {
                    fifo.delay(padding);
                }
            } else {
                fifo.delay(width.shape);
            }
            if x {
                fifo.pending.push(base);
                fifo.delay(ATTENUATOR_TICKS);
            } else {
                fifo.delay(ATTENUATOR_TICKS);
                fifo.pending.push(base);
            }
            fifo.delay(width.after_shape);
        } else {
            for ticks in [
                ATTENUATOR_TICKS,
                ATTENUATOR_TICKS,
                width.before_shape,
                width.shape,
                ATTENUATOR_TICKS,
                ATTENUATOR_TICKS,
                width.after_shape,
            ] {
                fifo.delay(ticks);
            }
        }
        Ok(())
    }

    fn wing(&self, scan: &Onepul, fifo: &mut Fifo, node: &str) {
        self.hard_y(scan, fifo, node, self.timing.edge);
        fifo.flush();
        let start = fifo.code.len();
        fifo.code.extend([0xacd0_0082, COUNT, LOOP_INDEX, 0]);
        self.hard_y(scan, fifo, node, self.timing.spacing);
        fifo.flush();
        if node != "lock1" {
            fifo.code[start + 3] = (fifo.code.len() - start - 1) as u32;
        }
        fifo.code.extend([0xacd0_0083, 0, LOOP_INDEX]);
    }

    fn hard_y(&self, scan: &Onepul, fifo: &mut Fifo, node: &str, spacing: u64) {
        fifo.flush();
        fifo.code.extend([TASSIGN, 6, XY_INDEX, XY_PHASE]);
        if node == "rf3" {
            fifo.phase(XY_PHASE);
        }
        fifo.code.extend([0xacd0_0064, 2, XY_INDEX]);
        if node == "rf3" {
            fifo.delay(spacing);
            fifo.pending.push(RF3_READY);
            fifo.phase(XY_PHASE);
            scan.hard_pulse(fifo, self.timing.hard, RF3_POST);
        } else if node != "lock1" {
            fifo.delay(spacing);
            fifo.delay(self.timing.hard);
        }
    }
}

fn sinc180r(width: f64, offset: f64, coarse: f64, fine: f64) -> Result<CalibratedShape> {
    let offset = (10.0 * offset).round_ties_even() / 10.0;
    let (states, step) = default_wave_grid(rounded_width(width), offset, 200.0, 24.0);
    let last = (states - 1) as f64;
    let positions = (0..states).map(|index| 1.0 - 2.0 * index as f64 / last);
    let amplitude = |position: f64| {
        let theta = std::f64::consts::PI * position;
        if theta == 0.0 {
            1.0
        } else {
            theta.sin() / theta
        }
    };
    let peak = positions.clone().map(amplitude).fold(0.0, f64::max);
    let shift = 360.0 * offset * step;
    let text = render_samples(positions.enumerate().map(|(i, position)| {
        let phase = (i as f64 + 0.5 - states as f64 / 2.0) * shift;
        // Pbox rounds signed phases to millidegrees before wrapping to a circle.
        let rounded = phase.signum() * ((phase / 0.001).abs() + 0.500_001).floor();
        (
            rounded.rem_euclid(360_000.0) as u32,
            (1_024_000.0 * amplitude(position) / peak).round_ties_even() as u32,
        )
    }));
    CalibratedShape::generated(&text, width, coarse, fine)
}
