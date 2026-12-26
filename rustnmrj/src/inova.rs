#[path = "inova_control.rs"]
pub(crate) mod control;

#[path = "inova_acq.rs"]
pub(crate) mod acquisition;

// TCP console broker and experiment channel. See chanLib.c, commfuncs.c,
// conhandler.c, and hostAcqStructs.h. The wire protocol uses two TCP streams.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeSet, VecDeque},
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    sync::Mutex,
    time::{Duration, Instant},
};

const BROKER_PORT: u16 = 5000;
const FRAME_SIZE: usize = 512;
const ABORT_ACK_TIMEOUT: Duration = Duration::from_secs(30);

static WRITE_RESERVATIONS: Mutex<BTreeSet<SocketAddr>> = Mutex::new(BTreeSet::new());

#[derive(Debug)]
struct UnconfirmedCleanup(SocketAddr);

impl std::fmt::Display for UnconfirmedCleanup {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            output,
            "Console {} is waiting for firmware cleanup (SYSTEM_READY)",
            self.0
        )
    }
}

impl std::error::Error for UnconfirmedCleanup {}

struct WriteReservation {
    broker: SocketAddr,
    waiting_for_cleanup: bool,
}

impl WriteReservation {
    fn acquire(broker: SocketAddr) -> Result<Self> {
        let mut reservations = WRITE_RESERVATIONS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        ensure!(
            reservations.insert(broker),
            "Console {broker} is in use or is waiting for firmware cleanup (SYSTEM_READY)"
        );
        Ok(Self {
            broker,
            waiting_for_cleanup: false,
        })
    }
}

impl Drop for WriteReservation {
    fn drop(&mut self) {
        if !self.waiting_for_cleanup {
            WRITE_RESERVATIONS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&self.broker);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Alert {
    done: i32,
    event: i32,
}

impl Alert {
    fn decode(frame: &[u8; FRAME_SIZE]) -> Option<Self> {
        // phandler and monitor send CASE followed by the signed done and
        // event codes in three big-endian words. The host heartbeat also
        // uses CASE, but its acknowledgement is handled separately.
        let done = i32_at(frame, 4);
        (i32_at(frame, 0) == 2 && matches!(done, 7 | 8 | 13..=18 | 90)).then(|| Self {
            done,
            event: i32_at(frame, 8),
        })
    }

    fn stops_acquisition(self) -> bool {
        matches!(self.done, 7 | 8 | 15 | 16 | 18)
    }
}

impl std::fmt::Display for Alert {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self.done {
            7 => "halted",
            8 | 18 => "stopped",
            13 => "soft error",
            14 => "warning",
            15 => "hard error",
            16 => "abort notice",
            17 => "setup complete",
            90 => "system ready",
            _ => unreachable!(),
        };
        write!(
            output,
            "channel 1 {label} (done {}, event {})",
            self.done, self.event
        )
    }
}

#[derive(Default)]
struct CleanupNotice {
    stop: Option<(Alert, Instant)>,
    awaiting_ready: VecDeque<Alert>,
    confirmed: Vec<Alert>,
}

impl CleanupNotice {
    fn record(&mut self, alert: Alert) {
        if alert.stops_acquisition() {
            if self.awaiting_ready.is_empty() {
                self.stop = Some((alert, Instant::now() + ABORT_ACK_TIMEOUT));
            }
            self.awaiting_ready.push_back(alert);
        }
        if alert.done == 90
            && alert.event == 0
            && let Some(stop) = self.awaiting_ready.pop_front()
        {
            self.confirmed.push(stop);
        }
    }

    fn pending(&self) -> bool {
        !self.awaiting_ready.is_empty()
    }

