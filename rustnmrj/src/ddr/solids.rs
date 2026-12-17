// The stock solidspack onepul sequence with the NVPSG TPPM/SPINAL decoupler.
// RF routing and coarse attenuators come from the site's carbon calibration.
use super::{
    DURATION, Fifo, NEXTSCANDDR, PHASE_OPH, PHASE_ZERO, Record, TIMER_LIMIT, delay_ticks, dload,
    opcode,
};
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};

const RT_TABLE: u32 = 0xacd0_0081;
const TASSIGN: u32 = 0xacd0_007f;
const DECPROGON: u32 = 0xacd0_0132;
const DECPROGOFF: u32 = 0xacd0_0133;
const SETACQ_DDR: u32 = 0xacd0_00d3;
const SPARE_LINE: u32 = 0xacd0_0137;
const PHASE_TABLE: u32 = 74;
const CTSS: u32 = 9;
const TICKS_2US: u64 = 160;
const DEC_STATES: u32 = 64;

pub(super) const PARAMETERS: &[&str] = &[
    "Hseq",
    "aHtppm",
    "pwHtppm",
    "phHtppm",
    "chHtppm",
    "aHspinal",
    "pwHspinal",
    "phHspinal",
    "chHspinal",
    "aX90",
    "pwX90",
    "rd",
    "ad",
];

pub(super) struct Onepul {
    pub d1: u64,
    observe_power: u32,
    observe_width: u64,
    dec_power: u32,
    dec_width: u64,
    phases: [f64; DEC_STATES as usize],
    receiver_delay: u64,
    acquisition_delay: u64,
    acquisition: u64,
    scans: u32,
}

impl Onepul {
    pub fn read(params: &Parameters) -> Result<Self> {
        ensure!(
            params.text("tn") == Some("C13")
                && params.text("dn") == Some("H1")
                && params.text("homo") == Some("n")
                && params.text("dm") == Some("nnn")
                && !params.is_active("rof3"),
            "400-MR onepul requires the carbon observe/proton decoupler calibration with standard receiver gating"
        );
        let bounded = |name, min, max| -> Result<f64> {
            let number = params
                .number(name)
                .with_context(|| format!("Missing solids parameter {name}"))?;
            ensure!(
                (min..=max).contains(&number),
                "400-MR solids {name}={number} is outside {min}–{max}"
            );
            Ok(number)
        };
        let microseconds = |name, min, max| bounded(name, min, max).map(|value| value * 1e-6);
        let power =
            |name| bounded(name, 0.01, 4095.0).map(|value| (value * (65535.0 / 4095.0)) as u32);
        let (a, pw, ph, signs, multipliers) = match params.text("Hseq") {
            Some("tppm") => (
                "aHtppm",
                "pwHtppm",
                "phHtppm",
                [1.0; 8],
                [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0],
            ),
            Some("spinal") => (
                "aHspinal",
                "pwHspinal",
                "phHspinal",
                [1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0],
                [1.0, -1.0, 1.5, -1.5, 2.0, -2.0, 1.5, -1.5],
            ),
            _ => anyhow::bail!("400-MR onepul supports programmed TPPM and SPINAL decoupling"),
        };
        let angle = bounded(ph, 0.001, 360.0)?;
        let phases = std::array::from_fn(|index| signs[index / 8] * multipliers[index % 8] * angle);
        let d1 = bounded("d1", 0.0, 600.0)?;
        let observe_width = microseconds("pwX90", 0.05, 100.0)?;
        let receiver_delay = microseconds("rd", 0.05, 1000.0)?;
        let acquisition_delay = microseconds("ad", 2.05, 1000.0)?;
        let acquisition = bounded("at", 1e-6, (TIMER_LIMIT - 1) as f64 / super::CLOCK)?;
        // The stock solidspack sequence calls abort_dutycycle(d,10.0).
        let tx = observe_width + receiver_delay + acquisition_delay + acquisition;
        let duty = 100.0 * tx / (d1 + 4e-6 + tx);
        ensure!(
            duty <= 10.0,
            "400-MR onepul RF duty cycle is {duty:.2}%, above the original 10% limit"
        );
        Ok(Self {
            d1: delay_ticks(d1),
            observe_power: power("aX90")?,
            observe_width: delay_ticks(observe_width),
            dec_power: power(a)?,
            dec_width: delay_ticks(microseconds(pw, 0.500_001, 100.0)?),
            phases,
            receiver_delay: delay_ticks(receiver_delay),
            acquisition_delay: delay_ticks(acquisition_delay),
            acquisition: delay_ticks(acquisition),
            scans: bounded("nt", 1.0, 32_767.0)? as u32,
        })
    }

    pub fn seconds(&self) -> f64 {
        (self.d1
            + 2 * TICKS_2US
            + self.observe_width
            + self.receiver_delay
            + self.acquisition_delay) as f64
            / super::CLOCK
    }

    pub fn pattern(&self) -> Record {
        // soliddecshapes.h writes these phase values with three decimals.
        let phase_words = self.phases.map(|angle| {
            let decimal = (angle * 1000.0).round_ties_even() / 1000.0;
            let bits = ((decimal.rem_euclid(360.0) * 65536.0 / 360.0 + 0.5) as u32) & 0xffff;
            0x9000_0000 | bits
        });
        super::pattern::record(1, phase_words.to_vec())
    }

