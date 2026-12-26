// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// These host IPC comparisons use an in-process emulator. Acqproc can be a
// loopback daemon controlling real hardware, so this harness never discovers
// or connects to an installed daemon.
use crate::fid::Parameters;
use anyhow::{Context, Result, ensure};
#[cfg(test)]
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream, UdpSocket},
    thread,
    time::{Duration, Instant},
};

#[cfg(test)]
struct Callback<'a> {
    host: &'a str,
    port: u16,
    pid: u32,
}

#[cfg(test)]
impl Callback<'_> {
    fn serialize(&self) -> Result<String> {
        check_word(self.host)?;
        ensure!(
            self.port != 0 && self.pid != 0,
            "Missing Acqproc callback identity"
        );
        Ok(format!("{} {} {}", self.host, self.port.to_be(), self.pid))
    }

    fn queue(&self, seconds: f64, files: [&str; 4]) -> Result<String> {
        ensure!(
            seconds.is_finite() && seconds >= 0.0,
            "Invalid Acqproc duration"
        );
        let [codes, rf, gradients, xpan] = files;
        ensure!(!codes.is_empty(), "Missing Acqproc code filename");
        for file in files {
            ensure!(
                !file.contains([',', '\0', '\r', '\n']),
                "Invalid Acqproc queue filename"
            );
        }
        // The legacy fresh foreground queue uses CURRENT file='exp',
        // priority 5, start element 1, and no completed elements.
        Ok(format!(
            "1,{},5,{seconds:.6},exp,{codes},{rf},{gradients},{xpan},0,0,1,0,",
            self.serialize()?
        ))
    }

    fn status_subscription(&self, user: &str, register: bool) -> Result<String> {
        check_word(user)?;
        // GetAcqStatus supplies both the sender PID and the PID in its
        // registration arguments.
        let command = if register { 2 } else { 3 };
        Ok(format!(
            "{command} {} {user} {},\0",
            self.serialize()?,
            self.pid,
        ))
    }

    fn abort(&self, user: &str, experiment: u32) -> Result<String> {
        check_word(user)?;
        ensure!(experiment > 0, "Missing Acqproc experiment number");
        Ok(format!("4 {} {user} exp{experiment},\0", self.serialize()?))
    }
}

#[cfg(test)]
fn check_word(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b','),
        "Invalid Acqproc callback or user name"
    );
    Ok(())
}

const LOW_CORE_WORDS: usize = 96;
const AUTOMATION_WORDS: usize = 128;
const CODE_ENTRY: usize = 234;

