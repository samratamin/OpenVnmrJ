// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::super::delay_ticks;
use super::{Fam, Operation, Phase, Sweeps, amplitude_word, bound, duration};
use crate::fid::Parameters;
use anyhow::{Result, ensure};

use Operation::{Blank, Coarse, DecouplerPhase, Delay, Fine, FinePhase, ObservePhase, Pulse};
use Phase::{Table, Zero};

#[derive(Clone, Copy)]
pub(super) enum Experiment {
    DirectSweep {
        echo: bool,
    },
    Dipshift {
        sr4: bool,
    },
    PhaseTest,
    Trapdor,
    MqTwoPulse,
    MqEcho {
        split: bool,
    },
    MqZeroFilter {
        order: u8,
    },
    MqDfs {
        preparation: bool,
        split: bool,
        zero_filter: bool,
    },
    MqFam {
        alternating: bool,
    },
    StTwoPulse,
    StZeroFilter,
    StEcho {
        fine: bool,
        split: bool,
    },
    StDoubleQuantum {
        split: bool,
    },
}

impl Experiment {
    pub(super) fn read(name: &str) -> Option<Self> {
        Some(match name {
            "phasetest" => Self::PhaseTest,
            "dipshftr12dfs" => Self::Dipshift { sr4: false },
            "dipshftsr4dfs" => Self::Dipshift { sr4: true },
            "trapdor1d" => Self::Trapdor,
            "onepuldfs" | "onepulsfs" => Self::DirectSweep { echo: false },
            "hahnechodfs1d" => Self::DirectSweep { echo: true },
            "mqmas3q2d" => Self::MqTwoPulse,
            "mqmas3qse2d" => Self::MqEcho { split: false },
            "mqmas3qspltse2d" => Self::MqEcho { split: true },
            "mqmas3qzf2d" => Self::MqZeroFilter { order: 3 },
            "mqmas5qzf2d" => Self::MqZeroFilter { order: 5 },
            "mqmas7qzf2d" => Self::MqZeroFilter { order: 7 },
            "mqmas9qzf2d" => Self::MqZeroFilter { order: 9 },
            "mqmas3qdfs2d" => Self::MqDfs {
                preparation: false,
                split: false,
                zero_filter: false,
            },
            "mqmas3qdfszf2d" => Self::MqDfs {
                preparation: false,
                split: false,
                zero_filter: true,
            },
            "mqmas3qdfsspltse2d" => Self::MqDfs {
                preparation: false,
                split: true,
                zero_filter: false,
            },
            "mqmas3qdfs2spltse2d" => Self::MqDfs {
                preparation: true,
                split: true,
                zero_filter: false,
            },
            "mqmas3qfamspltse2d" => Self::MqFam { alternating: false },
            "mqmas3qfam2spltse2d" => Self::MqFam { alternating: true },
            "stmas2d" => Self::StTwoPulse,
            "stmaszf2d" => Self::StZeroFilter,
            "stmasse2d1" => Self::StEcho {
                fine: false,
                split: false,
            },
            "stmasse2d2" => Self::StEcho {
                fine: true,
                split: false,
            },
            "stmasspltse2d1" => Self::StEcho {
                fine: false,
                split: true,
            },
            "stmasspltse2d2" => Self::StEcho {
                fine: true,
                split: true,
            },
            "stmasdqfse2d" => Self::StDoubleQuantum { split: false },
            "stmasdqfspltse2d" => Self::StDoubleQuantum { split: true },
            _ => return None,
        })
    }

    pub(super) fn decouples_before_pulses(self) -> bool {
        !matches!(self, Self::Trapdor | Self::Dipshift { .. })
    }

