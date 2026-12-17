// INOVA connection broker and experiment channel. See chanLib.c, commfuncs.c,
// conhandler.c, and hostAcqStructs.h. The wire protocol uses two TCP streams.
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const BROKER_PORT: u16 = 5000;
const CHANNEL_REQUEST: &[u8] = b"1,1\0";
const FRAME_SIZE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Status {
    state: i16,
    transients: i32,
    fid: i32,
    lock: i16,
    spin: i32,
    temperature: i16,
}

pub(crate) fn diagnose(address: Ipv4Addr) -> Result<String> {
    ensure!(
        cfg!(target_os = "linux"),
        "INOVA probing runs on the Linux console host"
    );
    let broker = SocketAddr::new(IpAddr::V4(address), BROKER_PORT);
    let status = heartbeat(broker, Duration::from_secs(3))?;
    let mut report =
        format!("INOVA broker {broker}\nExperiment channel connected\nHeartbeat reply received");
    if let Some(status) = status {
        report.push_str(&format!(
            "\nAcquisition state {}\nCompleted transients {}\nFID {}\nLock level {}\nSpin reading {}\nTemperature reading {} (console units)",
            status.state, status.transients, status.fid, status.lock, status.spin, status.temperature,
        ));
    }
    Ok(report)
}

fn open(address: SocketAddr, timeout: Duration, stage: &str) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, timeout)
        .with_context(|| format!("{stage}: connect to {address}"))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

fn heartbeat(broker: SocketAddr, timeout: Duration) -> Result<Option<Status>> {
    let mut broker_stream = open(broker, timeout, "INOVA connection broker")?;
    broker_stream
        .write_all(CHANNEL_REQUEST)
        .context("Request INOVA experiment channel 1")?;
    let deadline = Instant::now() + timeout;
    let mut reply = Vec::new();
    loop {
        let mut byte = [0];
        let count = read_before(&mut broker_stream, &mut byte, deadline)
            .context("Read INOVA connection broker reply")?;
        if count == 0 || byte[0] == 0 {
            break;
        }
        ensure!(reply.len() < 119, "INOVA broker reply exceeds 119 bytes");
        reply.push(byte[0]);
    }
    let (console_read, host_read) = broker_ports(&reply)?;
    drop(broker_stream);
    let mut input = open(
        SocketAddr::new(broker.ip(), host_read),
        timeout,
        "INOVA console-to-host stream",
    )?;
    let mut output = open(
        SocketAddr::new(broker.ip(), console_read),
        timeout,
        "INOVA host-to-console stream",
    )?;
    let mut request = [0; FRAME_SIZE];
    let payload = b"14\n2\n11";
    request[..payload.len()].copy_from_slice(payload);
    output.write_all(&request).context("Send INOVA heartbeat")?;
    let deadline = Instant::now() + timeout;
    let mut status = None;
    loop {
        let mut frame = [0; FRAME_SIZE];
        let mut bytes = frame.as_mut_slice();
        while !bytes.is_empty() {
            let count =
                read_before(&mut input, bytes, deadline).context("Read INOVA heartbeat reply")?;
            ensure!(
                count > 0,
                "INOVA closed the experiment channel before its heartbeat reply"
            );
            bytes = &mut bytes[count..];
        }
        match i32_at(&frame, 0) {
            2 if i32_at(&frame, 4) == 11 => return Ok(status),
            3 => {
                status = Some(Status {
                    state: i16_at(&frame, 78),
                    transients: i32_at(&frame, 4),
                    fid: i32_at(&frame, 8),
                    lock: i16_at(&frame, 84),
                    spin: i32_at(&frame, 36),
                    temperature: i16_at(&frame, 100),
                })
            }
            _ => {}
        }
    }
}

fn read_before(stream: &mut TcpStream, bytes: &mut [u8], deadline: Instant) -> Result<usize> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    ensure!(!remaining.is_zero(), "Timed out");
    stream.set_read_timeout(Some(remaining))?;
    Ok(stream.read(bytes)?)
}