    fn is_ready(&self, expected: Option<Alert>) -> bool {
        !self.pending()
            && match expected {
                Some(alert) => self.confirmed.contains(&alert),
                None => !self.confirmed.is_empty(),
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Status {
    state: i16,
    transients: i32,
    fid: i32,
    lock: i16,
    spin: i32,
    temperature: i16,
}

pub(crate) fn diagnose(
    address: Ipv4Addr,
    console: crate::instrument::ConsoleFamily,
) -> Result<String> {
    let broker = SocketAddr::new(IpAddr::V4(address), BROKER_PORT);
    let mut alerts = Vec::new();
    let status = heartbeat(broker, Duration::from_secs(3), |alert| {
        if alerts.len() < 32 {
            alerts.push(alert);
        }
    });
    let notices = alerts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let status = status.with_context(|| format!("Console heartbeat at {broker}\n{notices}"))?;
    let mut report = format!(
        "{} TCP broker {broker}\nExperiment channel connected\nHeartbeat reply received",
        console.label()
    );
    if let Some(status) = status {
        report.push_str(&format!(
            "\nAcquisition state {}\nCompleted transients {}\nFID {}\nLock level {}\nSpin reading {}\nTemperature reading {} (console units)",
            status.state, status.transients, status.fid, status.lock, status.spin, status.temperature,
        ));
    }
    if !notices.is_empty() {
        report.push('\n');
        report.push_str(&notices);
    }
    Ok(report)
}

fn open(address: SocketAddr, timeout: Duration, stage: &str) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, timeout)
        .with_context(|| format!("{stage}: connect to {address}"))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

struct Channel {
    broker: SocketAddr,
    input: TcpStream,
    output: TcpStream,
}

impl Channel {
    fn frame(&mut self, payload: &str) -> Result<()> {
        ensure!(
            payload.len() < FRAME_SIZE && !payload.contains('\0'),
            "Invalid INOVA experiment message"
        );
        let mut frame = [0; FRAME_SIZE];
        frame[..payload.len()].copy_from_slice(payload.as_bytes());
        self.output
            .write_all(&frame)
            .context("Write INOVA experiment message")
    }

    fn read_frame(&mut self, deadline: Instant) -> Result<[u8; FRAME_SIZE]> {
        let mut frame = [0; FRAME_SIZE];
        read_exact_before(&mut self.input, &mut frame, deadline)
            .context("Read INOVA experiment message")?;
        Ok(frame)
    }

    fn status(&mut self, timeout: Duration, mut observe: impl FnMut(Alert)) -> Result<Status> {
        self.frame("15\n")?;
        let deadline = Instant::now() + timeout;
        loop {
            let frame = self.read_frame(deadline)?;
            if i32_at(&frame, 0) == 3 {
                return Ok(Status::decode(&frame));
            }
            if let Some(alert) = Alert::decode(&frame) {
                observe(alert);
            }
        }
    }
}

impl Status {
    fn decode(frame: &[u8; FRAME_SIZE]) -> Self {
        Self {
            state: i16_at(frame, 78),
            transients: i32_at(frame, 4),
            fid: i32_at(frame, 8),
            lock: i16_at(frame, 84),
            spin: i32_at(frame, 36),
            temperature: i16_at(frame, 100),
        }
    }
}

fn connect_channel(broker: SocketAddr, channel: u8, timeout: Duration) -> Result<Channel> {
    let mut broker_stream = open(broker, timeout, "TCP console broker")?;
    broker_stream
        .write_all(format!("{channel},1\0").as_bytes())
        .with_context(|| format!("Request console channel {channel}"))?;
    let deadline = Instant::now() + timeout;
    let mut reply = Vec::new();
    loop {
        let mut byte = [0];
        let count = read_before(&mut broker_stream, &mut byte, deadline)
            .context("Read TCP console broker reply")?;
        if count == 0 || byte[0] == 0 {
            break;
        }
        ensure!(reply.len() < 119, "Console broker reply exceeds 119 bytes");
        reply.push(byte[0]);
    }
    let (console_read, host_read) = broker_ports(channel, &reply)?;
    drop(broker_stream);
    let input = open(
        SocketAddr::new(broker.ip(), host_read),
        timeout,
        &format!("Console channel {channel} console-to-host stream"),
    )?;
    let output = open(
        SocketAddr::new(broker.ip(), console_read),
        timeout,
        &format!("Console channel {channel} host-to-console stream"),
    )?;
    Ok(Channel {
        broker,
        input,
        output,
    })
}

fn heartbeat(
    broker: SocketAddr,
    timeout: Duration,
    mut observe: impl FnMut(Alert),
) -> Result<Option<Status>> {
    let mut channel = connect_channel(broker, 1, timeout)?;
    channel
        .frame("14\n2\n11")
        .context("Send console heartbeat")?;
    let deadline = Instant::now() + timeout;
    let mut status = None;
    loop {
        let frame = channel
            .read_frame(deadline)
            .context("Read console heartbeat reply")?;
        match i32_at(&frame, 0) {
            2 if i32_at(&frame, 4) == 11 => return Ok(status),
            3 => status = Some(Status::decode(&frame)),
            _ => {
                if let Some(alert) = Alert::decode(&frame) {
                    observe(alert);
                }
            }
        }
    }
}

fn read_exact_before(
    stream: &mut TcpStream,
    mut bytes: &mut [u8],
    deadline: Instant,
) -> Result<()> {
    while !bytes.is_empty() {
        let count = read_before(stream, bytes, deadline)?;
        ensure!(count > 0, "INOVA closed its stream");
        bytes = &mut bytes[count..];
    }
    Ok(())
}

fn read_before(stream: &mut TcpStream, bytes: &mut [u8], deadline: Instant) -> Result<usize> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    ensure!(!remaining.is_zero(), "Timed out");
    stream.set_read_timeout(Some(remaining))?;
    Ok(stream.read(bytes)?)
}

fn broker_ports(channel: u8, reply: &[u8]) -> Result<(u16, u16)> {
    let reply = std::str::from_utf8(reply)
        .context("Console broker reply is not text")?
        .trim_end();
    let fields = reply.split(',').collect::<Vec<_>>();
    ensure!(
        fields.first().and_then(|field| field.parse::<u8>().ok()) == Some(channel)
            && fields.len() >= 2,
        "Invalid Console channel {channel} broker reply {reply:?}"
    );
    match fields[1] {
        "5" => {
            ensure!(fields.len() == 4, "INOVA broker omitted stream ports");
            let send = fields[2]
                .parse::<u16>()
                .context("Invalid INOVA console-read port")?;
            let recv = fields[3]
                .parse::<u16>()
                .context("Invalid INOVA host-read port")?;
            ensure!(
                send != 0 && recv != 0 && send != recv,
                "Invalid INOVA stream port pair"
            );
            Ok((send, recv))
        }
        "6" => bail!("INOVA broker is online, but channel {channel} is not ready"),
        "11" => bail!("Console channel {channel} is already in use"),
        _ => bail!(
            "INOVA broker rejected channel {channel} with status {}",
            fields[1]
        ),
    }
}

fn i32_at(bytes: &[u8], offset: usize) -> i32 {
    i32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn i16_at(bytes: &[u8], offset: usize) -> i16 {
    i16::from_be_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn exchanges_wire_bytes_with_an_inova_simulator() {
        let broker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let console_reads = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let host_reads = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = broker.local_addr().unwrap();
        let simulator = thread::spawn(move || {
            let mut stream = broker.accept().unwrap().0;
            let mut request = [0; 4];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"1,1\0");
            let reply = format!(
                "1,5,{},{}\0",
                console_reads.local_addr().unwrap().port(),
                host_reads.local_addr().unwrap().port()
            );
            stream.write_all(&reply.as_bytes()[..3]).unwrap();
            stream.write_all(&reply.as_bytes()[3..]).unwrap();
            let mut output = host_reads.accept().unwrap().0;
            let mut input = console_reads.accept().unwrap().0;
            let mut heartbeat = [0; 512];
            input.read_exact(&mut heartbeat).unwrap();
            assert_eq!(&heartbeat[..7], b"14\n2\n11");
            assert!(heartbeat[7..].iter().all(|byte| *byte == 0));

            let mut status = [0; 512];
            status[..4].copy_from_slice(&3_i32.to_be_bytes());
            status[4..8].copy_from_slice(&8_i32.to_be_bytes());
            status[78..80].copy_from_slice(&10_i16.to_be_bytes());
            status[100..102].copy_from_slice(&256_i16.to_be_bytes());
            output.write_all(&status[..17]).unwrap();
            output.write_all(&status[17..]).unwrap();
            let mut heartbeat = [0; 512];
            heartbeat[..4].copy_from_slice(&2_i32.to_be_bytes());
            heartbeat[4..8].copy_from_slice(&11_i32.to_be_bytes());
            output.write_all(&heartbeat).unwrap();
        });
        let status = heartbeat(address, Duration::from_secs(2), |_| {})
            .unwrap()
            .unwrap();
        assert_eq!(
            (status.state, status.transients, status.temperature),
            (10, 8, 256)
        );
        simulator.join().unwrap();
    }

    #[test]
    fn rejects_busy_incomplete_and_invalid_broker_replies() {
        assert!(
            broker_ports(1, b"1,11")
                .unwrap_err()
                .to_string()
                .contains("in use")
        );
        assert!(broker_ports(1, b"1,5,3100").is_err());
        assert!(broker_ports(1, b"2,5,3100,3200").is_err());
        assert!(broker_ports(1, b"1,5,3100,3100").is_err());
    }
}

mod upload {
    use crate::fid::Parameters;
    use anyhow::{Context, Result, bail, ensure};
    use std::{
        fs::{self, File},
        io::{self, BufReader, Read, Write},
        path::Path,
    };