// A fresh foreground record from kpsg/meat.c::initparms. The CLI only
// inspects the compiled bytes in memory.
pub(crate) fn encode_fresh_code(
    current: &Parameters,
    system: &Parameters,
    global: &Parameters,
    instructions: &[u8],
) -> Result<Vec<u8>> {
    let integer = |parameters: &Parameters, name, maximum| -> Result<u32> {
        let value = parameters
            .number(name)
            .with_context(|| format!("Missing {name}"))?;
        ensure!(
            (0.0..=maximum).contains(&value) && value.fract() == 0.0,
            "Invalid Mercury {name}"
        );
        Ok(value as u32)
    };
    let count = integer(current, "np", 128_000.0)?;
    let scans = integer(current, "nt", 1_000_000_000.0)?;
    let block = if current.is_active("bs") {
        integer(current, "bs", 32_767.0)? as u16
    } else {
        0
    };
    let steady_scans = if current.is_active("ss") {
        integer(current, "ss", 32_767.0)?
    } else {
        0
    };
    ensure!(
        count > 0 && scans > 0 && !instructions.is_empty() && instructions.len().is_multiple_of(2),
        "Invalid acquisition counts or old A-code words"
    );
    for flag in ["load", "wshim", "alock"] {
        ensure!(
            current.text(flag) == Some("n"),
            "Legacy Mercury {flag} needs separate automation support"
        );
    }
    ensure!(
        current.number("nf").unwrap_or(1.0) == 1.0
            && global.number("loc").unwrap_or_default() == 0.0
            && global.text("dsp").is_none_or(|mode| mode == "n")
            && current.text("com$string").is_none_or(str::is_empty),
        "Legacy Mercury code preface needs a non-DSP, single-receiver experiment without automation"
    );

    let h1 = integer(system, "h1freq", 1_000.0)?;
    let band_is_low = |name| -> Result<bool> {
        let value = current
            .number(name)
            .with_context(|| format!("Missing {name}"))?;
        ensure!((0.0..=1_000.0).contains(&value), "Invalid Mercury {name}");
        Ok(((2.0 * value) as u32) < h1)
    };
    let observe_low = band_is_low("sfrq")?;
    let decoupler_low = !observe_low && band_is_low("dfrq")?;
    let phase_table = |low| {
        if low {
            [2, 0, 0, 0, 12, 0, 4, 0, 8]
        } else {
            [1, 0, 0, 0, 96, 0, 32, 0, 64]
        }
    };
    let sw = current.number("sw").context("Missing Mercury sw")?;
    let relaxation = current.number("d1").context("Missing Mercury d1")?;
    let ct_time = current.number("cttime").unwrap_or(5.0);
    ensure!(
        sw > 0.0 && relaxation >= 0.0 && ct_time >= 0.0,
        "Invalid Mercury CT timing"
    );
    let ct_interval = if steady_scans != 0 || ct_time == 0.0 {
        0
    } else {
        (ct_time / (relaxation + f64::from(count) / sw + 0.1)).clamp(1.0, 32_767.0) as u16
    };
    let mut preface = [0_u16; CODE_ENTRY];
    for (index, value) in [
        (0, count),
        (2, scans),
        (18, (scans - steady_scans % scans) % scans),
    ] {
        preface[index] = (value >> 16) as u16;
        preface[index + 1] = value as u16;
    }
    for (index, value) in [
        (11, CODE_ENTRY as u16),
        (12, CODE_ENTRY as u16),
        (24, 2304),
        (25, LOW_CORE_WORDS as u16),
        (26, ct_interval),
        (27, (count * 2).div_ceil(256) as u16),
        (28, 3),
        (31, 85),
        (32, 4),
        (33, 10),
        (38, 64),
        (40, block),
        (41, block),
        (42, steady_scans as u16),
        (
            65,
            u16::from(
                !current
                    .text("cp")
                    .context("Missing Mercury cp")?
                    .starts_with('y'),
            ),
        ),
        (86, 1),
        (87, 2),
        (88, 3),
    ] {
        preface[index] = value;
    }
    preface[45..54].copy_from_slice(&phase_table(decoupler_low));
    preface[54..63].copy_from_slice(&phase_table(observe_low));
    let adjustment = current.number("mxconst").unwrap_or_default();
    ensure!(
        (i16::MIN as f64..=i16::MAX as f64).contains(&adjustment),
        "Invalid Mercury mxconst"
    );
    preface[66] = adjustment as i16 as u16;
    let automation = &mut preface[LOW_CORE_WORDS..LOW_CORE_WORDS + AUTOMATION_WORDS];
    automation[3] = 6;
    automation[8] = integer(current, "gain", 255.0)? as u16;
    for (index, name, maximum) in [
        (9, "lockpower", 48),
        (10, "lockgain", 39),
        (11, "lockphase", 360),
    ] {
        automation[index] = integer(global, name, 32_767.0)?.min(maximum) as u16;
    }
    let z0 = global.number("z0").context("Missing Mercury z0")?;
    ensure!(
        (i16::MIN as f64..=i16::MAX as f64).contains(&z0),
        "Invalid Mercury z0"
    );
    automation[13] = z0 as i16 as u16;
    let set = if global.values("shimset").is_some() {
        global.number("shimset")
    } else {
        system.number("shimset")
    };
    let set = set
        .filter(|set| (1.0..=27.0).contains(set) && set.fract() == 0.0)
        .context("Invalid or missing Mercury shimset")? as u16;
    // The old automation structure has 32 coil slots. The first active
    // value is z0 from GLOBAL; remaining active coils read from CURRENT.
    for coil in 2..32 {
        if let Some(name) = crate::inova::control::shim_name(coil, set)
            && current.values(name).is_some()
        {
            let value = current
                .number(name)
                .filter(|value| (i16::MIN as f64..=i16::MAX as f64).contains(value))
                .with_context(|| format!("Invalid Mercury shim {name}"))?;
            automation[12 + coil] = value as i16 as u16;
        }
    }

    let size = u32::try_from(preface.len() * 2 + instructions.len())?;
    ensure!(
        size <= 0x00ff_ffff,
        "Legacy Mercury code frame exceeds its encoded length"
    );
    let mut body = Vec::with_capacity(size as usize + 8);
    body.extend(size.to_le_bytes());
    body.extend((size << 8).to_le_bytes());
    for word in preface {
        body.extend(word.to_be_bytes());
    }
    body.extend(instructions);
    Ok(body)
}