    fn direct_pair(
        self,
        params: &Parameters,
    ) -> Result<(Vec<Operation>, Vec<Operation>, f64, f64)> {
        if matches!(self, Self::PhaseTest) {
            let first = duration(params, "pwX901", 0.05e-6, 100e-6)?;
            let second = duration(params, "pwX902", 0.05e-6, 100e-6)?;
            let power = amplitude_word(bound(params, "aX901", 0.0, 4095.0)?);
            let second_power = amplitude_word(bound(params, "aX902", 0.0, 4095.0)?);
            return Ok((
                vec![ObservePhase(Table(0)), Fine(power)],
                vec![
                    pulse(first, Table(0)),
                    ObservePhase(Table(0)),
                    Fine(second_power),
                    Blank(false),
                    pulse(second, Table(1)),
                ],
                first + second,
                0.0,
            ));
        }
        let first = duration(params, "pw1Xxhtrap", 0.05e-6, 100e-6)?;
        let second = duration(params, "pw2Xxhtrap", 0.05e-6, 100e-6)?;
        let irradiation = duration(params, "t1XHtrap", 0.05e-6, 0.05)?;
        let recovery = duration(params, "t2XHtrap", 0.0, 0.05)?;
        let observe = amplitude_word(bound(params, "aXxhtrap", 0.0, 4095.0)?);
        let decouple = amplitude_word(bound(params, "aHxhtrap", 0.0, 4095.0)?);
        let preparation = vec![
            ObservePhase(Table(0)),
            DecouplerPhase(Table(1)),
            Fine(observe),
            Operation::DecouplerFine(decouple),
        ];
        let acquisition = vec![
            pulse(first, Table(0)),
            ObservePhase(Table(2)),
            Blank(false),
            Operation::DecouplerTransmit(true),
            delay(irradiation),
            Operation::DecouplerTransmit(false),
            pulse(second, Table(2)),
            Blank(false),
            delay(recovery),
        ];
        let rf_on = if decouple == 0 { 0.0 } else { irradiation };
        Ok((
            preparation,
            acquisition,
            first + second + rf_on,
            recovery + irradiation - rf_on,
        ))
    }

    pub(super) fn whole_echo(self) -> bool {
        matches!(
            self,
            Self::MqEcho { .. }
                | Self::MqDfs { split: true, .. }
                | Self::MqFam { .. }
                | Self::StEcho { split: true, .. }
        )
    }