    const HEADER_BYTES: usize = 48;
    const FID_COMPLETE: u32 = 11;
    const BLOCK_COMPLETE: u32 = 12;
    const WARNING: u32 = 14;
    const MAX_SAMPLES: u32 = 8 * 1024 * 1024;
    const REPORTED_WARNINGS: usize = 32;

    #[derive(Default)]
    pub(super) struct Warnings {
        codes: Vec<i32>,
        omitted: usize,
    }

    impl Warnings {
        pub(super) fn record(&mut self, code: i32) -> bool {
            if self.codes.len() < REPORTED_WARNINGS {
                self.codes.push(code);
                true
            } else {
                self.omitted = self.omitted.saturating_add(1);
                false
            }
        }

        pub(super) fn omitted_message(&self) -> Option<String> {
            (self.omitted != 0).then(|| format!("{} additional warnings omitted", self.omitted))
        }

        fn append_to(&self, report: &mut String) {
            use std::fmt::Write as _;
            for code in &self.codes {
                let _ = write!(report, "\nConsole warning {code}");
            }
            if let Some(summary) = self.omitted_message() {
                let _ = write!(report, "\n{summary}");
            }
        }
    }

    pub(crate) fn replay(input: &Path, procpar: &Path, output: &Path) -> Result<String> {
        ensure!(
            output.extension().is_some_and(|ext| ext == "fid"),
            "Use a new .fid directory for output"
        );
        let layout = Layout::from_parameters(&Parameters::open(procpar)?)?;
        let parent = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let stream = File::open(input)
            .with_context(|| format!("Open captured upload stream {}", input.display()))?;
        let mut warnings = Warnings::default();
        let upload = receive(
            BufReader::new(stream),
            staged.as_file_mut(),
            &layout,
            false,
            |code| {
                warnings.record(code);
            },
        );
        match upload {
            Ok(upload) if upload.early_end.is_none() => {}
            Ok(upload) => {
                let mut report = upload.failure_message();
                warnings.append_to(&mut report);
                bail!("{report}");
            }
            Err(error) if warnings.codes.is_empty() => return Err(error),
            Err(error) => {
                let mut report = String::new();
                warnings.append_to(&mut report);
                return Err(error.context(report.trim_start().to_owned()));
            }
        }
        staged.as_file().sync_all()?;
        fs::create_dir(output)
            .with_context(|| format!("Create new archive {}", output.display()))?;
        let setup = (|| -> Result<()> {
            fs::copy(procpar, output.join("procpar"))
                .context("Store acquired experiment parameters")?;
            staged
                .persist_noclobber(output.join("fid"))
                .context("Store acquired FID")?;
            Ok(())
        })();
        if let Err(error) = setup {
            let _ = fs::remove_file(output.join("procpar"));
            let _ = fs::remove_dir(output);
            return Err(error);
        }
        let mut report = format!(
            "Replayed {} complete FIDs into {}",
            layout.count,
            output.display()
        );
        warnings.append_to(&mut report);
        Ok(report)
    }