fn broker_ports(reply: &[u8]) -> Result<(u16, u16)> {
    let reply = std::str::from_utf8(reply)
        .context("INOVA broker reply is not text")?
        .trim_end();
    let fields = reply.split(',').collect::<Vec<_>>();
    ensure!(
        fields.first() == Some(&"1") && fields.len() >= 2,
        "Invalid INOVA channel 1 broker reply {reply:?}"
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
        "6" => bail!("INOVA broker is online, but channel 1 is not ready"),
        "11" => bail!("INOVA experiment channel is already in use"),
        _ => bail!("INOVA broker rejected channel 1 with status {}", fields[1]),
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
        let status = heartbeat(address, Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(
            (status.state, status.transients, status.temperature),
            (10, 8, 256)
        );
        simulator.join().unwrap();
    }

    #[test]
    fn rejects_busy_incomplete_and_invalid_broker_replies() {
        assert!(
            broker_ports(b"1,11")
                .unwrap_err()
                .to_string()
                .contains("in use")
        );
        assert!(broker_ports(b"1,5,3100").is_err());
        assert!(broker_ports(b"2,5,3100,3200").is_err());
        assert!(broker_ports(b"1,5,3100,3100").is_err());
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
    const WARNING: u32 = 14;
    const MAX_SAMPLES: u32 = 8 * 1024 * 1024;

    pub(crate) fn replay(input: &Path, procpar: &Path, output: &Path) -> Result<String> {
        ensure!(
            output.extension().is_some_and(|ext| ext == "fid"),
            "Use a new .fid directory for output"
        );
        let params = Parameters::open(procpar)?;
        ensure!(
            params.text("il") != Some("y"),
            "Interleaved INOVA uploads are pending"
        );
        ensure!(
            params
                .text("rcvrs")
                .is_none_or(|r| r.bytes().filter(|&b| b == b'y').count() == 1),
            "INOVA replay currently requires one receiver"
        );
        ensure!(
            params.number("nf").unwrap_or(1.0) == 1.0
                && params.number("oversamp").unwrap_or(1.0) <= 1.0,
            "INOVA replay currently requires one trace per FID and no DSP decimation"
        );
        let layout = Layout {
            samples: parameter(&params, "np", MAX_SAMPLES)?,
            count: parameter(&params, "arraydim", u16::MAX.into())?,
            width: match params.text("dp") {
                Some("y") => 4,
                Some("n") => 2,
                _ => bail!("Missing INOVA dp sample width"),
            },
        };
        let parent = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        let stream = File::open(input)
            .with_context(|| format!("Open captured upload stream {}", input.display()))?;
        let warnings = receive(BufReader::new(stream), staged.as_file_mut(), &layout)?;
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
        for code in warnings {
            use std::fmt::Write as _;
            let _ = write!(&mut report, "\nConsole warning {code}");
        }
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

    struct Layout {
        samples: u32,
        count: u32,
        width: u32,
    }

    fn receive(mut input: impl Read, mut output: impl Write, layout: &Layout) -> Result<Vec<i32>> {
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
        let mut warnings = Vec::new();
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
            ensure!(
                &prefix != b"ENDDAT",
                "INOVA ended before FID {next}: done code {done}, error code {error}"
            );
            if done == WARNING {
                ensure!(size == 0, "Unexpected payload in INOVA warning");
                ensure!(warnings.len() < 1024, "Too many INOVA warnings");
                warnings.push(error as i32);
                continue;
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
                    done == FID_COMPLETE,
                    "Unsupported INOVA FID {index} done code {done}, error {error}"
                );
                ensure!(
                    index == next && samples == layout.samples && transients <= i32::MAX as u32,
                    "INOVA FID {index} does not match expected element {next} and size {}",
                    layout.samples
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
        Ok(warnings)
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
            receive(packets.as_slice(), File::create(&path).unwrap(), &layout).unwrap();
            let dataset = Dataset::open(&path).unwrap();
            let trace = dataset.trace(0).unwrap();
            assert_eq!(trace.transients, 8);
            assert_eq!((trace.points[0].re, trace.points[0].im), (14.0, -5.0));
            assert_eq!((trace.points[1].re, trace.points[1].im), (-3.0, 42.0));
            let stored = fs::read(path).unwrap();
            assert_eq!(f32::from_be_bytes(stored[52..56].try_into().unwrap()), -3.0);
            assert_eq!(f32::from_be_bytes(stored[56..60].try_into().unwrap()), 6.0);
            assert!(
                receive(&packets[..packets.len() - 1], io::sink(), &layout)
                    .unwrap_err()
                    .to_string()
                    .contains("Truncated INOVA FID")
            );
        }
    }
}

pub(crate) use upload::replay;
