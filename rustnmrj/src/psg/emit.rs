// Portions derived from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// SPDX-License-Identifier: Apache-2.0
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use super::{
    CompiledPulse, Cosy, Decoupling, MINIMUM_DELAY, MINIMUM_PAD, PsgParameters, Sequence,
    SteadyStateGradient, check_cw_power, check_probe_power,
};
use super::{
    custom,
    waveform::{DECOUPLER_BOARD, TRIGGER_DELAY, TRIGGER_RECOVERY, TRIGGER_SETUP, Waveforms},
};
use crate::fid::Parameters;
use anyhow::{Result, ensure};

const ACODE_BUFFER: u16 = 21839;
const TICKS_PER_SECOND: f64 = 80_000_000.0;
const EVENT1_DELAY: u16 = 5;
const EVENT2_DELAY: u16 = 6;
const LOADHSL: u16 = 11;
const MASKHSL: u16 = 12;
const UNMASKHSL: u16 = 13;
const PAD_DELAY: u16 = 17;
const SAFEHSL: u16 = 18;
const APBCOUT: u16 = 30;
const ACQUIRE: u16 = 40;
const BEGINHWLOOP: u16 = 42;
const ENDHWLOOP: u16 = 43;
const RECEIVERCYCLE: u16 = 44;
const ENABLEOVRLDERR: u16 = 45;
const DISABLEOVRLDERR: u16 = 46;
const SETPHASE90_R: u16 = 51;
const PHASESTEP: u16 = 52;
const SETPHASE: u16 = 53;
const WGLOAD: u16 = 67;
const RECEIVERGAIN: u16 = 70;
const AUTOGAIN: u16 = 76;
const SETTUNEFREQ: u16 = 81;
const CLEARSCANDATA: u16 = 83;
const SETPRESIG: u16 = 84;
const INIT_STM: u16 = 90;
const INIT_FIFO: u16 = 91;
const INIT_ADC: u16 = 92;
const INTERP_REV_CHK: u16 = 93;
const APTABLE: u16 = 114;
const APTASSIGN: u16 = 115;
const RTOP: u16 = 200;
const RT2OP: u16 = 201;
const RT3OP: u16 = 202;
const RTINIT: u16 = 203;
const BRA_EQ: u16 = 221;
const BRA_NE: u16 = 224;
const JUMP: u16 = 230;
const JMP_LT: u16 = 231;
const JMP_NE: u16 = 232;
const INITSCAN: u16 = 300;
const NEXTSCAN: u16 = 301;
const ENDOFSCAN: u16 = 302;
const NEXTCODESET: u16 = 303;
const ACQI_UPDT: u16 = 304;
const SIGNAL_COMPLETION: u16 = 306;
const STATBLOCK_UPDT: u16 = 307;
const NOISE_CMPLT: u16 = 309;
const LOCKPHASE_I: u16 = 404;
const LOCKPOWER_I: u16 = 405;
const LOCKGAIN_I: u16 = 406;
const LOCKSETTC: u16 = 407;
const LOCKACQTC: u16 = 410;
const SHIMAUTO: u16 = 413;
const LOCKZ0_I: u16 = 414;
const LOCKCHECK: u16 = 416;
const LOCKFREQ_I: u16 = 420;
const SETVT: u16 = 500;
const WAIT4VT: u16 = 501;
// COSY reserves v15 for the Chempack CPMG loop count.
const CPMG_COUNT: u16 = 35;

#[derive(Clone, Copy)]
enum Label {
    InitRfWaveforms,
    ResetGradients,
    ConfigureLockTiming,
    ConfigureReceiverFilter,
    BlankTransmitters,
    SetTemperature,
    PreAcquisition,
    ReadNoise,
    StartFid,
    NextTransient,
    PulseSequence,
}