    fn parameter(params: &Parameters, name: &str, max: u32) -> Result<u32> {
        let value = params
            .number(name)
            .with_context(|| format!("Missing INOVA {name} parameter"))?;
        ensure!(
            (1.0..=f64::from(max)).contains(&value) && value.fract() == 0.0,
            "Invalid INOVA {name}"
        );
        Ok(value as u32)
    }

    pub(super) struct Layout {
        samples: u32,
        count: u32,
        width: u32,
    }

    impl Layout {
        pub(super) fn elements(&self) -> u32 {
            self.count
        }

        pub(super) fn samples(&self) -> u32 {
            self.samples
        }

        pub(super) fn archive_block_size(&self) -> u64 {
            u64::from(self.samples) * u64::from(self.width) + 28
        }

        pub(super) fn from_parameters(params: &Parameters) -> Result<Self> {
            Self::read(params, None)
        }

        pub(super) fn from_mercury_parameters(params: &Parameters) -> Result<Self> {
            // KPSG sets the firmware precision and ExpInfo DataPtSize to four.
            Self::read(params, Some(4))
        }

        fn read(params: &Parameters, fixed_width: Option<u32>) -> Result<Self> {
            ensure!(
                params.text("il") != Some("y"),
                "Interleaved INOVA uploads are pending"
            );
            ensure!(
                params
                    .text("rcvrs")
                    .is_none_or(|r| r.bytes().filter(|&b| b == b'y').count() == 1),
                "Native INOVA acquisition currently requires one receiver"
            );
            ensure!(
                params.number("nf").unwrap_or(1.0) == 1.0
                    && params.number("oversamp").unwrap_or(1.0) <= 1.0,
                "Native INOVA acquisition currently requires one trace per FID and no DSP decimation"
            );
            Ok(Self {
                samples: parameter(params, "np", MAX_SAMPLES)?,
                count: parameter(params, "arraydim", u16::MAX.into())?,
                width: match (fixed_width, params.text("dp")) {
                    (Some(width), _) => width,
                    (None, Some("y")) => 4,
                    (None, Some("n")) => 2,
                    _ => bail!("Missing INOVA dp sample width"),
                },
            })
        }
    }

