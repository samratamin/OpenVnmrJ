// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// CM MAS controller transport for the serial-connected INOVA installation.
// Commands and 117 ms inter-character pacing follow nvacq/masSpeed.c.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(crate) enum Request {
    Read,
    SetSpeed(i32),
    Start,
    Stop,
}

#[derive(Debug)]
pub(crate) struct Status {
    pub speed: i32,
    pub target: i32,
    pub limit: i32,
    pub module: String,
}

pub(crate) fn run(path: &Path, request: Request) -> Result<Status> {
    let mut port =
        Port::open(path).with_context(|| format!("Open CM MAS controller {}", path.display()))?;
    run_on(&mut port.file, request, Duration::from_millis(117))
        .with_context(|| format!("Talk to CM MAS controller {}", path.display()))
}

fn run_on(device: &mut (impl Read + Write), request: Request, pace: Duration) -> Result<Status> {
    let mut link = Link { device, pace };
    let mut status = match request {
        Request::Stop => {
            link.change("STOP")?;
            link.status()?
        }
        _ => link.status()?,
    };
    match request {
        Request::SetSpeed(hz) => {
            ensure!(
                (0..=status.limit).contains(&hz),
                "MAS speed {hz} Hz exceeds the module limit of {} Hz",
                status.limit
            );
            ensure!(
                hz == 0 || status.installed(),
                "The MAS controller has no active probe module"
            );
            link.change(&format!("S {hz}"))?;
            status.target = link.number("SETP")?;
            ensure!(
                status.target == hz,
                "MAS setpoint read back as {} Hz, expected {hz} Hz",
                status.target
            );
            status.speed = link.number("S")?;
        }
        Request::Start => {
            ensure!(
                status.installed(),
                "The MAS controller has no active probe module"
            );
            ensure!(
                (1..=status.limit).contains(&status.target),
                "Set a positive MAS speed within the probe module limit before starting"
            );
            link.change("START")?;
            status.speed = link.number("S")?;
        }
        Request::Read | Request::Stop => {}
    }
    Ok(status)
}

impl Status {
    fn installed(&self) -> bool {
        self.limit > 0
            && !self.module.trim().is_empty()
            && !self.module.eq_ignore_ascii_case("EMPTY")
    }

    pub fn report(&self) -> String {
        format!(
            "MAS {} · measured {} Hz · target {} Hz · limit {} Hz",
            self.module, self.speed, self.target, self.limit
        )
    }
}

struct Link<'a, T> {
    device: &'a mut T,
    pace: Duration,
}

impl<T: Read + Write> Link<'_, T> {
    fn command(&mut self, command: &str) -> Result<String> {
        for byte in command.bytes().chain(*b"\n") {
            self.device
                .write_all(&[byte])
                .with_context(|| format!("Send MAS {command}"))?;
            if !self.pace.is_zero() {
                thread::sleep(self.pace);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut reply = Vec::with_capacity(80);
        while Instant::now() < deadline && reply.len() < 80 {
            let mut byte = [0];
            match self.device.read(&mut byte) {
                Ok(1) if byte[0] == b'>' => {
                    ensure!(
                        reply.ends_with(b"\n") || reply.ends_with(b"\n\r"),
                        "Malformed MAS prompt for {command}"
                    );
                    return Ok(std::str::from_utf8(&reply)?.trim().to_owned());
                }
                Ok(1) => {
                    reply.push(byte[0]);
                    if reply.iter().filter(|&&byte| byte == b'?').count() >= 2 {
                        bail!(
                            "MAS rejected {command}: {}",
                            String::from_utf8_lossy(&reply).trim()
                        );
                    }
                }
                Ok(_) => thread::sleep(Duration::from_millis(10)),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("Read MAS response to {command}"));
                }
            }
        }
        bail!(
            "MAS did not provide a complete prompt for {command}. Read the controller before retrying."
        )
    }

    fn change(&mut self, command: &str) -> Result<()> {
        let reply = self.command(command)?;
        ensure!(
            reply.is_empty(),
            "Unexpected MAS reply to {command}: {reply:?}"
        );
        Ok(())
    }

    fn number(&mut self, command: &str) -> Result<i32> {
        let reply = self.command(command)?;
        reply
            .split_ascii_whitespace()
            .next()
            .and_then(|word| word.parse::<i32>().ok())
            .filter(|&value| value >= 0)
            .with_context(|| format!("Expected a MAS speed for {command}, received {reply:?}"))
    }

    fn status(&mut self) -> Result<Status> {
        Ok(Status {
            module: self.command("MODULE")?,
            limit: self.number("SPEED LIMIT")?,
            target: self.number("SETP")?,
            speed: self.number("S")?,
        })
    }
}

struct Port {
    file: File,
    original: libc::termios,
}