impl PsgParameters {
    pub(super) fn compile(
        &self,
        sequence: &Sequence,
        params: &Parameters,
        delays: &[(f64, f64)],
        runtime: &std::path::Path,
    ) -> Result<CompiledPulse> {
        let decoupling_enabled = !matches!(self.decoupling, Decoupling::Off);
        let mut shortest_recovery = f64::INFINITY;
        let mut longest_transmit: f64 = 0.0;
        let mut waveforms = Waveforms::new(runtime);
        let mut acodes = Vec::new();
        let mut total_bytes = 0;
        let cpmg_count = match sequence {
            Sequence::Cosy(cosy) => cosy.cpmg.as_ref().map(|train| train.count),
            _ => None,
        };
        for (index, &(d1, d2)) in delays.iter().enumerate() {
            let power = (self.observe_power >> 9) - 16;
            let mut events = Vec::new();
            let (second_width, phase_increment) = match sequence {
                Sequence::S2pul => {
                    check_probe_power(
                        power,
                        &[(self.p1, self.rof2 + d2 + self.rof1), (self.pw, 0.0)],
                    )?;
                    (self.pw, None)
                }
                Sequence::Cosy(cosy) => {
                    let width = self.pw * cosy.multiplier;
                    let pulses: Vec<_> = cosy
                        .preparation
                        .iter()
                        .map(|gradient| (self.pw, d1 + gradient.duration + 2.0 * self.rof1))
                        .chain([(self.pw, 2.0 * self.rof1 + d2), (width, 0.0)])
                        .collect();
                    check_probe_power(power, &pulses)?;
                    if cosy.saturation.is_some() || cosy.cpmg.is_some() {
                        self.check_cosy_rf(cosy, power, d1, width)?;
                    }
                    (width, Some((2 * ((d2 * cosy.sw1 + 0.5) as u32 % 2)) as u16))
                }
                Sequence::Custom(program) => {
                    events = program.events(params, d1, d2, [self.rof1, self.rof2])?;
                    custom::check_probe(power, &events)?;
                    (0.0, None)
                }
            };
            if decoupling_enabled {
                let (off, on) = match sequence {
                    Sequence::Custom(_) => custom::decoupler_timing(&events)?,
                    _ => (d1 + d2, self.rof1 + self.pw + self.rof2),
                };
                shortest_recovery = shortest_recovery.min(off);
                longest_transmit = longest_transmit.max(on);
            }
            let first = index == 0;
            let last = index + 1 == delays.len();
            let mut code = Assembler::new(self.observe_on_second);
            self.initialize_scan_variables(&mut code, index as u32, phase_increment, cpmg_count);
            if first {
                self.emit_board_setup(&mut code);
            }
            self.emit_setup(&mut code, first);
            if first {
                self.emit_noise_scan(&mut code);
            }
            self.emit_scan_start(&mut code);
            code.mark(Label::PulseSequence);
            match sequence {
                Sequence::S2pul => self.emit_s2pul(&mut code, &mut waveforms, d1, d2)?,
                Sequence::Cosy(cosy) => self.emit_cosy(&mut code, d1, d2, second_width, cosy),
                Sequence::Custom(_) => {
                    for event in events {
                        match event {
                            custom::Event::Status { acquire } => {
                                self.emit_status(&mut code, &mut waveforms, acquire)?;
                            }
                            custom::Event::Delay(seconds) => code.delay(seconds),
                            custom::Event::VariableFineStep { .. } => {}
                            custom::Event::ObserveFinePower(_)
                            | custom::Event::Gradient { .. }
                            | custom::Event::PhaseCode(_)
                            | custom::Event::SetPhase { .. }
                            | custom::Event::CarrierOffset { .. }
                            | custom::Event::OffsetDelay { .. }
                            | custom::Event::AmplifierBlank { .. }
                            | custom::Event::ConditionalBegin { .. }
                            | custom::Event::ConditionalElse
                            | custom::Event::ConditionalEnd
                            | custom::Event::LoopBegin { .. }
                            | custom::Event::LoopEnd
                            | custom::Event::RotorSync { .. }
                            | custom::Event::VariableDelay { .. }
                            | custom::Event::ExternalGate(_)
                            | custom::Event::ReceiverGate(_)
                            | custom::Event::ReceiverPhase(_)
                            | custom::Event::ReceiverStep(_)
                            | custom::Event::SpareLine { .. }
                            | custom::Event::StartAcquisition(_)
                            | custom::Event::Acquire { .. }
                            | custom::Event::EndAcquisition
                            | custom::Event::AdcWindow { .. }
                            | custom::Event::DefinePboxShape { .. }
                            | custom::Event::ProgramStart { .. }
                            | custom::Event::ProgramStop(_)
                            | custom::Event::CoherentTrainStart { .. }
                            | custom::Event::SweepStart { .. }
                            | custom::Event::OffsetPulseStart { .. }
                            | custom::Event::HomonuclearStart { .. }
                            | custom::Event::Contact { .. }
                            | custom::Event::SolidDseqStart { .. }
                            | custom::Event::SolidDseqStop { .. }
                            | custom::Event::Spinlock { .. }
                            | custom::Event::TransmitGate { .. }
                            | custom::Event::GradientLevel(_)
                            | custom::Event::DecouplerFinePower(_)
                            | custom::Event::ThirdFinePower(_)
                            | custom::Event::VariableFinePower { .. }
                            | custom::Event::CoarsePower { .. }
                            | custom::Event::PulsePair { .. }
                            | custom::Event::PulseTriplet { .. }
                            | custom::Event::ShapedTriplet { .. }
                            | custom::Event::Pulse { channel: 1.., .. }
                            | custom::Event::Pulse { table: Some(_), .. }
                            | custom::Event::InitialPhase { .. } => {
                                unreachable!(
                                    "Unsupported INOVA events are rejected before emission"
                                )
                            }
                            custom::Event::Pulse {
                                channel: 0,
                                width,
                                phase,
                                table: None,
                                shape,
                                before,
                                after,
                            } => {
                                if let Some(shape) = shape {
                                    ensure!(
                                        !self.observe_on_second,
                                        "This INOVA shaped pulse requires the first physical RF channel"
                                    );
                                    let address = waveforms.pulse(&shape, width)?;
                                    code.shaped_pulse(address, width, phase, before, after);
                                } else {
                                    code.hard_pulse(width, phase, before, after);
                                }
                            }
                        }
                    }
                }
            }
            self.emit_acquire(
                &mut code,
                last,
                matches!(sequence, Sequence::Cosy(cosy) if cosy.preparation.is_some()),
            );
            let acode = code.finish()?;
            total_bytes += acode.len();
            ensure!(
                total_bytes <= 64 * 1024 * 1024,
                "Pulse sequence exceeds the INOVA program size limit"
            );
            acodes.push(acode);
        }
        if decoupling_enabled {
            check_cw_power(
                (self.decoupler_power >> 9) - 16,
                longest_transmit
                    + self.acquisition_delay
                    + f64::from(self.points) * self.dwell / 2.0,
                shortest_recovery,
                (u64::from(self.transients) + u64::from(self.steady_scans))
                    * u64::from(self.elements),
            )?;
        }
        Ok(CompiledPulse {
            acodes,
            rtpars: self.real_time_table(cpmg_count),
            tables: phase_tables(),
            waveform: waveforms.finish(),
        })
    }