const MILLISECOND_TIMER: u16 = 0x4000;

pub(crate) fn event_delay(gates: u16, seconds: f64) -> Result<Vec<u16>> {
    ensure!(
        (0.0..=6.0 * 16.384).contains(&seconds),
        "Legacy Mercury delay requires the timer-loop path"
    );
    if seconds < 1.0e-7 {
        return Ok(Vec::new());
    }
    // kpsg/meat.c::delay accounts for 200 ns each time it falls through
    // a FIFO timer word. EVENTN packs the number of timers after the gates.
    let mut remaining = seconds.max(2.0e-7);
    let mut event = vec![82, gates, 0];
    while remaining > 16.0 {
        remaining -= 2.0e-7;
        event.push(MILLISECOND_TIMER | 16_000);
        remaining -= 16.0;
    }
    if remaining > 1.6e-3 {
        remaining -= 2.0e-7;
        let milliseconds = remaining * 1.0e3;
        event.push(MILLISECOND_TIMER | ((milliseconds - 1.0) as u16));
        remaining = milliseconds.fract() / 1.0e3;
    }
    if remaining > 1.5e-7 {
        event.push(((remaining - 2.0e-7) * 1.0e7 + 0.50000001) as u16);
    }
    event[2] = (event.len() - 3) as u16;
    Ok(event)
}

pub(crate) fn acquire_pairs(gates: u16, points: u32, sweep: f64, noise: bool) -> Result<[u16; 6]> {
    ensure!(
        (2..=128_000).contains(&points) && points.is_multiple_of(2),
        "Invalid Mercury points"
    );
    ensure!(
        (1_000.0..=500_000.0).contains(&sweep),
        "Legacy Mercury sweep requires the two-timer acquisition path"
    );
    let pairs = points / 2;
    // kpsg/hwlooping.c::acquire pads to a full FIFO loop. A different saved
    // np then requires a synchronized update of the low-core point count.
    ensure!(
        pairs.is_multiple_of(32),
        "Legacy Mercury acquisition needs a multiple of 32 sample pairs"
    );
    let dwell = ((1.0 / sweep * 1.0e3) * 1.0e4 - 2.0 + 0.5) as u16;
    Ok([
        if noise { 43 } else { 99 },
        gates,
        32,
        (pairs / 32 - 1) as u16,
        dwell,
        0,
    ])
}

pub(crate) struct CodeBlock<'a> {
    body: &'a [u8],
    instructions_offset: usize,
}

impl<'a> CodeBlock<'a> {
    pub(crate) fn read_legacy_linux(bytes: &'a [u8]) -> Result<Self> {
        // put_code_offset writes two 32-bit host-endian fields. The
        // original Linux oracle was captured on x86-64.
        let length = u32::from_le_bytes(bytes.get(..4).context("Missing code size")?.try_into()?);
        let flags = u32::from_le_bytes(bytes.get(4..8).context("Missing code flags")?.try_into()?);
        let body = &bytes[8..];
        ensure!(
            length as usize == body.len()
                && flags & 0xff == 0
                && flags >> 8 == length
                && length.is_multiple_of(2)
                && length as usize >= 2 * (LOW_CORE_WORDS + AUTOMATION_WORDS),
            "Invalid uncompressed Mercury code block"
        );
        // Old lc_hdl writes the A-code cursor into words 11 and 12
        // of this capture. The legacy phase table setup can extend the
        // cursor beyond the nominal 192 + 256 byte preface.
        let cursor = |offset| u16::from_be_bytes([body[offset], body[offset + 1]]);
        let instructions_offset = usize::from(cursor(22)) * 2;
        ensure!(
            cursor(22) == cursor(24)
                && (2 * (LOW_CORE_WORDS + AUTOMATION_WORDS)..body.len())
                    .contains(&instructions_offset),
            "Invalid first-generation Mercury A-code cursor"
        );
        Ok(Self {
            body,
            instructions_offset,
        })
    }

    pub(crate) fn point_and_scan_counts(&self) -> Result<(u32, u32)> {
        // The Linux writer stores the halfwords of these network-order
        // counters high word first after converting every 16-bit word.
        Ok((
            u32::from_be_bytes(self.body[..4].try_into()?),
            u32::from_be_bytes(self.body[4..8].try_into()?),
        ))
    }