    pub(super) fn operations(
        self,
        params: &Parameters,
        evolution: f64,
        maximum: f64,
        sweeps: &Sweeps,
    ) -> Result<(Vec<Operation>, Vec<Operation>, f64, f64)> {
        if let Self::Dipshift { sr4 } = self {
            return dipshift(params, evolution, maximum, sweeps, sr4);
        }
        if let Self::DirectSweep { echo } = self {
            return direct_sweep(params, echo, sweeps);
        }
        if matches!(self, Self::PhaseTest | Self::Trapdor) {
            return self.direct_pair(params);
        }
        let mq = matches!(
            self,
            Self::MqTwoPulse
                | Self::MqEcho { .. }
                | Self::MqZeroFilter { .. }
                | Self::MqDfs { .. }
                | Self::MqFam { .. }
        );
        let suffix = if mq { "mqmas" } else { "stmas" };
        let first = duration(params, &format!("pw1X{suffix}"), 0.05e-6, 100e-6)?;
        let second = if matches!(self, Self::MqDfs { .. } | Self::MqFam { .. }) {
            0.0
        } else {
            duration(params, &format!("pw2X{suffix}"), 0.05e-6, 100e-6)?
        };
        let coarse = bound(params, "tpwr", -16.0, 63.0)?;
        let fine = amplitude_word(bound(params, &format!("aX{suffix}"), 0.0, 4095.0)?);
        let mut preparation = match self {
            Self::MqDfs {
                preparation: true, ..
            } => vec![ObservePhase(Table(4)), DecouplerPhase(Zero)],
            Self::MqDfs {
                zero_filter: true, ..
            } => vec![
                FinePhase(Table(1)),
                ObservePhase(Table(0)),
                DecouplerPhase(Zero),
            ],
            Self::MqTwoPulse | Self::MqEcho { .. } | Self::MqDfs { .. } | Self::MqFam { .. } => {
                vec![FinePhase(Table(0)), DecouplerPhase(Zero)]
            }
            Self::MqZeroFilter { order: 3 } => vec![
                FinePhase(Table(1)),
                ObservePhase(Table(2)),
                DecouplerPhase(Table(0)),
            ],
            Self::MqZeroFilter { .. } => vec![
                FinePhase(Table(1)),
                ObservePhase(Table(0)),
                DecouplerPhase(Zero),
            ],
            _ => vec![ObservePhase(Table(0)), DecouplerPhase(Zero)],
        };
        let pre_power = if matches!(
            self,
            Self::MqDfs {
                preparation: true,
                ..
            }
        ) {
            sweeps.excitation[0].power
        } else {
            fine
        };
        preparation.extend([Coarse(coarse), Fine(pre_power)]);
        let initial_phase = match self {
            Self::MqTwoPulse | Self::MqEcho { .. } | Self::MqFam { .. } => Zero,
            Self::MqZeroFilter { order: 3 } => Table(2),
            Self::MqDfs {
                zero_filter: false, ..
            } => Zero,
            _ => Table(0),
        };
        let mut acquisition = vec![pulse(first, initial_phase)];
        let mut observed = first + second;
        let mut conditional = maximum;
        match self {
            Self::MqFam { alternating } => {
                let [before, during, after] = mq_split(params, evolution)?;
                let (count, widths, conversion_power) = if alternating {
                    (
                        bound(params, "nXfam2", 1.0, 32767.0)?,
                        [
                            duration(params, "pw1Xfam2", 0.05e-6, 100e-6)?,
                            duration(params, "pw2Xfam2", 0.05e-6, 100e-6)?,
                            duration(params, "pw3Xfam2", 0.05e-6, 100e-6)?,
                            duration(params, "pw4Xfam2", 0.05e-6, 100e-6)?,
                        ],
                        bound(params, "aXfam2", 0.0, 4095.0)?,
                    )
                } else {
                    (
                        bound(params, "nXfam1", 1.0, 32767.0)?,
                        [duration(params, "pwXfam1", 0.05e-6, 100e-6)?; 4],
                        bound(params, "aXfam1", 0.0, 4095.0)?,
                    )
                };
                ensure!(
                    count.fract() == 0.0,
                    "400-MR FAM needs a whole number of conversion cycles"
                );
                let selective = Selective::read(params, "echsel", 3e-6)?;
                acquisition.extend([
                    FinePhase(Zero),
                    ObservePhase(Table(1)),
                    Fine(amplitude_word(conversion_power)),
                    delay(before),
                    Operation::Fam(Fam {
                        count: count as u32,
                        widths: widths.map(delay_ticks),
                        alternating,
                    }),
                    FinePhase(Table(3)),
                ]);
                selective.append(&mut acquisition, during, Zero);
                acquisition.push(delay(after));
                observed += widths.iter().sum::<f64>() * count + selective.width;
                if !alternating {
                    observed += before + during;
                }
                conditional += selective.delay;
            }
            Self::MqDfs {
                preparation: prepare,
                split,
                zero_filter,
            } => {
                let [before, during, after] = if split {
                    mq_split(params, evolution)?
                } else {
                    [evolution, 0.0, 0.0]
                };
                let index = usize::from(prepare);
                if prepare {
                    acquisition.splice(
                        0..0,
                        [
                            sweep(0, sweeps, Table(4)),
                            FinePhase(Table(0)),
                            Fine(fine),
                            delay(200e-6),
                        ],
                    );
                }
                let conversion = Table(if zero_filter { 2 } else { 1 });
                acquisition.extend([
                    FinePhase(Zero),
                    ObservePhase(conversion),
                    delay(before),
                    sweep(index, sweeps, conversion),
                ]);
                observed += sweeps.width(index) as f64 / super::super::super::CLOCK;
                if zero_filter {
                    let selective = Selective::read(params, "zfsel", 3e-6)?;
                    acquisition.push(ObservePhase(Table(3)));
                    selective.append(&mut acquisition, 0.0, Table(3));
                    observed += selective.width;
                    conditional += selective.delay;
                } else if split {
                    let selective = Selective::read(params, "echsel", 3e-6)?;
                    acquisition.push(FinePhase(Table(2)));
                    selective.append(&mut acquisition, during, Zero);
                    acquisition.push(delay(after));
                    observed += selective.width;
                    conditional += selective.delay;
                }
                if prepare {
                    observed += sweeps.width(0) as f64 / super::super::super::CLOCK;
                    conditional += 200e-6;
                }
            }
            Self::MqTwoPulse | Self::MqEcho { .. } => {
                let split = matches!(self, Self::MqEcho { split: true });
                let [before, during, after] = if split {
                    mq_split(params, evolution)?
                } else {
                    [evolution, 0.0, 0.0]
                };
                acquisition.extend([
                    FinePhase(Zero),
                    ObservePhase(Table(1)),
                    delay(before),
                    pulse(second, Table(1)),
                ]);
                if matches!(self, Self::MqEcho { .. }) {
                    let selective = Selective::read(params, "echsel", 3e-6)?;
                    acquisition.push(FinePhase(Table(2)));
                    selective.append(&mut acquisition, during, Zero);
                    acquisition.push(delay(after));
                    observed += selective.width;
                    conditional += selective.delay;
                }
                if !split {
                    // NVPSG counts d2 in the MQ transmitter duty term.
                    observed += if matches!(self, Self::MqTwoPulse) {
                        maximum
                    } else {
                        evolution
                    };
                }
            }
            Self::MqZeroFilter { order } => {
                let three = order == 3;
                let conversion = if three { Table(4) } else { Table(2) };
                acquisition.extend([
                    FinePhase(if three { Table(3) } else { Zero }),
                    ObservePhase(conversion),
                ]);
                if three {
                    acquisition.push(Blank(false));
                }
                acquisition.extend([delay(evolution), pulse(second, conversion)]);
                let phase = Table(if three { 5 } else { 3 });
                let selective = Selective::read(params, "zfsel", if three { 3e-6 } else { 2e-6 })?;
                acquisition.push(ObservePhase(phase));
                selective.append(&mut acquisition, 0.0, phase);
                observed += selective.width;
                conditional += selective.delay;
            }
            Self::StDoubleQuantum { split } => {
                let [before, during, after] = if split {
                    st_split(params, evolution)?
                } else {
                    [evolution, 0.0, 0.0]
                };
                let selective = Selective::read(params, "echsel", 3e-6)?;
                let gap = (before - 6e-6 - first / 2.0 - second / 2.0 - selective.width).max(0.0);
                acquisition.extend([FinePhase(Table(2)), ObservePhase(Table(1))]);
                selective.switch(&mut acquisition);
                acquisition.extend([
                    delay(gap),
                    pulse(selective.width, Table(1)),
                    FinePhase(Table(4)),
                    ObservePhase(Table(3)),
                    Blank(true),
                    Coarse(coarse),
                    Fine(fine),
                    delay(3e-6),
                    Blank(false),
                    pulse(second, Table(3)),
                    FinePhase(Zero),
                    ObservePhase(Table(5)),
                ]);
                selective.append(&mut acquisition, during, Table(5));
                acquisition.push(delay(after));
                // Count both selective pulses in the RF duty bound.
                observed += 2.0 * selective.width;
                conditional += selective.wait();
            }
            _ => {
                let split = matches!(self, Self::StEcho { split: true, .. });
                let [before, during, after] = if split {
                    st_split(params, evolution)?
                } else {
                    [evolution, 0.0, 0.0]
                };
                let gap = (before - first / 2.0 - second / 2.0).max(0.0);
                let fine_echo = matches!(self, Self::StEcho { fine: true, .. });
                if fine_echo {
                    acquisition.push(FinePhase(Table(2)));
                }
                acquisition.extend([ObservePhase(Table(1)), delay(gap), pulse(second, Table(1))]);
                if fine_echo {
                    acquisition.push(FinePhase(Zero));
                }
                if !matches!(self, Self::StTwoPulse) {
                    let suffix = if matches!(self, Self::StZeroFilter) {
                        "zfsel"
                    } else {
                        "echsel"
                    };
                    let selective = Selective::read(params, suffix, 3e-6)?;
                    let phase = Table(if fine_echo { 3 } else { 2 });
                    acquisition.push(ObservePhase(phase));
                    selective.append(&mut acquisition, during, phase);
                    acquisition.push(delay(after));
                    observed += selective.width;
                    conditional += selective.wait();
                }
            }
        }
        Ok((preparation, acquisition, observed, conditional))
    }
}