    #[derive(Debug)]
    pub(super) struct Upload {
        pub(super) completed: u32,
        pub(super) early_end: Option<(u32, u32)>,
    }

    impl Upload {
        pub(super) fn failure_message(&self) -> String {
            let (done, error) = self.early_end.unwrap_or_default();
            format!(
                "INOVA stopped after {} complete FIDs: done code {done}, error code {error}",
                self.completed
            )
        }
    }

    pub(super) fn receive(
        mut input: impl Read,
        mut output: impl Write,
        layout: &Layout,
        cumulative_blocks: bool,
        mut warn: impl FnMut(i32),
    ) -> Result<Upload> {
        ensure!(
            layout.samples.is_multiple_of(2),
            "INOVA FIDs require real/imaginary sample pairs"
        );
        let bytes = layout.samples * layout.width;
        let flags = if layout.width == 4 {
            0x45_u16
        } else {
            0x41_u16
        };
        for word in [
            layout.count,
            1,
            layout.samples,
            layout.width,
            bytes,
            bytes + 28,
        ] {
            output.write_all(&word.to_be_bytes())?;
        }
        output.write_all(&0_u16.to_be_bytes())?;
        output.write_all(&flags.to_be_bytes())?;
        output.write_all(&1_u32.to_be_bytes())?;
        let mut noise = [0.0_f32; 2];
        let mut next = 1;
        while next <= layout.count {
            let mut prefix = [0_u8; 6];
            input
                .read_exact(&mut prefix)
                .with_context(|| format!("Read INOVA packet before FID {next}"))?;
            ensure!(
                &prefix == b"UPLINK" || &prefix == b"ENDDAT",
                "Invalid INOVA FID packet marker {prefix:?}"
            );
            let mut header = [0_u8; HEADER_BYTES];
            input
                .read_exact(&mut header)
                .with_context(|| format!("Read INOVA packet header before FID {next}"))?;
            let field = |index: usize| super::i32_at(&header, index * 4) as u32;
            let (index, transients, samples, size, done, error) =
                (field(0), field(2), field(4), field(5), field(9), field(10));
            if done == WARNING {
                // The firmware sends ENDDAT with the current FID's header for
                // STM warnings. Its sample count and byte count are copied,
                // but the ENDDAT frame ends at the header.
                ensure!(
                    &prefix == b"ENDDAT" || size == 0,
                    "Unexpected payload in INOVA warning"
                );
                warn(error as i32);
                continue;
            }
            if &prefix == b"ENDDAT" {
                return Ok(Upload {
                    completed: next - 1,
                    early_end: Some((done, error)),
                });
            }
            ensure!(
                size == samples.saturating_mul(layout.width)
                    && samples <= MAX_SAMPLES
                    && samples.is_multiple_of(2)
                    && samples > 0,
                "Invalid INOVA payload size {size} for {samples} points"
            );
            if transients == 0 {
                let copied = io::copy(&mut (&mut input).take(u64::from(size)), &mut io::sink())?;
                ensure!(
                    copied == u64::from(size),
                    "Truncated INOVA steady-state FID"
                );
            } else if index == 0 {
                let mut data = vec![0_u8; size as usize];
                input
                    .read_exact(&mut data)
                    .context("Read INOVA noise scan")?;
                noise = noise_offsets(&data, layout.width);
            } else {
                ensure!(
                    index == next && samples == layout.samples && transients <= i32::MAX as u32,
                    "INOVA FID {index} does not match expected element {next} and size {}",
                    layout.samples
                );
                if done == BLOCK_COMPLETE && cumulative_blocks {
                    // A non-interleaved C PSG run without bsclear sends a
                    // cumulative update. The final packet replaces it.
                    let copied =
                        io::copy(&mut (&mut input).take(u64::from(size)), &mut io::sink())?;
                    ensure!(
                        copied == u64::from(size),
                        "Truncated INOVA block-size update for FID {index}"
                    );
                    continue;
                }
                ensure!(
                    done == FID_COMPLETE,
                    "Unsupported INOVA FID {index} done code {done}, error {error}"
                );
                for word in [0, flags, index as u16, 0] {
                    output.write_all(&word.to_be_bytes())?;
                }
                output.write_all(&transients.to_be_bytes())?;
                for sample in [0.0_f32, 0.0, noise[0], noise[1]] {
                    output.write_all(&sample.to_be_bytes())?;
                }
                let copied = io::copy(&mut (&mut input).take(u64::from(size)), &mut output)?;
                ensure!(copied == u64::from(size), "Truncated INOVA FID {index}");
                next += 1;
            }
        }
        Ok(Upload {
            completed: next - 1,
            early_end: None,
        })
    }