    fn emit_board_setup(&self, code: &mut Assembler) {
        code.jump(JMP_NE, &[67, 18], Label::InitRfWaveforms);
        code.emit(INTERP_REV_CHK, &[6, 0]);
        code.emit(INIT_FIFO, &[0, 0]);
        code.emit(
            INIT_STM,
            &[41, if self.points < 256 { 48 } else { 0 }, 46, 0, 53],
        );
        code.emit(INIT_ADC, &[0, 55, 53]);
        code.emit(LOCKPOWER_I, &[self.lock.power]);
        code.emit(LOCKPHASE_I, &[self.lock.phase]);
        code.emit(LOCKGAIN_I, &[self.lock.gain]);
        code.emit(LOCKZ0_I, &[9, self.lock.z0 as u16]);
        code.mark(Label::InitRfWaveforms);
        code.jump(JMP_NE, &[67, 18], Label::ResetGradients);
        code.emit(WGLOAD, &[]);
        code.emit(APBCOUT, &[32, 1, 0x0c12, 128]);
        code.emit(APBCOUT, &[32, 1, 0x0c1a, 128]);
        code.mark(Label::ResetGradients);
        code.jump(JMP_NE, &[67, 18], Label::ConfigureLockTiming);
        code.emit(APBCOUT, &[232, 1, 0x0c8a, 0x4000]);
        code.emit(EVENT1_DELAY, &[6, 0x1a80]);
        code.emit(APBCOUT, &[232, 1, 0x0c8a, 0]);
        code.emit(APBCOUT, &[232, 1, 0x0c8a, 0x0400]);
        code.emit(APBCOUT, &[72, 1, 0x0c8a, 0x0490]);
        code.emit(APBCOUT, &[232, 1, 0x0c88, 0]);
        code.mark(Label::ConfigureLockTiming);
    }