#[derive(Clone, Copy)]
struct Selective {
    coarse: f64,
    fine: u32,
    width: f64,
    delay: f64,
    switching: f64,
}

impl Selective {
    fn read(params: &Parameters, suffix: &str, switching: f64) -> Result<Self> {
        Ok(Self {
            coarse: bound(params, &format!("dbX{suffix}"), -16.0, 63.0)?,
            fine: amplitude_word(bound(params, &format!("aX{suffix}"), 0.0, 4095.0)?),
            width: duration(params, &format!("pwX{suffix}"), 0.05e-6, 100e-6)?,
            delay: duration(params, &format!("tX{suffix}"), 0.0, 1.0)?,
            switching,
        })
    }

    fn switch(self, operations: &mut Vec<Operation>) {
        operations.extend([
            Blank(true),
            Coarse(self.coarse),
            Fine(self.fine),
            delay(self.switching),
            Blank(false),
        ]);
    }

    fn wait(self) -> f64 {
        (self.delay - self.switching).max(0.0)
    }

    fn append(self, operations: &mut Vec<Operation>, split_delay: f64, phase: Phase) {
        self.switch(operations);
        operations.extend([delay(self.wait() + split_delay), pulse(self.width, phase)]);
    }
}

fn mq_split(params: &Parameters, evolution: f64) -> Result<[f64; 3]> {
    let spin = bound(params, "ival", 1.5, 4.5)?;
    Ok(match spin {
        1.5 => [9.0 * evolution / 16.0, 7.0 * evolution / 16.0, 0.0],
        2.5 => [12.0 * evolution / 31.0, 0.0, 19.0 * evolution / 31.0],
        _ => [evolution, 0.0, 0.0],
    })
}

