// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::{
    CLOCK, EXECUTEPATTERN, Fifo, Patterns,
    pattern::Playback,
    startup::{Startup, integral},
};
use super::{Onepul, TICKS_2US, binary_table, delay_ticks, observe_phase};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(in crate::ddr) const NAMES: &[&str] = &["tunerp", "phtran"];

const ROUTE_TICKS: u64 = 11_204;
const ROUTE_SETTLING: u64 = 8_000;
const RECEIVER_START: u64 = 320;
const OBSERVE_AMP: u32 = 0x0802_9029;
const DECOUPLER_AMP: u32 = 0x0802_8028;

pub(super) struct Tuning {
    logical_channel: usize,
    power: u32,
    gain: u32,
    width: f64,
    transient: bool,
    playback: Option<Playback>,
}

impl Tuning {
    pub(super) fn read(params: &Parameters) -> Result<Self> {
        let logical_channel = integral(params, "chTune", 1, 2)? as usize - 1;
        let gain = integral(params, "gain", 0, 60)?;
        let width = params.number("pwTune").context("Missing 400-MR pwTune")?;
        let width = if params.is_pulse("pwTune") {
            width * 1e-6
        } else {
            width
        };
        let power = params.number("aTune").context("Missing 400-MR aTune")?;
        ensure!(
            (0.05e-6..=100e-6).contains(&width) && (0.0..=4095.0).contains(&power),
            "400-MR tuning pulse width or fine power is outside its calibrated range"
        );
        let transient = params.text("seqfil") == Some("phtran");
        Ok(Self {
            logical_channel,
            power: (power * (65535.0 / 4095.0)) as u32,
            gain,
            width: if transient { width * 6.0 } else { width },
            transient,
            playback: None,
        })
    }

    pub(super) fn prepare(&mut self, runtime: &Path, patterns: &mut Patterns) -> Result<()> {
        if self.transient {
            self.playback =
                Some(patterns.playback(self.logical_channel, runtime, "phtran", self.width)?);
        }
        Ok(())
    }

    pub(super) fn reported_at(&self) -> Option<f64> {
        self.transient
            .then(|| (2.0 * self.width * 1e6).round() / 1e6)
    }

    pub(super) fn seconds(&self) -> f64 {
        self.width + (ROUTE_TICKS + ROUTE_SETTLING + 6 * TICKS_2US) as f64 / CLOCK
    }

    pub(super) fn instructions(
        &self,
        scan: &Onepul,
        node: &str,
        startup: &Startup,
        index: u32,
    ) -> Result<Vec<u32>> {
        if self.transient {
            ensure!(
                self.playback.is_some(),
                "Missing the saved phase-transient RF waveform"
            );
        }
        let observe = node == "rf1";
        let decouple = node == "rf2";
        let channel = if self.transient {
            self.logical_channel
        } else {
            0
        };
        let rf = if channel == 0 { observe } else { decouple };
        let timed = node != "lock1";
        let lead = if self.transient { 480 } else { 2_400 };
        let width = self
            .playback
            .as_ref()
            .map_or_else(|| delay_ticks(self.width), |shape| shape.ticks);
        let receive_end = startup.receiver.acquire + RECEIVER_START;
        let pulse_end = lead + width;
        ensure!(
            self.transient || pulse_end <= receive_end,
            "400-MR tuning pulse exceeds the sampling window"
        );
        let total = pulse_end.max(receive_end);

        let mut fifo = Fifo::default();
        if observe && startup.is_shared_rf() {
            fifo.pending.push(OBSERVE_AMP);
            fifo.flush();
        }
        binary_table(&mut fifo, 1, 4, 0);
        fifo.code
            .extend([super::TASSIGN, 1, super::CTSS, super::PHASE_OPH]);
        if observe {
            fifo.pending.extend([0x1c00_0000 | self.power, OBSERVE_AMP]);
            scan.probe_trigger(&mut fifo);
        } else if timed {
            if decouple {
                fifo.pending.push(DECOUPLER_AMP);
            }
            for ticks in [scan.d1, TICKS_2US, TICKS_2US] {
                fifo.delay(ticks);
            }
        }

        if node == "master1" {
            let selector = if startup.is_shared_rf() {
                0
            } else {
                self.logical_channel as u32
            };
            fifo.pending
                .push(0xa400_0600 | self.logical_channel as u32 * 4);
            fifo.delay(1_600);
            for word in [
                0x5000_1000,
                0x5000_18c0 | (self.gain / 2),
                0x5000_2020 | (selector << 6),
                0x5000_2800,
                0x5800_1820 | (selector << 6),
                0x5800_2000,
            ] {
                fifo.pending.push(word);
                fifo.delay(1_600);
            }
        } else if timed {
            fifo.delay(ROUTE_TICKS);
        }
        if timed {
            fifo.delay(ROUTE_SETTLING);
        }

        if self.transient {
            fifo.flush();
            binary_table(&mut fifo, 0, 4, 0);
        } else if observe {
            scan.probe_mark(&mut fifo);
        } else if timed {
            fifo.delay(TICKS_2US);
            fifo.delay(TICKS_2US);
        }
        if rf {
            observe_phase(&mut fifo, u32::from(!self.transient));
            fifo.delay(lead);
            let mixer = startup.tuning_mixer_bit(channel);
            fifo.pending.push(0x0807_f02e | mixer);
            if let Some(shape) = &self.playback {
                fifo.pending.push(0x0400_0000 | shape.state_ticks);
                fifo.flush();
                fifo.code.extend([EXECUTEPATTERN, shape.id]);
            } else {
                fifo.delay(width);
            }
            fifo.pending.push(0x0807_f000 | mixer);
            fifo.delay(total - pulse_end);
        } else if node == "ddr1" {
            startup
                .receiver
                .sample(&mut fifo, index, RECEIVER_START, true);
            fifo.delay(total - receive_end);
        } else if timed {
            fifo.delay(total);
        }
        if observe {
            fifo.pending
                .extend([OBSERVE_AMP, 0x0802_f000, 0x0801_0000, 0x0801_0010]);
        } else if decouple {
            fifo.pending.push(DECOUPLER_AMP);
        }
        fifo.flush();
        Ok(fifo.code)
    }
}
