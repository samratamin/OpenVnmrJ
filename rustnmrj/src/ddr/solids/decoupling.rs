// Solidspack's TPPM and SPINAL waveform encoding and asynchronous RF windows.
use super::{DEC_STATES, DECPROGOFF, DECPROGON, Fifo, Record, delay_ticks};
use crate::fid::Parameters;
use anyhow::{Context, Result, bail, ensure};

pub(super) struct Decoupler {
    power: u32,
    state: u32,
    phases: [f64; DEC_STATES as usize],
}

impl Decoupler {
    pub(super) fn read(params: &Parameters, suffix: &str) -> Result<Self> {
        let scheme = format!("{suffix}seq");
        let (pattern, signs, multipliers) = match params.text(&scheme) {
            Some("tppm") => (
                "tppm",
                [1.0; 8],
                [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0],
            ),
            Some("spinal") => (
                "spinal",
                [1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0],
                [1.0, -1.0, 1.5, -1.5, 2.0, -2.0, 1.5, -1.5],
            ),
            _ => bail!("400-MR solids {scheme} supports programmed TPPM and SPINAL decoupling"),
        };
        let value = |prefix: &str, minimum, maximum| -> Result<f64> {
            let name = format!("{prefix}{suffix}{pattern}");
            let value = params
                .number(&name)
                .with_context(|| format!("Missing solids parameter {name}"))?;
            ensure!(
                (minimum..=maximum).contains(&value),
                "400-MR solids {name}={value} is outside {minimum}–{maximum}"
            );
            Ok(value)
        };
        let power = value("a", 0.01, 4095.0)?;
        let width_name = format!("pw{suffix}{pattern}");
        let width = if suffix == "H" || params.is_pulse(&width_name) {
            value("pw", 0.500_001, 100.0)? * 1e-6
        } else {
            value("pw", 0.500_001e-6, 100e-6)?
        };
        let angle = value("ph", 0.001, 360.0)?;
        Ok(Self {
            power: (power * (65535.0 / 4095.0)) as u32,
            state: delay_ticks(width) as u32,
            phases: std::array::from_fn(|index| signs[index / 8] * multipliers[index % 8] * angle),
        })
    }

    pub(super) fn record(&self, id: u32) -> Record {
        // soliddecshapes.h writes these phase values with three decimal digits.
        let words = self.phases.map(|angle| {
            let decimal = (angle * 1000.0).round_ties_even() / 1000.0;
            let bits = ((decimal.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5) as u32) & 0xffff;
            0x9000_0000 | bits
        });
        super::super::pattern::record(id, words.to_vec())
    }

    pub(super) fn start(&self, fifo: &mut Fifo, id: u32, scans: u32) {
        fifo.pending
            .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | self.power]);
        start_program(fifo, id, self.state, DEC_STATES * self.state, 1, scans);
    }

    pub(super) fn stop(&self, fifo: &mut Fifo, id: u32, ticks: u64) {
        stop_program(fifo, id, self.state, ticks);
    }
}

pub(super) fn start_program(
    fifo: &mut Fifo,
    id: u32,
    state: u32,
    cycle: u32,
    words: u32,
    scans: u32,
) {
    fifo.flush();
    fifo.code.extend([
        DECPROGON,
        id,
        0,
        cycle,
        0,
        state,
        words,
        0,
        0,
        cycle / scans,
        1,
        0,
        0,
    ]);
}

pub(super) fn stop_program(fifo: &mut Fifo, id: u32, state: u32, ticks: u64) {
    if ticks == 0 {
        fifo.code.extend([DECPROGOFF, 0, 3, 0, 0, 1, 0]);
    } else {
        fifo.pending.extend([0x0803_e03e, 0x0400_0000 | state]);
        fifo.flush();
        fifo.code
            .extend([DECPROGOFF, id, 2, (ticks >> 32) as u32, ticks as u32, 1, 0]);
    }
    fifo.pending
        .extend([0x0800_e000, 0x1800_ffff, 0x0800_6000, 0x0802_8028]);
}