    fn emit_setup(&self, code: &mut Assembler, first: bool) {
        code.jump(JMP_NE, &[67, 18], Label::ConfigureReceiverFilter);
        code.emit(LOCKSETTC, &[1]);
        code.emit(LOCKACQTC, &[4, 2]);
        code.mark(Label::ConfigureReceiverFilter);
        code.emit(APBCOUT, &[32, 2, 0x3b40, self.receiver_filter << 8]);
        let [lock_high, lock_low] = long(self.lock.frequency);
        code.emit(LOCKFREQ_I, &[lock_low, lock_high]);
        let low_band = self.observe_low_band;
        let swap = self.observe_on_second;
        let (first_frequency, second_frequency, first_power, second_power) = if swap {
            (
                self.decoupler.frequency(0.0),
                self.observe.frequency(0.0),
                self.decoupler_power,
                self.observe_power,
            )
        } else {
            (
                self.observe.frequency(0.0),
                self.decoupler.frequency(0.0),
                self.observe_power,
                self.decoupler_power,
            )
        };
        let first_high = !low_band && !swap;
        let second_high = self.standby_high_band || swap;
        let first_synth = frequency_words(first_frequency, 1);
        let second_synth = frequency_words(second_frequency, 2);
        code.emit(APBCOUT, &first_synth);
        if first {
            code.tune(
                if swap { 2 } else { 1 },
                &first_synth,
                if first_high { 0 } else { 17 },
            );
        }
        code.emit(SETPHASE90_R, &[1, 0, 3, 18]);
        code.emit(PHASESTEP, &[0, 0x0168]);
        code.emit(SETPHASE, &[0, 0]);
        code.emit(APBCOUT, &[32, 1, 0x1b33, first_power]);
        code.emit(APBCOUT, &[32, 1, 0x0b96, 0x0fff]);
        code.emit(
            APBCOUT,
            &[32, 3, 0x3b98, if swap { 0x2a00 } else { 0xd200 }, 0],
        );
        code.emit(
            APBCOUT,
            &[32, 1, 0x1b90, if first_high { 0x1100 } else { 0x2100 }],
        );
        code.emit(APBCOUT, &[32, 1, 0x1b9b, if first { 0 } else { 0x8800 }]);
        code.emit(
            APBCOUT,
            &[32, 1, 0x1b91, if first_high { 0x8000 } else { 0 }],
        );
        code.emit(
            APBCOUT,
            &[32, 1, 0x1b92, if swap { 0x6000 } else { 0xa000 }],
        );
        code.emit(APBCOUT, &second_synth);
        if first {
            code.tune(
                if swap { 1 } else { 2 },
                &second_synth,
                if second_high { 0 } else { 17 },
            );
        }
        code.emit(SETPHASE90_R, &[2, 1, 3, 18]);
        code.emit(PHASESTEP, &[1, 0x0168]);
        code.emit(SETPHASE, &[1, 0]);
        code.emit(APBCOUT, &[32, 1, 0x1b32, second_power]);
        code.emit(APBCOUT, &[32, 1, 0x0ba6, 0x0fff]);
        let modulation = match self.decoupling {
            Decoupling::Programmed { frequency, .. } => {
                ((frequency * 1_048_576.0 / 5_000_000.0 + 0.5) as u16).swap_bytes()
            }
            _ if swap => 0xd200,
            _ => 0x2a00,
        };
        code.emit(APBCOUT, &[32, 3, 0x3ba8, modulation, 0]);
        code.emit(
            APBCOUT,
            &[32, 1, 0x1ba0, if second_high { 0x1200 } else { 0x2200 }],
        );
        code.emit(APBCOUT, &[32, 1, 0x1bab, if first { 0 } else { 0x8800 }]);
        code.emit(
            APBCOUT,
            &[32, 1, 0x1ba1, if second_high { 0x8000 } else { 0 }],
        );
        code.emit(
            APBCOUT,
            &[32, 1, 0x1ba2, if swap { 0xa000 } else { 0x6000 }],
        );
        code.emit(APBCOUT, &[32, 1, 0x1b48, 0xdd00]);
        code.emit(
            APBCOUT,
            &[
                32,
                1,
                0x1b34,
                if low_band {
                    0x5800
                } else if self.standby_high_band {
                    0x0500
                } else {
                    0x8500
                },
            ],
        );
        code.emit(APBCOUT, &[32, 1, 0x1b35, 0]);
        code.emit(
            APBCOUT,
            &[
                32,
                1,
                0x1b4d,
                if low_band {
                    0x2e00
                } else if self.standby_high_band {
                    0x0100
                } else {
                    0xe100
                },
            ],
        );
        code.emit(APBCOUT, &[32, 1, 0x1b43, self.receiver_gain_bits << 8]);
        code.emit(
            APBCOUT,
            &[32, 1, 0x1b4e, if low_band { 0x1000 } else { 0x0300 }],
        );
        code.emit(
            APBCOUT,
            &[
                32,
                1,
                0x1b49,
                if swap {
                    0x5000
                } else if low_band {
                    0x0100
                } else {
                    0
                },
            ],
        );
        code.emit(
            APBCOUT,
            &[
                32,
                1,
                0x1b36,
                if low_band || swap {
                    0x0700
                } else if self.standby_high_band {
                    0x0600
                } else {
                    0x0400
                },
            ],
        );
        if first {
            code.jump(JMP_NE, &[67, 18], Label::BlankTransmitters);
            Self::blank_transmitters(code);
            code.emit(UNMASKHSL, &[16, 0]);
            code.emit(LOADHSL, &[0, 0]);
            code.emit(SAFEHSL, &[0, 0]);
            code.emit(MASKHSL, &[16, 0]);
            code.emit(EVENT1_DELAY, &[0, 80]);
            code.mark(Label::BlankTransmitters);
            Self::blank_transmitters(code);
        } else {
            code.emit(UNMASKHSL, &[0, 2]);
            code.emit(UNMASKHSL, &[0, 64]);
        }
        code.emit(EVENT1_DELAY, &[0, if first { 1120 } else { 1200 }]);
        code.jump(JMP_NE, &[67, 18], Label::SetTemperature);
        if first {
            code.emit(SETPRESIG, &[0]);
            code.emit(RECEIVERGAIN, &[0x0b42, 32, 47]);
            code.emit(EVENT1_DELAY, &[3, 0xa980]);
            code.mark(Label::SetTemperature);
            code.emit(
                SETVT,
                &[
                    self.vt.kind,
                    self.vt.pid,
                    self.vt.target as u16,
                    self.vt.cutoff as u16,
                    self.vt.interlock,
                ],
            );
            if let Some(wait) = self.vt.wait {
                code.emit(WAIT4VT, &[self.vt.interlock, wait]);
            }
        } else {
            code.mark(Label::SetTemperature);
        }
        code.jump(JMP_NE, &[67, 18], Label::PreAcquisition);
        code.mark(Label::PreAcquisition);
        if first && self.pad >= MINIMUM_PAD {
            code.pad(self.pad);
        }
        code.reference(
            SHIMAUTO,
            &[2, 0, u16::from(first), 0, 0, 1, 0, 41, 68, 48],
            4,
            Label::StartFid,
        );
        code.jump(
            JMP_NE,
            &[67, 18],
            if first {
                Label::ReadNoise
            } else {
                Label::StartFid
            },
        );
        if first && self.autogain {
            code.reference(
                AUTOGAIN,
                &[1, 0, 41, 2882, 32, 47, 60, 0, 2, 16, 0],
                10,
                Label::StartFid,
            );
        }
        if self.lock_interlock != 0 {
            code.emit(LOCKCHECK, &[self.lock_interlock]);
        }
    }

    fn blank_transmitters(code: &mut Assembler) {
        code.emit(UNMASKHSL, &[0, 2]);
        code.emit(APBCOUT, &[32, 1, 0x1b9b, 0x8800]);
        code.emit(UNMASKHSL, &[0, 64]);
        code.emit(APBCOUT, &[32, 1, 0x1bab, 0x8800]);
    }