    pub(super) fn end_status(mut input: impl Read) -> Result<(u32, u32)> {
        let mut prefix = [0_u8; 6];
        input
            .read_exact(&mut prefix)
            .context("Read INOVA terminal packet marker")?;
        ensure!(
            &prefix == b"ENDDAT",
            "Unexpected INOVA data after the last FID"
        );
        let mut header = [0_u8; HEADER_BYTES];
        input
            .read_exact(&mut header)
            .context("Read INOVA terminal status")?;
        let done = super::i32_at(&header, 9 * 4);
        let error = super::i32_at(&header, 10 * 4);
        Ok((done as u32, error as u32))
    }

    fn noise_offsets(bytes: &[u8], width: u32) -> [f32; 2] {
        let width = width as usize;
        let mut sum = [0.0_f64; 2];
        for (index, bytes) in bytes.chunks_exact(width).enumerate() {
            let sample = if width == 2 {
                f64::from(i16::from_be_bytes(bytes.try_into().unwrap()))
            } else {
                f64::from(i32::from_be_bytes(bytes.try_into().unwrap()))
            };
            sum[index % 2] += sample;
        }
        let pairs = (bytes.len() / width / 2) as f64;
        sum.map(|value| (value / pairs) as f32)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::fid::Dataset;

        fn packet(bytes: &mut Vec<u8>, index: u32, transients: u32, done: u32, samples: &[i16]) {
            bytes.extend(b"UPLINK");
            for word in [
                index,
                0,
                transients,
                8,
                samples.len() as u32,
                (samples.len() * 2) as u32,
                0,
                0,
                0,
                done,
                0,
                0,
            ] {
                bytes.extend(word.to_be_bytes());
            }
            for sample in samples {
                bytes.extend(sample.to_be_bytes());
            }
        }

        #[test]
        fn restores_vnmr_fid_samples_and_transients_from_upload_frames() {
            let mut packets = Vec::new();
            packet(&mut packets, 0, 8, FID_COMPLETE, &[-4, 5, -2, 7]);
            packet(&mut packets, 1, 8, FID_COMPLETE, &[14, -5, -3, 42]);
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("fid");
            let layout = Layout {
                samples: 4,
                count: 1,
                width: 2,
            };
            receive(
                packets.as_slice(),
                File::create(&path).unwrap(),
                &layout,
                false,
                |_| {},
            )
            .unwrap();
            let dataset = Dataset::open(&path).unwrap();
            let trace = dataset.trace(0).unwrap();
            assert_eq!(trace.transients, 8);
            assert_eq!((trace.points[0].re, trace.points[0].im), (14.0, -5.0));
            assert_eq!((trace.points[1].re, trace.points[1].im), (-3.0, 42.0));
            let stored = fs::read(path).unwrap();
            assert_eq!(f32::from_be_bytes(stored[52..56].try_into().unwrap()), -3.0);
            assert_eq!(f32::from_be_bytes(stored[56..60].try_into().unwrap()), 6.0);
            assert!(
                receive(
                    &packets[..packets.len() - 1],
                    io::sink(),
                    &layout,
                    false,
                    |_| {}
                )
                .unwrap_err()
                .to_string()
                .contains("Truncated INOVA FID")
            );
        }

        #[test]
        fn warnings_use_the_marker_to_determine_whether_fid_metadata_has_a_payload() {
            let layout = Layout {
                samples: 4,
                count: 2,
                width: 2,
            };
            let mut packets = Vec::new();
            packet(&mut packets, 1, 8, FID_COMPLETE, &[14, -5, -3, 42]);
            packets.extend(b"ENDDAT");
            for word in [2, 1, 8, 8, 4, 8, 0, 0, 0, WARNING, 103, 0] {
                packets.extend(word.to_be_bytes());
            }
            packets.extend(b"UPLINK");
            for word in [0, 0, 0, 0, 0, 0, 0, 0, 0, WARNING, 104, 0] {
                packets.extend(word.to_be_bytes());
            }
            let before_final = packets.len();
            packet(&mut packets, 2, 8, FID_COMPLETE, &[17, -9, 13, 27]);
            let mut warnings = Vec::new();
            let mut fid = Vec::new();
            let upload = receive(&packets[..], &mut fid, &layout, true, |code| {
                warnings.push(code)
            })
            .unwrap();
            assert_eq!(warnings, [103, 104]);
            assert_eq!(upload.completed, 2);
            assert_eq!(upload.early_end, None);
            assert_eq!(fid.len(), 32 + 2 * (28 + 8));
            assert_eq!(&fid[fid.len() - 8..], &[0, 17, 255, 247, 0, 13, 0, 27]);

            let bad_warning = 6 + HEADER_BYTES + 8;
            packets[bad_warning..bad_warning + 6].copy_from_slice(b"UPLINK");
            let error =
                receive(&packets[..], io::sink(), &layout, true, |_| unreachable!()).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Unexpected payload in INOVA warning")
            );

            packets[bad_warning..bad_warning + 6].copy_from_slice(b"ENDDAT");
            packets.truncate(before_final);
            packets.extend(b"ENDDAT");
            for word in [0_u32, 0, 0, 0, 0, 0, 0, 0, 0, 15, 426, 0] {
                packets.extend(word.to_be_bytes());
            }
            let mut reported = Vec::new();
            let upload = receive(&packets[..], io::sink(), &layout, true, |code| {
                reported.push(code)
            })
            .unwrap();
            assert_eq!(reported, [103, 104]);
            assert_eq!(upload.completed, 1);
            assert_eq!(upload.early_end, Some((15, 426)));
        }