    pub(crate) fn instructions(&self) -> &[u8] {
        &self.body[self.instructions_offset..]
    }
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
struct Status {
    transients: i32,
    state: i16,
    element: u32,
}

#[cfg(test)]
impl Status {
    fn read_native(bytes: &[u8]) -> Result<Self> {
        // ACQPROC_strucs.h uses the daemon host's signed int, short and unsigned
        // int. Legacy comm.c reads the native C structure without conversion.
        let bytes: &[u8; 288] = bytes.try_into().context("Invalid AcqStatBlock size")?;
        Ok(Self {
            transients: i32::from_ne_bytes(bytes[0..4].try_into()?),
            state: i16::from_ne_bytes(bytes[32..34].try_into()?),
            element: u32::from_ne_bytes(bytes[36..40].try_into()?),
        })
    }
}

#[test]
fn legacy_mercury_queue_and_abort_use_distinct_one_shot_frames() -> Result<()> {
    let callback = Callback {
        host: "workstation",
        port: 24000,
        pid: 72,
    };
    let raw_port = 24000_u16.to_be();
    let queue = callback.queue(5.757396, ["exp1/acqfil/run", "", "", ""])?;
    let abort = callback.abort("operator", 1)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let destination = listener.local_addr()?;
    let emulator = thread::spawn(move || -> Result<[Vec<u8>; 2]> {
        let mut frames = [Vec::new(), Vec::new()];
        for frame in &mut frames {
            let (session, peer) = listener.accept()?;
            ensure!(peer.ip().is_loopback(), "Unexpected Acqproc simulator peer");
            session.set_read_timeout(Some(Duration::from_secs(3)))?;
            session.take(1024).read_to_end(frame)?;
        }
        Ok(frames)
    });
    for frame in [queue, abort] {
        let mut session = TcpStream::connect_timeout(&destination, Duration::from_secs(3))?;
        session.write_all(frame.as_bytes())?;
        session.shutdown(Shutdown::Write)?;
    }
    let [queue, abort] = emulator.join().expect("Acqproc emulator completed")?;
    assert_eq!(
        queue,
        include_bytes!("../../tests/fixtures/mercury/acqproc/baseline.queue")
    );
    assert_eq!(
        abort,
        format!("4 workstation {raw_port} 72 operator exp1,\0").as_bytes()
    );
    assert!(
        callback
            .queue(0.0, ["bad,field", "rf", "grad", "xpan"])
            .is_err()
    );
    assert!(callback.abort("operator\0extra", 1).is_err());
    Ok(())
}

#[test]
fn original_mercury_code_records_have_distinct_timing_and_lc_counts() -> Result<()> {
    let baseline = include_bytes!("../../tests/fixtures/mercury/acqproc/baseline.Code");
    let timing = include_bytes!("../../tests/fixtures/mercury/acqproc/timing.Code");
    let baseline_block = CodeBlock::read_legacy_linux(baseline)?;
    let timing_block = CodeBlock::read_legacy_linux(timing)?;
    assert_eq!(baseline_block.point_and_scan_counts()?, (1024, 8));
    assert_eq!(timing_block.point_and_scan_counts()?, (2048, 4));
    for block in [&baseline_block, &timing_block] {
        assert_eq!(block.instructions_offset, 468);
        let instructions = block.instructions();
        assert_eq!(&instructions[..10], [0, 1, 0, 19, 0, 5, 0, 6, 0, 245]);
        let tail = &instructions[instructions.len() - 8..];
        assert_eq!(tail[..6], [0, 7, 0, 97, 0, 20]); // STFIFO, HKEEP, BRANCH
        let sample_loop = usize::from(u16::from_be_bytes(tail[6..8].try_into()?)) * 2;
        assert_eq!(instructions[sample_loop..sample_loop + 2], [0, 98]); // NSC
    }
    assert_ne!(baseline_block.instructions(), timing_block.instructions());
    assert!(CodeBlock::read_legacy_linux(&baseline[..baseline.len() - 1]).is_err());
    let mut changed = *baseline;
    changed[4] = 1;
    assert!(CodeBlock::read_legacy_linux(&changed).is_err());
    assert_eq!(
        Callback {
            host: "workstation",
            port: 24000,
            pid: 72
        }
        .queue(3.110720, ["exp1/acqfil/run", "", "", ""])?
        .as_bytes(),
        include_bytes!("../../tests/fixtures/mercury/acqproc/timing.queue")
    );
    Ok(())
}

#[test]
fn fresh_mercury_preface_serializes_saved_counts_and_legacy_phase_tables() -> Result<()> {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury/native");
    let mut current = Parameters::open(&fixture.join("base.par/procpar"))?;
    let system = Parameters::open(&fixture.join("conpar"))?;
    let global = Parameters::open(&fixture.join("global"))?;
    for (points, scans, sw, reference) in [
        (
            "1024",
            "8",
            "10000",
            include_bytes!("../../tests/fixtures/mercury/acqproc/baseline.Code"),
        ),
        (
            "2048",
            "4",
            "20000",
            include_bytes!("../../tests/fixtures/mercury/acqproc/timing.Code"),
        ),
    ] {
        for (name, value) in [("np", points), ("nt", scans), ("sw", sw)] {
            current.set(name, value.to_owned());
        }
        for flag in ["load", "wshim", "alock"] {
            current.set(flag, "n".to_owned());
        }
        let original = CodeBlock::read_legacy_linux(reference)?;
        let code = encode_fresh_code(&current, &system, &global, original.instructions())?;
        let mismatch = code
            .iter()
            .zip(reference)
            .position(|(left, right)| left != right);
        assert_eq!(code.len(), reference.len());
        assert!(
            mismatch.is_none(),
            "first low-core mismatch at {mismatch:?}"
        );
    }
    current.set_active("bs", false);
    current.set("ss", "3".to_owned());
    current.set_active("ss", false);
    let mut high_lock = global.clone();
    high_lock.set("lockpower", "49".to_owned());
    high_lock.set("lockgain", "40".to_owned());
    let code = encode_fresh_code(&current, &system, &high_lock, &[0, 1])?;
    let word = |index: usize| u16::from_be_bytes([code[8 + index * 2], code[9 + index * 2]]);
    assert_eq!([word(40), word(41), word(42)], [0, 0, 0]);
    assert_eq!([word(105), word(106)], [48, 39]);
    current.set("load", "y".to_owned());
    assert!(encode_fresh_code(&current, &system, &global, &[0, 1]).is_err());
    Ok(())
}

#[test]
fn legacy_mercury_rf_and_receiver_timers_match_original_words() -> Result<()> {
    let baseline = include_bytes!("../../tests/fixtures/mercury/acqproc/baseline.Code");
    let timing = include_bytes!("../../tests/fixtures/mercury/acqproc/timing.Code");
    for (record, points, sweep, p1, pw, d2) in [
        (baseline, 1024, 10_000.0, 3.0e-6, 7.0e-6, 0.003),
        (timing, 2048, 20_000.0, 7.0e-6, 11.0e-6, 0.005),
    ] {
        let code = CodeBlock::read_legacy_linux(record)?;
        let instructions: Vec<_> = code
            .instructions()
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes)
            .collect();
        for (word, seconds, gates) in [
            (694, p1 - 1.0e-7, 130),
            (706, d2, 0),
            (718, pw - 1.0e-7, 130),
        ] {
            let event = event_delay(gates, seconds)?;
            let start = word - CODE_ENTRY;
            assert_eq!(event, instructions[start..start + event.len()]);
        }
        for (word, samples, noise) in [(595, 256, true), (750, points, false)] {
            assert_eq!(
                acquire_pairs(0, samples, sweep, noise)?,
                instructions[word - CODE_ENTRY..word - CODE_ENTRY + 6]
            );
        }
    }
    assert!(acquire_pairs(0, 62, 10_000.0, false).is_err());
    assert_eq!(
        event_delay(0, 32.0016004)?,
        [82, 0, 3, 32_384, 32_384, 15_998]
    );
    assert!(event_delay(0, f64::NAN).is_err());
    Ok(())
}