    fn emit_noise_scan(&self, code: &mut Assembler) {
        code.mark(Label::ReadNoise);
        code.jump(JMP_NE, &[67, 18], Label::StartFid);
        code.emit(RT2OP, &[20, 19, 67]);
        code.emit(UNMASKHSL, &[0, code.receiver_gate()]);
        code.emit(UNMASKHSL, &[16, 0]);
        code.emit(RT2OP, &[20, 18, 63]);
        code.emit(INITSCAN, &[48, 18, 10, 19, 66, 18, 63, 65, 53]);
        code.emit(APBCOUT, &[32, 1, 0x0e84, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0e86, 0]);
        code.emit(APBCOUT, &[32, 1, 0x0ea4, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0ea6, 0]);
        code.emit(APBCOUT, &[32, 1, 0x0ec4, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0ec6, 0]);
        code.emit(APBCOUT, &[32, 1, 0x0ee4, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0ee6, 0]);
        code.emit(NEXTSCAN, &[48, 41, 19, 66, 18, 49, 18, 53]);
        code.emit(EVENT1_DELAY, &[0, 0x0960]);
        code.emit(DISABLEOVRLDERR, &[49, 55, 53]);
        code.acquire(256, self.dwell);
        code.emit(EVENT1_DELAY, &[0, 0]);
        code.emit(ENDOFSCAN, &[18, 10, 19, 66, 18, 63, 53]);
        code.emit(STATBLOCK_UPDT, &[]);
        code.emit(EVENT1_DELAY, &[36, 0x9f00]);
        code.emit(NOISE_CMPLT, &[]);
        code.emit(MASKHSL, &[16, 0]);
    }

    fn emit_scan_start(&self, code: &mut Assembler) {
        code.mark(Label::StartFid);
        code.emit(INITSCAN, &[0, 9, 10, 1, 2, 7, 8, 65, 53]);
        code.emit(RT2OP, &[20, 2, 66]);
        code.emit(RECEIVERGAIN, &[0x0b42, 32, 47]);
        code.emit(EVENT1_DELAY, &[3, 0xa980]);
        code.emit(RT2OP, &[20, 18, 59]);
        code.mark(Label::NextTransient);
        code.emit(BRA_EQ, &[43, 19, 0, 7]);
        code.emit(RT2OP, &[22, 3, 6]);
        code.emit(NEXTSCAN, &[0, 41, 1, 2, 7, 49, 4, 53]);
        code.emit(BRA_EQ, &[7, 18, 0, 24]);
        code.emit(BRA_EQ, &[90, 18, 0, 18]);
        code.emit(RT3OP, &[34, 2, 7, 63]);
        code.emit(BRA_NE, &[63, 18, 0, 6]);
        code.emit(CLEARSCANDATA, &[49, 53]);
        code.emit(APBCOUT, &[32, 1, 0x0e84, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0e86, 0]);
        code.emit(APBCOUT, &[32, 1, 0x0ea4, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0ea6, 0]);
        code.emit(APBCOUT, &[32, 1, 0x0ec4, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0ec6, 0]);
        code.emit(APBCOUT, &[32, 1, 0x0ee4, 1]);
        code.emit(APBCOUT, &[32, 1, 0x0ee6, 0]);
        code.emit(EVENT1_DELAY, &[0, 0x0960]);
        code.jump(JMP_NE, &[59, 18], Label::PulseSequence);
        code.emit(RT2OP, &[20, 19, 59]);
        code.jump(JUMP, &[], Label::PulseSequence);
    }

    fn emit_s2pul(
        &self,
        code: &mut Assembler,
        waveforms: &mut Waveforms<'_>,
        d1: f64,
        d2: f64,
    ) -> Result<()> {
        self.emit_status(code, waveforms, false)?;
        code.delay(d1);
        self.emit_status(code, waveforms, false)?;
        code.hard_pulse(self.p1, 18, self.rof1, self.rof2);
        code.delay(d2);
        self.emit_status(code, waveforms, true)?;
        code.hard_pulse(self.pw, 6, self.rof1, self.rof2);
        Ok(())
    }

    fn emit_status(
        &self,
        code: &mut Assembler,
        waveforms: &mut Waveforms<'_>,
        acquire: bool,
    ) -> Result<()> {
        code.emit(UNMASKHSL, &[0, 2]);
        if !acquire || matches!(self.decoupling, Decoupling::Off) {
            code.emit(UNMASKHSL, &[0, 64]);
            return Ok(());
        }
        if let Decoupling::Programmed {
            name,
            frequency,
            resolution,
        } = &self.decoupling
        {
            waveforms.start_decoupling(name, *frequency, *resolution)?;
            // prg_dec_on addresses the first instruction block and arms
            // looping before enabling the waveform and transmitter gates.
            code.emit(APBCOUT, &[32, 1, DECOUPLER_BOARD, 0]);
            code.emit(APBCOUT, &[32, 1, DECOUPLER_BOARD + 2, 0x27]);
            code.delay(0.25e-6);
            code.emit(MASKHSL, &[0, 128]);
        }
        code.emit(MASKHSL, &[0, 64]);
        Ok(())
    }

    fn check_cosy_rf(
        &self,
        cosy: &Cosy,
        observe_power: u16,
        d1: f64,
        mixing_width: f64,
    ) -> Result<()> {
        let watts = |power| 2.0 * 10_f64.powf((f64::from(power) - 47.0) / 10.0);
        let (saturation_energy, relaxation) = cosy.saturation.as_ref().map_or((0.0, d1), |sat| {
            (sat.duration * watts(sat.power), sat.relaxation(d1))
        });
        let high_power_time = self.pw * if cosy.preparation.is_some() { 2.0 } else { 1.0 }
            + mixing_width
            + cosy
                .cpmg
                .as_ref()
                .map_or(0.0, |train| f64::from(train.count) * train.width);
        let scans =
            (u64::from(self.transients) + u64::from(self.steady_scans)) * u64::from(self.elements);
        // Conservatively put all heat input at the end of the scan and
        // credit cooling only during the RF-free relaxation interval.
        let ln_decay = -relaxation * std::f64::consts::LN_10 / 10.0;
        let repeated = if ln_decay == 0.0 {
            scans as f64
        } else {
            (ln_decay * scans as f64).exp_m1() / ln_decay.exp_m1()
        };
        let energy = (saturation_energy + high_power_time * watts(observe_power)) * repeated;
        ensure!(
            energy <= 15.0,
            "INOVA COSY presaturation or CPMG exceeds the probe energy limit"
        );
        Ok(())
    }