        #[test]
        fn replay_preserves_warning_diagnostics_and_only_publishes_a_complete_archive() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("upload");
            let procpar = directory.path().join("procpar");
            let parameters = b"np 1 1 65536 0 1 1 1 0 1 64\n1 4\n0\n\
                               arraydim 1 1 65536 0 1 1 1 0 1 64\n1 2\n0\n\
                               dp 2 2 16 0 0 1 1 0 1 64\n1 \"n\"\n0\n";
            fs::write(&procpar, parameters).unwrap();
            let mut packets = Vec::new();
            packet(&mut packets, 1, 8, FID_COMPLETE, &[14, -5, -3, 42]);
            packets.extend(b"ENDDAT");
            for word in [2, 1, 8, 8, 4, 8, 0, 0, 0, WARNING, 103, 0] {
                packets.extend(word.to_be_bytes());
            }
            packet(&mut packets, 2, 20, FID_COMPLETE, &[17, -9, 13, 27]);
            fs::write(&source, &packets).unwrap();

            let output = directory.path().join("complete.fid");
            let report = replay(&source, &procpar, &output).unwrap();
            assert!(report.contains("Replayed 2 complete FIDs"));
            assert!(report.contains("Console warning 103"));
            assert_eq!(fs::read(output.join("procpar")).unwrap(), parameters);
            let dataset = Dataset::open(&output).unwrap();
            for (index, transients, real, imaginary) in [(0, 8, 14.0, -5.0), (1, 20, 17.0, -9.0)] {
                let trace = dataset.trace(index).unwrap();
                assert_eq!(trace.transients, transients);
                assert_eq!((trace.points[0].re, trace.points[0].im), (real, imaginary));
            }