#[test]
fn legacy_mercury_status_decodes_the_native_abi_and_rejects_truncation() -> Result<()> {
    let mut datagram = [0_u8; 288];
    datagram[0..4].copy_from_slice(&128_i32.to_ne_bytes());
    datagram[32..34].copy_from_slice(&10_i16.to_ne_bytes());
    datagram[36..40].copy_from_slice(&7_u32.to_ne_bytes());
    assert_eq!(
        Status::read_native(&datagram)?,
        Status {
            transients: 128,
            state: 10,
            element: 7
        }
    );
    assert!(Status::read_native(&datagram[..287]).is_err());
    Ok(())
}

#[test]
fn legacy_mercury_abort_polls_fresh_udp_status_until_idle() -> Result<()> {
    const ACQUIRE: i16 = 20;
    const IDLE: i16 = 10;
    const TIMEOUT: Duration = Duration::from_secs(3);
    const STATUS_TIMEOUT: Duration = Duration::from_millis(150);
    let daemon = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    daemon.set_nonblocking(true)?;
    let endpoint = daemon.local_addr()?;
    let publisher = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let publisher_address = publisher.local_addr()?;

    thread::scope(|scope| -> Result<()> {
        let reference = scope.spawn(|| -> Result<()> {
            let read_request = || -> Result<Vec<u8>> {
                let deadline = Instant::now() + TIMEOUT;
                let connection = loop {
                    match daemon.accept() {
                        Ok((connection, _)) => break connection,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            ensure!(
                                Instant::now() < deadline,
                                "Missing simulated Acqproc request"
                            );
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => return Err(error.into()),
                    }
                };
                connection.set_nonblocking(false)?;
                connection.set_read_timeout(Some(TIMEOUT))?;
                let mut bytes = Vec::new();
                connection.take(256).read_to_end(&mut bytes)?;
                Ok(bytes)
            };
            assert_eq!(
                read_request()?,
                format!("4 workstation {} 72 operator exp1,\0", 24000_u16.to_be()).into_bytes()
            );
            for (state, ct, element, size) in [
                (ACQUIRE, 3_i32, 1_u32, Some(288)),
                (IDLE, 0, 0, None),
                (IDLE, 0, 0, Some(287)),
                (IDLE, 0, 0, Some(288)),
            ] {
                let frame = read_request()?;
                let frame = std::str::from_utf8(&frame)?;
                let fields = frame.split(' ').collect::<Vec<_>>();
                assert_eq!(&fields[0..2], ["2", "workstation"]);
                assert_eq!(&fields[3..], ["72", "operator", "72,\0"]);
                let port = u16::from_be(fields[2].parse()?);
                let mut status = [0_u8; 288];
                status[..4].copy_from_slice(&ct.to_ne_bytes());
                status[32..34].copy_from_slice(&state.to_ne_bytes());
                status[36..40].copy_from_slice(&element.to_ne_bytes());
                if let Some(size) = size {
                    publisher.send_to(&status[..size], (Ipv4Addr::LOCALHOST, port))?;
                }
                assert_eq!(
                    read_request()?,
                    format!("3 workstation {} 72 operator 72,\0", port.to_be()).into_bytes()
                );
            }
            Ok(())
        });

        let send = |frame: &str| -> Result<()> {
            let mut request = TcpStream::connect_timeout(&endpoint, TIMEOUT)?;
            request.set_write_timeout(Some(TIMEOUT))?;
            request.write_all(frame.as_bytes())?;
            request.shutdown(Shutdown::Write)?;
            Ok(())
        };
        let abort = Callback {
            host: "workstation",
            port: 24000,
            pid: 72,
        };
        send(&abort.abort("operator", 1)?)?;
        let mut recent_receivers = Vec::new();
        let mut confirmed_idle = false;
        let mut missed_status = 0;
        for _ in 0..4 {
            // A fresh receiver prevents stale datagrams from the previous
            // registration. Hold each previous port open for this test.
            let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            receiver.connect(publisher_address)?;
            receiver.set_read_timeout(Some(STATUS_TIMEOUT))?;
            let callback = Callback {
                host: "workstation",
                port: receiver.local_addr()?.port(),
                pid: 72,
            };
            send(&callback.status_subscription("operator", true)?)?;
            let mut frame = [0_u8; 289];
            let received = receiver.recv(&mut frame);
            send(&callback.status_subscription("operator", false)?)?;
            recent_receivers.push(receiver);
            match received {
                Ok(size) => {
                    if let Ok(Status { state: IDLE, .. }) = Status::read_native(&frame[..size]) {
                        confirmed_idle = true;
                        break;
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    missed_status += 1;
                }
                Err(error) => return Err(error.into()),
            }
        }
        assert!(confirmed_idle, "A malformed status must never confirm IDLE");
        assert_eq!(
            missed_status, 1,
            "Retry after unregistering the timed-out socket"
        );
        assert_eq!(
            recent_receivers.len(),
            4,
            "Wait for the complete IDLE status"
        );
        reference.join().unwrap()?;
        Ok(())
    })
}