    fn emit_cosy(&self, code: &mut Assembler, d1: f64, d2: f64, mixing_pulse: f64, cosy: &Cosy) {
        // The VNMR COSY phase cycle uses the current transient index, and
        // v10 adds 180 degrees to the first pulse and receiver on odd t1 steps.
        const OPH: u16 = 6;
        const V1: u16 = 22;
        const V2: u16 = 23;
        const V4: u16 = 25;
        const V10: u16 = 31;
        const V17: u16 = 69;
        const V18: u16 = 70;
        const V19: u16 = 71;
        code.emit(RT2OP, &[20, 2, V17]);
        for register in [V18, V19, V4] {
            code.emit(RT2OP, &[20, 18, register]);
        }
        for (destination, phases) in [
            (V1, [0, 0, 1, 1, 2, 2, 3, 3]),
            (V2, [0, 1, 3, 0, 2, 3, 1, 2]),
            (OPH, [0, 2, 1, 3, 2, 0, 3, 1]),
        ] {
            let address = code.words.len() as u16 + 2;
            let mut table = vec![8, 0, 1, 0];
            table.extend(phases);
            code.emit(APTABLE, &table);
            code.emit(APTASSIGN, &[address, V17, destination]);
        }
        for (register, addend) in [(OPH, V18), (OPH, V19), (V1, V10), (V4, V10), (OPH, V10)] {
            code.emit(RT3OP, &[30, register, addend, register]);
        }

        code.emit(UNMASKHSL, &[0, 2]);
        code.emit(UNMASKHSL, &[0, 64]);
        code.delay(50e-6);
        if let Some(gradient) = cosy.preparation {
            code.z_gradient_pulse(gradient);
            code.hard_pulse(self.pw, 18, self.rof1, self.rof1);
            code.z_gradient_pulse(gradient);
        }
        let (channel, attenuator) = if self.observe_on_second {
            (2, 0x1b32)
        } else {
            (1, 0x1b33)
        };
        if let Some(saturation) = &cosy.saturation {
            code.delay(saturation.relaxation(d1));
            code.emit(APBCOUT, &[32, 1, attenuator, (saturation.power + 16) << 9]);
            if saturation.carrier_offset != 0.0 {
                code.emit(
                    APBCOUT,
                    &frequency_words(self.observe.frequency(saturation.carrier_offset), channel),
                );
            }
            code.hard_pulse(saturation.duration, V4, self.rof1, self.rof1);
            if saturation.carrier_offset != 0.0 {
                code.emit(
                    APBCOUT,
                    &frequency_words(self.observe.frequency(0.0), channel),
                );
            }
            code.emit(APBCOUT, &[32, 1, attenuator, self.observe_power]);
        } else {
            code.delay(d1);
        }
        code.emit(UNMASKHSL, &[0, 2]);
        code.emit(UNMASKHSL, &[0, 64]);
        if let Some(train) = &cosy.cpmg {
            code.hard_pulse(self.pw, V1, self.rof1, 0.0);
            code.emit(RT2OP, &[21, V1, V1]);
            code.emit(RTOP, &[2, V1]);
            code.emit(APBCOUT, &[32, 1, attenuator, self.observe_power]);
            let target = code.words.len() + 3;
            code.emit(BEGINHWLOOP, &[CPMG_COUNT, 0, 0]);
            code.delay(train.half_period);
            code.hard_pulse(train.width, V1, self.rof2, self.rof2);
            code.delay(train.half_period);
            code.emit(ENDHWLOOP, &[]);
            let offset = long((code.words.len() - target) as u32);
            code.words[target..target + 2].copy_from_slice(&offset);
            code.emit(APBCOUT, &[32, 1, attenuator, self.observe_power]);
        } else {
            code.hard_pulse(self.pw, V1, self.rof1, self.rof1);
        }
        code.delay(d2);
        code.hard_pulse(mixing_pulse, V2, self.rof1, self.rof2);
        code.emit(UNMASKHSL, &[0, 2]);
        code.emit(UNMASKHSL, &[0, 64]);
    }