            packets.truncate(packets.len() - 1);
            fs::write(&source, &packets).unwrap();
            let output = directory.path().join("truncated.fid");
            let error = replay(&source, &procpar, &output).unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains("Console warning 103"), "{message}");
            assert!(message.contains("Truncated INOVA FID 2"), "{message}");
            assert!(!output.exists());

            packets.truncate(6 + HEADER_BYTES + 8 + 6 + HEADER_BYTES);
            packets.extend(b"ENDDAT");
            for word in [0_u32, 0, 0, 0, 0, 0, 0, 0, 0, 15, 426, 0] {
                packets.extend(word.to_be_bytes());
            }
            fs::write(&source, &packets).unwrap();
            let output = directory.path().join("hard-error.fid");
            let error = replay(&source, &procpar, &output).unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains("Console warning 103"), "{message}");
            assert!(
                message.contains("done code 15, error code 426"),
                "{message}"
            );
            assert!(!output.exists());
        }

        #[test]
        fn replay_keeps_acquiring_after_more_than_1024_warnings() {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("upload");
            let procpar = directory.path().join("procpar");
            let output = directory.path().join("complete.fid");
            const FIDS: u32 = 1030;
            fs::write(
                &procpar,
                format!(
                    "np 1 1 65536 0 1 1 1 0 1 64\n1 4\n0\n\
                     arraydim 1 1 65536 0 1 1 1 0 1 64\n1 {FIDS}\n0\n\
                     dp 2 2 16 0 0 1 1 0 1 64\n1 \"n\"\n0\n"
                ),
            )
            .unwrap();
            let mut packets = Vec::new();
            for index in 1..=FIDS {
                packets.extend(b"ENDDAT");
                for word in [index, 1, 8, 8, 4, 8, 0, 0, 0, WARNING, 103, 0] {
                    packets.extend(word.to_be_bytes());
                }
                packet(
                    &mut packets,
                    index,
                    8,
                    FID_COMPLETE,
                    &[index as i16, -5, -3, 42],
                );
            }
            fs::write(&source, packets).unwrap();

            let report = replay(&source, &procpar, &output).unwrap();
            assert!(report.contains("Replayed 1030 complete FIDs"));
            assert_eq!(
                report.matches("Console warning 103").count(),
                REPORTED_WARNINGS
            );
            assert!(
                report.contains("998 additional warnings omitted"),
                "{report}"
            );
            let dataset = Dataset::open(&output).unwrap();
            assert_eq!(dataset.header.trace_count(), u64::from(FIDS));
            let trace = dataset.trace(u64::from(FIDS) - 1).unwrap();
            assert_eq!(trace.transients, 8);
            assert_eq!(trace.points[0].re, FIDS as f32);
        }
    }
}

pub(crate) use upload::replay;