impl Port {
    fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(path)?;
        let fd = file.as_raw_fd();
        let mut original = MaybeUninit::uninit();
        // tcgetattr verifies that the configured path refers to a terminal.
        check(unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) })?;
        let original = unsafe { original.assume_init() };
        check(unsafe { libc::ioctl(fd, libc::TIOCEXCL as _) })
            .context("Reserve MAS serial port")?;
        let port = Self { file, original };
        let mut settings = original;
        unsafe { libc::cfmakeraw(&mut settings) };
        settings.c_cflag &=
            !(libc::CSIZE | libc::CSTOPB | libc::PARENB | libc::HUPCL | libc::CRTSCTS);
        settings.c_cflag |= libc::CS8 | libc::CLOCAL | libc::CREAD;
        check(unsafe { libc::cfsetispeed(&mut settings, libc::B9600) })?;
        check(unsafe { libc::cfsetospeed(&mut settings, libc::B9600) })?;
        check(unsafe { libc::tcsetattr(fd, libc::TCSANOW, &settings) })?;
        check(unsafe { libc::tcflush(fd, libc::TCIOFLUSH) })?;
        Ok(port)
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        let fd = self.file.as_raw_fd();
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &self.original);
            libc::ioctl(fd, libc::TIOCNXCL as _);
        }
    }
}

fn check(code: libc::c_int) -> io::Result<()> {
    if code < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    fn simulate(request: Request, commands: &[(&str, &str)]) -> Result<Status> {
        let (mut host, mut controller) = UnixStream::pair().unwrap();
        host.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        controller
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        thread::scope(|scope| {
            let firmware = scope.spawn(|| {
                for &(expected, reply) in commands {
                    let mut received = vec![0; expected.len() + 1];
                    controller.read_exact(&mut received).unwrap();
                    assert_eq!(received, format!("{expected}\n").as_bytes());
                    for part in reply.as_bytes().chunks(2) {
                        controller.write_all(part).unwrap();
                    }
                }
                assert_eq!(controller.read(&mut [0]).unwrap(), 0);
            });
            let result = run_on(&mut host, request, Duration::ZERO);
            drop(host);
            firmware.join().unwrap();
            result
        })
    }

    const STATUS: [(&str, &str); 4] = [
        ("MODULE", "3.2mm\r\n>"),
        ("SPEED LIMIT", "18000\r\n>"),
        ("SETP", "5000\r\n>"),
        ("S", "4998\r\n>"),
    ];

    #[test]
    fn cm_mas_verifies_speed_limit_and_setpoint() {
        let valid = [
            STATUS.as_slice(),
            &[
                ("S 6000", "\r\n>"),
                ("SETP", "6000\r\n>"),
                ("S", "4999\r\n>"),
            ],
        ]
        .concat();
        let status = simulate(Request::SetSpeed(6000), &valid).unwrap();
        assert_eq!((status.target, status.speed), (6000, 4999));
        let error = simulate(Request::SetSpeed(18001), &STATUS).unwrap_err();
        assert!(error.to_string().contains("module limit"));
        let rejected = [STATUS.as_slice(), &[("S 6000", "?SPEED LIMIT?")]].concat();
        let error = simulate(Request::SetSpeed(6000), &rejected).unwrap_err();
        assert!(error.to_string().contains("SPEED LIMIT"));
    }

    #[test]
    fn cm_mas_reads_status_through_a_serial_tty() {
        use std::{ffi::CStr, os::fd::FromRawFd};
        let mut master = -1;
        let mut slave = -1;
        let mut name: [libc::c_char; 256] = [0; 256];
        check(unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                name.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        })
        .unwrap();
        let slave = unsafe { File::from_raw_fd(slave) };
        let mut master = unsafe { File::from_raw_fd(master) };
        let name = unsafe { CStr::from_ptr(name.as_ptr()) }.to_str().unwrap();
        let mut port = Port::open(Path::new(name)).unwrap();
        check(unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }).unwrap();
        let status = thread::scope(|scope| {
            let firmware = scope.spawn(|| {
                for (expected, reply) in STATUS {
                    let mut received = Vec::new();
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while Instant::now() < deadline {
                        let mut byte = [0];
                        match master.read(&mut byte) {
                            Ok(1) if byte[0] == b'\n' => break,
                            Ok(1) => received.push(byte[0]),
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(10));
                            }
                            result => panic!("Read PTY: {result:?}"),
                        }
                    }
                    assert_eq!(received, expected.as_bytes());
                    master.write_all(reply.as_bytes()).unwrap();
                }
            });
            let status = run_on(&mut port.file, Request::Read, Duration::ZERO).unwrap();
            firmware.join().unwrap();
            status
        });
        assert_eq!(
            (status.module.as_str(), status.limit, status.speed),
            ("3.2mm", 18_000, 4998)
        );
        drop(slave);
    }

    #[test]
    fn cm_mas_starts_and_stops_with_measured_speed() {
        let start = [STATUS.as_slice(), &[("START", "\r\n>"), ("S", "5010\r\n>")]].concat();
        assert_eq!(simulate(Request::Start, &start).unwrap().speed, 5010);
        let stop = [&[("STOP", "\r\n>")][..], STATUS.as_slice()].concat();
        assert_eq!(simulate(Request::Stop, &stop).unwrap().speed, 4998);
    }
}