    fn emit_acquire(&self, code: &mut Assembler, last: bool, reset_gradient: bool) {
        code.emit(UNMASKHSL, &[0, code.receiver_gate()]);
        code.emit(UNMASKHSL, &[16, 0]);
        code.emit(SETPHASE90_R, &[1, 0, 3, 18]);
        code.emit(SETPHASE90_R, &[2, 1, 3, 18]);
        code.delay(self.acquisition_delay);
        code.emit(UNMASKHSL, &[16, 0]);
        code.emit(RECEIVERCYCLE, &[6, 49, 53]);
        code.emit(ENABLEOVRLDERR, &[10, 2, 49, 55, 53]);
        code.acquire(self.points, self.dwell);
        code.emit(MASKHSL, &[16, 0]);
        code.emit(DISABLEOVRLDERR, &[49, 55, 53]);
        if reset_gradient {
            code.z_gradient_level(0);
        }
        if matches!(self.decoupling, Decoupling::Programmed { .. }) {
            // The firmware stops the looping waveform before the normal
            // post-acquisition transmitter shutdown.
            code.emit(UNMASKHSL, &[0, 128]);
            code.emit(APBCOUT, &[32, 1, DECOUPLER_BOARD + 2, 0xa0]);
        }
        code.emit(UNMASKHSL, &[0, 2]);
        code.emit(UNMASKHSL, &[0, 64]);
        code.emit(EVENT1_DELAY, &[0, 0x04b0]);
        code.emit(ENDOFSCAN, &[9, 10, 1, 2, 7, 8, 53]);
        code.emit(RTOP, &[2, 3]);
        code.emit(RT3OP, &[34, 3, 1, 3]);
        code.jump(JMP_LT, &[2, 1], Label::NextTransient);
        code.emit(RTOP, &[2, 4]);
        code.emit(ACQI_UPDT, &[64, 45]);
        code.jump(JMP_NE, &[64, 18], Label::StartFid);
        if last {
            code.emit(SIGNAL_COMPLETION, &[101]);
        }
        code.emit(NEXTCODESET, &[60, 8, 1, 2]);
    }
}
struct Assembler {
    words: Vec<u16>,
    observe_on_second: bool,
    labels: [usize; Label::PulseSequence as usize + 1],
    patches: Vec<(usize, usize, Label)>,
}

impl Assembler {
    fn new(observe_on_second: bool) -> Self {
        Self {
            words: vec![ACODE_BUFFER],
            observe_on_second,
            labels: [0; Label::PulseSequence as usize + 1],
            patches: Vec::new(),
        }
    }

    fn emit(&mut self, instruction: u16, operands: &[u16]) {
        self.words.extend([instruction, operands.len() as u16]);
        self.words.extend_from_slice(operands);
    }

    fn mark(&mut self, label: Label) {
        self.labels[label as usize] = self.words.len();
    }

    fn jump(&mut self, instruction: u16, operands: &[u16], label: Label) {
        self.words.extend([instruction, operands.len() as u16 + 2]);
        self.words.extend_from_slice(operands);
        self.patches.push((self.words.len(), 2, label));
        self.words.extend([0, 0]);
    }

    fn reference(&mut self, instruction: u16, operands: &[u16], index: usize, label: Label) {
        self.patches.push((self.words.len() + 2 + index, 1, label));
        self.emit(instruction, operands);
    }

    fn finish(mut self) -> Result<Vec<u8>> {
        for (index, width, label) in self.patches {
            let address = self.labels[label as usize];
            ensure!(
                address > 0 && address <= u16::MAX as usize,
                "Unresolved INOVA instruction address"
            );
            self.words[index + width - 1] = address as u16;
        }
        Ok(self.words.into_iter().flat_map(u16::to_be_bytes).collect())
    }

    fn delay(&mut self, seconds: f64) {
        if seconds < MINIMUM_DELAY {
            return;
        }
        let (kind, timer, count) = timer_words(seconds);
        self.emit(kind, &timer[..count]);
    }

    fn z_gradient_pulse(&mut self, gradient: SteadyStateGradient) {
        self.z_gradient_level(gradient.level);
        self.delay(gradient.duration);
        self.z_gradient_level(0);
    }

    fn z_gradient_level(&mut self, level: i16) {
        // INOVA Highland z amplifier address and DAC strobe from tgradient().
        self.emit(APBCOUT, &[72, 1, 0x0c8a, 0x0490]);
        self.emit(APBCOUT, &[232, 1, 0x0c88, level as u16]);
    }

    fn pad(&mut self, seconds: f64) {
        let (kind, timer, count) = timer_words(seconds);
        let mut operands = vec![2, kind];
        operands.extend_from_slice(&timer[..count]);
        self.emit(PAD_DELAY, &operands);
    }

    fn receiver_gate(&self) -> u16 {
        if self.observe_on_second { 0x20 } else { 1 }
    }

    fn hard_pulse(&mut self, width: f64, phase_register: u16, before: f64, after: f64) {
        if width < MINIMUM_DELAY {
            return;
        }
        let channel = u16::from(self.observe_on_second);
        let transmitter_gate = if self.observe_on_second { 0x40 } else { 2 };
        self.emit(SETPHASE90_R, &[channel + 1, channel, 3, phase_register]);
        self.emit(MASKHSL, &[16, 0]);
        self.emit(MASKHSL, &[0, self.receiver_gate()]);
        self.delay(before);
        self.emit(MASKHSL, &[0, transmitter_gate]);
        self.delay(width);
        self.emit(UNMASKHSL, &[0, transmitter_gate]);
        self.delay(after);
        self.emit(UNMASKHSL, &[0, self.receiver_gate()]);
    }

    fn shaped_pulse(&mut self, address: u16, width: f64, phase: u16, before: f64, after: f64) {
        // INOVA genshaped_pulse: start the waveform generator, blank the
        // receiver, and trigger the programmed instruction block via HSL.
        self.emit(APBCOUT, &[32, 1, 0x0c14, address]);
        self.delay(TRIGGER_SETUP);
        self.emit(SETPHASE90_R, &[1, 0, 3, phase]);
        self.emit(MASKHSL, &[16, 0]);
        self.emit(MASKHSL, &[0, self.receiver_gate()]);
        self.delay(before);
        self.emit(MASKHSL, &[0, 4]);
        self.delay(TRIGGER_DELAY);
        self.delay(width);
        self.emit(UNMASKHSL, &[0, 4]);
        self.delay(after);
        self.emit(UNMASKHSL, &[0, self.receiver_gate()]);
        self.delay(TRIGGER_RECOVERY);
    }