fn st_split(params: &Parameters, evolution: f64) -> Result<[f64; 3]> {
    let spin = bound(params, "ival", 1.5, 4.5)?;
    let transition = bound(params, "mval", 1.5, 4.5)?;
    let fractions = match (spin, transition) {
        (1.5, 1.5) | (2.5, 2.5) => [9.0 / 17.0, 8.0 / 17.0, 0.0],
        (2.5, 1.5) => [24.0 / 31.0, 0.0, 7.0 / 31.0],
        (3.5, 1.5) => [45.0 / 73.0, 0.0, 28.0 / 73.0],
        (3.5, 2.5) => [45.0 / 68.0, 23.0 / 68.0, 0.0],
        (3.5, 3.5) => [5.0 / 17.0, 12.0 / 17.0, 0.0],
        (4.5, 1.5) => [72.0 / 127.0, 0.0, 55.0 / 127.0],
        (4.5, 2.5) => [18.0 / 19.0, 0.0, 1.0 / 19.0],
        (4.5, 3.5) => [8.0 / 17.0, 9.0 / 17.0, 0.0],
        (4.5, 4.5) => [9.0 / 34.0, 25.0 / 34.0, 0.0],
        _ => anyhow::bail!("Invalid STMAS split spin and transition {spin}/{transition}"),
    };
    ensure!(evolution.is_finite(), "Invalid STMAS evolution delay");
    Ok(fractions.map(|fraction| fraction * evolution))
}