    pub fn instructions(&self, node: &str, reference: &[u32]) -> Result<Vec<u32>> {
        let mut fifo = Fifo::default();
        if node == "rf1" {
            ensure!(
                dload(reference, 0)?.0.first() == Some(&0x0802_9029),
                "The calibrated 400-MR carbon observe amplifier gate differs from onepul"
            );
            fifo.pending.push(0x0802_9029);
            fifo.flush();
        }
        // The original sets the receiver phase table first, then the observe
        // table. Only RF1 uses the observe table and its real-time index.
        let table = |index: u32| {
            [
                RT_TABLE,
                0x4000_0000 | index,
                4,
                0,
                1,
                0,
                32,
                11,
                0,
                2,
                1,
                3,
            ]
        };
        fifo.code.extend(table(1));
        fifo.code.extend([TASSIGN, 1, CTSS, PHASE_OPH]);
        fifo.code.extend(table(0));
        match node {
            "rf1" => self.observe(&mut fifo),
            "rf2" => self.decouple(&mut fifo),
            "lock1" => ensure!(
                reference.is_empty(),
                "Unexpected carbon lock scan instructions"
            ),
            _ => {
                fifo.delay(self.d1);
                fifo.delay(TICKS_2US);
                fifo.delay(TICKS_2US);
                fifo.delay(self.observe_width);
                fifo.delay(self.receiver_delay);
                if node == "ddr1" {
                    fifo.flush();
                    self.receive(&mut fifo, reference)?;
                } else {
                    fifo.delay(self.acquisition_delay);
                    fifo.delay(self.acquisition);
                }
            }
        }
        fifo.flush();
        Ok(fifo.code)
    }

    fn observe(&self, fifo: &mut Fifo) {
        let phase = |fifo: &mut Fifo| {
            fifo.flush();
            fifo.code.extend([TASSIGN, 0, CTSS, PHASE_TABLE]);
            fifo.phase(PHASE_TABLE);
        };
        phase(fifo);
        fifo.pending
            .extend([0x1c00_0000 | self.observe_power, 0x0802_9029]);
        fifo.delay(self.d1);
        fifo.flush();
        fifo.code.extend([SPARE_LINE, 9]);
        fifo.delay(TICKS_2US);
        fifo.flush();
        fifo.code.extend([SPARE_LINE, 8]);
        fifo.delay(TICKS_2US);
        fifo.pending.push(0x0803_9039);
        phase(fifo);
        fifo.pending.push(0x0800_6006);
        fifo.delay(self.observe_width);
        fifo.pending.extend([
            0x0800_6000,
            0x1000_0000,
            0x1800_ffff,
            0x0800_9000,
            0x0802_f000,
        ]);
        fifo.delay(self.receiver_delay);
        fifo.pending.extend([0x0802_f000, 0x0801_0000]);
        fifo.delay(self.acquisition_delay);
        fifo.delay(self.acquisition);
        fifo.pending.extend([0x0801_0010, 0x0802_9029]);
    }

    fn decouple(&self, fifo: &mut Fifo) {
        fifo.phase(PHASE_ZERO);
        fifo.pending.push(0x0802_8028);
        fifo.delay(self.d1);
        fifo.delay(TICKS_2US);
        fifo.delay(TICKS_2US);
        fifo.delay(self.observe_width);
        fifo.pending
            .extend([0x0802_8028, 0x0800_6006, 0x1c00_0000 | self.dec_power]);
        fifo.flush();
        let state = self.dec_width as u32;
        let cycle = DEC_STATES * state;
        fifo.code.extend([
            DECPROGON,
            1,
            0,
            cycle,
            0,
            state,
            1,
            0,
            0,
            cycle / self.scans,
            1,
            0,
            0,
        ]);
        fifo.pending.extend([0x0803_e03e, 0x0400_0000 | state]);
        fifo.flush();
        let on_ticks = (self.receiver_delay + self.acquisition_delay + self.acquisition) as u32;
        fifo.code.extend([DECPROGOFF, 1, 2, 0, on_ticks, 1, 0]);
        fifo.pending.extend([
            0x0800_e000,
            0x1800_ffff,
            0x0800_6000,
            0x0802_8028,
            0x0802_8028,
        ]);
    }

    fn receive(&self, fifo: &mut Fifo, reference: &[u32]) -> Result<()> {
        let start = opcode(reference, NEXTSCANDDR, 9)?;
        let end = opcode(reference, SETACQ_DDR, 1)?;
        let gate = dload(reference, start + 10)?.0;
        let samples = dload(reference, end + 2)?.0;
        ensure!(
            reference[start + 1..start + 3] == [9, 1]
                && gate.len() == 5
                && gate[..3] == [0x0804_7000, DURATION | (TICKS_2US as u32 - 4), 0x0800_9009]
                && samples == [DURATION | self.acquisition as u32, 0x0800_d000],
            "The calibrated 400-MR receiver timing differs from explicit onepul acquisition"
        );
        fifo.code.extend_from_slice(&reference[start..start + 10]);
        fifo.pending.extend_from_slice(&gate[..3]);
        fifo.delay(self.acquisition_delay - TICKS_2US);
        fifo.pending.push(0x0800_1001);
        fifo.flush();
        fifo.code.extend([SETACQ_DDR, 1]);
        fifo.delay(self.acquisition);
        fifo.pending.extend([0x0800_1000, 0x0800_d000]);
        Ok(())
    }
}