    fn acquire(&mut self, points: u32, dwell: f64) {
        let [np_high, np_low] = long(points);
        let [dwell_high, dwell_low] = long((dwell * TICKS_PER_SECOND + 0.5) as u32);
        self.emit(ACQUIRE, &[1, np_high, np_low, dwell_high, dwell_low]);
    }

    fn tune(&mut self, channel: u16, frequency: &[u16; 11], mixer: u16) {
        let mut operands = vec![channel, frequency.len() as u16];
        operands.extend_from_slice(frequency);
        operands[12] = 0x0100;
        operands.push(mixer);
        self.emit(SETTUNEFREQ, &operands);
    }
}

impl PsgParameters {
    fn initialize_scan_variables(
        &self,
        code: &mut Assembler,
        element: u32,
        phase_increment: Option<u16>,
        cpmg_count: Option<u16>,
    ) {
        let steady_counter = if self.steady_scans == 0 {
            0
        } else {
            (self.transients - self.steady_scans % self.transients) % self.transients
        };
        let mut registers = vec![
            (61, 0),
            (62, 0),
            (4, element + 1),
            (2, 0),
            (9, self.steady_scans),
            (3, steady_counter),
            (15, element),
            (16, 0),
            (17, 0),
            (1, self.transients),
        ];
        if element == 0 && self.elements > 1 {
            registers.insert(0, (15, 0));
        }
        if element > 0 || !self.autogain {
            registers.push((47, u32::from(self.gain)));
        }
        registers.push((8, 0));
        if element == 0 {
            registers.push((5, 0x0010_0000));
        }
        if let Some(phase) = phase_increment {
            registers.push((31, u32::from(phase)));
        }
        if let Some(count) = cpmg_count {
            registers.push((CPMG_COUNT, u32::from(count)));
        }
        let operands: Vec<_> = registers
            .iter()
            .flat_map(|&(register, value)| {
                let [high, low] = long(value);
                [high, low, register]
            })
            .collect();
        code.emit(RTINIT, &operands);
    }

    fn real_time_table(&self, cpmg_count: Option<u16>) -> Vec<u8> {
        let mut slots = [0_u32; 93];
        let adc_control = if self.sample_bytes == 4 { 160 } else { 176 };
        let maximum_sum = if self.sample_bytes == 4 {
            0x7ff0_0000
        } else {
            32767
        };
        for (index, value) in [
            (0, 91),
            (1, 0x00aa_aaaa),
            (2, self.points),
            (3, self.transients),
            (6, 1),
            (7, 0x0010_0000),
            (9, self.block_size),
            (21, 1),
            (22, 2),
            (23, 3),
            (43, self.sample_bytes),
            (44, self.elements),
            (48, self.buffers),
            (49, u32::from(self.gain)),
            (50, 256),
            (51, adc_control),
            (52, adc_control),
            (53, adc_control),
            (54, adc_control),
            (55, 1),
            (57, 0x0015_0000),
            (58, 0x0015_0000),
            (59, 0x0015_0000),
            (60, 0x0015_0000),
            (67, maximum_sum),
        ] {
            slots[index] = value;
        }
        if let Some(count) = cpmg_count {
            slots[usize::from(CPMG_COUNT) + 2] = u32::from(count);
        }
        slots.into_iter().flat_map(u32::to_be_bytes).collect()
    }
}

fn phase_tables() -> Vec<Vec<u8>> {
    [(8, 0x0b94), (0x0100, 0x0ba4)]
        .into_iter()
        .map(|(phase, register)| {
            [
                10_u32,
                4,
                1,
                0,
                phase,
                phase * 2,
                phase * 3,
                phase * 3,
                0,
                0,
                360,
                register,
                32,
            ]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect()
        })
        .collect()
}

fn long(value: u32) -> [u16; 2] {
    [(value >> 16) as u16, value as u16]
}

fn timer_words(seconds: f64) -> (u16, [u16; 4], usize) {
    if seconds < 2.5 {
        let [hi, lo] = long((seconds * TICKS_PER_SECOND + 0.5) as u32);
        return (EVENT1_DELAY, [hi, lo, 0, 0], 2);
    }
    let whole = seconds.floor();
    let [sh, sl] = long(whole as u32);
    let [th, tl] = long(((seconds - whole) * TICKS_PER_SECOND + 0.5) as u32);
    (EVENT2_DELAY, [sh, sl, th, tl], 4)
}

fn frequency_words(frequency: f64, channel: u16) -> [u16; 11] {
    let mut tenths = (frequency * 10.0) as u64;
    let bytes: [u16; 5] = std::array::from_fn(|_| {
        let bcd = ((tenths / 10 % 10) << 4) | (tenths % 10);
        tenths /= 100;
        !bcd as u16 & 0xff
    });
    [
        32,
        0x1002,
        0x3720,
        bytes[0],
        0x1004,
        0x1721,
        bytes[1] << 8 | bytes[2],
        bytes[3] << 8 | bytes[4],
        2,
        0x1722,
        0x0100 << (channel - 1),
    ]
}