fn dipshift(
    params: &Parameters,
    evolution: f64,
    maximum: f64,
    sweeps: &Sweeps,
    sr4: bool,
) -> Result<(Vec<Operation>, Vec<Operation>, f64, f64)> {
    let proton = if sr4 { "aHsr4" } else { "aHr12" };
    let recoupling = amplitude_word(bound(params, proton, 0.01, 4095.0)?);
    let excitation = duration(params, "pwX90", 0.05e-6, 100e-6)?;
    let excite_power = amplitude_word(bound(params, "aX90", 0.01, 4095.0)?);
    let echo = duration(params, "pwXecho", 0.05e-6, 100e-6)?;
    let echo_power = amplitude_word(bound(params, "aXecho", 0.01, 4095.0)?);
    let recovery = duration(params, "rd", 0.05e-6, 1.0e-3)?;
    let first = (duration(params, "t1Xecho", 0.0, 1.0)? - echo / 2.0 - evolution).max(0.0);
    let second = (duration(params, "t2Xecho", 0.0, 1.0)? - echo / 2.0 - recovery).max(0.0);
    let sweep_width = sweeps.width(0);
    Ok((
        vec![
            ObservePhase(Table(1)),
            DecouplerPhase(Table(2)),
            Fine(excite_power),
            Operation::DecouplerFine(recoupling),
        ],
        vec![
            Operation::Sweep {
                index: 0,
                width: sweep_width,
                phase: Table(0),
            },
            ObservePhase(Table(1)),
            Fine(excite_power),
            Delay(delay_ticks(200e-6)),
            pulse(excitation, Table(1)),
            ObservePhase(Table(3)),
            Fine(echo_power),
            Operation::DipolarEvolution {
                ticks: delay_ticks(evolution),
                power: recoupling,
            },
            Operation::StartAcquisitionDecoupling,
            Delay(delay_ticks(first)),
            pulse(echo, Table(3)),
            Delay(delay_ticks(second)),
        ],
        sweep_width as f64 / super::super::super::CLOCK + excitation + maximum + echo,
        first + second,
    ))
}

fn direct_sweep(
    params: &Parameters,
    echo: bool,
    sweeps: &Sweeps,
) -> Result<(Vec<Operation>, Vec<Operation>, f64, f64)> {
    let excitation = duration(params, "pwX90", 0.05e-6, 100e-6)?;
    let power = amplitude_word(bound(params, "aX90", 0.0, 4095.0)?);
    let (phase, initial_power) = if echo {
        (Table(1), power)
    } else {
        (Table(0), sweeps.excitation[0].power)
    };
    let preparation = vec![
        ObservePhase(phase),
        DecouplerPhase(Zero),
        Fine(initial_power),
    ];
    let settling = 200e-6;
    let mut acquisition = vec![
        sweep(0, sweeps, Table(0)),
        ObservePhase(Table(1)),
        Fine(power),
        delay(settling),
        pulse(excitation, Table(1)),
    ];
    let mut observed = excitation + sweeps.width(0) as f64 / super::super::super::CLOCK;
    let mut conditional = settling;
    if echo {
        let width = duration(params, "pwXecho", 0.05e-6, 100e-6)?;
        let power = amplitude_word(bound(params, "aXecho", 0.0, 4095.0)?);
        let rd = duration(params, "rd", 0.05e-6, 1e-3)?;
        let before = (duration(params, "t1Xecho", 0.0, 1.0)? - width / 2.0).max(0.0);
        let after = (duration(params, "t2Xecho", 0.0, 1.0)? - width / 2.0 - rd).max(0.0);
        acquisition.extend([
            ObservePhase(Table(2)),
            Fine(power),
            delay(before),
            pulse(width, Table(2)),
            delay(after),
        ]);
        observed += width;
        conditional += before + after;
    }
    Ok((preparation, acquisition, observed, conditional))
}

fn delay(seconds: f64) -> Operation {
    Delay(delay_ticks(seconds))
}

fn pulse(seconds: f64, phase: Phase) -> Operation {
    Pulse {
        width: delay_ticks(seconds),
        phase,
    }
}

fn sweep(index: usize, sweeps: &Sweeps, phase: Phase) -> Operation {
    Operation::Sweep {
        index,
        width: sweeps.width(index),
        phase,
    }
}
